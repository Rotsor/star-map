//! Makes the haze files, the light of all stars as a tree of soft blobs, from chunk files. See `docs/dr4/haze.md`.
//!
//! There is one binary tree for each band of brightness. A node is a blob with the light, center and size of
//! everything below it. Chunks are nodes in the middle: above them, chunks are joined, and below them, their
//! stars are halved until few are left.
//!
//! The trees are cut into layers of a few levels, and those into pages, see [`crate::haze_tree`]. Within a
//! layer, neighbors in space are neighbors in the file.
//!
//! For chunk files that suit views without dust, it is the light that the stars would have without dust.

use crate::build::parallel;
use crate::chunks::{free, free_color, ChunkFiles, CHUNK_ENTRY};
use crate::haze_tree::{self as tree, far_halves, split, Blob, Half, Kind, Pair, Unit, PAGE_PAIRS, PAIR};
use crate::pack::{shuffle, unshuffle};
use anyhow::{ensure, Context, Result};
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

/// Light counts in stars of this apparent magnitude, like `FLUX_ONE_MAG` in the app.
const FLUX_ONE_MAG: f64 = 2.5;
/// Levels of each layer, above and below chunks.
const LEVELS_ABOVE: usize = 4;
const LEVELS_BELOW: usize = 3;
const RENDER: usize = 15;
const HEAD: usize = 25;
const MAX_STARS: usize = 2048;
/// Pages that are compressed before they are written.
const BATCH: usize = 16384;
/// Bytes of a file. A CDN gets all of it before it can send the first part, and does not keep files that are
/// larger than some limit (512 MB at Cloudflare).
const MAX_FILE: usize = 4 << 20;

pub type V = [f64; 3];

/// A blob of whole chunks.
#[derive(Clone, Copy)]
struct Node {
    blob: Blob,
    /// The brightest star in any of its chunks, as stored.
    brightest: u16,
    /// The boxes of its chunks.
    bounds: [[f32; 3]; 2],
    /// Which chunk, if it is one.
    chunk: Option<u32>,
    /// Places in the list of all nodes.
    children: Option<[u32; 2]>,
}

pub fn light_of(mag: u16) -> f64 {
    10f64.powf(-0.4 * (mag as f64 / 1000.0 - 20.0 - 5.0 - FLUX_ONE_MAG))
}

/// Linear red and blue for each stored colour, for a luminance of 1. As `bp_rp_to_rgb` in the app.
pub fn red_and_blue(code: u8) -> [f32; 2] {
    const STOPS: [(f32, [f32; 3]); 7] = [
        (-0.50, [145.0, 188.0, 255.0]),
        (0.00, [198.0, 222.0, 255.0]),
        (0.45, [242.0, 246.0, 255.0]),
        (0.82, [255.0, 240.0, 214.0]),
        (1.30, [255.0, 206.0, 146.0]),
        (2.00, [255.0, 158.0, 96.0]),
        (3.40, [255.0, 112.0, 72.0]),
    ];
    let c = if code == 0 { science::star::UNKNOWN_BP_RP } else { (code as f32 + 0.5) / 36.0 - 1.0 }.clamp(-0.5, 3.4);
    let i = STOPS[1..6].iter().position(|s| c <= s.0).unwrap_or(5);
    let ((x0, a), (x1, b)) = (STOPS[i], STOPS[i + 1]);
    let rgb: [f32; 3] = std::array::from_fn(|k| {
        let s = (a[k] + (b[k] - a[k]) * (c - x0) / (x1 - x0)).round() / 255.0;
        if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    });
    let lum = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
    [rgb[0] / lum, rgb[2] / lum]
}

#[derive(Clone, Copy)]
struct Star {
    p: V,
    light: f64,
    color: [f32; 2],
}

fn blob_of(stars: &[Star]) -> Blob {
    let light: f64 = stars.iter().map(|s| s.light).sum();
    let mean = |f: &dyn Fn(&Star) -> f64| stars.iter().map(|s| s.light * f(s)).sum::<f64>() / light;
    let center: V = std::array::from_fn(|i| mean(&|s| s.p[i]));
    let size: V = std::array::from_fn(|i| mean(&|s| (s.p[i] - center[i]).powi(2)).sqrt());
    Blob {
        light: light as f32,
        color: std::array::from_fn(|i| mean(&|s| s.color[i] as f64) as f32),
        center: center.map(|v| v as f32),
        size: size.map(|v| v as f32),
    }
}

