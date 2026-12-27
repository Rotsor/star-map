//! Reads the Gaia DR4 star store `data/dr4/stars.db` that `prototypes/dr4-store` fills. Never writes to it.
//!
//! The store is a SQLite database. Each star is in one *cell*: a tier of absolute magnitude, and a cube of
//! that tier's size. A cell's key is `tier | Morton(ix, iy, iz)`, so every cube of an octree above the
//! cells is one range of keys. Each imported file adds at most one fragment per cell to the tables `render`
//! and `detail`, with 12 bytes per star in each.
//!
//! Most of the millions of cells hold a handful of stars. So [`Dr4Index`] is made once from the whole store:
//! an octree for each tier, whose leaves are the largest cubes with at most [`MAX_STARS_PER_LEAF`] stars.
//! Leaves are what the 3D map loads and draws.

use crate::gaia3d::{
    bp_rp_to_rgb, Star3D, ViewFrustum, DISTANCE_FROM_SPECTRUM, DISTANCE_GUESSED, LAYER_DR4,
    LAYER_DR4_NEARBY,
};
use crate::star_bricks::Aabb;
use crate::wcs::Vec3;
use anyhow::{anyhow, ensure, Context, Result};
use rayon::prelude::*;
use rusqlite::{Connection, OpenFlags};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub const NUM_DR4_TIERS: u8 = 11;
/// Rows in ESA's table `gaiadr4.gaia_source`.
pub const DR4_SOURCES: u64 = 2_000_033_276;
const AXIS_BITS: u32 = 19;
const POS_BITS: u32 = 21;
/// Bytes per star in the table `detail`.
const DETAIL: usize = 12;
/// Layouts that this code knows, with the bytes per star in the table `render`. Both have cubes of 2,560 pc
/// for tier 0, half of that for each further tier, but at least 80 pc. The second one adds two bytes about
/// dust to the end of each record, which are not used here.
const LAYOUTS: [(&str, usize); 2] = [("2560 80 file", 12), ("2560 80 file r14-dust d12", 14)];
const MAX_STARS_PER_LEAF: u64 = if cfg!(test) { 1_000 } else { 16_000 };
const MAX_STARS_TO_READ: u64 = 8 * MAX_STARS_PER_LEAF;
/// Stars at least this bright are compared with the Hipparcos catalog, which fills in what Gaia lacks.
const BRIGHT_G: f64 = 6.8;
/// Like in the DR3 boxes, stars this close to the Sun fade out later in Data Viz mode.
const NEARBY_PC: f64 = 1000.0 / 15.0;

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
        match self {
            Self::Parallax => "Parallax",
            Self::Spectrum => "+ Spectrum",
            Self::All => "+ Guesses",
        }
    }

    pub const CHOICES: [Self; NUM_DISTANCE_KINDS] = [Self::Parallax, Self::Spectrum, Self::All];

    /// Whether a star is shown, by the last byte of its render record.
    #[inline]
    fn include(self, quality: u8) -> bool {
        kind_of(quality) <= self as usize
    }
}

/// 0 for a good parallax, 1 for `distance_gspphot`, 2 for a guess.
#[inline]
fn kind_of(quality: u8) -> usize {
    ((quality >> 6) as usize).clamp(1, NUM_DISTANCE_KINDS) - 1
}

