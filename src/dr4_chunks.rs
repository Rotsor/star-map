//! Reads Gaia DR4 from chunk files, which `dr4-store chunks` makes. `docs/dr4/chunks.md` describes them.
//!
//! A chunk is up to 2,048 stars that are close together, have the same kind of distance, and are similarly
//! bright. It is stored, downloaded, kept and drawn as a whole. So whether it is needed depends on two things
//! only: its box, and its brightest star.
//!
//! The brightest star can be another one once the dimming by dust is taken away. So the index has two of these
//! magnitudes, and `without_dust` says which one counts.
//!
//! The stars are in two lists of bytes, `render` with what is needed to draw them, and `detail` with the rest.
//! [`crate::star_files`] knows how these are cut into files.
//!
//! The index has two levels. `root.bin` lists the pages, each with a few hundred neighbouring chunks, and
//! `index.bin` has the pages. The desktop app reads all of them, the web version only those that a view needs.

use crate::dr4_packed::Manifest;
use crate::dr4_store::{
    abs_mag, distance_range, Aabb, BrightStar, Dr4Cube, Dr4Distances, Dr4Version, NEARBY_PC, NUM_DISTANCE_KINDS, NUM_DR4_TIERS,
};
use crate::gaia3d::ViewFrustum;
use crate::star_files::StarFiles;
use crate::wcs::Vec3;
use anyhow::{ensure, Context, Result};
use std::ops::Range;

#[cfg(target_arch = "wasm32")]
pub use crate::web::decompress;

pub const FORMAT: &str = "dr4-chunks-3";
/// The same with one large file for each list, next to `manifest.json`.
pub const UNCUT_FORMAT: &str = "dr4-chunks-2";
#[cfg(not(target_arch = "wasm32"))]
pub const ROOT_FILE: &str = "root.bin";
const ROOT_MAGIC: &[u8] = b"DR4ROOT2";
const PAGE_ENTRY: usize = 47;
pub const CHUNK_ENTRY: usize = 22;
/// Bytes per star in a chunk of the render files, and before the first one.
pub const RENDER: usize = 15;
const HEAD: usize = 25;
/// Bytes per star in a chunk of the detail files.
pub const DETAIL: usize = 12;
/// Most stars in a chunk, and chunks in a page. Only to notice damaged files.
const MAX_STARS: usize = 1 << 14;
const MAX_CHUNKS: usize = 1 << 13;

#[cfg(not(target_arch = "wasm32"))]
pub fn decompress(data: &[u8], bytes: usize) -> Result<Vec<u8>> {
    Ok(zstd::bulk::decompress(data, bytes)?)
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}

/// Entries whose bytes are stored by their place in the entry: first the first byte of all, and so on.
fn entries<const N: usize>(data: &[u8]) -> impl Iterator<Item = [u8; N]> + '_ {
    let n = data.len() / N;
    (0..n).map(move |i| std::array::from_fn(|b| data[b * n + i]))
}

/// What the index says about a chunk.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chunk {
    /// Its box, as 65,535ths of the box of the page.
    sides: [[u16; 3]; 2],
    /// Absolute magnitude of its brightest star, as stored: as it looks, and without dust.
    brightest: [u16; 2],
    pub stars: u16,
    /// Compressed bytes in the render and the detail files, and where they start in those of the page.
    pub bytes: [u16; 2],
    at: [u32; 2],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    /// 0 for good parallaxes, 1 for `distance_gspphot`, 2 for guesses.
    pub kind: u8,
    band: u8,
    corners: [Vec3; 2],
    brightest: [u16; 2],
    stars: u32,
    /// Number of its first chunk, and how many it has.
    first: u32,
    num_chunks: u16,
    /// Bytes in the index, the render and the detail files, and where they start.
    bytes: [u32; 3],
    at: [u64; 3],
    /// Empty until the page is loaded.
    chunks: Vec<Chunk>,
}

fn with_slack(lo: Vec3, hi: Vec3) -> Aabb {
    // Positions are used in single precision.
    let side = |a: f64, b: f64| (a - a.abs() * 1e-6 - 1e-9, b + b.abs() * 1e-6 + 1e-9);
    (side(lo.x, hi.x), side(lo.y, hi.y), side(lo.z, hi.z))
}

impl Page {
    fn aabb(&self) -> Aabb {
        with_slack(self.corners[0], self.corners[1])
    }