fn longest(v: [f32; 3]) -> usize {
    (0..3).max_by(|&a, &b| v[a].total_cmp(&v[b])).unwrap()
}

/// All units below one chunk, layer by layer. There are half a million of these.
#[derive(Default)]
struct Below {
    /// Those of a layer are next to each other, in the order of the halves that they continue.
    units: Vec<SmallUnit>,
    /// Units up to the end of each layer.
    ends: Vec<u32>,
    /// Each pair with a byte that says which of its halves have children.
    pairs: Vec<[u8; PAIR + 1]>,
}

struct SmallUnit {
    whole: Blob,
    first_pair: u16,
    pairs: u8,
    far: u8,
}

/// Halves the stars of a chunk until there are at most `few` of them.
fn halve(stars: &mut [Star], whole: Blob, few: usize, layers: usize) -> Below {
    let mut out = Below::default();
    // Parts whose halves are the next unit.
    let mut parts = vec![(0..stars.len(), whole)];
    parts.retain(|(r, _)| r.len() > few);
    for _ in 0..layers {
        let mut next = Vec::new();
        for (range, whole) in parts {
            let (first_pair, first_far) = (out.pairs.len(), next.len());
            let mut waiting = VecDeque::from([(range, whole, 1)]);
            while let Some((range, whole, level)) = waiting.pop_front() {
                let these = &mut stars[range.clone()];
                let axis = longest(blob_of(these).size);
                let mid = these.len() / 2;
                these.select_nth_unstable_by(mid, |a, b| a.p[axis].total_cmp(&b.p[axis]));
                let true_halves = [blob_of(&these[..mid]), blob_of(&these[mid..])];
                let (code, halves) = split(&whole, &true_halves[0], &true_halves[1]);
                let ranges = [range.start..range.start + mid, range.start + mid..range.end];
                let mut flags = 0;
                for (n, (range, blob)) in ranges.into_iter().zip(halves).enumerate() {
                    if range.len() > few {
                        flags |= 1 << n;
                        if level < LEVELS_BELOW {
                            waiting.push_back((range, blob, level + 1));
                        } else {
                            next.push((range, blob));
                        }
                    }
                }
                let mut pair = [flags; PAIR + 1];
                pair[..PAIR].copy_from_slice(&code);
                out.pairs.push(pair);
            }
            out.units.push(SmallUnit {
                whole,
                first_pair: first_pair as u16,
                pairs: (out.pairs.len() - first_pair) as u8,
                far: (next.len() - first_far) as u8,
            });
        }
        out.ends.push(out.units.len() as u32);
        parts = next;
    }
    // There are hundreds of thousands of these in memory.
    out.units.shrink_to_fit();
    out.pairs.shrink_to_fit();
    out
}

impl Below {
    fn layer(&self, layer: usize) -> &[SmallUnit] {
        let start = if layer == 0 { 0 } else { self.ends[layer - 1] };
        &self.units[start as usize..self.ends[layer] as usize]
    }

    fn unit(&self, unit: &SmallUnit) -> Unit {
        let pairs = &self.pairs[unit.first_pair as usize..][..unit.pairs as usize];
        let half = |p: &[u8; PAIR + 1], n: usize| Half {
            kind: Kind::Below,
            blob: Blob::default(),
            has_children: p[PAIR] >> n & 1 == 1,
        };
        let pair = |p| Pair { code: *<&[u8; PAIR]>::try_from(&(p as &[u8; PAIR + 1])[..PAIR]).unwrap(), nodes: [half(p, 0), half(p, 1)] };
        Unit { whole: unit.whole, pairs: pairs.iter().map(pair).collect() }
    }
}

