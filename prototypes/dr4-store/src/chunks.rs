//! Makes the chunk files straight from ESA's cached columns. See `docs/dr4/chunks.md`.
//!
//! A *chunk* is up to 2,048 stars with the same kind of distance and similar absolute magnitudes that
//! are close together in space. It is the only unit there is: it is stored, downloaded, kept and drawn as a
//! whole. A *page* is up to 512 chunks that are next to each other, and the part of the index about them.
//!
//! 1. Read a sample of every file. For each kind and each band of brightness, halve space until a part has
//!    about as many stars as a page.
//! 2. Read all files in parallel. Append each file's stars to one temporary file per part.
//! 3. Halve the parts further, down to chunks, and write them in order.

use crate::build::parallel;
use crate::members::Members;
use crate::model::{place_with, DistVelMode, Grid, Row, AG, DETAIL_BYTES, EBPMINRP, NO_DUST};
use crate::pack::{in_order, shuffle, unshuffle};
use crate::source_cdn::{self, SkyFile};
use crate::source_distvel;
use crate::star_files::{self, StarFiles, MAX_FILE};
use anyhow::{ensure, Context, Result};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::Instant;

pub const FORMAT: &str = "dr4-chunks-3";
pub const CHUNK_STARS: usize = 2048;
const PAGE_CHUNKS: usize = 512;
/// Fewer than [`PAGE_CHUNKS`], because parts are cut by a sample and have a few more or fewer stars.
const PART_STARS: usize = 400 * CHUNK_STARS;
/// Bytes per star in a chunk of the render files.
const RENDER: usize = 15;
/// What comes before them: the corner that positions count from, and the power of two of their step.
const HEAD: usize = 25;
const LEVEL: i32 = 9;
const ROOT_MAGIC: &[u8] = b"DR4ROOT2";
/// Stars this bright from Earth are listed in `root.bin`, to compare them with the Hipparcos catalog.
const BRIGHT_G: f64 = 6.8;
const TEMP: usize = 30;
/// Bytes per page in `root.bin`, and per chunk in `index.bin`.
const PAGE_ENTRY: usize = 47;
pub const CHUNK_ENTRY: usize = 22;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Star {
    /// Galactic position in pc. Single precision is 20 times finer than what is stored in the end.
    p: [f32; 3],
    /// Absolute, in thousandths of a magnitude above -20.
    mag: u16,
    /// Colour, quality and the two dust values, as in `model.rs`.
    look: [u8; 4],
    detail: [u8; DETAIL_BYTES],
}

impl Star {
    fn new(r: &Row, grid: &Grid, mode: DistVelMode) -> Option<Self> {
        let p = place_with(r, grid, mode)?;
        Some(Self {
            p: p.position.map(|v| v as f32),
            mag: p.star.mag,
            look: p.star.render[10..14].try_into().unwrap(),
            detail: p.star.detail,
        })
    }

    fn id(&self) -> u64 {
        u64::from_le_bytes(self.detail[..8].try_into().unwrap())
    }

    /// Its absolute magnitude without the dimming by dust, if Gaia has an estimate of that.
    fn free(&self) -> u16 {
        free(self.mag, self.look[3])
    }

    /// Stars with different numbers are never in the same chunk.
    fn group(&self, bands: Bands) -> u8 {
        (kind(self.look) - 1) << 4 | bands.of(self.mag, self.free())
    }

    fn write(&self, out: &mut Vec<u8>) {
        self.p.iter().for_each(|v| out.extend(v.to_le_bytes()));
        out.extend(self.mag.to_le_bytes());
        out.extend(self.look);
        out.extend(self.detail);
    }

    fn read(b: &[u8]) -> Self {
        let f = |i: usize| f32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        Self {
            p: [f(0), f(4), f(8)],
            mag: u16::from_le_bytes([b[12], b[13]]),
            look: b[14..18].try_into().unwrap(),
            detail: b[18..TEMP].try_into().unwrap(),
        }
    }

    /// Everything but the position, which every format rounds in its own way.
    pub fn identity(mag: u16, look: [u8; 4], detail: &[u8; DETAIL_BYTES]) -> u64 {
        let word = |b: &[u8]| u64::from_le_bytes(b.try_into().unwrap());
        let mut last = [0; 8];
        last[..4].copy_from_slice(&detail[8..]);
        last[4..].copy_from_slice(&look);
        mix(mix(mix(mag as u64, word(&detail[..8])), word(&last)), 1)
    }
}

fn kind(look: [u8; 4]) -> u8 {
    look[1] >> 6
}

/// A stored absolute magnitude without the dimming by dust. The app has to calculate the same.
pub fn free(mag: u16, ag: u8) -> u16 {
    if ag == NO_DUST {
        return mag;
    }
    let step = (AG.step * 1000.0).round() as i32;
    (mag as i32 - (ag as i32 - AG.zero as i32) * step).clamp(0, u16::MAX as i32) as u16
}

/// A stored color without the reddening by dust. The app has to calculate the same.
pub fn free_color(color: u8, ebpminrp: u8) -> u8 {
    // The color can be unknown too.
    if color == 0 || ebpminrp == NO_DUST {
        return color;
    }
    // Colors are stored in steps of 1/36 mag.
    let steps = (ebpminrp as f32 - EBPMINRP.zero as f32) * EBPMINRP.step * 36.0;
    (color as f32 - steps).round().clamp(1.0, 255.0) as u8
}

/// The folders with the files for views with and without dust.
pub const SETS: [(Bands, &str); 2] = [(Bands::Seen, "dust"), (Bands::Free, "nodust")];

/// Which absolute magnitude the bands go by. All of these files can be read in both ways, but not equally well.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bands {
    /// As the stars look, dimmed by dust.
    Seen,
    /// The middle of both. So both ways to look at the stars find those that are bright enough without
    /// reading much else.
    Middle,
    /// Without dust.
    Free,
}