    fn aabb_of(&self, chunk: &Chunk) -> Aabb {
        let [lo, hi] = self.corners;
        let at = |part: [u16; 3]| {
            let along = |a: f64, b: f64, part: u16| a + (b - a) * part as f64 / 65535.0;
            Vec3::new(along(lo.x, hi.x, part[0]), along(lo.y, hi.y, part[1]), along(lo.z, hi.z, part[2]))
        };
        with_slack(at(chunk.sides[0]), at(chunk.sides[1]))
    }

    /// The key of one of its chunks. It sorts like the files.
    fn key(&self, chunk: usize, dust_free: bool) -> Dr4Cube {
        Dr4Cube::chunk(self.band.min(NUM_DR4_TIERS - 1), self.first + chunk as u32, dust_free)
    }

    /// Where the page is in `index.bin`.
    pub fn range(&self) -> Range<u64> {
        self.at[0]..self.at[0] + self.bytes[0] as u64
    }

    pub fn num_chunks(&self) -> usize {
        self.num_chunks as usize
    }
}

/// The two sets of files, each in a folder of its own. The second one has the same stars in an order that suits
/// views without dust. Those need about half as much of these files, and other views about twice as much.
pub const SETS: [&str; 2] = ["dust", "nodust"];
/// Where servers and folders with older files have them.
#[cfg(not(target_arch = "wasm32"))]
pub const OLD_SETS: [&str; 2] = ["", "without-dust"];

/// Which chunks there are.
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkIndex {
    pub version: Dr4Version,
    pub pages: Vec<Page>,
    /// Stars as bright as those in the Hipparcos catalog.
    pub bright: Vec<BrightStar>,
    /// How many of these, from the start, are shown with each choice of distances.
    bright_shown: [usize; NUM_DISTANCE_KINDS],
    /// Whether these are the files for views without dust. All others leave this `false`.
    pub dust_free: bool,
    /// The index, the render and the detail files.
    pub files: [StarFiles; 3],
}

impl ChunkIndex {
    pub fn read(manifest: &Manifest, root: &[u8]) -> Result<Self> {
        let (bytes, data) = root.split_first_chunk().context("root.bin is empty")?;
        let bytes = u32::from_le_bytes(*bytes) as usize;
        ensure!(bytes <= 1 << 26, "root.bin is damaged");
        let data = decompress(data, bytes)?;
        let data = data.strip_prefix(ROOT_MAGIC).context("root.bin has an unknown format")?;
        ensure!(data.len() >= 8, "root.bin is damaged");
        let (num_pages, num_bright) = (u32_at(data, 0) as usize, u32_at(data, 4) as usize);
        let size = num_pages.checked_mul(PAGE_ENTRY).zip(num_bright.checked_mul(16));
        let (pages, bright) = size
            .filter(|(a, b)| a.checked_add(*b) == Some(data.len() - 8))
            .map(|(pages, _)| data[8..].split_at(pages))
            .context("root.bin is damaged")?;
        let (mut first, mut at) = (0u64, [0u64; 3]);
        let mut last = 0;
        let pages: Vec<Page> = entries::<PAGE_ENTRY>(pages)
            .map(|e| {
                let f = |i: usize| f32::from_bits(u32_at(&e, 1 + 4 * i)) as f64;
                let page = Page {
                    kind: e[0] >> 4,
                    band: e[0] & 15,
                    corners: [Vec3::new(f(0), f(1), f(2)), Vec3::new(f(3), f(4), f(5))],
                    num_chunks: u16_at(&e, 25),
                    brightest: [u16_at(&e, 27), u16_at(&e, 29)],
                    stars: u32_at(&e, 31),
                    bytes: [u32_at(&e, 35), u32_at(&e, 39), u32_at(&e, 43)],
                    first: first as u32,
                    at,
                    chunks: Vec::new(),
                };
                first += page.num_chunks as u64;
                (0..3).for_each(|i| at[i] += page.bytes[i] as u64);
                let [lo, hi] = page.corners;
                let is_box = lo.x <= hi.x && lo.y <= hi.y && lo.z <= hi.z && (hi.sub(lo)).norm().is_finite();
                let in_order = e[0] >= std::mem::replace(&mut last, e[0]);
                let sane = (1..=MAX_CHUNKS).contains(&page.num_chunks()) && page.bytes[0] <= 1 << 20;
                ensure!(is_box && in_order && sane && page.kind < 3, "root.bin is damaged");
                Ok(page)
            })
            .collect::<Result<_>>()?;
        let stars = pages.iter().map(|p| p.stars as u64).sum::<u64>();
        ensure!(manifest.is_about(stars, first, at), "root.bin does not belong to manifest.json");
        // They are in the order of the pages, which are sorted by kind.
        let mut bright_shown = [num_bright; NUM_DISTANCE_KINDS];
        if let Some(of_kind) = manifest.bright {
            let mut sum = 0u64;
            for (shown, n) in bright_shown.iter_mut().zip(of_kind) {
                sum = sum.saturating_add(n);
                *shown = sum as usize;
            }
            ensure!(sum == num_bright as u64, "root.bin does not belong to manifest.json");
        }
        let bright = entries::<16>(bright)
            .map(|e| {
                let f = |i: usize| f32::from_bits(u32_at(&e, 4 * i));
                BrightStar { x: f(0), y: f(1), z: f(2), g: f(3) }
            })
            .collect();
        let files = manifest.star_files(pages.iter().map(|p| p.bytes))?;
        Ok(Self { version: manifest.version(), pages, bright, bright_shown, dust_free: false, files })
    }