fn join(a: &Node, b: &Node, children: [u32; 2]) -> Node {
    let (x, y) = (&a.blob, &b.blob);
    let light = x.light as f64 + y.light as f64;
    let (ka, kb) = (x.light as f64 / light, y.light as f64 / light);
    let center: V = std::array::from_fn(|i| ka * x.center[i] as f64 + kb * y.center[i] as f64);
    let spread = |n: &Blob, i: usize| (n.size[i] as f64).powi(2) + (n.center[i] as f64 - center[i]).powi(2);
    Node {
        blob: Blob {
            light: light as f32,
            color: std::array::from_fn(|i| ka as f32 * x.color[i] + kb as f32 * y.color[i]),
            center: center.map(|v| v as f32),
            size: std::array::from_fn(|i| (ka * spread(x, i) + kb * spread(y, i)).sqrt() as f32),
        },
        brightest: a.brightest.min(b.brightest),
        bounds: [
            std::array::from_fn(|i| a.bounds[0][i].min(b.bounds[0][i])),
            std::array::from_fn(|i| a.bounds[1][i].max(b.bounds[1][i])),
        ],
        chunk: None,
        children: Some(children),
    }
}

/// Joins chunks, given by their places in the arena, to one tree. Returns its top.
fn join_all(chunks: &mut [u32], arena: &mut Vec<Node>) -> u32 {
    if let [one] = chunks {
        return *one;
    }
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for &c in chunks.iter() {
        for i in 0..3 {
            let v = arena[c as usize].blob.center[i];
            (lo[i], hi[i]) = (lo[i].min(v), hi[i].max(v));
        }
    }
    let axis = longest(std::array::from_fn(|i| hi[i] - lo[i]));
    let mid = chunks.len() / 2;
    let key = |c: &u32| arena[*c as usize].blob.center[axis];
    chunks.select_nth_unstable_by(mid, |a, b| key(a).total_cmp(&key(b)));
    let (low, high) = chunks.split_at_mut(mid);
    let children = [join_all(low, arena), join_all(high, arena)];
    let [a, b] = children.map(|c| arena[c as usize]);
    arena.push(join(&a, &b, children));
    arena.len() as u32 - 1
}

/// The unit below a node. `far` gets the nodes that other units continue, and whether they are chunks.
fn unit_above(arena: &[Node], top: u32, below: &[&Below], far: &mut Vec<(u32, bool)>) -> Unit {
    let mut unit = Unit { whole: arena[top as usize].blob, pairs: Vec::new() };
    let mut waiting = VecDeque::from([(top, 1)]);
    while let Some((node, level)) = waiting.pop_front() {
        let children = arena[node as usize].children.unwrap();
        let [a, b] = children.map(|c| &arena[c as usize]);
        let nodes = std::array::from_fn(|n| {
            let node = [a, b][n];
            let blob = node.blob;
            if let Some(chunk) = node.chunk {
                let has_children = !below[children[n] as usize].units.is_empty();
                if has_children {
                    far.push((children[n], true));
                }
                return Half { kind: Kind::Chunk(chunk), blob, has_children };
            }
            if level < LEVELS_ABOVE {
                waiting.push_back((children[n], level + 1));
            } else {
                far.push((children[n], false));
            }
            let reach = (0..3).map(|i| {
                let c = blob.center[i];
                (node.bounds[1][i] - c).max(c - node.bounds[0][i]).powi(2)
            });
            // Upwards, so that no star that should be a dot is taken for haze. Centers are rounded, too.
            let reach = reach.sum::<f32>().sqrt() * 1.002 + 0.05;
            Half { kind: Kind::Above { reach, brightest: node.brightest.saturating_sub(1) }, blob, has_children: true }
        });
        unit.pairs.push(Pair { code: [0; PAIR], nodes });
    }
    unit
}

/// Where the units of a layer are.
#[derive(Default)]
struct Layer {
    levels: usize,
    /// First pair of each unit, counted through all pages of the layer.
    starts: Vec<u32>,
    /// First unit of each page, and how many units of the next layer and of that below chunks come before
    /// those that continue its halves.
    pages: Vec<(usize, [usize; 2])>,
    far: [usize; 2],
    pairs: usize,
}