impl Bands {
    pub const ALL: [(&'static str, Self); 3] =
        [("seen", Self::Seen), ("middle", Self::Middle), ("free", Self::Free)];

    pub fn parse(name: &str) -> Result<Self> {
        let found = Self::ALL.iter().find(|(n, _)| *n == name);
        found.map(|(_, b)| *b).with_context(|| format!("--bands is seen, middle or free, not {name}"))
    }

    fn name(self) -> &'static str {
        Self::ALL.iter().find(|(_, b)| *b == self).unwrap().0
    }

    /// One up to -0.5, one per magnitude up to 12.5, and one for all fainter stars.
    fn of(self, mag: u16, free: u16) -> u8 {
        let by = match self {
            Self::Seen => mag,
            Self::Middle => ((mag as u32 + free as u32) / 2) as u16,
            Self::Free => free,
        };
        (by.saturating_sub(18_500) / 1000).min(13) as u8
    }
}

fn mix(h: u64, w: u64) -> u64 {
    let h = (h ^ w).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h ^ h >> 29
}

fn mix_bytes(h: u64, data: &[u8]) -> u64 {
    data.chunks(8).fold(mix(h, data.len() as u64), |h, w| {
        let mut b = [0; 8];
        b[..w.len()].copy_from_slice(w);
        mix(h, u64::from_le_bytes(b))
    })
}

fn longest_side(stars: &[Star]) -> usize {
    let side = |i: usize| {
        let range = stars.iter().fold((f32::MAX, f32::MIN), |r, s| (r.0.min(s.p[i]), r.1.max(s.p[i])));
        range.1 - range.0
    };
    (0..3).max_by(|&a, &b| side(a).total_cmp(&side(b))).unwrap()
}

/// Which part a star is in. Made from a sample.
enum Tree {
    Part(usize),
    Cut { axis: usize, at: f32, halves: Box<[Tree; 2]> },
}

impl Tree {
    fn grow(sample: &mut [Star], most: usize, parts: &mut usize) -> Self {
        if sample.len() <= most.max(1) {
            *parts += 1;
            return Self::Part(*parts - 1);
        }
        let (axis, mid) = (longest_side(sample), sample.len() / 2);
        let at = sample.select_nth_unstable_by(mid, |a, b| a.p[axis].total_cmp(&b.p[axis])).1.p[axis];
        let (low, high) = sample.split_at_mut(mid);
        let low = Self::grow(low, most, parts);
        Self::Cut { axis, at, halves: Box::new([low, Self::grow(high, most, parts)]) }
    }

    fn part_of(&self, p: &[f32; 3]) -> usize {
        match self {
            Self::Part(i) => *i,
            Self::Cut { axis, at, halves } => halves[(p[*axis] >= *at) as usize].part_of(p),
        }
    }
}

type Bounds = [[f64; 3]; 2];

fn around(points: impl Iterator<Item = [f64; 3]>) -> Bounds {
    points.fold([[f64::MAX; 3], [f64::MIN; 3]], |[lo, hi], p| {
        [std::array::from_fn(|i| lo[i].min(p[i])), std::array::from_fn(|i| hi[i].max(p[i]))]
    })
}

/// Rounded positions: `corner + 2^power * steps`.
struct Places {
    corner: [f64; 3],
    power: i8,
    steps: Vec<[u32; 3]>,
}

impl Places {
    /// The step is at most 0.05 arcseconds as seen from the Sun, a tenth of what Gaia can tell apart. Close
    /// to the Sun it is a millionth of a parsec. Positions always fit into the 24 bits of the graphics card.
    fn new(stars: &[Star]) -> Self {
        let exact = |s: &Star| s.p.map(|v| v as f64);
        let [lo, hi] = around(stars.iter().map(exact));
        let nearest = stars.iter().map(|s| exact(s).iter().map(|v| v * v).sum::<f64>()).fold(f64::MAX, f64::min);
        let side = (0..3).map(|i| hi[i] - lo[i]).fold(0.0, f64::max);
        let mut power = ((nearest.sqrt().max(1e-9).log2().floor() as i32) - 22).clamp(-20, 0);
        while side / 2f64.powi(power) > (1 << 24) as f64 - 3.0 {
            power += 1;
        }
        let step = 2f64.powi(power);
        let corner = lo.map(|v| (v / step).floor() * step);
        let steps = stars
            .iter()
            .map(|s| std::array::from_fn(|i| ((s.p[i] as f64 - corner[i]) / step).round() as u32))
            .collect();
        Self { corner, power: power as i8, steps }
    }