fn cell_size(tier: u8) -> f64 {
    (2560.0 / (1u32 << tier) as f64).max(80.0)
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

impl Dr4Cube {
    fn whole_tier(tier: u8) -> Self {
        Self { first: (tier as u64) << (3 * AXIS_BITS), level: AXIS_BITS as u8 }
    }

    pub fn tier(self) -> u8 {
        (self.first >> (3 * AXIS_BITS)) as u8
    }

    fn last(self) -> u64 {
        self.first + ((1u64 << (3 * self.level)) - 1)
    }

    fn children(self) -> impl Iterator<Item = Self> {
        let level = self.level - 1;
        (0..8u64).map(move |i| Self { first: self.first + (i << (3 * level)), level })
    }

    /// Corner with the lowest coordinates, and length of an edge, in parsecs.
    fn origin_and_size(self) -> (Vec3, f64) {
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
struct Content {
    stars: [u32; NUM_DISTANCE_KINDS],
    /// As stored: thousandths of a magnitude above -20.
    brightest: [u16; NUM_DISTANCE_KINDS],
}

impl Content {
    const EMPTY: Self =
        Self { stars: [0; NUM_DISTANCE_KINDS], brightest: [u16::MAX; NUM_DISTANCE_KINDS] };

    fn add(&mut self, other: &Self) {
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
struct Node {
    cube: Dr4Cube,
    content: Content,
    /// Where the children start in the list of nodes. There are none for a leaf.
    children: u32,
    num_children: u8,
}

/// A star as bright as those in the Hipparcos catalog.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BrightStar {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub g: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Dr4Index {
    /// Imported files, and the last one of them. Later ones are ignored until the index is made again.
    pub files: u64,
    last_batch: i64,
    /// Gaia sources in these files, including those without a distance.
    pub sources: u64,
    /// Bytes per star in the table `render`.
    record: usize,
    /// The first ones are the roots of the tiers that have stars.
    nodes: Vec<Node>,
    roots: u32,
    pub bright: Vec<BrightStar>,
}

fn open(path: &Path) -> Result<Connection> {
    ensure!(path.exists(), "{} does not exist", path.display());
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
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

/// Imported files, the last one's number, their sources, and the bytes per star in the table `render`.
fn contents(db: &Connection) -> Result<(u64, i64, u64, usize)> {
    let layout: String =
        db.query_row("SELECT value FROM meta WHERE name = 'layout'", [], |r| r.get(0))?;
    let known = LAYOUTS.iter().find(|(name, _)| *name == layout);
    let record = known.with_context(|| format!("the DR4 store has the unknown layout \"{layout}\""))?.1;
    let sql = "SELECT COUNT(*), COALESCE(MAX(id), 0), COALESCE(SUM(rows), 0) FROM batch";
    Ok(db.query_row(sql, [], |r| {
        Ok((r.get::<_, i64>(0)? as u64, r.get(1)?, r.get::<_, i64>(2)? as u64, record))
    })?)
}

/// Position within a cell from a render record.
#[inline]
fn position(record: &[u8], origin: Vec3, size: f64) -> Vec3 {
    let bits = u64::from_le_bytes(record[..8].try_into().unwrap());
    let along = |axis: u32| {
        let step = bits >> (POS_BITS * axis) & ((1 << POS_BITS) - 1);
        (step as f64 + 0.5) / (1u64 << POS_BITS) as f64 * size
    };
    origin.add(Vec3::new(along(0), along(1), along(2)))
}

#[inline]
fn abs_mag(stored: u16) -> f64 {
    stored as f64 / 1000.0 - 20.0
}

#[inline]
fn stored_mag(record: &[u8]) -> u16 {
    u16::from_le_bytes([record[8], record[9]])
}

/// Stars of a cube with the chosen kinds of distances, up to file `last_batch`.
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

fn star(render: &[u8], detail: &[u8], origin: Vec3, size: f64) -> Star3D {
    let p = position(render, origin, size);
    let distance = p.norm();
    let number = |i: usize| u16::from_le_bytes([detail[i], detail[i + 1]]);
    // 0 means that the color is unknown. The average star is shown like in the DR3 map.
    let bp_rp = if render[10] == 0 { 0.82 } else { (render[10] as f32 + 0.5) / 36.0 - 1.0 };
    Star3D {
        catalog_id: u64::from_le_bytes(detail[..8].try_into().unwrap()),
        x: p.x as f32,
        y: p.y as f32,
        z: p.z as f32,
        dist_pc: distance as f32,
        plx_err_mas: match kind_of(render[11]) {
            0 => number(8) as f32 / 10_000.0,
            1 => DISTANCE_FROM_SPECTRUM,
            _ => DISTANCE_GUESSED,
        },
        abs_mag: abs_mag(stored_mag(render)) as f32,
        g_mag: number(10) as f32 / 1000.0,
        bp_rp,
        color_rgb: bp_rp_to_rgb(bp_rp),
        layer: if distance <= NEARBY_PC { LAYER_DR4_NEARBY } else { LAYER_DR4 },
    }
}

impl Dr4Index {
    /// Read the index of a store from `file`, or make it if there is none or files were added since.
    /// `progress` counts the stars looked at.
    pub fn open(store: &Path, file: &Path, progress: &AtomicU64) -> Result<Self> {
        let now = contents(&open(store)?)?;
        if let Ok(index) = std::fs::read(file).map_err(Into::into).and_then(|b| Self::from_bytes(&b)) {
            if (index.files, index.last_batch, index.sources, index.record) == now {
                return Ok(index);
            }
        }
        let index = Self::build(store, now, progress)?;
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let part = file.with_extension("part");
        std::fs::write(&part, index.to_bytes())?;
        std::fs::rename(&part, file)?;
        Ok(index)
    }

    fn build(
        store: &Path,
        (files, last_batch, sources, record): (u64, i64, u64, usize),
        progress: &AtomicU64,
    ) -> Result<Self> {
        let scan = Scan { store, last_batch, record, progress };
        // On threads of its own, because drawing uses those shared by the whole program and would have to
        // wait. Half of the processor is left for that.
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get().div_ceil(2));
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build()?;
        let mut nodes = Vec::new();
        let mut bright = Vec::new();
        let mut trees = Vec::new();
        for tier in 0..NUM_DR4_TIERS {
            let root = Dr4Cube::whole_tier(tier);
            let (cells, found) = pool.install(|| scan.cells(root))?;
            bright.extend(found);
            if !cells.is_empty() {
                trees.push((root, cells));
            }
        }
        let roots = trees.len() as u32;
        nodes.extend(trees.iter().map(|(cube, _)| Node {
            cube: *cube,
            content: Content::EMPTY,
            children: 0,
            num_children: 0,
        }));
        for (i, (_, cells)) in trees.iter().enumerate() {
            grow(&mut nodes, i, cells);
        }
        Ok(Self { files, last_batch, sources, record, nodes, roots, bright })
    }

    pub fn num_leaves(&self) -> usize {
        self.nodes.iter().filter(|n| n.num_children == 0).count()
    }

    pub fn num_stars(&self, distances: Dr4Distances) -> u64 {
        let roots = &self.nodes[..self.roots as usize];
        roots.iter().map(|n| n.content.stars[distances as usize] as u64).sum()
    }

    pub fn last_batch(&self) -> i64 {
        self.last_batch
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

    fn to_bytes(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        let record = self.record as u64;
        for n in [self.files, self.last_batch as u64, self.sources, record, self.roots as u64] {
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

    fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut rest = bytes.strip_prefix(MAGIC).context("not an index of the DR4 store")?;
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
        let (files, last_batch, sources) =
            (u64_at(head, 0), u64_at(head, 8) as i64, u64_at(head, 16));
        let record = u64_at(head, 24) as usize;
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
        let valid = |n: &Node| n.children as usize + n.num_children as usize <= nodes.len();
        ensure!(roots as usize <= nodes.len() && nodes.iter().all(valid), "the DR4 index is damaged");
        let num_bright = u64_at(take(8)?, 0) as usize;
        let size = num_bright.checked_mul(16).context("the DR4 index is damaged")?;
        let bright = take(size)?
            .chunks_exact(16)
            .map(|b| {
                let f = |i: usize| f32::from_bits(u32_at(b, 4 * i));
                BrightStar { x: f(0), y: f(1), z: f(2), g: f(3) }
            })
            .collect();
        Ok(Self { files, last_batch, sources, record, nodes, roots, bright })
    }
}

const MAGIC: &[u8] = b"DR4INDEX2";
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

/// Reads all render records once, on all threads.
struct Scan<'a> {
    store: &'a Path,
    last_batch: i64,
    record: usize,
    progress: &'a AtomicU64,
}

type Cells = Vec<(u64, Content)>;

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
                let mut content = Content::EMPTY;
                // Fainter stars than this cannot reach `BRIGHT_G`, even at the near side of the cell.
                let cell = Dr4Cube { first: key, level: 0 };
                let (origin, size) = cell.origin_and_size();
                let nearest = distance_range(cell.aabb(), Vec3::new(0.0, 0.0, 0.0)).0.max(0.01);
                let bright_limit = BRIGHT_G + 5.0 - 5.0 * nearest.log10();
                for r in data.chunks_exact(self.record) {
                    let (mag, kind) = (stored_mag(r), kind_of(r[11]));
                    for i in kind..NUM_DISTANCE_KINDS {
                        content.stars[i] += 1;
                        content.brightest[i] = content.brightest[i].min(mag);
                    }
                    if abs_mag(mag) < bright_limit {
                        let p = position(r, origin, size);
                        let g = abs_mag(mag) + 5.0 * p.norm().max(0.01).log10() - 5.0;
                        if g < BRIGHT_G {
                            let (x, y, z) = (p.x as f32, p.y as f32, p.z as f32);
                            bright.push(BrightStar { x, y, z, g: g as f32 });
                        }
                    }
                }
                stars += content.total();
                match cells.last_mut() {
                    Some((last, sum)) if *last == key => sum.add(&content),
                    _ => cells.push((key, content)),
                }
            }
            self.progress.fetch_add(stars, Ordering::Relaxed);
            Ok((cells, bright))
        })
    }
}