impl Layer {
    fn add(&mut self, pairs: usize, far: [usize; 2]) {
        let left = PAGE_PAIRS - self.pairs % PAGE_PAIRS;
        if left == PAGE_PAIRS || left < pairs {
            self.pairs = self.pairs.next_multiple_of(PAGE_PAIRS);
            self.pages.push((self.starts.len(), self.far));
        }
        self.starts.push(self.pairs as u32);
        self.pairs += pairs;
        self.far = [self.far[0] + far[0], self.far[1] + far[1]];
    }

    fn units(&self, page: usize) -> std::ops::Range<usize> {
        self.pages[page].0..self.pages.get(page + 1).map_or(self.starts.len(), |p| p.0)
    }
}

const FIRST_HASH: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a, over words.
fn hash(before: u64, data: &[u8]) -> u64 {
    data.chunks(8).fold(before, |id, word| {
        let word = word.iter().rev().fold(0, |w, &b| w << 8 | b as u64);
        (id ^ word).wrapping_mul(0x100_0000_01b3)
    })
}

fn file_name(n: usize) -> String {
    format!("{n:04}.bin")
}

/// Distance filtering tier covered by a haze tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HazeDistances {
    /// Good parallaxes only (`kind == 0`).
    Parallax,
    /// Good parallaxes + `distance_gspphot` (`kind <= 1`). Default, written to `haze.json`.
    Spectrum,
    /// All placed stars including `+ Guesses` / `gdr4distvel` (`kind <= 2`).
    All,
}

impl HazeDistances {
    pub const ALL: [Self; 3] = [Self::Parallax, Self::Spectrum, Self::All];

    pub fn max_kind(self) -> u8 {
        match self {
            Self::Parallax => 0,
            Self::Spectrum => 1,
            Self::All => 2,
        }
    }

    pub fn header_name(self) -> &'static str {
        match self {
            Self::Parallax => "haze-parallax.json",
            Self::Spectrum => "haze.json",
            Self::All => "haze-all.json",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Parallax => "parallax",
            Self::Spectrum => "spectrum",
            Self::All => "all",
        }
    }

    pub fn parse(s: &str) -> Result<Vec<Self>> {
        match s {
            "parallax" => Ok(vec![Self::Parallax]),
            "spectrum" => Ok(vec![Self::Spectrum]),
            "all" => Ok(vec![Self::All]),
            "two" => Ok(vec![Self::Spectrum, Self::All]),
            "every" => Ok(Self::ALL.to_vec()),
            _ => anyhow::bail!("--distances must be parallax, spectrum, all, two or every, not {s:?}"),
        }
    }
}

/// Checks that every haze present next to the chunk files is complete, undamaged and about them.
pub fn verify(dir: &Path) -> Result<()> {
    verify_header(dir, HazeDistances::Spectrum.header_name())?;
    for dist in [HazeDistances::Parallax, HazeDistances::All] {
        let name = dist.header_name();
        if dir.join(name).is_file() {
            verify_header(dir, name)?;
        }
    }
    Ok(())
}

fn verify_header(dir: &Path, header_name: &str) -> Result<()> {
    let start = Instant::now();
    let json = |name: &str| -> Result<serde_json::Value> {
        Ok(serde_json::from_slice(&std::fs::read(dir.join(name)).with_context(|| format!("{name} is missing"))?)?)
    };
    let (manifest, header) = (json("manifest.json")?, json(header_name)?);
    ensure!(header["format"] == tree::FORMAT, "{header_name} has the unknown format {}", header["format"]);
    ensure!(header["checksum"] == manifest["checksum"], "{header_name} is about other chunk files");
    let number = |v: &serde_json::Value| v.as_u64().with_context(|| format!("{header_name} is damaged"));
    let pages = header["layers"].as_array().and_then(|l| l.last()).map_or(Ok(0), number)? as usize;
    let folder = dir.join(format!("haze-{}", header["id"].as_str().with_context(|| format!("{header_name} is damaged"))?));
    let index = std::fs::read(folder.join("index.bin"))?;
    ensure!(index.len() as u64 == number(&header["index"])?, "the index of {header_name} has the wrong size");
    let index = zstd::bulk::decompress(&index, 4 * pages)?;
    let sizes = unshuffle::<4>(&index);
    ensure!(sizes.len() == pages, "the index of {header_name} has the wrong size");
    let mut files = header["files"].as_array().with_context(|| format!("{header_name} is damaged"))?.iter().map(number).collect::<Result<Vec<_>>>()?;
    files.push(pages as u64);
    let mut id = FIRST_HASH;
    for (n, pages) in files.windows(2).enumerate() {
        let data = std::fs::read(folder.join(file_name(n)))?;
        let mut rest = &data[..];
        for &size in sizes.get(pages[0] as usize..pages[1] as usize).with_context(|| format!("{header_name} is damaged"))? {
            let (page, others) =
                rest.split_at_checked(u32::from_le_bytes(size) as usize).with_context(|| format!("file {n} is too short"))?;
            (id, rest) = (hash(id, page), others);
        }
        ensure!(rest.is_empty(), "file {n} is too long");
    }
    ensure!(header["id"] == format!("{id:016x}"), "{header_name} is damaged");
    println!("{header_name} has {pages} undamaged pages about these stars: {:.0} s", start.elapsed().as_secs_f64());
    Ok(())
}