    fn at(&self, i: usize) -> [f64; 3] {
        let step = 2f64.powi(self.power as i32);
        std::array::from_fn(|k| self.corner[k] + self.steps[i][k] as f64 * step)
    }
}

/// A finished chunk: its stars, the brightest first, and what the index says about them.
struct Chunk {
    stars: u16,
    brightest: u16,
    /// The same without dust.
    brightest_free: u16,
    bounds: Bounds,
    render: Vec<u8>,
    detail: Vec<u8>,
}

impl Chunk {
    fn new(stars: &mut [Star]) -> Result<Self> {
        stars.sort_unstable_by_key(|s| (s.mag, s.id()));
        let places = Places::new(stars);
        let mut r: Vec<u8> = places.corner.iter().flat_map(|v| v.to_le_bytes()).collect();
        r.push(places.power as u8);
        let mut last = 0;
        let records: Vec<[u8; RENDER]> = stars
            .iter()
            .zip(&places.steps)
            .map(|(s, at)| {
                let mut b = [0; RENDER];
                for (i, v) in at.iter().enumerate() {
                    b[3 * i..3 * i + 3].copy_from_slice(&v.to_le_bytes()[..3]);
                }
                // The brightest come first, so store the steps.
                b[9..11].copy_from_slice(&(s.mag - last).to_le_bytes());
                last = s.mag;
                b[11..].copy_from_slice(&s.look);
                b
            })
            .collect();
        shuffle(records.iter().copied(), &mut r);
        let mut d = Vec::new();
        shuffle(stars.iter().map(|s| s.detail), &mut d);
        let chunk = Self {
            stars: stars.len() as u16,
            brightest: stars[0].mag,
            brightest_free: stars.iter().map(Star::free).min().unwrap(),
            bounds: around((0..stars.len()).map(|i| places.at(i))),
            render: zstd::bulk::compress(&r, LEVEL)?,
            detail: zstd::bulk::compress(&d, LEVEL)?,
        };
        let (back, positions) = decode(&chunk.render, &chunk.detail, stars.len())?;
        let same = |(a, b): (&Star, &Star)| (a.mag, a.look, a.detail) == (b.mag, b.look, b.detail);
        ensure!(
            back.iter().zip(&*stars).all(same)
                && positions.iter().enumerate().all(|(i, p)| *p == places.at(i)),
            "a chunk does not decode to the same stars"
        );
        Ok(chunk)
    }
}

/// The stars of a chunk, and their positions in double precision.
fn decode(render: &[u8], detail: &[u8], n: usize) -> Result<(Vec<Star>, Vec<[f64; 3]>)> {
    let r = zstd::bulk::decompress(render, HEAD + n * RENDER)?;
    let d = zstd::bulk::decompress(detail, n * DETAIL_BYTES)?;
    ensure!(r.len() == HEAD + n * RENDER && d.len() == n * DETAIL_BYTES, "a chunk has the wrong size");
    let corner: [f64; 3] = std::array::from_fn(|i| f64::from_le_bytes(r[8 * i..8 * i + 8].try_into().unwrap()));
    let step = 2f64.powi(r[24] as i8 as i32);
    let mut mag = 0;
    Ok(unshuffle::<RENDER>(&r[HEAD..])
        .into_iter()
        .zip(unshuffle::<DETAIL_BYTES>(&d))
        .map(|(b, detail)| {
            let p: [f64; 3] = std::array::from_fn(|i| {
                corner[i] + u32::from_le_bytes([b[3 * i], b[3 * i + 1], b[3 * i + 2], 0]) as f64 * step
            });
            mag += u16::from_le_bytes([b[9], b[10]]);
            let look = b[11..].try_into().unwrap();
            (Star { p: p.map(|v| v as f32), mag, look, detail }, p)
        })
        .unzip())
}

/// Neighbouring chunks, and what `root.bin` says about them.
struct Page {
    group: u8,
    bounds: [[f32; 3]; 2],
    chunks: Vec<Chunk>,
    bright: Vec<[f32; 4]>,
    identities: u64,
}

impl Page {
    fn new(stars: &mut [Star], bands: Bands) -> Result<Self> {
        let (group, mut chunks) = (stars[0].group(bands), Vec::new());
        halve(stars, 1, &mut |s| {
            chunks.push(Chunk::new(s)?);
            Ok(())
        })?;
        let [lo, hi] = around(chunks.iter().flat_map(|c| c.bounds));
        let bounds = [lo.map(|v| (v as f32).next_down()), hi.map(|v| (v as f32).next_up())];
        let g = |s: &Star| {
            let d = s.p.iter().map(|v| (*v as f64).powi(2)).sum::<f64>().sqrt();
            s.mag as f64 / 1000.0 - 20.0 + 5.0 * d.max(0.01).log10() - 5.0
        };
        let bright = stars.iter().filter(|s| g(s) < BRIGHT_G);
        let bright = bright.map(|s| [s.p[0], s.p[1], s.p[2], g(s) as f32]).collect();
        let identities = stars.iter().fold(0u64, |sum, s| sum.wrapping_add(Star::identity(s.mag, s.look, &s.detail)));
        Ok(Self { group, bounds, chunks, bright, identities })
    }

    /// The page of `index.bin`. The boxes count 65,535ths of the page's box, rounded outwards.
    fn index(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let entries = self.chunks.iter().map(|c| {
            let mut e = [0; CHUNK_ENTRY];
            for i in 0..3 {
                let (lo, hi) = (self.bounds[0][i] as f64, self.bounds[1][i] as f64);
                let part = |v: f64| (v - lo) / (hi - lo) * 65535.0;
                e[2 * i..2 * i + 2].copy_from_slice(&(part(c.bounds[0][i]).floor() as u16).to_le_bytes());
                e[6 + 2 * i..8 + 2 * i].copy_from_slice(&(part(c.bounds[1][i]).ceil() as u16).to_le_bytes());
            }
            let numbers = [c.brightest, c.brightest_free, c.stars, c.render.len() as u16, c.detail.len() as u16];
            for (i, n) in numbers.into_iter().enumerate() {
                e[12 + 2 * i..14 + 2 * i].copy_from_slice(&n.to_le_bytes());
            }
            e
        });
        shuffle(entries, &mut out);
        Ok(zstd::bulk::compress(&out, 19)?)
    }
}

/// Halves stars along the longest side of their box until a piece has at most `most` chunks. All chunks are
/// full, except for the last one.
fn halve(stars: &mut [Star], most: usize, found: &mut impl FnMut(&mut [Star]) -> Result<()>) -> Result<()> {
    let chunks = stars.len().div_ceil(CHUNK_STARS);
    if chunks <= most {
        return if stars.is_empty() { Ok(()) } else { found(stars) };
    }
    let (axis, mid) = (longest_side(stars), chunks / 2 * CHUNK_STARS);
    // The ID decides between equal ones, so that every build gives the same files.
    stars.select_nth_unstable_by(mid, |a, b| a.p[axis].total_cmp(&b.p[axis]).then(a.id().cmp(&b.id())));
    let (low, high) = stars.split_at_mut(mid);
    halve(low, most, found)?;
    halve(high, most, found)
}

/// One entry of `root.bin` per page.
pub struct Entry {
    pub group: u8,
    pub bounds: [[f32; 3]; 2],
    pub chunks: u16,
    pub brightest: u16,
    pub brightest_free: u16,
    pub stars: u32,
    /// In `index.bin`, `render.bin` and `detail.bin`.
    pub bytes: [u32; 3],
}

fn write_root(pages: &[Entry], bright: &[[f32; 4]]) -> Result<Vec<u8>> {
    let mut out = ROOT_MAGIC.to_vec();
    out.extend((pages.len() as u32).to_le_bytes());
    out.extend((bright.len() as u32).to_le_bytes());
    let entries = pages.iter().map(|p| {
        let mut e = Vec::with_capacity(PAGE_ENTRY);
        e.push(p.group);
        p.bounds.iter().flatten().for_each(|v| e.extend(v.to_le_bytes()));
        e.extend(p.chunks.to_le_bytes());
        e.extend(p.brightest.to_le_bytes());
        e.extend(p.brightest_free.to_le_bytes());
        e.extend(p.stars.to_le_bytes());
        p.bytes.iter().for_each(|v| e.extend(v.to_le_bytes()));
        <[u8; PAGE_ENTRY]>::try_from(e).unwrap()
    });
    shuffle(entries, &mut out);
    let list = bright.iter().map(|s| {
        let mut b = [0; 16];
        s.iter().enumerate().for_each(|(i, v)| b[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes()));
        b
    });
    shuffle(list, &mut out);
    // The number of bytes to expect, then a zstd frame.
    let mut file = (out.len() as u32).to_le_bytes().to_vec();
    file.extend(zstd::bulk::compress(&out, 19)?);
    Ok(file)
}

/// Also the stars that are bright from Earth, in the order of the pages: where they are, and how bright.
pub fn read_root(file: &[u8]) -> Result<(Vec<Entry>, Vec<[f32; 4]>)> {
    let (bytes, data) = file.split_first_chunk().context("root.bin is empty")?;
    let data = zstd::bulk::decompress(data, u32::from_le_bytes(*bytes) as usize)?;
    let data = data.strip_prefix(ROOT_MAGIC).context("root.bin has an unknown format")?;
    let pages = u32::from_le_bytes(data[..4].try_into()?) as usize;
    let (pages, bright) = data[8..].split_at_checked(PAGE_ENTRY * pages).context("root.bin is cut off")?;
    let bright = unshuffle::<16>(bright)
        .into_iter()
        .map(|b| std::array::from_fn(|i| f32::from_le_bytes(b[4 * i..4 * i + 4].try_into().unwrap())))
        .collect();
    let pages = unshuffle::<PAGE_ENTRY>(pages)
        .into_iter()
        .map(|e| {
            let u32_at = |i: usize| u32::from_le_bytes(e[i..i + 4].try_into().unwrap());
            let u16_at = |i: usize| u16::from_le_bytes([e[i], e[i + 1]]);
            let f = |i: usize| f32::from_bits(u32_at(1 + 4 * i));
            Entry {
                group: e[0],
                bounds: [[f(0), f(1), f(2)], [f(3), f(4), f(5)]],
                chunks: u16_at(25),
                brightest: u16_at(27),
                brightest_free: u16_at(29),
                stars: u32_at(31),
                bytes: [u32_at(35), u32_at(39), u32_at(43)],
            }
        })
        .collect();
    Ok((pages, bright))
}

/// Writes a list of bytes to files of about the same size. Pages are never divided.
struct Cutter<'a> {
    folder: &'a Path,
    list: &'static str,
    most: u64,
    file: Option<BufWriter<File>>,
    /// In the last file.
    bytes: u64,
    /// The first page of each file.
    firsts: Vec<u32>,
}

