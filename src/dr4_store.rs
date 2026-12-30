//! How the stars of Gaia DR4 are arranged, and the reader for the SQLite store that `prototypes/dr4-store`
//! fills. The app normally reads the packed files made from that store, see [`crate::dr4_packed`].
//!
//! Each star is in one *cell*: a tier of absolute magnitude, and a cube of that tier's size. A cell's key is
//! `tier | Morton(ix, iy, iz)`, so every cube of an octree above the cells is one range of keys. In the
//! SQLite store, each imported file adds at most one fragment per cell to the tables `render` and `detail`,
//! with 12 or 14 and 12 bytes per star. Nothing here writes to it.
//!
//! Most of the millions of cells hold a handful of stars. So [`Dr4Index`] is made once from all stars:
//! an octree for each tier, whose leaves are the largest cubes with at most [`MAX_STARS_PER_LEAF`] stars.
//! Leaves are what the 3D map loads and draws.
//!
//! The newer files of [`crate::dr4_chunks`] have no cells. There, a [`Dr4Cube`] can also name a chunk.

use crate::gaia3d::{
    bp_rp_to_rgb, Star3D, ViewFrustum, DISTANCE_FROM_SPECTRUM, DISTANCE_GUESSED, LAYER_DR4,
    LAYER_DR4_NEARBY,
};
use crate::wcs::Vec3;
use anyhow::{ensure, Context, Result};

desktop! {
use rayon::prelude::*;
use rusqlite::{Connection, OpenFlags};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
}

/// `(min, max)` of the coordinates along each axis, in parsecs.
pub type Aabb = ((f64, f64), (f64, f64), (f64, f64));

pub const NUM_DR4_TIERS: u8 = 11;
/// Rows in ESA's table `gaiadr4.gaia_source`.
pub const DR4_SOURCES: u64 = 2_000_033_276;
const AXIS_BITS: u32 = 19;
const POS_BITS: u32 = 21;
/// Bytes per star in the table `detail`, and in the packed files.
pub const DETAIL: usize = 12;
/// Layouts that this code knows, with the bytes per star in the table `render`. Both have cubes of 2,560 pc
/// for tier 0, half of that for each further tier, but at least 80 pc. The second one adds two bytes about
/// dust to the end of each record, which are not used here.
pub const LAYOUTS: [(&str, usize); 2] = [("2560 80 file", 12), ("2560 80 file r14-dust d12", 14)];
const MAX_STARS_PER_LEAF: u64 = if cfg!(test) { 1_000 } else { 16_000 };
const MAX_STARS_TO_READ: u64 = 8 * MAX_STARS_PER_LEAF;
/// Stars at least this bright are compared with the Hipparcos catalog, which fills in what Gaia lacks.
const BRIGHT_G: f64 = 6.8;
/// Like in the DR3 boxes, stars this close to the Sun fade out later in Data Viz mode.
pub const NEARBY_PC: f64 = 1000.0 / 15.0;

/// Which stars to show, by where their distance comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Dr4Distances {
    /// Parallax known to better than 20%, the same rule as for the DR3 stars.
    Parallax,
    /// Also distances estimated by Gaia from a star's spectrum and brightness (`distance_gspphot`).
    Spectrum,
    /// Also rough guesses from uncertain parallaxes. They are not good enough for science.
    All,
}

pub const NUM_DISTANCE_KINDS: usize = 3;

impl Dr4Distances {
    pub fn label(self) -> &'static str {
        crate::i18n::t(match self {
            Self::Parallax => "Parallax",
            Self::Spectrum => "+ Spectrum",
            Self::All => "+ Guesses",
        })
    }

    /// Short 2-tier UI label (`Plausible` vs `+ Unreliable`, saving a 3rd haze DB).
    pub fn ui_label(self) -> &'static str {
        match self {
            Self::Parallax => "Parallax",
            Self::Spectrum => "Plausible",
            Self::All => "+ Unreliable",
        }
    }

    pub const CHOICES: [Self; NUM_DISTANCE_KINDS] = [Self::Parallax, Self::Spectrum, Self::All];
    /// Two-tier choices exposed in the UI (`Plausible` -> `haze.json`, `+ Unreliable` -> `haze-all.json`).
    pub const UI_CHOICES: [Self; 2] = [Self::Spectrum, Self::All];

    /// Whether a star is shown, by the last byte of its render record.
    #[inline]
    pub fn include(self, quality: u8) -> bool {
        kind_of(quality) <= self as usize
    }
}

/// 0 for a good parallax, 1 for `distance_gspphot`, 2 for a guess.
#[inline]
pub fn kind_of(quality: u8) -> usize {
    ((quality >> 6) as usize).clamp(1, NUM_DISTANCE_KINDS) - 1
}

fn cell_size(tier: u8) -> f64 {
    (2560.0 / (1u32 << tier) as f64).max(80.0)
}

pub fn is_valid_cell(key: u64) -> bool {
    Dr4Cube { first: key, level: 0 }.tier() < NUM_DR4_TIERS
}

/// Every third bit of a Morton code.
#[inline]
fn axis_of(code: u64, axis: u32) -> u64 {
    (0..AXIS_BITS).fold(0, |u, b| u | (code >> (3 * b + axis) & 1) << b)
}

/// A cube of `2^level` cells along each axis, and the first of their keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Dr4Cube {
    pub first: u64,
    pub level: u8,
}

/// [`Dr4Cube::level`] of a chunk.
const CHUNK: u8 = u8::MAX;

impl Dr4Cube {
    /// The key of a chunk of [`crate::dr4_chunks`]. It has a number instead of a place. The same number means
    /// other stars in the files for views without dust, so the key tells them apart.
    pub fn chunk(tier: u8, number: u32, dust_free: bool) -> Self {
        let first = (tier as u64) << (3 * AXIS_BITS) | (dust_free as u64) << 32 | number as u64;
        Self { first, level: CHUNK }
    }