/// The step of the positions in a chunk, in pc.
pub fn step_of(chunk: &[u8], count: usize) -> Result<f64> {
    let data = zstd::bulk::decompress(chunk, HEAD + count * RENDER)?;
    ensure!(data.len() >= HEAD, "a chunk has the wrong size");
    Ok(2f64.powi(data[24] as i8 as i32))
}

/// Position, stored magnitude, and color, quality and dust of the stars of a chunk, from its part of the render file.
pub fn unpack(chunk: &[u8], count: usize) -> Result<Vec<(V, u16, [u8; 4])>> {
    let data = zstd::bulk::decompress(chunk, HEAD + count * RENDER)?;
    ensure!(data.len() == HEAD + count * RENDER && count <= MAX_STARS, "a chunk has the wrong size");
    let corner: V = std::array::from_fn(|i| f64::from_le_bytes(data[8 * i..8 * i + 8].try_into().unwrap()));
    let step = 2f64.powi(data[24] as i8 as i32);
    let mut mag = 0u16;
    let stars = unshuffle::<RENDER>(&data[HEAD..]).into_iter().map(|b| {
        mag = mag.wrapping_add(u16::from_le_bytes([b[9], b[10]]));
        let steps = |i: usize| u32::from_le_bytes([b[3 * i], b[3 * i + 1], b[3 * i + 2], 0]) as f64;
        (std::array::from_fn(|i| corner[i] + steps(i) * step), mag, [b[11], b[12], b[13], b[14]])
    });
    Ok(stars.collect())
}

/// Builds the two-tier haze set (`haze.json` for Measured & estimated + `haze-all.json` for + Unreliable).
pub fn build_all(dir: &Path, out: &Path, few: usize, jobs: usize) -> Result<()> {
    build(dir, out, few, jobs, &[HazeDistances::Spectrum, HazeDistances::All])
}

/// What is known about the chunks of a page: its number, their light, and the nodes with all that is below them.
type PageNodes = (usize, f64, Vec<(Node, Below)>);