    /// Stars as bright as those in the Hipparcos catalog that are shown.
    pub fn bright(&self, distances: Dr4Distances) -> &[BrightStar] {
        &self.bright[..self.bright_shown[distances as usize]]
    }

    /// And those that are not.
    pub fn hidden_bright(&self, distances: Dr4Distances) -> &[BrightStar] {
        &self.bright[self.bright_shown[distances as usize]..]
    }

    /// Unpack a page of `index.bin`.
    pub fn unpack_page(&self, page: usize, data: &[u8]) -> Result<Vec<u8>> {
        unpack_page(data, self.pages[page].num_chunks())
    }

    /// Take in what [`Self::unpack_page`] returned.
    pub fn set_page(&mut self, page: usize, data: &[u8]) -> Result<()> {
        let page = &mut self.pages[page];
        ensure!(data.len() == page.num_chunks() * CHUNK_ENTRY, "a page of index.bin has the wrong size");
        let mut at = [0u32; 2];
        let chunks: Vec<Chunk> = entries::<CHUNK_ENTRY>(data)
            .map(|e| {
                let three = |i: usize| [u16_at(&e, i), u16_at(&e, i + 2), u16_at(&e, i + 4)];
                let chunk = Chunk {
                    sides: [three(0), three(6)],
                    brightest: [u16_at(&e, 12), u16_at(&e, 14)],
                    stars: u16_at(&e, 16),
                    bytes: [u16_at(&e, 18), u16_at(&e, 20)],
                    at,
                };
                (0..2).for_each(|i| at[i] += chunk.bytes[i] as u32);
                chunk
            })
            .collect();
        let sane = |c: &Chunk| {
            (1..=MAX_STARS).contains(&(c.stars as usize))
                && (0..2).all(|i| c.brightest[i] >= page.brightest[i])
                && (0..3).all(|i| c.sides[0][i] <= c.sides[1][i])
        };
        ensure!(
            chunks.iter().all(sane)
                && at == page.bytes[1..]
                && chunks.iter().map(|c| c.stars as u32).sum::<u32>() == page.stars,
            "a page of index.bin is damaged"
        );
        page.chunks = chunks;
        Ok(())
    }