    /// Whether this is a chunk of the files for views without dust.
    pub fn is_dust_free(self) -> bool {
        self.level == CHUNK && self.first >> 32 & 1 == 1
    }

    pub fn chunk_number(self) -> Option<u32> {
        (self.level == CHUNK).then_some(self.first as u32)
    }

    pub fn whole_tier(tier: u8) -> Self {
        Self { first: (tier as u64) << (3 * AXIS_BITS), level: AXIS_BITS as u8 }
    }

    pub fn tier(self) -> u8 {
        (self.first >> (3 * AXIS_BITS)) as u8
    }

    pub fn last(self) -> u64 {
        self.first + ((1u64 << (3 * self.level)) - 1)
    }

    pub fn children(self) -> impl Iterator<Item = Self> {
        let level = self.level - 1;
        (0..8u64).map(move |i| Self { first: self.first + (i << (3 * level)), level })
    }

    /// Where the tier ends. The last one has no end, but hardly any stars beyond this.
    pub fn faintest_abs_mag(self) -> f64 {
        -0.5 + 1.5 * (self.tier() as f64 + if self.tier() == NUM_DR4_TIERS - 1 { 1.0 } else { 0.0 })
    }

    /// Corner with the lowest coordinates, and length of an edge, in parsecs.
    pub fn origin_and_size(self) -> (Vec3, f64) {
        let size = cell_size(self.tier());
        let at = |axis| (axis_of(self.first, axis) as f64 - (1u32 << (AXIS_BITS - 1)) as f64) * size;
        (Vec3::new(at(0), at(1), at(2)), size * (1u32 << self.level) as f64)
    }

    pub fn aabb(self) -> Aabb {
        let (o, l) = self.origin_and_size();
        // Positions are stored in single precision.
        let side = |a: f64| (a - a.abs() * 1e-6, a + l + (a + l).abs() * 1e-6);
        (side(o.x), side(o.y), side(o.z))
    }
}

/// Number of stars and brightest absolute magnitude in a cube, for each choice of [`Dr4Distances`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Content {
    pub stars: [u32; NUM_DISTANCE_KINDS],
    /// As stored: thousandths of a magnitude above -20.
    pub brightest: [u16; NUM_DISTANCE_KINDS],
}

impl Content {
    pub const EMPTY: Self =
        Self { stars: [0; NUM_DISTANCE_KINDS], brightest: [u16::MAX; NUM_DISTANCE_KINDS] };

    pub fn add(&mut self, other: &Self) {
        for i in 0..NUM_DISTANCE_KINDS {
            self.stars[i] += other.stars[i];
            self.brightest[i] = self.brightest[i].min(other.brightest[i]);
        }
    }

    fn total(&self) -> u64 {
        self.stars[NUM_DISTANCE_KINDS - 1] as u64
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Node {
    pub cube: Dr4Cube,
    pub content: Content,
    /// Where the children start in the list of nodes. There are none for a leaf.
    pub children: u32,
    pub num_children: u8,
}

/// A star as bright as those in the Hipparcos catalog.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BrightStar {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub g: f32,
}

/// What an index was made from. It is only good for exactly that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dr4Version {
    Sqlite {
        /// Imported files, and the last one of them. Later ones are ignored until the index is made again.
        files: u64,
        last_batch: i64,
        /// Gaia sources in these files, including those without a distance.
        sources: u64,
        /// Bytes per star in the table `render`.
        record: usize,
    },
    /// From `manifest.json`.
    Packed { checksum: u64, stars: u64, blocks: u64 },
    /// Also from `manifest.json`, but of chunk files. They have an index of their own, not a [`Dr4Index`].
    Chunks { checksum: u64, stars: u64, chunks: u64 },
}