impl<'a> Cutter<'a> {
    fn new(folder: &'a Path, list: &'static str, most: u64) -> Self {
        Self { folder, list, most, file: None, bytes: 0, firsts: Vec::new() }
    }

    fn write<'b>(&mut self, page: usize, parts: impl Iterator<Item = &'b [u8]> + Clone) -> Result<()> {
        let bytes: u64 = parts.clone().map(|p| p.len() as u64).sum();
        if self.file.is_none() || self.bytes + bytes > self.most {
            self.finish()?;
            let path = self.folder.join(star_files::file_name(self.list, self.firsts.len()));
            self.file = Some(BufWriter::with_capacity(1 << 20, File::create(path)?));
            self.firsts.push(page as u32);
            self.bytes = 0;
        }
        let file = self.file.as_mut().unwrap();
        for part in parts {
            file.write_all(part)?;
        }
        self.bytes += bytes;
        Ok(())
    }

    fn finish(&mut self) -> Result<()> {
        Ok(self.file.take().map_or(Ok(()), |mut f| f.flush())?)
    }
}

/// Rename a folder with new files. A virus scanner may still be reading them, which stops this on Windows.
fn rename(from: &Path, to: &Path) -> Result<()> {
    for _ in 0..60 {
        if std::fs::rename(from, to).is_ok() || to.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    ensure!(to.exists() && !from.exists(), "cannot rename {from:?} to {to:?}");
    Ok(())
}

/// Chunk files to read from.
pub struct ChunkFiles {
    pub manifest: serde_json::Value,
    pub pages: Vec<Entry>,
    /// Stars that are bright from Earth, in the order of the pages.
    pub bright: Vec<[f32; 4]>,
    /// Where each page starts in the index, the render and the detail files, and the end of the last one.
    pub offsets: Vec<[u64; 3]>,
    lists: [(StarFiles, Vec<File>); 3],
}

impl ChunkFiles {
    pub fn open(dir: &Path) -> Result<Self> {
        let manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("manifest.json"))?)?;
        ensure!(manifest["format"] == FORMAT, "unknown format {}", manifest["format"]);
        let checksum = manifest["checksum"].as_str().and_then(|s| u64::from_str_radix(s, 16).ok());
        let folder = star_files::folder(checksum.context("manifest.json has no checksum")?);
        let (pages, bright) = read_root(&std::fs::read(dir.join(&folder).join("root.bin"))?)?;
        let mut offsets = vec![[0u64; 3]];
        for p in &pages {
            let last = offsets.last().unwrap();
            offsets.push(std::array::from_fn(|i| last[i] + p.bytes[i] as u64));
        }
        let cut = |list: &str, i: usize| {
            let firsts: Vec<u32> = serde_json::from_value(manifest["files"][list].clone())?;
            StarFiles::cut(&folder, list, &firsts, pages.iter().map(|p| p.bytes[i] as u64))
        };
        let index = StarFiles::single(format!("{folder}index.bin"), offsets.last().unwrap()[0]);
        let open = |list: StarFiles| -> Result<_> {
            let open = |(path, bytes): (&str, u64)| {
                let file = File::open(dir.join(path)).with_context(|| path.to_string())?;
                ensure!(file.metadata()?.len() == bytes, "{path} has the wrong size");
                Ok(file)
            };
            let files = list.iter().map(open).collect::<Result<_>>()?;
            Ok((list, files))
        };
        let lists = [open(index)?, open(cut("render", 1)?)?, open(cut("detail", 2)?)?];
        Ok(Self { manifest, pages, bright, offsets, lists })
    }

    /// What the index (0), the render (1) or the detail files (2) have about a page.
    pub fn read(&self, page: usize, list: usize) -> Result<Vec<u8>> {
        let (names, files) = &self.lists[list];
        let mut out = Vec::new();
        for piece in names.pieces(self.offsets[page][list]..self.offsets[page + 1][list]) {
            out.extend(read_at(&files[piece.number], piece.range.start, (piece.range.end - piece.range.start) as usize)?);
        }
        Ok(out)
    }
}