/// `--check-dr4`: make or read the index, then compare random cubes with the store, star by star.
pub fn run_check(store: &Path, index_file: &Path) -> Result<()> {
    let start = std::time::Instant::now();
    let index = Dr4Index::open(store, index_file, &AtomicU64::new(0))?;
    println!(
        "Index ready after {:.1} s: {} files, {} sources, {} leaves, {} nodes, {} bright stars",
        start.elapsed().as_secs_f64(),
        index.files,
        index.sources,
        index.num_leaves(),
        index.nodes.len(),
        index.bright.len()
    );
    for d in Dr4Distances::CHOICES {
        println!("  {:?}: {} stars", d, index.num_stars(d));
    }
    let leaves: Vec<&Node> = index.nodes.iter().filter(|n| n.num_children == 0).collect();
    let start = std::time::Instant::now();
    let picked: Vec<&Node> = (0..2_000).map(|i| leaves[i * 7_919_333 % leaves.len()]).collect();
    let stars: Vec<u64> = picked
        .par_iter()
        .map(|leaf| {
            let mut total = 0;
            for d in Dr4Distances::CHOICES {
                let stars = load_cube(store, leaf.cube, index.last_batch, d)?;
                let (content, i) = (&leaf.content, d as usize);
                ensure!(stars.len() == content.stars[i] as usize, "{:?}: wrong count", leaf.cube);
                let ((x0, x1), (y0, y1), (z0, z1)) = leaf.cube.aabb();
                for s in &stars {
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
                total += stars.len() as u64;
            }
            Ok(total)
        })
        .collect::<Result<_>>()?;
    println!(
        "{} random leaves with {} stars match the index, {:.1} s",
        picked.len(),
        stars.iter().sum::<u64>(),
        start.elapsed().as_secs_f64()
    );
    let sum: u64 = leaves.iter().map(|n| n.content.total()).sum();
    if sum != index.num_stars(Dr4Distances::All) {
        return Err(anyhow!("the leaves have {} stars", sum));
    }
    Ok(())
}

/// A small store with made-up stars, written like `prototypes/dr4-store` does. The kind of a star's
/// distance is its ID modulo 3. The first star is a bright one.
#[cfg(test)]
pub fn write_test_store(path: &Path) -> Vec<Star3D> {
    write_test_store_as(path, LAYOUTS[0])
}

#[cfg(test)]
fn write_test_store_as(path: &Path, (layout, record): (&str, usize)) -> Vec<Star3D> {
    use std::collections::BTreeMap;
    let mut fragments: BTreeMap<(u64, i64), (Vec<u8>, Vec<u8>)> = BTreeMap::new();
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
        std::env::temp_dir().join(format!("dr4_{}_{}", name, std::process::id()))
    }

    #[test]
    fn test_index_covers_every_star_once() {
        let dir = folder("index");
        let (store, file) = (dir.join("stars.db"), dir.join("index.bin"));
        let stars = write_test_store(&store);
        let progress = AtomicU64::new(0);
        let index = Dr4Index::open(&store, &file, &progress).unwrap();
        assert_eq!(progress.load(Ordering::Relaxed), stars.len() as u64);
        assert_eq!((index.files, index.sources), (5, 60_000));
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
            let index = Dr4Index::open(&store, &dir.join("index.bin"), &AtomicU64::new(0)).unwrap();
            let leaves = index.nodes.iter().filter(|n| n.num_children == 0);
            let stars: Vec<Vec<Star3D>> = leaves
                .map(|n| load_cube(&store, n.cube, 5, Dr4Distances::All).unwrap())
                .collect();
            (index, format!("{stars:?}"))
        };
        let (plain, dust) = (load("plain.db", LAYOUTS[0]), load("dust.db", LAYOUTS[1]));
        assert_eq!((plain.0.record, dust.0.record), (12, 14));
        assert_eq!(plain.0.nodes, dust.0.nodes);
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
            let index = Dr4Index::open(&store, &file, &looked_at).unwrap();
            (index, looked_at.into_inner())
        };
        let (first, _) = open();
        assert_eq!(open(), (first.clone(), 0));
        Connection::open(&store)
            .unwrap()
            .execute("INSERT INTO batch (unit, rows) VALUES ('new', 7)", [])
            .unwrap();
        let (grown, looked_at) = open();
        assert_eq!((grown.files, grown.sources, looked_at), (6, 60_007, 60_000));
        // A cut off index is made again too.
        let bytes = std::fs::read(&file).unwrap();
        for len in [0, 5, 30, bytes.len() / 2, bytes.len() - 1] {
            assert!(Dr4Index::from_bytes(&bytes[..len]).is_err());
        }
        Connection::open(&store)
            .unwrap()
            .execute("UPDATE meta SET value = '640 20 file'", [])
            .unwrap();
        let error = Dr4Index::open(&store, &file, &AtomicU64::new(0)).unwrap_err();
        assert!(error.to_string().contains("unknown layout"));
        // Fails where threads still have the store open.
        let _ = std::fs::remove_dir_all(&dir);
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