/// Builds the haze for each of these choices of distances. The stars are read once for all of them.
pub fn build(dir: &Path, out: &Path, few: usize, jobs: usize, choices: &[HazeDistances]) -> Result<()> {
    let start = Instant::now();
    let files = ChunkFiles::open(dir)?;
    let (manifest, pages) = (&files.manifest, &files.pages);
    ensure!((1..=MAX_STARS).contains(&few), "--stars is out of range");
    let without_dust = manifest["bands"] == "free";
    let halvings = (0..).take_while(|h| MAX_STARS >> h > few).count();
    let layers_below = halvings.div_ceil(LEVELS_BELOW);
    let mut first_chunks = vec![0u32];
    pages.iter().for_each(|p| first_chunks.push(first_chunks.last().unwrap() + p.chunks as u32));
    let colors: Vec<[f32; 2]> = (0..=255).map(red_and_blue).collect();
    let lights: Vec<f64> = (0..=u16::MAX).map(light_of).collect();

    let max_kind = choices.iter().map(|d| d.max_kind()).max().context("no distances were chosen")?;
    let found = Mutex::new(Vec::new());
    parallel(pages.len(), jobs, |n| {
        let (page, first_chunk) = (&pages[n], first_chunks[n]);
        if page.group >> 4 > max_kind {
            return Ok(());
        }
        let index = zstd::bulk::decompress(&files.read(n, 0)?, CHUNK_ENTRY * page.chunks as usize)?;
        let render = files.read(n, 1)?;
        let mut render = &render[..];
        let (mut nodes, mut stars, mut light) = (Vec::new(), Vec::new(), 0.0);
        for (i, e) in unshuffle::<CHUNK_ENTRY>(&index).into_iter().enumerate() {
            let u16_at = |i: usize| u16::from_le_bytes([e[i], e[i + 1]]);
            let (count, (this, rest)) = (u16_at(16) as usize, render.split_at(u16_at(18) as usize));
            render = rest;
            stars.clear();
            stars.extend(unpack(this, count)?.into_iter().map(|(p, mag, look)| {
                let (mag, color) =
                    if without_dust { (free(mag, look[3]), free_color(look[0], look[2])) } else { (mag, look[0]) };
                Star { p, light: lights[mag as usize], color: colors[color as usize] }
            }));
            light += stars.iter().map(|s| s.light).sum::<f64>();
            let blob = blob_of(&stars);
            let below = halve(&mut stars, blob, few, layers_below);
            let node = Node {
                blob,
                brightest: u16_at(if without_dust { 14 } else { 12 }),
                chunk: Some(first_chunk + i as u32),
                bounds: std::array::from_fn(|side| {
                    std::array::from_fn(|i| {
                        let (a, b) = (page.bounds[0][i], page.bounds[1][i]);
                        a + (b - a) * u16_at(6 * side + 2 * i) as f32 / 65535.0
                    })
                }),
                children: None,
            };
            nodes.push((node, below));
        }
        found.lock().unwrap().push((n, light, nodes));
        Ok(())
    })?;
    let mut found = found.into_inner().unwrap();
    // The same file every time.
    found.sort_unstable_by_key(|f| f.0);
    println!("read all stars: {:.1} s", start.elapsed().as_secs_f64());
    choices.iter().try_for_each(|&dist| write_trees(&files, &found, layers_below, out, jobs, dist))
}