/// Stars of one file for one part: their number, the bytes that follow, and their bytes, which are a third smaller this way.
fn write_temp(stars: &[u8]) -> Result<Vec<u8>> {
    let mut columns = Vec::with_capacity(stars.len());
    shuffle(stars.chunks_exact(TEMP).map(|s| <[u8; TEMP]>::try_from(s).unwrap()), &mut columns);
    let data = zstd::bulk::compress(&columns, 1)?;
    let head = [(stars.len() / TEMP) as u32, data.len() as u32].map(u32::to_le_bytes).concat();
    Ok([head, data].concat())
}

fn read_temp(mut file: &[u8]) -> Result<Vec<Star>> {
    let mut stars = Vec::new();
    while !file.is_empty() {
        let (head, rest) = file.split_at_checked(8).context("a temporary file is cut off")?;
        let [n, bytes] = [0, 4].map(|i| u32::from_le_bytes(head[i..i + 4].try_into().unwrap()) as usize);
        let (data, rest) = rest.split_at_checked(bytes).context("a temporary file is cut off")?;
        let columns = zstd::bulk::decompress(data, n * TEMP)?;
        ensure!(columns.len() == n * TEMP, "a temporary file is damaged");
        stars.extend(unshuffle::<TEMP>(&columns).iter().map(|s| Star::read(s)));
        file = rest;
    }
    Ok(stars)
}

pub struct Options<'a> {
    pub cache: &'a Path,
    pub out: &'a Path,
    pub jobs: usize,
    pub whole_sky: bool,
    pub bands: Bands,
    pub distvel: Option<&'a Path>,
    pub distvel_mode: DistVelMode,
    /// When true, regions missing from `--distvel` fall back to `DistVelMode::None` instead of failing.
    pub partial_distvel: bool,
    /// For `DistVelMode::Members`.
    pub members: Option<&'a Members>,
}