impl Dr4Version {
    /// How an index file starts.
    fn magic(self) -> &'static [u8] {
        match self {
            Self::Sqlite { .. } => MAGIC_SQLITE,
            Self::Packed { .. } | Self::Chunks { .. } => MAGIC_PACKED,
        }
    }

    fn numbers(self) -> [u64; 4] {
        match self {
            Self::Sqlite { files, last_batch, sources, record } => {
                [files, last_batch as u64, sources, record as u64]
            }
            Self::Packed { checksum, stars, blocks } => [checksum, stars, blocks, 0],
            Self::Chunks { checksum, stars, chunks } => [checksum, stars, chunks, 1],
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Dr4Index {
    pub version: Dr4Version,
    /// The first ones are the roots of the tiers that have stars.
    pub nodes: Vec<Node>,
    pub roots: u32,
    pub bright: Vec<BrightStar>,
}

desktop! {
/// `path` can also be a URI of SQLite. `file:C:/stars.db?immutable=1` creates no temporary files next to a
/// store that nobody writes to.
fn open(path: &Path) -> Result<Connection> {
    let is_uri = path.to_str().is_some_and(|p| p.starts_with("file:"));
    ensure!(is_uri || path.exists(), "{} does not exist", path.display());
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
    let db = Connection::open_with_flags(path, flags)?;
    db.busy_timeout(Duration::from_secs(5))?;
    Ok(db)
}

/// Run something with this thread's connection to the store. Every read is short, because a long one would
/// keep the program that fills the store from tidying up its log.
fn with_db<T>(path: &Path, run: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    thread_local! {
        static OPEN: RefCell<Option<(PathBuf, Connection)>> = const { RefCell::new(None) };
    }
    OPEN.with_borrow_mut(|slot| {
        if slot.as_ref().is_none_or(|(p, _)| p != path) {
            *slot = Some((path.to_path_buf(), open(path)?));
        }
        run(&slot.as_ref().unwrap().1)
    })
}

fn contents(db: &Connection) -> Result<Dr4Version> {
    let layout: String =
        db.query_row("SELECT value FROM meta WHERE name = 'layout'", [], |r| r.get(0))?;
    let known = LAYOUTS.iter().find(|(name, _)| *name == layout);
    let record = known.with_context(|| format!("the DR4 store has the unknown layout \"{layout}\""))?.1;
    let sql = "SELECT COUNT(*), COALESCE(MAX(id), 0), COALESCE(SUM(rows), 0) FROM batch";
    Ok(db.query_row(sql, [], |r| {
        Ok(Dr4Version::Sqlite {
            files: r.get::<_, i64>(0)? as u64,
            last_batch: r.get(1)?,
            sources: r.get::<_, i64>(2)? as u64,
            record,
        })
    })?)
}
} // desktop!

/// Position within a cell from a render record.
#[inline]
pub fn position(record: &[u8], origin: Vec3, size: f64) -> Vec3 {
    let bits = u64::from_le_bytes(record[..8].try_into().unwrap());
    let along = |axis: u32| {
        let step = bits >> (POS_BITS * axis) & ((1 << POS_BITS) - 1);
        (step as f64 + 0.5) / (1u64 << POS_BITS) as f64 * size
    };
    origin.add(Vec3::new(along(0), along(1), along(2)))
}

#[inline]
pub fn abs_mag(stored: u16) -> f64 {
    stored as f64 / 1000.0 - 20.0
}

#[inline]
fn stored_mag(record: &[u8]) -> u16 {
    u16::from_le_bytes([record[8], record[9]])
}

/// Stars of a cube in the SQLite store with the chosen kinds of distances, up to file `last_batch`.
#[cfg(not(target_arch = "wasm32"))]
pub fn load_cube(
    path: &Path,
    cube: Dr4Cube,
    last_batch: i64,
    distances: Dr4Distances,
) -> Result<Vec<Star3D>> {
    with_db(path, |db| {
        let mut select = db.prepare_cached(
            "SELECT r.cell, r.data, d.data FROM render r JOIN detail d USING (cell, batch)
             WHERE r.cell BETWEEN ?1 AND ?2 AND r.batch <= ?3",
        )?;
        let mut rows = select.query([cube.first as i64, cube.last() as i64, last_batch])?;
        let mut stars = Vec::new();
        while let Some(row) = rows.next()? {
            let cell = Dr4Cube { first: row.get::<_, i64>(0)? as u64, level: 0 };
            let (render, detail) = (row.get_ref(1)?.as_blob()?, row.get_ref(2)?.as_blob()?);
            let count = detail.len() / DETAIL;
            let record = render.len() / count.max(1);
            ensure!(
                detail.len() == count * DETAIL
                    && render.len() == count * record
                    && (count == 0 || LAYOUTS.iter().any(|(_, bytes)| *bytes == record)),
                "cell {} is damaged",
                cell.first
            );
            let (origin, size) = cell.origin_and_size();
            for (r, d) in render.chunks_exact(record.max(1)).zip(detail.chunks_exact(DETAIL)) {
                if distances.include(r[11]) {
                    stars.push(star(r, d, origin, size));
                }
            }
        }
        Ok(stars)
    })
}

/// `BP - RP` from a render record.
pub fn bp_rp(stored: u8) -> f32 {
    // 0 means that the color is unknown. The average star is shown like in the DR3 map.
    if stored == 0 { 0.82 } else { (stored as f32 + 0.5) / 36.0 - 1.0 }
}

pub fn star(render: &[u8], detail: &[u8], origin: Vec3, size: f64) -> Star3D {
    star_at(position(render, origin, size), stored_mag(render), render[10], render[11], detail)
}

/// A star from its position and the numbers that the files have for it.
pub fn star_at(p: Vec3, mag: u16, color: u8, quality: u8, detail: &[u8]) -> Star3D {
    let distance = p.norm();
    let number = |i: usize| u16::from_le_bytes([detail[i], detail[i + 1]]);
    let bp_rp = bp_rp(color);
    Star3D {
        catalog_id: u64::from_le_bytes(detail[..8].try_into().unwrap()),
        x: p.x as f32,
        y: p.y as f32,
        z: p.z as f32,
        dist_pc: distance as f32,
        plx_err_mas: match kind_of(quality) {
            0 => number(8) as f32 / 10_000.0,
            1 => DISTANCE_FROM_SPECTRUM,
            _ => DISTANCE_GUESSED,
        },
        abs_mag: abs_mag(mag) as f32,
        g_mag: number(10) as f32 / 1000.0,
        bp_rp,
        color_rgb: bp_rp_to_rgb(bp_rp),
        layer: if distance <= NEARBY_PC { LAYER_DR4_NEARBY } else { LAYER_DR4 },
    }
}

impl Dr4Index {
    #[cfg(not(target_arch = "wasm32"))]
    /// Read the index of a SQLite store from `file`, or make it if there is none or files were added since.
    /// `progress` counts the stars looked at.
    pub fn open_sqlite(store: &Path, file: &Path, progress: &AtomicU64) -> Result<Self> {
        let now = contents(&open(store)?)?;
        if let Some(index) = Self::read(file, now) {
            return Ok(index);
        }
        let Dr4Version::Sqlite { last_batch, record, .. } = now else { unreachable!() };
        let scan = Scan { store, last_batch, record, progress };
        let pool = scan_threads()?;
        let (mut cells, mut bright): (Cells, Vec<BrightStar>) = Default::default();
        for tier in 0..NUM_DR4_TIERS {
            let (more, found) = pool.install(|| scan.cells(Dr4Cube::whole_tier(tier)))?;
            cells.extend(more);
            bright.extend(found);
        }
        let index = Self::from_cells(now, &cells, bright);
        index.save(file)?;
        Ok(index)
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// The index in `file`, if it was made from this version.
    pub fn read(file: &Path, version: Dr4Version) -> Option<Self> {
        let index = Self::from_bytes(&std::fs::read(file).ok()?).ok()?;
        (index.version == version).then_some(index)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn save(&self, file: &Path) -> Result<()> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let part = file.with_extension("part");
        std::fs::write(&part, self.to_bytes())?;
        Ok(std::fs::rename(&part, file)?)
    }

    /// `cells` are all that have stars, in order.
    pub fn from_cells(version: Dr4Version, cells: &Cells, bright: Vec<BrightStar>) -> Self {
        let tier = |key: u64| Dr4Cube { first: key, level: 0 }.tier();
        let trees: Vec<&[(u64, Content)]> = cells.chunk_by(|a, b| tier(a.0) == tier(b.0)).collect();
        let mut nodes: Vec<Node> = trees
            .iter()
            .map(|cells| Node {
                cube: Dr4Cube::whole_tier(tier(cells[0].0)),
                content: Content::EMPTY,
                children: 0,
                num_children: 0,
            })
            .collect();
        for (i, cells) in trees.iter().enumerate() {
            grow(&mut nodes, i, cells);
        }
        Self { version, nodes, roots: trees.len() as u32, bright }
    }

    /// Cubes to compare with the stars themselves: mostly leaves, and one in five a larger cube that
    /// [`Self::visible`] may choose instead.
    pub fn random_cubes(&self, leaves: usize) -> Vec<Dr4Cube> {
        let pick = |from: Vec<&Node>, n: usize| -> Vec<Dr4Cube> {
            (0..n.min(from.len())).map(|i| from[i * 7_919_333 % from.len()].cube).collect()
        };
        let (leaf, larger): (Vec<&Node>, Vec<&Node>) =
            self.nodes.iter().partition(|n| n.num_children == 0);
        let larger = larger.into_iter().filter(|n| n.content.total() <= MAX_STARS_TO_READ).collect();
        let mut out = pick(leaf, leaves);
        out.extend(pick(larger, leaves / 5));
        out
    }

    fn node(&self, cube: Dr4Cube) -> Option<&Node> {
        let mut among = &self.nodes[..self.roots as usize];
        loop {
            let node = among.iter().find(|n| (n.cube.first..=n.cube.last()).contains(&cube.first))?;
            if node.cube.level <= cube.level {
                return (node.cube == cube).then_some(node);
            }
            among = &self.nodes[node.children as usize..][..node.num_children as usize];
        }
    }

    /// Number of stars in one of the cubes.
    pub fn stars_in(&self, cube: Dr4Cube, distances: Dr4Distances) -> u64 {
        self.node(cube).map_or(0, |n| n.content.stars[distances as usize] as u64)
    }

    /// Absolute magnitude of the brightest star in one of the cubes.
    pub fn brightest(&self, cube: Dr4Cube, distances: Dr4Distances) -> Option<f64> {
        self.node(cube).map(|n| abs_mag(n.content.brightest[distances as usize]))
    }

    /// Fails if these cannot be the stars of one of the cubes.
    pub fn check_cube(&self, cube: Dr4Cube, distances: Dr4Distances, stars: &[Star3D]) -> Result<()> {
        let node = self.node(cube).context("no such cube")?;
        let (content, i) = (&node.content, distances as usize);
        ensure!(stars.len() == content.stars[i] as usize, "wrong number of stars: {}", stars.len());
        let ((x0, x1), (y0, y1), (z0, z1)) = cube.aabb();
        for s in stars {
            let inside = |v: f32, lo: f64, hi: f64| (lo..=hi).contains(&(v as f64));
            ensure!(
                inside(s.x, x0, x1) && inside(s.y, y0, y1) && inside(s.z, z0, z1),
                "star {} is outside of its cube",
                s.catalog_id
            );
            let least = abs_mag(content.brightest[i]) as f32;
            ensure!(s.abs_mag >= least - 1e-4, "star {} is too bright", s.catalog_id);
            // The position, absolute and apparent magnitude were stored separately.
            let g = s.abs_mag + 5.0 * s.dist_pc.log10() - 5.0;
            ensure!((g - s.g_mag).abs() < 0.05, "star {}: {} {}", s.catalog_id, g, s.g_mag);
        }
        Ok(())
    }

    /// Fails if some stars are in none of the leaves, or in several.
    pub fn check_leaves(&self) -> Result<()> {
        let leaves = self.nodes.iter().filter(|n| n.num_children == 0);
        let sum: u64 = leaves.map(|n| n.content.total()).sum();
        let all = self.num_stars(Dr4Distances::All);
        ensure!(sum == all, "the leaves have {sum} stars instead of {all}");
        Ok(())
    }

    /// Whether another index says the same about the stars, whatever it was made from.
    pub fn has_same_cubes(&self, other: &Self) -> bool {
        let sorted = |index: &Self| {
            let bits = |s: &BrightStar| [s.x, s.y, s.z, s.g].map(f32::to_bits);
            let mut bright: Vec<_> = index.bright.iter().map(bits).collect();
            bright.sort_unstable();
            bright
        };
        self.nodes == other.nodes && self.roots == other.roots && sorted(self) == sorted(other)
    }

    pub fn num_leaves(&self) -> usize {
        self.nodes.iter().filter(|n| n.num_children == 0).count()
    }

    pub fn num_stars(&self, distances: Dr4Distances) -> u64 {
        let roots = &self.nodes[..self.roots as usize];
        roots.iter().map(|n| n.content.stars[distances as usize] as u64).sum()
    }

    /// Calls `found` with cubes that together have all stars to load: every one in view that has a star brighter than `limit` as seen from the camera,
    /// or than `nearby_limit` close to the Sun, and with the apparent magnitude it may have. Cubes for which
    /// `keep` is false are left out.
    pub fn visible(
        &self,
        eye: Vec3,
        shown: &ViewFrustum,
        distances: Dr4Distances,
        (limit, nearby_limit): (f64, f64),
        keep: impl Fn(Aabb) -> bool,
        mut found: impl FnMut(f64, Dr4Cube),
    ) {
        let sun = Vec3::new(0.0, 0.0, 0.0);
        let mut stack: Vec<u32> = (0..self.roots).collect();
        while let Some(i) = stack.pop() {
            let node = &self.nodes[i as usize];
            if node.content.stars[distances as usize] == 0 {
                continue;
            }
            let aabb = node.cube.aabb();
            let nearest = distance_range(aabb, eye).0.max(0.05);
            let app_mag =
                abs_mag(node.content.brightest[distances as usize]) + 5.0 * nearest.log10() - 5.0;
            let nearby = distance_range(aabb, sun).0 <= NEARBY_PC;
            if app_mag >= if nearby { nearby_limit } else { limit }
                || !shown.touches(aabb)
                || !keep(aabb)
            {
                continue;
            }
            // If few of the stars are shown, a larger cube is enough. Loading it reads all of them, though.
            let few = node.content.stars[distances as usize] as u64 <= MAX_STARS_PER_LEAF
                && node.content.total() <= MAX_STARS_TO_READ;
            if node.num_children == 0 || few {
                found(app_mag, node.cube);
            } else {
                stack.extend(node.children..node.children + node.num_children as u32);
            }
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = self.version.magic().to_vec();
        for n in self.version.numbers().into_iter().chain([self.roots as u64]) {
            out.extend(n.to_le_bytes());
        }
        out.extend((self.nodes.len() as u64).to_le_bytes());
        for n in &self.nodes {
            out.extend(n.cube.first.to_le_bytes());
            out.push(n.cube.level);
            out.push(n.num_children);
            out.extend(n.children.to_le_bytes());
            out.extend(n.content.stars.iter().flat_map(|v| v.to_le_bytes()));
            out.extend(n.content.brightest.iter().flat_map(|v| v.to_le_bytes()));
        }
        out.extend((self.bright.len() as u64).to_le_bytes());
        for s in &self.bright {
            out.extend([s.x, s.y, s.z, s.g].iter().flat_map(|v| v.to_le_bytes()));
        }
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let packed = bytes.starts_with(MAGIC_PACKED);
        let magic = if packed { MAGIC_PACKED } else { MAGIC_SQLITE };
        let mut rest = bytes.strip_prefix(magic).context("not an index of DR4 stars")?;
        let mut take = |n: usize| -> Result<&[u8]> {
            let (part, after) = rest.split_at_checked(n).context("the DR4 index is cut off")?;
            rest = after;
            Ok(part)
        };
        fn u64_at(b: &[u8], i: usize) -> u64 {
            u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
        }
        fn u32_at(b: &[u8], i: usize) -> u32 {
            u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
        }
        let head = take(48)?;
        let [a, b, c, d] = std::array::from_fn(|i| u64_at(head, 8 * i));
        let version = if packed {
            Dr4Version::Packed { checksum: a, stars: b, blocks: c }
        } else {
            Dr4Version::Sqlite { files: a, last_batch: b as i64, sources: c, record: d as usize }
        };
        let (roots, num_nodes) = (u64_at(head, 32) as u32, u64_at(head, 40) as usize);
        let size = num_nodes.checked_mul(NODE_BYTES).context("the DR4 index is damaged")?;
        let nodes: Vec<Node> = take(size)?
            .chunks_exact(NODE_BYTES)
            .map(|b| Node {
                cube: Dr4Cube { first: u64_at(b, 0), level: b[8] },
                num_children: b[9],
                children: u32_at(b, 10),
                content: Content {
                    stars: std::array::from_fn(|i| u32_at(b, 14 + 4 * i)),
                    brightest: std::array::from_fn(|i| {
                        u16::from_le_bytes([b[26 + 2 * i], b[27 + 2 * i]])
                    }),
                },
            })
            .collect();
        // It can come from a server, and must not send a search in circles or out of bounds.
        let valid = |(i, n): (usize, &Node)| {
            n.children as usize + n.num_children as usize <= nodes.len()
                && (n.num_children == 0 || n.children as usize > i)
                && u32::from(n.cube.level) <= AXIS_BITS
                && n.cube.first & ((1 << (3 * n.cube.level)) - 1) == 0
                && is_valid_cell(n.cube.first)
        };
        let all_valid = nodes.iter().enumerate().all(valid);
        ensure!(roots as usize <= nodes.len() && all_valid, "the DR4 index is damaged");
        let num_bright = u64_at(take(8)?, 0) as usize;
        let size = num_bright.checked_mul(16).context("the DR4 index is damaged")?;
        let bright = take(size)?
            .chunks_exact(16)
            .map(|b| {
                let f = |i: usize| f32::from_bits(u32_at(b, 4 * i));
                BrightStar { x: f(0), y: f(1), z: f(2), g: f(3) }
            })
            .collect();
        Ok(Self { version, nodes, roots, bright })
    }
}

const MAGIC_SQLITE: &[u8] = b"DR4INDEX2";
const MAGIC_PACKED: &[u8] = b"DR4PACKED1";
const NODE_BYTES: usize = 32;

/// Least and greatest distance from a place to a box.
pub fn distance_range(((x0, x1), (y0, y1), (z0, z1)): Aabb, p: Vec3) -> (f64, f64) {
    let near = |v: f64, lo: f64, hi: f64| (lo - v).max(v - hi).max(0.0);
    let far = |v: f64, lo: f64, hi: f64| (v - lo).abs().max((hi - v).abs());
    let length = |x: f64, y: f64, z: f64| Vec3::new(x, y, z).norm();
    (
        length(near(p.x, x0, x1), near(p.y, y0, y1), near(p.z, z0, z1)),
        length(far(p.x, x0, x1), far(p.y, y0, y1), far(p.z, z0, z1)),
    )
}

/// Fill in a node from its cells, which are sorted, and add nodes below it where it has too many stars.
fn grow(nodes: &mut Vec<Node>, at: usize, cells: &[(u64, Content)]) {
    let mut content = Content::EMPTY;
    cells.iter().for_each(|(_, c)| content.add(c));
    nodes[at].content = content;
    let cube = nodes[at].cube;
    if content.total() <= MAX_STARS_PER_LEAF || cube.level == 0 {
        return;
    }
    let first = nodes.len();
    let mut parts = Vec::with_capacity(8);
    let mut rest = cells;
    for child in cube.children() {
        let (inside, after) = rest.split_at(rest.partition_point(|(c, _)| *c <= child.last()));
        rest = after;
        if !inside.is_empty() {
            parts.push(inside);
            nodes.push(Node { cube: child, content: Content::EMPTY, children: 0, num_children: 0 });
        }
    }
    nodes[at].children = first as u32;
    nodes[at].num_children = parts.len() as u8;
    for (i, part) in parts.into_iter().enumerate() {
        grow(nodes, first + i, part);
    }
}

/// Threads to look at every star with. They are not those shared by the whole program, because drawing uses
/// them and would have to wait. Half of the processor is left for that.
#[cfg(not(target_arch = "wasm32"))]
pub fn scan_threads() -> Result<rayon::ThreadPool> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().div_ceil(2));
    Ok(rayon::ThreadPoolBuilder::new().num_threads(threads).build()?)
}

/// Adds up the stars of one cell for the index.
pub struct CellSummary {
    key: u64,
    content: Content,
    origin: Vec3,
    size: f64,
    /// Fainter stars than this cannot reach `BRIGHT_G`, even at the near side of the cell.
    bright_limit: f64,
}

impl CellSummary {
    pub fn new(key: u64) -> Self {
        let cell = Dr4Cube { first: key, level: 0 };
        let (origin, size) = cell.origin_and_size();
        let nearest = distance_range(cell.aabb(), Vec3::new(0.0, 0.0, 0.0)).0.max(0.01);
        let bright_limit = BRIGHT_G + 5.0 - 5.0 * nearest.log10();
        Self { key, content: Content::EMPTY, origin, size, bright_limit }
    }

    /// Count a star, and add it to `bright` if it is bright as seen from Earth. `record` is its render
    /// record, of which only the position is used.
    #[inline]
    pub fn add<R: AsRef<[u8]>>(
        &mut self,
        mag: u16,
        quality: u8,
        record: impl FnOnce() -> R,
        bright: &mut Vec<BrightStar>,
    ) {
        for i in kind_of(quality)..NUM_DISTANCE_KINDS {
            self.content.stars[i] += 1;
            self.content.brightest[i] = self.content.brightest[i].min(mag);
        }
        if abs_mag(mag) < self.bright_limit {
            let p = position(record().as_ref(), self.origin, self.size);
            let g = abs_mag(mag) + 5.0 * p.norm().max(0.01).log10() - 5.0;
            if g < BRIGHT_G {
                bright.push(BrightStar { x: p.x as f32, y: p.y as f32, z: p.z as f32, g: g as f32 });
            }
        }
    }

    /// Add this cell to a sorted list, which may already have a part of it.
    pub fn finish(self, cells: &mut Cells) {
        push_cell(cells, (self.key, self.content));
    }
}

pub fn push_cell(cells: &mut Cells, (key, content): (u64, Content)) {
    match cells.last_mut() {
        Some((last, sum)) if *last == key => sum.add(&content),
        _ => cells.push((key, content)),
    }
}

pub type Cells = Vec<(u64, Content)>;

desktop! {
/// Reads all render records of a SQLite store once, on all threads.
struct Scan<'a> {
    store: &'a Path,
    last_batch: i64,
    record: usize,
    progress: &'a AtomicU64,
}

impl Scan<'_> {
    /// All cells of a cube in order, and the stars in them that are bright as seen from Earth.
    fn cells(&self, cube: Dr4Cube) -> Result<(Cells, Vec<BrightStar>)> {
        /// Cubes with fewer fragments than this are read in one go, and those of 8 x 8 x 8 cells.
        const MANY: i64 = 500;
        const LEVEL: u8 = 3;
        let is_large = cube.level > LEVEL
            && with_db(self.store, |db| {
                let sql = "SELECT 1 FROM render WHERE cell BETWEEN ?1 AND ?2 LIMIT 1 OFFSET ?3";
                let range = [cube.first as i64, cube.last() as i64, MANY];
                Ok(db.prepare_cached(sql)?.exists(range)?)
            })?;
        if !is_large {
            return self.read(cube);
        }
        let children: Vec<Dr4Cube> = cube.children().collect();
        let parts: Vec<(Cells, Vec<BrightStar>)> =
            children.par_iter().map(|&c| self.cells(c)).collect::<Result<_>>()?;
        let (cells, bright): (Vec<_>, Vec<_>) = parts.into_iter().unzip();
        Ok((cells.concat(), bright.concat()))
    }

    fn read(&self, cube: Dr4Cube) -> Result<(Cells, Vec<BrightStar>)> {
        with_db(self.store, |db| {
            let mut select = db.prepare_cached(
                "SELECT cell, data FROM render WHERE cell BETWEEN ?1 AND ?2 AND batch <= ?3",
            )?;
            let mut rows =
                select.query([cube.first as i64, cube.last() as i64, self.last_batch])?;
            let (mut cells, mut bright): (Cells, Vec<BrightStar>) = Default::default();
            let mut stars = 0;
            while let Some(row) = rows.next()? {
                let key = row.get::<_, i64>(0)? as u64;
                let data = row.get_ref(1)?.as_blob()?;
                ensure!(data.len() % self.record == 0, "cell {key} is damaged");
                let mut cell = CellSummary::new(key);
                for r in data.chunks_exact(self.record) {
                    cell.add(stored_mag(r), r[11], || r, &mut bright);
                }
                stars += cell.content.total();
                cell.finish(&mut cells);
            }
            self.progress.fetch_add(stars, Ordering::Relaxed);
            Ok((cells, bright))
        })
    }
}
} // desktop!