    /// The chunks of a page: their numbers, counted through all pages, their boxes, and the stored absolute
    /// magnitudes of their brightest stars, as they look and without dust.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn chunks_of(&self, page: usize) -> impl Iterator<Item = (usize, Aabb, [u16; 2])> + '_ {
        let page = &self.pages[page];
        let chunks = page.chunks.iter().enumerate();
        chunks.map(|(i, chunk)| (page.first as usize + i, page.aabb_of(chunk), chunk.brightest))
    }

    #[cfg(target_arch = "wasm32")]
    pub fn is_loaded(&self, page: usize) -> bool {
        !self.pages[page].chunks.is_empty()
    }

    /// The page of a chunk, and its number there.
    fn find(&self, cube: Dr4Cube) -> Option<(&Page, usize)> {
        let number = cube.chunk_number().filter(|_| cube.is_dust_free() == self.dust_free)?;
        let page = &self.pages[self.pages.partition_point(|p| p.first <= number).checked_sub(1)?];
        let chunk = (number - page.first) as usize;
        (chunk < page.chunks.len()).then_some((page, chunk))
    }

    pub fn chunk(&self, cube: Dr4Cube) -> Option<&Chunk> {
        self.find(cube).map(|(page, i)| &page.chunks[i])
    }

    /// Where a chunk is in the render (0) or the detail files (1), counted through all of them.
    #[cfg(any(test, target_arch = "wasm32"))]
    pub fn range(&self, cube: Dr4Cube, file: usize) -> Option<Range<u64>> {
        let (page, i) = self.find(cube)?;
        let start = page.at[1 + file] + page.chunks[i].at[file] as u64;
        Some(start..start + page.chunks[i].bytes[file] as u64)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn aabb(&self, cube: Dr4Cube) -> Option<Aabb> {
        self.find(cube).map(|(page, i)| page.aabb_of(&page.chunks[i]))
    }

    /// Box of a chunk, and about which absolute magnitudes its stars have, if it has any with these distances.
    /// Only the brighter end is exact.
    pub fn extent(
        &self,
        cube: Dr4Cube,
        distances: Dr4Distances,
        without_dust: bool,
    ) -> Option<(Aabb, (f64, f64))> {
        let (page, i) = self.find(cube).filter(|(page, _)| page.kind <= distances as u8)?;
        let chunk = &page.chunks[i];
        let brightest = abs_mag(chunk.brightest[without_dust as usize]);
        Some((page.aabb_of(chunk), (brightest, (page.band as f64 - 0.5).max(brightest))))
    }

    pub fn kind(&self, cube: Dr4Cube) -> Option<u8> {
        self.find(cube).map(|(page, _)| page.kind)
    }

    pub fn stars_in(&self, cube: Dr4Cube, distances: Dr4Distances) -> u64 {
        self.find(cube).map_or(0, |(page, i)| {
            if page.kind <= distances as u8 { page.chunks[i].stars as u64 } else { 0 }
        })
    }

    pub fn num_chunks(&self) -> usize {
        self.pages.iter().map(Page::num_chunks).sum()
    }

    pub fn num_stars(&self, distances: Dr4Distances) -> u64 {
        self.pages.iter().filter(|p| p.kind <= distances as u8).map(|p| p.stars as u64).sum()
    }

    /// All chunks of the pages that are loaded, in the order of the files.
    pub fn chunks(&self) -> impl Iterator<Item = (Dr4Cube, &Chunk)> {
        let key = |page: &Page, i| page.key(i, self.dust_free);
        self.pages.iter().flat_map(move |p| p.chunks.iter().enumerate().map(move |(i, c)| (key(p, i), c)))
    }

    #[allow(clippy::too_many_arguments)]
    /// Calls `found` with all chunks in view that may have a star brighter than `limit` as seen from the
    /// camera, or than `nearby_limit` close to the Sun, and with the apparent magnitude it may have. Chunks
    /// for which `keep` is false are left out. Returns the pages that may have more, but are not loaded, most
    /// important first.
    pub fn visible(
        &self,
        eye: Vec3,
        shown: &ViewFrustum,
        distances: Dr4Distances,
        without_dust: bool,
        (limit, nearby_limit): (f64, f64),
        keep: impl Fn(Aabb) -> bool,
        mut found: impl FnMut(f64, Dr4Cube, Aabb),
    ) -> Vec<usize> {
        let sun = Vec3::new(0.0, 0.0, 0.0);
        let visible = |brightest: [u16; 2], aabb: Aabb| {
            let app_mag = abs_mag(brightest[without_dust as usize]) + 5.0 * distance_range(aabb, eye).0.max(0.05).log10() - 5.0;
            let bright = app_mag < limit
                || (app_mag < nearby_limit && distance_range(aabb, sun).0 <= NEARBY_PC);
            (bright && shown.touches(aabb) && keep(aabb)).then_some(app_mag)
        };
        let mut missing = Vec::new();
        for (n, page) in self.pages.iter().enumerate().filter(|(_, p)| p.kind <= distances as u8) {
            let Some(app_mag) = visible(page.brightest, page.aabb()) else { continue };
            if page.chunks.is_empty() {
                missing.push((app_mag, n));
            }
            for (i, chunk) in page.chunks.iter().enumerate() {
                let aabb = page.aabb_of(chunk);
                if let Some(app_mag) = visible(chunk.brightest, aabb) {
                    found(app_mag, page.key(i, self.dust_free), aabb);
                }
            }
        }
        missing.sort_by(|a, b| a.0.total_cmp(&b.0));
        missing.into_iter().map(|(_, n)| n).collect()
    }
}