pub fn build(files: &[SkyFile], o: &Options) -> Result<()> {
    let start = Instant::now();
    let seconds = || start.elapsed().as_secs_f64();
    let client = source_cdn::client()?;
    let missing = files.iter().filter(|f| !source_cdn::cached_path(o.cache, f).exists()).count();
    ensure!(missing == 0, "{missing} files are not in the cache: run `fetch` first");
    if let Some(dv) = o.distvel {
        if !o.partial_distvel {
            let dv_missing = source_distvel::unique_regions(files)
                .into_iter()
                .filter(|&(order, ipix)| !source_distvel::cached_path(dv, order, ipix).exists())
                .count();
            ensure!(dv_missing == 0, "{dv_missing} regions are not in --distvel: run `fetch-distvel` first");
        }
    }
    ensure!((o.distvel_mode == DistVelMode::Members) == o.members.is_some(), "--members goes with the mode kinegeo-members");
    ensure!(!o.out.join("manifest.json").exists(), "{:?} already has files: choose another folder", o.out);
    let temp = o.out.join("temp");
    std::fs::create_dir_all(&temp)?;
    // Only used for the parts of `place` that this format does without.
    let grid = Grid { base_pc: 2560.0, min_pc: 80.0 };
    let read = |f: &SkyFile, ids: (u64, u64), stars: &mut Vec<Star>| -> Result<(u64, u64)> {
        let dv_table = match o.distvel {
            Some(dir) if !o.partial_distvel || source_distvel::cached_path(dir, f.order, f.ipix).exists() => {
                Some(source_distvel::load_region(dir, f.order, f.ipix)?)
            }
            _ => None,
        };
        let row_mode = if dv_table.is_some() { o.distvel_mode } else { DistVelMode::None };
        let (mut rows, before) = (0, stars.len());
        source_cdn::read_file(&client, Some(o.cache), f, &[ids], |mut part| {
            if let Some(t) = &dv_table {
                t.attach(&mut part);
            }
            if let Some(m) = o.members {
                m.attach(&mut part);
            }
            rows += part.len() as u64;
            stars.extend(part.iter().filter_map(|r| Star::new(r, &grid, row_mode)));
            Ok(())
        })
        .with_context(|| f.path.clone())?;
        Ok((rows, rows - (stars.len() - before) as u64))
    };

    // A 32nd of each file's patch of sky, a different one each time.
    const SAMPLE: u64 = 32;
    let sample = Mutex::new(Vec::new());
    parallel(files.len(), o.jobs, |i| {
        let f = &files[i];
        let (lo, hi) = crate::sky::id_range(f.order, f.ipix);
        let (step, mut stars) = ((hi - lo) / SAMPLE + 1, Vec::new());
        let at = lo + step * (i as u64 * 13 % SAMPLE);
        read(f, (at, at + step - 1), &mut stars)?;
        sample.lock().unwrap().extend(stars);
        Ok(())
    })?;
    let mut sample = sample.into_inner().unwrap();
    // The order depends on the threads.
    sample.sort_unstable_by_key(|s| (s.group(o.bands), s.id()));
    let mut parts = 0;
    let trees: Vec<Tree> = (0..=u8::MAX)
        .map(|group| {
            let from = sample.partition_point(|s| s.group(o.bands) < group);
            let to = sample.partition_point(|s| s.group(o.bands) <= group);
            Tree::grow(&mut sample[from..to], PART_STARS / SAMPLE as usize, &mut parts)
        })
        .collect();
    println!("sampled {} stars, {parts} parts: {:.0} s", sample.len(), seconds());
    drop(sample);

    let path = |i: usize| -> PathBuf { temp.join(format!("{i}.part")) };
    let temps = (0..parts)
        .map(|i| Ok(Mutex::new(std::fs::File::create(path(i))?)))
        .collect::<Result<Vec<_>>>()?;
    let [rows, unplaced, stored, identities, done] = [const { AtomicU64::new(0) }; 5];
    parallel(files.len(), o.jobs, |i| {
        let mut stars = Vec::new();
        let (r, u) = read(&files[i], (0, u64::MAX >> 1), &mut stars)?;
        let mut order: Vec<(u32, u32)> = stars
            .iter()
            .enumerate()
            .map(|(i, s)| (trees[s.group(o.bands) as usize].part_of(&s.p) as u32, i as u32))
            .collect();
        order.sort_unstable();
        let mut bytes = Vec::new();
        for part in order.chunk_by(|a, b| a.0 == b.0) {
            bytes.clear();
            part.iter().for_each(|&(_, i)| stars[i as usize].write(&mut bytes));
            let block = write_temp(&bytes)?;
            temps[part[0].0 as usize].lock().unwrap().write_all(&block)?;
        }
        rows.fetch_add(r, Relaxed);
        unplaced.fetch_add(u, Relaxed);
        stored.fetch_add(stars.len() as u64, Relaxed);
        let sum = stars.iter().fold(0u64, |n, s| n.wrapping_add(Star::identity(s.mag, s.look, &s.detail)));
        identities.fetch_add(sum, Relaxed);
        let n = done.fetch_add(1, Relaxed) + 1;
        if n % 200 == 0 || n == files.len() as u64 {
            println!("PROGRESS read {n} of {} files: {:.0} s", files.len(), seconds());
        }
        Ok(())
    })?;
    drop(temps);
    let [rows, unplaced, stored, identities] =
        [rows, unplaced, stored, identities].map(AtomicU64::into_inner);
    println!("{rows} rows, {stored} stars, {unplaced} without distance");
    ensure!(!o.whole_sky || rows == crate::build::ALL_ROWS, "the whole table has other rows");

    // Until its name is known.
    let folder = o.out.join("stars-new");
    std::fs::create_dir(&folder).context("cannot make stars-new, which must not exist")?;
    let [mut rf, mut df] = ["render", "detail"].map(|list| Cutter::new(&folder, list, MAX_FILE));
    let mut xf = BufWriter::new(File::create(folder.join("index.bin"))?);
    let (mut pages, mut bright, mut sum, mut layout) = (Vec::<Entry>::new(), Vec::new(), 0u64, 0u64);
    let mut bright_of_kind = [0u64; 3];
    let worker = || {
        Ok(|i: usize| {
            let mut stars = read_temp(&std::fs::read(path(i))?)?;
            // The order in the file depends on the threads.
            stars.sort_unstable_by_key(Star::id);
            let mut pages = Vec::new();
            halve(&mut stars, PAGE_CHUNKS, &mut |s| {
                let page = Page::new(s, o.bands)?;
                let index = page.index()?;
                pages.push((page, index));
                Ok(())
            })?;
            std::fs::remove_file(path(i))?;
            Ok(pages)
        })
    };
    in_order(o.jobs, parts, &worker, |n, found: Vec<(Page, Vec<u8>)>| {
        for (p, index) in found {
            let mut bytes = [index.len(), 0, 0];
            rf.write(pages.len(), p.chunks.iter().map(|c| &c.render[..]))?;
            df.write(pages.len(), p.chunks.iter().map(|c| &c.detail[..]))?;
            for c in &p.chunks {
                bytes[1] += c.render.len();
                bytes[2] += c.detail.len();
                layout = mix_bytes(layout, &c.render);
            }
            xf.write_all(&index)?;
            layout = mix_bytes(layout, &index);
            sum = sum.wrapping_add(p.identities);
            bright_of_kind[(p.group >> 4) as usize] += p.bright.len() as u64;
            bright.extend(p.bright);
            pages.push(Entry {
                group: p.group,
                bounds: p.bounds,
                chunks: p.chunks.len() as u16,
                brightest: p.chunks.iter().map(|c| c.brightest).min().unwrap(),
                brightest_free: p.chunks.iter().map(|c| c.brightest_free).min().unwrap(),
                stars: p.chunks.iter().map(|c| c.stars as u32).sum(),
                bytes: bytes.map(|b| b as u32),
            });
        }
        if (n + 1) % (parts / 20).max(1) == 0 {
            println!("PROGRESS wrote {} of {parts} parts: {:.0} s", n + 1, seconds());
        }
        Ok(())
    })?;
    rf.finish()?;
    df.finish()?;
    xf.flush()?;
    // Windows does not rename folders with open files.
    drop(xf);
    let stars: u64 = pages.iter().map(|p| p.stars as u64).sum();
    ensure!((stars, sum) == (stored, identities), "the files hold other stars than were read");
    let root = write_root(&pages, &bright)?;
    std::fs::write(folder.join("root.bin"), &root)?;
    let chunks: u64 = pages.iter().map(|p| p.chunks as u64).sum();
    let bytes: [u64; 3] = std::array::from_fn(|i| pages.iter().map(|p| p.bytes[i] as u64).sum());
    let dust = |c: crate::model::DustCode| serde_json::json!({"step_mag": (c.step as f64 * 1e4).round() / 1e4, "code_of_zero": c.zero, "no_estimate": NO_DUST});
    let checksum = mix_bytes(layout, &root);
    rename(&folder, &o.out.join(star_files::folder(checksum)))?;
    let manifest = serde_json::json!({
        "format": FORMAT, "bands": o.bands.name(), "distances": o.distvel_mode.name(),
        "stars": stars, "chunks": chunks, "pages": pages.len(),
        "checksum": format!("{checksum:016x}"),
        "stars_checksum": format!("{sum:016x}"),
        "bright": bright_of_kind,
        "index_bytes": bytes[0], "render_bytes": bytes[1], "detail_bytes": bytes[2],
        // The first page of each file.
        "files": {"render": rf.firsts, "detail": df.firsts},
        "ebpminrp": dust(EBPMINRP), "ag": dust(AG),
        "note": "The format is described in docs/dr4/chunks.md. Magnitudes and colours are not corrected for dust, except brightest_free in the index.",
    });
    std::fs::write(o.out.join("manifest.json"), serde_json::to_string_pretty(&manifest)?)?;
    std::fs::remove_dir(&temp)?;
    println!("{manifest:#}");
    let per = |b: u64| b as f64 / stars.max(1) as f64;
    println!("bytes per star: render {:.2}, detail {:.2}; root.bin has {} bytes", per(bytes[1]), per(bytes[2]), root.len());
    println!("{} render files, {} detail files", rf.firsts.len(), df.firsts.len());
    println!("finished: {:.0} s", seconds());
    Ok(())
}

/// Position, magnitude, look and details of the stars picked for a comparison.
type Picked = Vec<(u64, [f64; 3], u16)>;

fn is_picked(id: u64) -> bool {
    mix(id, 7) % 4096 == 0
}