/// Render and detail records by cell and imported file.
#[cfg(test)]
pub type TestFragments = std::collections::BTreeMap<(u64, i64), (Vec<u8>, Vec<u8>)>;

/// Made-up stars, also as records like those of `prototypes/dr4-store`, with this many bytes in the table
/// `render`. The kind of a star's distance is its ID modulo 3. The first star is a bright one.
#[cfg(test)]
pub fn test_stars(record: usize) -> (TestFragments, Vec<Star3D>) {
    let mut fragments = TestFragments::new();
    let mut stars = Vec::new();
    let mut random = 1u64;
    let mut next = || {
        random = random.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (random >> 33) as f64 / (1u64 << 31) as f64
    };
    for i in 0..60_000u64 {
        // Many are close to the Sun or to another place, so that cells are full there.
        let spread = [40.0, 300.0, 60.0, 3_000.0][(i % 4) as usize];
        let center = if i % 4 == 2 { Vec3::new(1300.0, -400.0, 50.0) } else { Vec3::new(1.0, 2.0, 3.0) };
        let mut p = [0; 3].map(|_| (next() - 0.5) * 2.0 * spread);
        let mut mag = -3.0 + 18.0 * next();
        if i == 0 {
            (p, mag) = ([30.0, 25.0, 20.0], 1.0);
        }
        let p = Vec3::new(p[0] + center.x, p[1] + center.y, p[2] + center.z);
        let tier = (((mag + 0.5) / 1.5).floor() + 1.0).clamp(0.0, 10.0) as u8;
        let size = cell_size(tier);
        let cell = [p.x, p.y, p.z].map(|v| (v / size).floor());
        let mut key = (tier as u64) << (3 * AXIS_BITS);
        for (axis, v) in cell.into_iter().enumerate() {
            let v = (v as i64 + (1 << (AXIS_BITS - 1))) as u64;
            key |= (0..AXIS_BITS).fold(0, |k, b| k | (v >> b & 1) << (3 * b + axis as u32));
        }
        let steps = |v: f64, c: f64| ((v / size - c) * (1u64 << POS_BITS) as f64) as u64;
        let bits = steps(p.x, cell[0])
            | steps(p.y, cell[1]) << POS_BITS
            | steps(p.z, cell[2]) << (2 * POS_BITS);
        let mut render = bits.to_le_bytes().to_vec();
        render.extend((((mag + 20.0) * 1000.0).round() as u16).to_le_bytes());
        render.extend([60, ((i % 3 + 1) as u8) << 6 | 20]);
        let g = mag + 5.0 * p.norm().log10() - 5.0;
        let mut detail = i.to_le_bytes().to_vec();
        detail.extend(200u16.to_le_bytes());
        detail.extend(((g.max(0.0) * 1000.0).round() as u16).to_le_bytes());
        let origin = Dr4Cube { first: key, level: 0 }.origin_and_size().0;
        stars.push(star(&render, &detail, origin, size));
        let fragment = fragments.entry((key, (i % 5) as i64 + 1)).or_default();
        render.resize(record, 200);
        fragment.0.extend(render);
        fragment.1.extend(detail);
    }
    (fragments, stars)
}