/// Unpack a page of `index.bin` with this many chunks.
pub fn unpack_page(data: &[u8], chunks: usize) -> Result<Vec<u8>> {
    ensure!(chunks <= MAX_CHUNKS, "a page of index.bin is damaged");
    let out = decompress(data, chunks * CHUNK_ENTRY)?;
    ensure!(out.len() == chunks * CHUNK_ENTRY, "a page of index.bin has the wrong size");
    Ok(out)
}

/// An unpacked chunk of the render files. The brightest star comes first.
pub struct ChunkStars {
    /// Positions count from here, in galactic coordinates and parsecs.
    pub corner: Vec3,
    pub step: f64,
    pub stars: usize,
    data: Vec<u8>,
}

/// A star of a chunk.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChunkStar {
    /// Less than 2^24 each.
    pub steps: [u32; 3],
    /// Absolute, as stored.
    pub mag: u16,
    pub color: u8,
    pub quality: u8,
    /// How much dust reddens and dims it, as stored.
    pub dust: [u8; 2],
}

/// Gaia has no estimate of the dust in front of this star.
const NO_DUST: u8 = 255;

/// A stored absolute magnitude without the dimming by dust. `dr4-store` calculates the same for the index.
fn mag_without_dust(mag: u16, dimming: u8) -> u16 {
    if dimming == NO_DUST {
        return mag;
    }
    // Steps of 0.06 mag, and 8 stands for none.
    (mag as i32 - (dimming as i32 - 8) * 60).clamp(0, u16::MAX as i32) as u16
}

/// A stored color without the reddening by dust.
fn color_without_dust(color: u8, reddening: u8) -> u8 {
    // The color can be unknown too.
    if color == 0 || reddening == NO_DUST {
        return color;
    }
    // Steps of 0.018 mag, and 15 stands for none. Those of the color are 1/36 mag.
    let steps = (reddening as f32 - 15.0) * 0.018 * 36.0;
    (color as f32 - steps).round().clamp(1.0, 255.0) as u8
}

impl ChunkStar {
    /// The star as it would look without the dust in front of it.
    pub fn without_dust(self) -> Self {
        let [reddening, dimming] = self.dust;
        Self {
            mag: mag_without_dust(self.mag, dimming),
            color: color_without_dust(self.color, reddening),
            ..self
        }
    }
}

impl ChunkStars {
    pub fn new(compressed: &[u8], stars: usize) -> Result<Self> {
        ensure!((1..=MAX_STARS).contains(&stars), "a chunk is damaged");
        let data = decompress(compressed, HEAD + stars * RENDER)?;
        ensure!(data.len() == HEAD + stars * RENDER, "a chunk has the wrong size");
        let f = |i: usize| f64::from_le_bytes(data[8 * i..8 * i + 8].try_into().unwrap());
        let (corner, power) = (Vec3::new(f(0), f(1), f(2)), data[24] as i8);
        ensure!(corner.norm().is_finite() && (-60..=20).contains(&power), "a chunk is damaged");
        Ok(Self { corner, step: 2f64.powi(power as i32), stars, data })
    }

    /// One of the bytes of all stars.
    #[inline]
    fn column(&self, byte: usize) -> &[u8] {
        &self.data[HEAD + byte * self.stars..][..self.stars]
    }

    pub fn each(&self, mut found: impl FnMut(usize, ChunkStar)) {
        let c: [&[u8]; RENDER] = std::array::from_fn(|b| self.column(b));
        let mut mag = 0u16;
        for i in 0..self.stars {
            mag = mag.wrapping_add(u16::from_le_bytes([c[9][i], c[10][i]]));
            let steps = std::array::from_fn(|k| {
                u32::from_le_bytes([c[3 * k][i], c[3 * k + 1][i], c[3 * k + 2][i], 0])
            });
            found(i, ChunkStar { steps, mag, color: c[11][i], quality: c[12][i], dust: [c[13][i], c[14][i]] });
        }
    }