/// Reads chunk files back from disk: checks each star against the index and all of them against the
/// manifest. With packed files in `against`, both must have the same stars, in the same places.
/// How many of the bright stars are of each kind. `found` has those of the pages, a bit more than needed. Fails if one
/// of the list is not in its page.
fn count_bright(list: &[[f32; 4]], pages: &[Entry], found: &[Vec<[f64; 4]>]) -> Result<[u64; 3]> {
    let mut counts = [0; 3];
    let mut rest = list.iter().peekable();
    for (page, found) in pages.iter().zip(found) {
        // The order in a page is another one.
        let is_here = |s: &&[f32; 4]| {
            let at = s.map(|v| v as f64);
            found.iter().any(|f| (0..3).all(|i| (f[i] - at[i]).abs() < 0.01 + at[i].abs() * 1e-5) && (f[3] - at[3]).abs() < 0.01)
        };
        while rest.next_if(is_here).is_some() {
            counts[(page.group >> 4) as usize] += 1;
        }
    }
    ensure!(rest.next().is_none(), "root.bin lists bright stars that are not in the files");
    Ok(counts)
}

/// With `mark`, finished files from before the manifest had the numbers of bright stars get them.
pub fn verify(dir: &Path, against: Option<&Path>, mark: bool, jobs: usize) -> Result<()> {
    let start = Instant::now();
    let files = ChunkFiles::open(dir)?;
    let (manifest, pages) = (&files.manifest, &files.pages);
    let bands = Bands::parse(manifest["bands"].as_str().unwrap_or("middle"))?;
    let total = Mutex::new((0u64, 0u64, Picked::new()));
    let bright = Mutex::new(vec![Vec::new(); pages.len()]);
    parallel(pages.len(), jobs, |n| {
        let page = &pages[n];
        let (index, render, detail) = (files.read(n, 0)?, files.read(n, 1)?, files.read(n, 2)?);
        let index = unshuffle::<CHUNK_ENTRY>(&zstd::bulk::decompress(&index, CHUNK_ENTRY * page.chunks as usize)?);
        ensure!(index.len() == page.chunks as usize, "a page has the wrong size");
        let (mut render, mut detail) = (&render[..], &detail[..]);
        let (mut count, mut sum, mut picked, mut bright_here) = (0, 0u64, Vec::new(), Vec::new());
        for e in index {
            let [brightest, brightest_free, stars, rb, db]: [u16; 5] =
                std::array::from_fn(|i| u16::from_le_bytes([e[12 + 2 * i], e[13 + 2 * i]]));
            let (r, rest) = render.split_at(rb as usize);
            render = rest;
            let (d, rest) = detail.split_at(db as usize);
            detail = rest;
            let (found, positions) = decode(r, d, stars as usize)?;
            let side = |hi: usize, i: usize| {
                let (a, b) = (page.bounds[0][i] as f64, page.bounds[1][i] as f64);
                let k = 6 * hi + 2 * i;
                a + (b - a) * u16::from_le_bytes([e[k], e[k + 1]]) as f64 / 65535.0
            };
            let inside = |p: &[f64; 3]| (0..3).all(|i| {
                let slack = p[i].abs() * 1e-9 + 1e-9;
                side(0, i) - slack <= p[i] && p[i] <= side(1, i) + slack
            });
            ensure!(positions.iter().all(inside), "a star is outside of its box");
            ensure!(found[0].mag == brightest && brightest >= page.brightest, "a star is too bright");
            let free = found.iter().map(Star::free).min().unwrap();
            ensure!(free == brightest_free && free >= page.brightest_free, "a star is too bright without dust");
            ensure!(found.iter().all(|s| s.group(bands) == page.group), "a star is in the wrong group");
            count += stars as u64;
            for (s, p) in found.iter().zip(positions) {
                sum = sum.wrapping_add(Star::identity(s.mag, s.look, &s.detail));
                let d = p.iter().map(|v| v * v).sum::<f64>().sqrt();
                let g = s.mag as f64 / 1000.0 - 20.0 + 5.0 * d.max(0.01).log10() - 5.0;
                if g < BRIGHT_G + 0.02 {
                    bright_here.push([p[0], p[1], p[2], g]);
                }
                if is_picked(s.id()) {
                    picked.push((s.id(), p, s.mag));
                }
            }
        }
        ensure!(count == page.stars as u64, "a page has the wrong number of stars");
        let mut total = total.lock().unwrap();
        total.0 += count;
        total.1 = total.1.wrapping_add(sum);
        total.2.extend(picked);
        bright.lock().unwrap()[n] = bright_here;
        Ok(())
    })?;
    let bright = count_bright(&files.bright, pages, &bright.into_inner().unwrap())?;
    let (count, sum, mut picked) = total.into_inner().unwrap();
    let sum = format!("{sum:016x}");
    ensure!(
        manifest["stars"] == count && manifest["stars_checksum"] == sum,
        "found {count} stars with the checksum {sum}, unlike the manifest"
    );
    println!("{count} stars are as the index and the manifest say: {:.0} s", start.elapsed().as_secs_f64());
    println!("bright from Earth: {} with a good distance, {} others, and {} unreliable ones", bright[0], bright[1], bright[2]);
    match manifest.get("bright") {
        Some(b) => ensure!(*b == serde_json::json!(bright), "the manifest has other numbers of bright stars"),
        None if mark => {
            let mut manifest = manifest.clone();
            manifest["bright"] = serde_json::json!(bright);
            let new = dir.join("manifest.new");
            std::fs::write(&new, serde_json::to_string_pretty(&manifest)?)?;
            std::fs::rename(&new, dir.join("manifest.json"))?;
            println!("wrote these numbers to the manifest");
        }
        None => println!("the manifest lacks these numbers, which --mark yes adds"),
    }
    let Some(against) = against else { return Ok(()) };
    let (others, other_sum, mut other_picked) = crate::pack::scan(against, jobs, is_picked)?;
    ensure!((others, format!("{other_sum:016x}")) == (count, sum), "the packed files have other stars");
    println!("the packed files have the same stars with the same data: {:.0} s", start.elapsed().as_secs_f64());
    picked.sort_unstable_by_key(|s| s.0);
    other_picked.sort_unstable_by_key(|s| s.0);
    ensure!(picked.iter().map(|s| s.0).eq(other_picked.iter().map(|s| s.0)), "other stars were picked");
    let (mut worst, mut worst_near) = (0f64, 0f64);
    for (a, b) in picked.iter().zip(&other_picked) {
        let away = (0..3).map(|i| (a.1[i] - b.1[i]).powi(2)).sum::<f64>().sqrt();
        let d = a.1.iter().map(|v| v * v).sum::<f64>().sqrt();
        worst = worst.max(away);
        worst_near = worst_near.max(away / d.max(1.0));
    }
    println!(
        "{} stars compared one by one: at most {worst:.5} pc apart, and {:.2} arcseconds from the Sun",
        picked.len(),
        worst_near * 206_265.0
    );
    // Today's files are the coarser ones close to the Sun, with steps of 80 pc / 2^21.
    ensure!(worst_near < 4e-5, "stars are in other places");
    Ok(())
}