/// Joins the chunks of a choice of distances to trees, and writes them.
fn write_trees(
    files: &ChunkFiles,
    all: &[PageNodes],
    layers_below: usize,
    out: &Path,
    jobs: usize,
    dist: HazeDistances,
) -> Result<()> {
    let start = Instant::now();
    let (manifest, pages) = (&files.manifest, &files.pages);
    let mut found: Vec<&PageNodes> = all.iter().filter(|f| pages[f.0].group >> 4 <= dist.max_kind()).collect();
    // A tree needs two chunks. Only small parts of the sky have bands with one.
    let mut chunks_in = [0; 16];
    found.iter().for_each(|(n, _, nodes)| chunks_in[(pages[*n].group & 15) as usize] += nodes.len());
    found.retain(|(n, ..)| chunks_in[(pages[*n].group & 15) as usize] > 1);
    if found.is_empty() {
        println!(
            "skipping {} ({}): fewer than 2 chunks in every band",
            dist.header_name(),
            dist.label()
        );
        return Ok(());
    }
    let all_light: f64 = found.iter().map(|f| f.1).sum();

    // The first nodes are the chunks.
    let mut bands: BTreeMap<u8, Vec<u32>> = Default::default();
    let (mut arena, mut below): (Vec<Node>, Vec<&Below>) = Default::default();
    for (n, _, nodes) in found {
        for (node, units) in nodes {
            bands.entry(pages[*n].group & 15).or_default().push(arena.len() as u32);
            arena.push(*node);
            below.push(units);
        }
    }
    let tops: Vec<u32> = bands.values_mut().map(|c| join_all(c, &mut arena)).collect();
    println!("joined {} chunks to {} trees: {:.1} s", below.len(), tops.len(), start.elapsed().as_secs_f64());

    let mut above = Vec::new();
    let mut layers = Vec::new();
    let mut chunks = Vec::new();
    let mut nodes = tops.clone();
    while !nodes.is_empty() {
        // Chunks are counted through all layers above them.
        let mut layer = Layer { levels: LEVELS_ABOVE, far: [0, chunks.len()], ..Default::default() };
        let (mut units, mut next) = (Vec::new(), Vec::new());
        for node in nodes {
            let mut far = Vec::new();
            let unit = unit_above(&arena, node, &below, &mut far);
            let num_chunks = far.iter().filter(|f| f.1).count();
            layer.add(unit.pairs.len(), [far.len() - num_chunks, num_chunks]);
            // In the order that `write_page` expects.
            debug_assert_eq!(far_halves(&unit, LEVELS_ABOVE).count(), far.len());
            units.push(unit);
            for (node, is_chunk) in far {
                if is_chunk { chunks.push(node) } else { next.push(node) }
            }
        }
        layers.push(layer);
        above.push(units);
        nodes = next;
    }
    // First unit of each chunk in each layer.
    let mut firsts = Vec::new();
    for l in 0..layers_below {
        let mut layer = Layer { levels: LEVELS_BELOW, ..Default::default() };
        let mut first = Vec::with_capacity(chunks.len());
        for &chunk in &chunks {
            first.push(layer.starts.len());
            below[chunk as usize].layer(l).iter().for_each(|u| layer.add(u.pairs as usize, [u.far as usize, 0]));
        }
        firsts.push(first);
        layers.push(layer);
    }
    let first_below = above.len();
    let mut bases = vec![0usize];
    layers.iter().for_each(|l| bases.push(bases.last().unwrap() + l.pages.len()));
    let num_pages = *bases.last().unwrap();
    ensure!(num_pages <= tree::MAX_PAGES, "{num_pages} pages are too many");
    println!("{num_pages} pages in {} layers: {:.1} s", layers.len(), start.elapsed().as_secs_f64());

    std::fs::create_dir_all(out)?;
    // Until its name is known.
    let folder = out.join("haze-new");
    std::fs::create_dir(&folder).context("cannot make haze-new, which must not exist")?;
    // The first page of each file.
    let mut files: Vec<usize> = Vec::new();
    let mut data_of_file: Vec<u8> = Vec::new();
    let (mut sizes, mut light, mut nodes, mut raw) = (Vec::new(), 0.0, 0, 0);
    // Whether something leads to each pair.
    let mut is_reached = vec![false; num_pages * PAGE_PAIRS];
    let mut reached = tops.len();
    let mut id = FIRST_HASH;
    for batch in (0..num_pages).step_by(BATCH) {
        let count = BATCH.min(num_pages - batch);
        let made = Mutex::new(vec![(Vec::new(), 0.0, 0, 0, Vec::new()); count]);
        parallel(count, jobs, |i| {
            let page = batch + i;
            let l = bases.partition_point(|&b| b <= page) - 1;
            let layer = &layers[l];
            let (range, (_, mut far)) = (layer.units(page - bases[l]), layer.pages[page - bases[l]]);
            let small: Vec<Unit>;
            let units: Vec<&Unit> = if l < first_below {
                above[l][range].iter().collect()
            } else {
                let first = &firsts[l - first_below];
                let mut chunk = first.partition_point(|&f| f <= range.start) - 1;
                small = range
                    .map(|unit| {
                        while first.get(chunk + 1).is_some_and(|&f| f <= unit) {
                            chunk += 1;
                        }
                        let below = below[chunks[chunk] as usize];
                        below.unit(&below.layer(l - first_below)[unit - first[chunk]])
                    })
                    .collect();
                small.iter().collect()
            };
            let pointers: Vec<u32> = units
                .iter()
                .flat_map(|u| far_halves(u, layer.levels))
                .map(|half| {
                    let is_chunk = matches!(half.kind, Kind::Chunk(_));
                    let (target, counter) =
                        if is_chunk { (first_below, &mut far[1]) } else { (l + 1, &mut far[0]) };
                    *counter += 1;
                    layers[target].starts[*counter - 1]
                })
                .collect();
            let data = tree::write_page(&units, layer.levels, &pointers);
            // Read it as the web version does.
            let mut nodes = vec![0; tree::PAGE_BYTES];
            tree::read_page(&data, page as u32, bases[l + 1] as u32, bases[first_below] as u32, &mut nodes)?;
            let (mut light, mut count, mut targets) = (0.0, 0, Vec::new());
            for node in nodes.chunks_exact(tree::NODE) {
                let word = |i: usize| u32::from_le_bytes(node[4 * i..4 * i + 4].try_into().unwrap());
                count += (word(3) != 0) as usize;
                if word(7) & tree::PAIR_MASK == 0 {
                    light += f32::from_bits(word(3)) as f64;
                } else {
                    let target = (word(7) & tree::PAIR_MASK) as usize;
                    if target / PAGE_PAIRS != page {
                        targets.push(target);
                    }
                }
            }
            made.lock().unwrap()[i] = (zstd::bulk::compress(&data, 9)?, light, count, data.len(), targets);
            Ok(())
        })?;
        for (data, l, n, r, targets) in made.into_inner().unwrap() {
            let page = sizes.len();
            // All of the few pages above chunks can share a file. What is below starts new ones.
            let starts_layer = page >= bases[first_below] && bases.contains(&page);
            if files.is_empty() || starts_layer || data_of_file.len() + data.len() > MAX_FILE {
                if let Some(n) = files.len().checked_sub(1) {
                    std::fs::write(folder.join(file_name(n)), &data_of_file)?;
                }
                files.push(page);
                data_of_file.clear();
            }
            data_of_file.extend(&data);
            sizes.push((data.len() as u32).to_le_bytes());
            reached += targets.len();
            for target in targets {
                let is_first = is_reached.get_mut(target).is_some_and(|r| !std::mem::replace(r, true));
                ensure!(is_first, "two pointers lead to the same place");
            }
            id = hash(id, &data);
            (light, nodes, raw) = (light + l, nodes + n, raw + r);
        }
    }
    ensure!(reached == layers.iter().map(|l| l.starts.len()).sum::<usize>(), "a part cannot be reached");
    ensure!((light / all_light - 1.0).abs() < 2e-3, "light was lost: {light} of {all_light}");
    let mut index = Vec::new();
    shuffle(sizes.iter().copied(), &mut index);
    let index = zstd::bulk::compress(&index, 19)?;
    std::fs::write(folder.join(file_name(files.len() - 1)), &data_of_file)?;
    std::fs::write(folder.join("index.bin"), &index)?;
    let bytes: u64 = sizes.iter().map(|&s| u32::from_le_bytes(s) as u64).sum();
    let header = serde_json::json!({
        "format": tree::FORMAT,
        // Of the stars, and of these pages.
        "checksum": manifest["checksum"],
        "id": format!("{id:016x}"),
        "nodes": nodes,
        // First page of each layer, then the end. The first one below chunks is `below_chunks`.
        "layers": bases,
        "below_chunks": first_below,
        // The pairs to start from.
        "tops": layers[0].starts,
        // First page of each file, and bytes of `index.bin`.
        "files": files,
        "index": index.len(),
    });
    let target_folder = out.join(format!("haze-{id:016x}"));
    if target_folder.exists() {
        std::fs::remove_dir_all(&folder)?;
    } else {
        std::fs::rename(&folder, &target_folder).context("cannot rename haze-new")?;
    }
    std::fs::write(out.join(dist.header_name()), serde_json::to_string(&header)?)?;
    println!(
        "[{} -> {}] {} files with {:.1} MB, {:.2} M nodes, {:.2} bytes each ({:.2} before compression), light {:+.3}%: {:.1} s",
        dist.label(),
        dist.header_name(),
        files.len(),
        bytes as f64 / 1e6,
        nodes as f64 / 1e6,
        bytes as f64 / nodes as f64,
        raw as f64 / nodes as f64,
        100.0 * (light / all_light - 1.0),
        start.elapsed().as_secs_f64()
    );
    for (l, w) in bases.windows(2).enumerate() {
        let size: u64 = sizes[w[0]..w[1]].iter().map(|&s| u32::from_le_bytes(s) as u64).sum();
        let below = if l < first_below { "above" } else { "below" };
        println!("  layer {l} ({below} chunks): {} pages, {:.1} MB", w[1] - w[0], size as f64 / 1e6);
    }
    Ok(())
}