    #[inline]
    pub fn position(&self, star: &ChunkStar) -> Vec3 {
        let [x, y, z] = star.steps.map(|v| v as f64 * self.step);
        self.corner.add(Vec3::new(x, y, z))
    }
}

/// An unpacked chunk of the detail files.
pub fn unpack_details(compressed: &[u8], stars: usize) -> Result<Vec<u8>> {
    ensure!((1..=MAX_STARS).contains(&stars), "a chunk is damaged");
    let data = decompress(compressed, stars * DETAIL)?;
    ensure!(data.len() == stars * DETAIL, "a chunk has the wrong size");
    Ok(data)
}

/// The details of one star: ID, parallax error and `G`.
#[inline]
pub fn detail_of(details: &[u8], stars: usize, i: usize) -> [u8; DETAIL] {
    std::array::from_fn(|b| details[b * stars + i])
}

desktop! {
use crate::dr4_store::star_at;
use crate::gaia3d::Star3D;

/// All stars of a chunk. `G` always stays as Gaia measured it.
pub fn load(render: &[u8], detail: &[u8], stars: usize, without_dust: bool) -> Result<Vec<Star3D>> {
    let (chunk, details) = (ChunkStars::new(render, stars)?, unpack_details(detail, stars)?);
    let mut out = Vec::with_capacity(stars);
    chunk.each(|i, s| {
        let s = if without_dust { s.without_dust() } else { s };
        out.push(star_at(chunk.position(&s), s.mag, s.color, s.quality, &detail_of(&details, stars, i)));
    });
    Ok(out)
}

/// Fails if these cannot be the stars of a chunk.
pub fn check(index: &ChunkIndex, cube: Dr4Cube, stars: &[Star3D]) -> Result<()> {
    let (chunk, aabb) = (index.chunk(cube).context("no such chunk")?, index.aabb(cube).unwrap());
    ensure!(stars.len() == chunk.stars as usize, "wrong number of stars: {}", stars.len());
    let kind = index.kind(cube).unwrap();
    for s in stars {
        ensure!(distance_range(aabb, s.pos()).0 == 0.0, "star {} is outside of its chunk", s.catalog_id);
        let least = abs_mag(chunk.brightest[0]) as f32;
        ensure!(s.abs_mag >= least - 1e-4, "star {} is too bright", s.catalog_id);
        let is_kind = match kind {
            0 => s.plx_err_mas >= 0.0,
            1 => s.plx_err_mas == crate::gaia3d::DISTANCE_FROM_SPECTRUM,
            _ => s.plx_err_mas == crate::gaia3d::DISTANCE_GUESSED,
        };
        ensure!(is_kind, "star {} has another kind of distance", s.catalog_id);
        // The position, absolute and apparent magnitude were stored separately.
        let g = s.abs_mag + 5.0 * s.dist_pc.log10() - 5.0;
        ensure!((g - s.g_mag).abs() < 0.05, "star {}: {} {}", s.catalog_id, g, s.g_mag);
    }
    Ok(())
}

/// Fails if the stars of a chunk, now without dust, are not as bright as the index says.
pub fn check_without_dust(index: &ChunkIndex, cube: Dr4Cube, stars: &[Star3D]) -> Result<()> {
    let wanted = abs_mag(index.chunk(cube).context("no such chunk")?.brightest[1]) as f32;
    let brightest = stars.iter().map(|s| s.abs_mag).fold(f32::MAX, f32::min);
    ensure!((brightest - wanted).abs() < 1e-4, "the brightest star without dust has {brightest}, not {wanted}");
    Ok(())
}
}