pub fn read_at(file: &File, at: u64, bytes: usize) -> Result<Vec<u8>> {
    let mut out = vec![0; bytes];
    #[cfg(unix)]
    std::os::unix::fs::FileExt::read_exact_at(file, &mut out, at)?;
    #[cfg(windows)]
    {
        let mut done = 0;
        while done < bytes {
            let n = std::os::windows::fs::FileExt::seek_read(file, &mut out[done..], at + done as u64)?;
            ensure!(n > 0, "a file is cut off");
            done += n;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stars(n: u64) -> Vec<Star> {
        let mut h = 1;
        let mut random = || {
            h = mix(h, 0x1234_5678);
            (h >> 11) as f64 / (1u64 << 53) as f64
        };
        (0..n)
            .map(|id| {
                let far = 10f64.powf(random() * 4.0);
                let mut detail = [0; DETAIL_BYTES];
                detail[..8].copy_from_slice(&(id * 977).to_le_bytes());
                Star {
                    p: std::array::from_fn(|_| ((random() - 0.5) * far) as f32),
                    mag: 24_000 + (random() * 900.0) as u16,
                    look: [id as u8, 2 << 6 | 5, 255, 9],
                    detail,
                }
            })
            .collect()
    }

    #[test]
    fn chunks_keep_all_stars_in_tight_boxes() {
        let mut all = stars(20_000);
        let mut sizes = Vec::new();
        let page = Page::new(&mut all, Bands::Middle).unwrap();
        for c in &page.chunks {
            let (found, positions) = decode(&c.render, &c.detail, c.stars as usize).unwrap();
            assert!(found.windows(2).all(|w| w[0].mag <= w[1].mag));
            assert_eq!(around(positions.iter().copied()), c.bounds);
            sizes.push(found.len());
            for (s, p) in found.iter().zip(positions) {
                let real = all.iter().find(|o| o.id() == s.id()).unwrap();
                let d = real.p.iter().map(|v| (*v as f64).powi(2)).sum::<f64>().sqrt();
                let side = (0..3).map(|i| c.bounds[1][i] - c.bounds[0][i]).fold(0.0, f64::max);
                for i in 0..3 {
                    let off = (p[i] - real.p[i] as f64).abs();
                    assert!(off <= (d * 2f64.powi(-22)).max(side * 2f64.powi(-23)).max(1e-6), "{off} at {d}");
                }
            }
        }
        assert_eq!(sizes.iter().sum::<usize>(), 20_000);
        assert!(sizes[..sizes.len() - 1].iter().all(|&n| n == CHUNK_STARS), "{sizes:?}");
        let volume = |c: &Chunk| (0..3).map(|i| c.bounds[1][i] - c.bounds[0][i]).product::<f64>();
        let whole = (0..3).map(|i| (page.bounds[1][i] - page.bounds[0][i]) as f64).product::<f64>();
        assert!(page.chunks.iter().map(volume).sum::<f64>() <= whole * 1.001, "boxes overlap");
    }

    #[test]
    fn pages_are_never_divided_between_files() {
        let dir = std::env::temp_dir().join(format!("dr4_store_cut_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cutter = Cutter::new(&dir, "render", 100);
        // The last one is larger than a file should be.
        let pages: Vec<Vec<u8>> = [60, 40, 1, 99, 100, 30, 80, 130].iter().zip(1u8..).map(|(&n, i)| vec![i; n]).collect();
        for (i, page) in pages.iter().enumerate() {
            cutter.write(i, page.chunks(7)).unwrap();
        }
        cutter.finish().unwrap();
        assert_eq!(cutter.firsts, [0, 2, 4, 5, 6, 7]);
        let list = StarFiles::cut("", "render", &cutter.firsts, pages.iter().map(|p| p.len() as u64)).unwrap();
        let files: Vec<Vec<u8>> = list
            .iter()
            .map(|(path, bytes)| {
                let data = std::fs::read(dir.join(path)).unwrap();
                assert_eq!(data.len() as u64, bytes);
                data
            })
            .collect();
        assert_eq!(files.concat(), pages.concat());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bands_are_one_magnitude_wide_and_parts_cover_everything() {
        let mag = |m: f64| ((m + 20.0) * 1000.0) as u16;
        for (m, wanted) in [(-9.0, 0), (-1.0, 0), (-0.51, 0), (0.6, 2), (12.0, 13), (12.6, 13), (30.0, 13)] {
            assert_eq!(Bands::Middle.of(mag(m), mag(m)), wanted, "{m}");
        }
        assert_eq!([18_499, 18_500, 19_499, 19_500].map(|m| Bands::Seen.of(m, m)), [0, 0, 0, 1]);
        // 2 mag of dust move a star by one band.
        assert_eq!((free(25_600, 8), free(25_600, 41), free(25_600, NO_DUST)), (25_600, 23_620, 25_600));
        assert_eq!(Bands::ALL.map(|(_, b)| b.of(25_600, 23_620)), [7, 6, 5]);
        assert_eq!((free(100, 200), free(100, 0)), (0, 580));
        let mut parts = 0;
        let mut sample = stars(3_000);
        let tree = Tree::grow(&mut sample, 100, &mut parts);
        let mut counts = vec![0; parts];
        stars(30_000).iter().for_each(|s| counts[tree.part_of(&s.p)] += 1);
        assert!(parts >= 30 && counts.iter().all(|n| (100..2_500).contains(n)), "{counts:?}");
    }
}