/// A small SQLite store with [`test_stars`].
#[cfg(test)]
pub fn write_test_store(path: &Path) -> Vec<Star3D> {
    write_test_store_as(path, LAYOUTS[0])
}

#[cfg(test)]
pub fn write_test_store_as(path: &Path, (layout, record): (&str, usize)) -> Vec<Star3D> {
    let (fragments, stars) = test_stars(record);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut db = Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TABLE meta (name TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE batch (
             id INTEGER PRIMARY KEY, unit TEXT NOT NULL UNIQUE, id_lo INTEGER, id_hi INTEGER,
             rows INTEGER, unplaced INTEGER, requests INTEGER, bytes INTEGER, seconds REAL);
         CREATE TABLE render (
             cell INTEGER, batch INTEGER, data BLOB, PRIMARY KEY (cell, batch)) WITHOUT ROWID;
         CREATE TABLE detail (
             cell INTEGER, batch INTEGER, data BLOB, PRIMARY KEY (cell, batch)) WITHOUT ROWID;",
    )
    .unwrap();
    db.execute("INSERT INTO meta VALUES ('layout', ?1)", [layout]).unwrap();
    let tx = db.transaction().unwrap();
    for batch in 1..=5 {
        let sql = "INSERT INTO batch (id, unit, rows) VALUES (?1, ?2, 12000)";
        tx.execute(sql, rusqlite::params![batch, format!("file {batch}")]).unwrap();
    }
    for ((key, batch), (render, detail)) in fragments {
        for (table, data) in [("render", render), ("detail", detail)] {
            let sql = format!("INSERT INTO {table} VALUES (?1, ?2, ?3)");
            tx.prepare_cached(&sql).unwrap().execute((key as i64, batch, data)).unwrap();
        }
    }
    tx.commit().unwrap();
    stars
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dr4_{}_{}", name, std::process::id()));
        // An earlier run may have left files, and process IDs are used again.
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn test_index_covers_every_star_once() {
        let dir = folder("index");
        let (store, file) = (dir.join("stars.db"), dir.join("index.bin"));
        let stars = write_test_store(&store);
        let progress = AtomicU64::new(0);
        let index = Dr4Index::open_sqlite(&store, &file, &progress).unwrap();
        assert_eq!(progress.load(Ordering::Relaxed), stars.len() as u64);
        assert_eq!(index.version.numbers(), [5, 5, 60_000, 12]);
        for d in Dr4Distances::CHOICES {
            assert_eq!(index.num_stars(d), 20_000 * (d as u64 + 1));
        }
        let mut ids = Vec::new();
        let leaves: Vec<&Node> = index.nodes.iter().filter(|n| n.num_children == 0).collect();
        for leaf in &leaves {
            assert!(leaf.content.total() <= MAX_STARS_PER_LEAF || leaf.cube.level == 0);
            let inside = load_cube(&store, leaf.cube, 5, Dr4Distances::All).unwrap();
            let ((x0, x1), (y0, y1), (z0, z1)) = leaf.cube.aabb();
            for s in &inside {
                assert!((x0..=x1).contains(&(s.x as f64)));
                assert!((y0..=y1).contains(&(s.y as f64)) && (z0..=z1).contains(&(s.z as f64)));
            }
            let brightest = inside.iter().map(|s| s.abs_mag).fold(f32::MAX, f32::min);
            assert!((brightest - abs_mag(leaf.content.brightest[2]) as f32).abs() < 1e-4);
            ids.extend(inside.iter().map(|s| s.catalog_id));
        }
        ids.sort_unstable();
        assert!(ids.iter().copied().eq(0..60_000));
        assert!(leaves.len() > index.roots as usize, "some cubes are divided");
        let bright = stars.iter().filter(|s| s.dist_pc > 0.1);
        let bright = bright.filter(|s| s.abs_mag + 5.0 * s.dist_pc.log10() - 5.0 < BRIGHT_G as f32);
        assert!(index.bright.len().abs_diff(bright.count()) <= 2);
        // Fails where threads still have the store open.
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_store_with_dust_shows_the_same_stars() {
        let dir = folder("dust");
        let load = |name: &str, layout| {
            let store = dir.join(name);
            write_test_store_as(&store, layout);
            // Both use the same index file, which must not be mistaken for that of the other store.
            let index = Dr4Index::open_sqlite(&store, &dir.join("index.bin"), &AtomicU64::new(0)).unwrap();
            let leaves = index.nodes.iter().filter(|n| n.num_children == 0);
            let stars: Vec<Vec<Star3D>> = leaves
                .map(|n| load_cube(&store, n.cube, 5, Dr4Distances::All).unwrap())
                .collect();
            (index, stars)
        };
        let (plain, dust) = (load("plain.db", LAYOUTS[0]), load("dust.db", LAYOUTS[1]));
        assert_ne!(plain.0.version, dust.0.version);
        assert!(plain.0.has_same_cubes(&dust.0));
        assert!(plain.1 == dust.1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_index_is_made_again_only_after_the_store_grew() {
        let dir = folder("again");
        let (store, file) = (dir.join("stars.db"), dir.join("index.bin"));
        write_test_store(&store);
        let open = || {
            let looked_at = AtomicU64::new(0);
            let index = Dr4Index::open_sqlite(&store, &file, &looked_at).unwrap();
            (index, looked_at.into_inner())
        };
        let (first, _) = open();
        assert_eq!(open(), (first.clone(), 0));
        Connection::open(&store)
            .unwrap()
            .execute("INSERT INTO batch (unit, rows) VALUES ('new', 7)", [])
            .unwrap();
        let (grown, looked_at) = open();
        assert_eq!((grown.version.numbers(), looked_at), ([6, 6, 60_007, 12], 60_000));
        // A cut off index is made again too.
        let bytes = std::fs::read(&file).unwrap();
        for len in [0, 5, 30, bytes.len() / 2, bytes.len() - 1] {
            assert!(Dr4Index::from_bytes(&bytes[..len]).is_err());
        }
        Connection::open(&store)
            .unwrap()
            .execute("UPDATE meta SET value = '640 20 file'", [])
            .unwrap();
        let error = Dr4Index::open_sqlite(&store, &file, &AtomicU64::new(0)).unwrap_err();
        assert!(error.to_string().contains("unknown layout"));
        // Fails where threads still have the store open.
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_damaged_index_is_refused() {
        let cube = |first| Dr4Cube { first, level: 0 };
        let version = Dr4Version::Packed { checksum: 1, stars: 1_500, blocks: 2 };
        let content = Content { stars: [500; 3], brightest: [9; 3] };
        let index = Dr4Index::from_cells(version, &vec![(8, content), (9, content), (70, content)], Vec::new());
        assert_eq!(Dr4Index::from_bytes(&index.to_bytes()).unwrap(), index);
        assert!(index.nodes.len() > 3 && index.brightest(cube(9), Dr4Distances::All).is_none());
        for (what, damage) in [
            ("a circle", (|n| n.children = 0) as fn(&mut Node)),
            ("children that are not there", |n| n.children = 1_000),
            ("a tier that is not there", |n| n.cube.first |= 1 << 63),
            ("a cube that is too large", |n| n.cube.level = 60),
            ("a cube at a wrong place", |n| n.cube.first += 1),
        ] {
            let mut damaged = index.clone();
            damage(&mut damaged.nodes[0]);
            assert!(Dr4Index::from_bytes(&damaged.to_bytes()).is_err(), "{what}");
        }
    }

    #[test]
    fn test_cells_have_the_keys_of_the_store() {
        // From the store's own test, `Cell::new(3, [1, -2, 3])`.
        let half = 1u64 << (AXIS_BITS - 1);
        let bit = |v: u64, axis: u32| {
            (0..AXIS_BITS).fold(0, |k, b| k | (v >> b & 1) << (3 * b + axis))
        };
        let first = 3u64 << 57 | bit(half + 1, 0) | bit(half - 2, 1) | bit(half + 3, 2);
        let (origin, size) = Dr4Cube { first, level: 0 }.origin_and_size();
        assert_eq!((origin.x, origin.y, origin.z, size), (320.0, -640.0, 960.0, 320.0));
        assert_eq!(Dr4Cube { first, level: 0 }.tier(), 3);
    }
}