/// Write stars like `dr4-store chunks` does, but with small chunks and pages. Their records are those of the
/// packed files, and so are the files if they are cut. Returns the paths of the files with their contents.
#[cfg(test)]
pub fn test_files(stars: &[(Vec3, [u8; 14], [u8; DETAIL])], dust_free: bool, is_cut: bool) -> Vec<(String, Vec<u8>)> {
    const STARS: usize = 100;
    const CHUNKS: usize = 7;
    const FILE: usize = 80_000;
    type Record = (Vec3, [u8; 14], [u8; DETAIL]);
    fn shuffle<const N: usize>(list: &[[u8; N]], out: &mut Vec<u8>) {
        (0..N).for_each(|b| out.extend(list.iter().map(|e| e[b])));
    }
    fn axes(p: Vec3) -> [f64; 3] {
        [p.x, p.y, p.z]
    }
    fn halve(stars: &mut [Record], most: usize, found: &mut impl FnMut(&mut [Record])) {
        let chunks = stars.len().div_ceil(STARS);
        if chunks <= most {
            return found(stars);
        }
        let side = |i: usize| {
            let all = stars.iter().map(|s| axes(s.0)[i]);
            all.clone().fold(f64::MIN, f64::max) - all.fold(f64::MAX, f64::min)
        };
        let axis = (0..3).max_by(|&a, &b| side(a).total_cmp(&side(b))).unwrap();
        stars.sort_by(|a, b| axes(a.0)[axis].total_cmp(&axes(b.0)[axis]));
        let (low, high) = stars.split_at_mut(chunks / 2 * STARS);
        halve(low, most, found);
        halve(high, most, found);
    }
    let mag = |s: &Record| u16::from_le_bytes([s.1[8], s.1[9]]);
    let free = |s: &Record| mag_without_dust(mag(s), s.1[13]);
    let group = |s: &Record| {
        let middle = if dust_free { free(s) as u32 } else { mag(s) as u32 };
        ((s.1[11] >> 6) - 1) << 4 | (middle.saturating_sub(18_500) / 1000).min(13) as u8
    };
    let mut stars = stars.to_vec();
    stars.sort_by_key(group);
    let zip = |data: &[u8]| zstd::bulk::compress(data, 3).unwrap();
    let (mut render, mut detail, mut index, mut pages) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut num_chunks = 0;
    for group_stars in stars.chunk_by_mut(|a, b| group(a) == group(b)) {
        halve(group_stars, CHUNKS, &mut |page| {
            let before = [index.len(), render.len(), detail.len()];
            let mut found = Vec::new();
            let count = page.len();
            let group = group(&page[0]);
            halve(page, 1, &mut |chunk| {
                chunk.sort_by_key(mag);
                let lo: [f64; 3] = std::array::from_fn(|i| {
                    chunk.iter().map(|s| axes(s.0)[i]).fold(f64::MAX, f64::min).floor()
                });
                // Coarse enough for the farthest stars, fine enough for the tests.
                let power = -10i8;
                let step = 2f64.powi(power as i32);
                let mut r: Vec<u8> = lo.iter().flat_map(|v| v.to_le_bytes()).collect();
                r.push(power as u8);
                let (mut last, mut low, mut high) = (0, [f64::MAX; 3], [f64::MIN; 3]);
                let records: Vec<[u8; RENDER]> = chunk
                    .iter()
                    .map(|s| {
                        let mut b = [0; RENDER];
                        for i in 0..3 {
                            let steps = ((axes(s.0)[i] - lo[i]) / step).round();
                            assert!(steps < (1 << 24) as f64);
                            let at = lo[i] + steps * step;
                            (low[i], high[i]) = (low[i].min(at), high[i].max(at));
                            b[3 * i..3 * i + 3].copy_from_slice(&(steps as u32).to_le_bytes()[..3]);
                        }
                        b[9..11].copy_from_slice(&(mag(s) - last).to_le_bytes());
                        last = mag(s);
                        b[11..].copy_from_slice(&s.1[10..]);
                        b
                    })
                    .collect();
                shuffle(&records, &mut r);
                let mut d = Vec::new();
                shuffle(&chunk.iter().map(|s| s.2).collect::<Vec<_>>(), &mut d);
                let (r, d) = (zip(&r), zip(&d));
                let brightest = [mag(&chunk[0]), chunk.iter().map(free).min().unwrap()];
                found.push((low, high, brightest, chunk.len(), r.len(), d.len()));
                render.extend(r);
                detail.extend(d);
            });
            let lo: [f32; 3] =
                std::array::from_fn(|i| (found.iter().map(|c| c.0[i]).fold(f64::MAX, f64::min) as f32).next_down());
            let hi: [f32; 3] =
                std::array::from_fn(|i| (found.iter().map(|c| c.1[i]).fold(f64::MIN, f64::max) as f32).next_up());
            let list: Vec<[u8; CHUNK_ENTRY]> = found
                .iter()
                .map(|c| {
                    let part = |v: f64, i: usize| (v - lo[i] as f64) / (hi[i] as f64 - lo[i] as f64) * 65535.0;
                    let low = (0..3).map(|i| part(c.0[i], i).floor() as u16);
                    let high = (0..3).map(|i| part(c.1[i], i).ceil() as u16);
                    let rest = [c.2[0], c.2[1], c.3 as u16, c.4 as u16, c.5 as u16];
                    let e: Vec<u8> = low.chain(high).chain(rest).flat_map(|v| v.to_le_bytes()).collect();
                    e.try_into().unwrap()
                })
                .collect();
            let mut page = Vec::new();
            shuffle(&list, &mut page);
            index.extend(zip(&page));
            num_chunks += found.len();
            let mut e = vec![group];
            lo.iter().chain(&hi).for_each(|v| e.extend(v.to_le_bytes()));
            e.extend((found.len() as u16).to_le_bytes());
            (0..2).for_each(|i| e.extend(found.iter().map(|c| c.2[i]).min().unwrap().to_le_bytes()));
            e.extend((count as u32).to_le_bytes());
            let now = [index.len(), render.len(), detail.len()];
            (0..3).for_each(|i| e.extend(((now[i] - before[i]) as u32).to_le_bytes()));
            pages.push(<[u8; PAGE_ENTRY]>::try_from(e).unwrap());
        });
    }
    let bright: Vec<[u8; 16]> = stars
        .iter()
        .filter_map(|s| {
            let g = abs_mag(mag(s)) + 5.0 * s.0.norm().max(0.01).log10() - 5.0;
            let all = [s.0.x as f32, s.0.y as f32, s.0.z as f32, g as f32];
            let bytes: Vec<u8> = all.iter().flat_map(|v| v.to_le_bytes()).collect();
            (g < science::hipparcos::BRIGHT_G).then(|| bytes.try_into().unwrap())
        })
        .collect();
    let mut root = ROOT_MAGIC.to_vec();
    root.extend((pages.len() as u32).to_le_bytes());
    root.extend((bright.len() as u32).to_le_bytes());
    shuffle(&pages, &mut root);
    shuffle(&bright, &mut root);
    let mut sealed = (root.len() as u32).to_le_bytes().to_vec();
    sealed.extend(zip(&root));
    let checksum = if dust_free { 0xce } else { 0xcd };
    let mut manifest = serde_json::json!({
        "format": UNCUT_FORMAT, "stars": stars.len(), "chunks": num_chunks, "checksum": format!("{checksum:016x}"),
        "index_bytes": index.len(), "render_bytes": render.len(), "detail_bytes": detail.len(),
    });
    let mut files = vec![("index.bin".to_string(), index), (ROOT_FILE.to_string(), sealed)];
    if is_cut {
        manifest["format"] = FORMAT.into();
        // Older files lack this.
        let is_bright = |s: &&Record| abs_mag(mag(s)) + 5.0 * s.0.norm().max(0.01).log10() - 5.0 < science::hipparcos::BRIGHT_G;
        manifest["bright"] = [0, 1, 2].map(|kind| stars.iter().filter(is_bright).filter(|s| group(s) >> 4 == kind).count()).into();
        for (list, data, i) in [("render", render, 39), ("detail", detail, 43)] {
            let (mut firsts, mut this) = (Vec::new(), Vec::new());
            let mut at = 0;
            for (n, page) in pages.iter().enumerate() {
                let bytes = u32_at(page, i) as usize;
                if firsts.is_empty() || this.len() + bytes > FILE {
                    if !firsts.is_empty() {
                        files.push((crate::star_files::file_name(list, firsts.len() - 1), std::mem::take(&mut this)));
                    }
                    firsts.push(n);
                }
                this.extend(&data[at..at + bytes]);
                at += bytes;
            }
            files.push((crate::star_files::file_name(list, firsts.len() - 1), this));
            manifest["files"][list] = firsts.into();
        }
        let folder = crate::star_files::folder(checksum);
        files.iter_mut().for_each(|f| f.0 = format!("{folder}{}", f.0));
    } else {
        files.extend([("render.bin".to_string(), render), ("detail.bin".to_string(), detail)]);
    }
    files.push(("manifest.json".to_string(), manifest.to_string().into()));
    files
}
