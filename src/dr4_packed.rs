//! Reads Gaia DR4 from the packed files that `dr4-store pack` makes: `render.bin` with what is needed to
//! draw, `detail.bin` with the rest, `index.bin` and `manifest.json`. They are in a local folder, or on a
//! web server (see [`crate::dr4_server`]).
//!
//! Stars are in blocks of up to 8,192, in the order of their cells and then of their brightness. A block can
//! have many cells, and a cell can go on for many blocks. `index.bin` says where each block is, but not
//! which kinds of distances its stars have, nor how far they spread. So the app chooses what to load by
//! [`Dr4Index`], which is made from the files once and can lie next to them as [`OCTREE_FILE`].
//!
//! The newer chunk files of [`crate::dr4_chunks`] need none of that. What reads and downloads blocks also
//! works for them, because each chunk is a block.

use crate::dr4_chunks;
use crate::dr4_store::{is_valid_cell, Dr4Cube, Dr4Version, DETAIL};
use crate::star_files::{self, StarFiles};
use anyhow::{bail, ensure, Context, Result};
use std::ops::Range;

desktop! {
use crate::dr4_chunks::ChunkIndex;
use crate::dr4_source::Dr4Map;
use crate::dr4_store::{
    push_cell, scan_threads, star, BrightStar, CellSummary, Cells, Dr4Distances, Dr4Index,
};
use crate::gaia3d::Star3D;
use rayon::prelude::*;
use std::cell::RefCell;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
}

/// Bytes per star in a block of `render.bin`.
pub const RENDER: usize = 14;
const ENTRY_BYTES: usize = 40;
/// The [`Dr4Index`] of the packed files. The packer does not write it, `--index-dr4` does.
pub const OCTREE_FILE: &str = "octree.bin";

/// The two files with stars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Part {
    Render,
    Detail,
}

impl Part {
    pub const BOTH: [Self; 2] = [Self::Render, Self::Detail];

    pub fn name(self) -> &'static str {
        match self {
            Self::Render => "render",
            Self::Detail => "detail",
        }
    }
}

/// One entry of `index.bin`.
#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Block {
    pub first_cell: u64,
    /// Where it starts in the two files, and its compressed bytes there.
    pub offsets: [u64; 2],
    pub bytes: [u32; 2],
    pub stars: u32,
    /// Absolute magnitude of its brightest star, as stored.
    pub brightest: u32,
}

impl Block {
    pub fn range(&self, part: Part) -> Range<u64> {
        let start = self.offsets[part as usize];
        start..start + self.bytes[part as usize] as u64
    }
}

/// What the app needs from `manifest.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub checksum: u64,
    stars: u64,
    /// Or chunks.
    blocks: u64,
    /// Bytes of the index, the render and the detail files, if these are chunk files.
    chunk_files: Option<[u64; 3]>,
    /// The first page of each render file, and of each detail file. `None` if each is a single file.
    firsts: Option<[Vec<u32>; 2]>,
}

impl Manifest {
    pub fn read(manifest: &[u8]) -> Result<Self> {
        let manifest: serde_json::Value =
            serde_json::from_slice(manifest).context("manifest.json is damaged")?;
        let number = |v: &serde_json::Value| v.as_u64().context("manifest.json lacks a number");
        let checksum = manifest["checksum"].as_str().and_then(|s| u64::from_str_radix(s, 16).ok());
        let checksum = checksum.context("manifest.json has no checksum")?;
        if let Some(format) = manifest["format"].as_str() {
            let firsts = match format {
                dr4_chunks::FORMAT => {
                    let list = |name: &str| serde_json::from_value(manifest["files"][name].clone());
                    Some([list("render")?, list("detail")?])
                }
                dr4_chunks::UNCUT_FORMAT => None,
                _ => bail!("the DR4 files have the unknown format {format}"),
            };
            let [stars, blocks, index, render, detail] =
                ["stars", "chunks", "index_bytes", "render_bytes", "detail_bytes"].map(|n| number(&manifest[n]));
            let (blocks, chunk_files) = (blocks?, Some([index?, render?, detail?]));
            ensure!(blocks < 1 << 26, "manifest.json has too many chunks");
            return Ok(Self { checksum, stars: stars?, blocks, chunk_files, firsts });
        }
        for (record, bytes) in [("render_record", RENDER), ("detail_record", DETAIL)] {
            let found = number(&manifest[record]["bytes"])?;
            ensure!(found == bytes as u64, "the packed files have the unknown layout {record} {found}");
        }
        let (stars, blocks) = (number(&manifest["stars"])?, number(&manifest["blocks"])?);
        ensure!(blocks < 1 << 26, "manifest.json has too many blocks");
        Ok(Self { checksum, stars, blocks, chunk_files: None, firsts: None })
    }

    /// Path of one of the files that belong to it.
    pub fn path(&self, file: &str) -> String {
        if self.has_versioned_names() { star_files::folder(self.checksum) + file } else { file.to_string() }
    }

    /// Whether the names of the other files say which version they are.
    pub fn has_versioned_names(&self) -> bool {
        self.firsts.is_some()
    }

    /// The index, the render and the detail files, given the bytes of each page in them.
    pub fn star_files(&self, pages: impl Iterator<Item = [u32; 3]> + Clone) -> Result<[StarFiles; 3]> {
        let single = |list: &str, i: usize| {
            StarFiles::single(self.path(&format!("{list}.bin")), self.chunk_files.map_or(0, |bytes| bytes[i]))
        };
        let index = single("index", 0);
        let Some([render, detail]) = &self.firsts else {
            return Ok([index, single("render", 1), single("detail", 2)]);
        };
        let folder = star_files::folder(self.checksum);
        let cut = |list: &str, firsts: &[u32], i: usize| {
            StarFiles::cut(&folder, list, firsts, pages.clone().map(|p| p[i] as u64))
        };
        Ok([index, cut("render", render, 1)?, cut("detail", detail, 2)?])
    }

    pub fn has_chunks(&self) -> bool {
        self.chunk_files.is_some()
    }

    /// Whether these are the numbers of stars and chunks, and the sizes of the chunk files.
    pub fn is_about(&self, stars: u64, chunks: u64, bytes: [u64; 3]) -> bool {
        (self.stars, self.blocks, self.chunk_files) == (stars, chunks, Some(bytes))
    }

    pub fn version(&self) -> Dr4Version {
        if self.has_chunks() {
            return Dr4Version::Chunks { checksum: self.checksum, stars: self.stars, chunks: self.blocks };
        }
        Dr4Version::Packed { checksum: self.checksum, stars: self.stars, blocks: self.blocks }
    }

    /// Size of `index.bin`.
    pub fn index_bytes(&self) -> u64 {
        self.chunk_files.map_or(self.blocks * ENTRY_BYTES as u64, |[index, ..]| index)
    }
}

/// `manifest.json` and `index.bin`.
#[derive(Debug, Clone, PartialEq)]
pub struct Contents {
    pub version: Dr4Version,
    pub checksum: u64,
    /// Offsets count through all files of a [`Part`].
    pub blocks: Vec<Block>,
    pub files: [StarFiles; 2],
}

impl Contents {
    pub fn read(manifest: &Manifest, index: &[u8]) -> Result<Self> {
        ensure!(
            index.len() as u64 == manifest.index_bytes(),
            "index.bin does not have the {} blocks of manifest.json",
            manifest.blocks
        );
        let blocks: Vec<Block> = index
            .chunks_exact(ENTRY_BYTES)
            .map(|e| {
                let u64_at = |i: usize| u64::from_le_bytes(e[i..i + 8].try_into().unwrap());
                let u32_at = |i: usize| u32::from_le_bytes(e[i..i + 4].try_into().unwrap());
                Block {
                    first_cell: u64_at(0),
                    offsets: [u64_at(8), u64_at(16)],
                    bytes: [u32_at(24), u32_at(28)],
                    stars: u32_at(32),
                    brightest: u32_at(36),
                }
            })
            .collect();
        let follows = |a: &Block, b: &Block| {
            a.first_cell <= b.first_cell && Part::BOTH.iter().all(|&p| a.range(p).end == b.range(p).start)
        };
        // Limits, so that a damaged file cannot ask for huge amounts of memory.
        let sane = |b: &Block| {
            (1..=1 << 20).contains(&b.stars)
                && b.bytes.iter().all(|&n| n <= 1 << 26)
                && is_valid_cell(b.first_cell)
        };
        ensure!(
            blocks.iter().all(sane)
                && blocks.windows(2).all(|w| follows(&w[0], &w[1]))
                && blocks.first().is_none_or(|b| b.offsets == [0, 0])
                && blocks.iter().map(|b| b.stars as u64).sum::<u64>() == manifest.stars,
            "index.bin is damaged"
        );
        let files = Part::BOTH.map(|part| {
            let bytes = blocks.last().map_or(0, |b| b.range(part).end);
            StarFiles::single(format!("{}.bin", part.name()), bytes)
        });
        Ok(Self { version: manifest.version(), checksum: manifest.checksum, blocks, files })
    }

    /// The same for chunk files. All pages of the index have to be loaded.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn of_chunks(manifest: &Manifest, index: &dr4_chunks::ChunkIndex) -> Self {
        let mut offsets = [0u64; 2];
        let blocks = index.chunks().map(|(cube, chunk)| {
            let bytes = chunk.bytes.map(u32::from);
            let block = Block { first_cell: cube.first, offsets, bytes, stars: chunk.stars as u32, brightest: 0 };
            (0..2).for_each(|i| offsets[i] += bytes[i] as u64);
            block
        });
        let [_, render, detail] = index.files.clone();
        Self {
            version: manifest.version(),
            checksum: manifest.checksum,
            blocks: blocks.collect(),
            files: [render, detail],
        }
    }

    fn has_chunks(&self) -> bool {
        matches!(self.version, Dr4Version::Chunks { .. })
    }

    /// Check that a compressed block is what the index says, before it is kept.
    pub fn check_block(&self, block: usize, part: Part, data: &[u8]) -> Result<()> {
        let block = &self.blocks[block];
        let stars = block.stars as usize;
        match (part, self.has_chunks()) {
            (Part::Render, true) => dr4_chunks::ChunkStars::new(data, stars).map(drop),
            (Part::Detail, true) => dr4_chunks::unpack_details(data, stars).map(drop),
            (Part::Render, false) => RenderBlock::new(data, block).map(drop),
            (Part::Detail, false) => detail_block(data, block).map(drop),
        }
    }

    /// Where neighbouring blocks are, counted through all files of this part.
    pub fn range(&self, part: Part, blocks: Range<usize>) -> Range<u64> {
        let blocks = &self.blocks[blocks];
        let start = blocks.first().map_or(0, |b| b.range(part).start);
        start..blocks.last().map_or(start, |b| b.range(part).end)
    }

    /// The blocks that may have stars of a cube. A cell can go on in several blocks, and the first star of a
    /// cube is mostly in the middle of one.
    pub fn blocks_of(&self, cube: Dr4Cube) -> Range<usize> {
        if let Some(chunk) = cube.chunk_number() {
            return chunk as usize..chunk as usize + 1;
        }
        let end = self.blocks.partition_point(|b| b.first_cell <= cube.last());
        let start = self.blocks.partition_point(|b| b.first_cell < cube.first);
        start.saturating_sub(1)..end
    }
}

desktop! {
/// Where the compressed blocks come from.
pub trait ReadBlocks: Send + Sync {
    /// The bytes of neighbouring blocks, one after the other.
    fn read(&self, contents: &Contents, part: Part, blocks: Range<usize>) -> Result<Vec<u8>>;
}

/// The whole index of chunk files.
pub fn read_chunk_index(manifest: &Manifest, root: &[u8], index: &[u8]) -> Result<ChunkIndex> {
    let mut chunks = ChunkIndex::read(manifest, root)?;
    ensure!(index.len() as u64 == manifest.index_bytes(), "index.bin has the wrong size");
    let unpack = |i: usize| {
        let range = chunks.pages[i].range();
        chunks.unpack_page(i, &index[range.start as usize..range.end as usize])
    };
    let pages: Vec<Vec<u8>> = (0..chunks.pages.len()).into_par_iter().map(unpack).collect::<Result<_>>()?;
    pages.iter().enumerate().try_for_each(|(i, page)| chunks.set_page(i, page))?;
    Ok(chunks)
}

/// The packed files in a local folder.
pub struct Folder {
    files: [Vec<File>; 2],
}

impl Folder {
    /// Open a folder and read its list of blocks.
    pub fn open(dir: &Path) -> Result<(Self, Contents, Option<ChunkIndex>)> {
        Self::open_parts(dir, &Part::BOTH)
    }

    /// The same without the detail files, which may be missing then. Nothing can be read from them.
    pub fn open_to_draw(dir: &Path) -> Result<(Self, Contents, Option<ChunkIndex>)> {
        Self::open_parts(dir, &[Part::Render])
    }

    fn open_parts(dir: &Path, parts: &[Part]) -> Result<(Self, Contents, Option<ChunkIndex>)> {
        ensure!(dir.is_dir(), "{} does not exist", dir.display());
        let path = |name: &str| dir.join(name);
        let read = |name: &str| {
            std::fs::read(path(name)).with_context(|| format!("cannot read {}", path(name).display()))
        };
        let manifest = Manifest::read(&read("manifest.json")?)?;
        let index = read(&manifest.path("index.bin"))?;
        let (contents, chunks) = if manifest.has_chunks() {
            let index = read_chunk_index(&manifest, &read(&manifest.path(dr4_chunks::ROOT_FILE))?, &index)?;
            (Contents::of_chunks(&manifest, &index), Some(index))
        } else {
            (Contents::read(&manifest, &index)?, None)
        };
        let files = Self::of_known(dir, &contents, parts)?;
        Ok((files, contents, chunks))
    }

    /// The files of these parts in a folder that has this version.
    pub fn of_known(dir: &Path, contents: &Contents, parts: &[Part]) -> Result<Self> {
        let open_file = |(name, wanted): (&str, u64)| -> Result<File> {
            let path = dir.join(name);
            let file = File::open(&path).with_context(|| format!("cannot read {}", path.display()))?;
            let size = file.metadata()?.len();
            ensure!(size == wanted, "{} has {size} bytes instead of {wanted}", path.display());
            Ok(file)
        };
        let open = |part: Part| -> Result<Vec<File>> {
            let files = contents.files[part as usize].iter().filter(|_| parts.contains(&part));
            files.map(open_file).collect()
        };
        Ok(Self { files: [open(Part::Render)?, open(Part::Detail)?] })
    }
}

impl ReadBlocks for Folder {
    fn read(&self, contents: &Contents, part: Part, blocks: Range<usize>) -> Result<Vec<u8>> {
        let range = contents.range(part, blocks);
        let mut out = vec![0; (range.end - range.start) as usize];
        let mut left = &mut out[..];
        for piece in contents.files[part as usize].pieces(range) {
            let (this, others) = left.split_at_mut((piece.range.end - piece.range.start) as usize);
            let file = self.files[part as usize].get(piece.number).with_context(|| format!("{} is not open", piece.path))?;
            read_exact_at(file, this, piece.range.start)
                .with_context(|| format!("cannot read {}", piece.path))?;
            left = others;
        }
        Ok(out)
    }
}

/// Read from a place in a file that other threads read at the same time.
fn read_exact_at(file: &File, out: &mut [u8], at: u64) -> std::io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_exact_at(file, out, at);
    #[cfg(windows)]
    {
        let mut done = 0;
        while done < out.len() {
            match std::os::windows::fs::FileExt::seek_read(file, &mut out[done..], at + done as u64)? {
                0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                n => done += n,
            }
        }
        Ok(())
    }
}

fn decompress(data: &[u8], limit: usize) -> Result<Vec<u8>> {
    thread_local! {
        static DECOMPRESSOR: RefCell<Option<zstd::bulk::Decompressor<'static>>> = const { RefCell::new(None) };
    }
    DECOMPRESSOR.with_borrow_mut(|slot| {
        if slot.is_none() {
            *slot = Some(zstd::bulk::Decompressor::new()?);
        }
        Ok(slot.as_mut().unwrap().decompress(data, limit)?)
    })
}
} // desktop!

#[cfg(target_arch = "wasm32")]
use crate::web::decompress;

/// A decompressed block of `render.bin`. Its columns stay as they are, because often only a few of its cells
/// are needed.
pub struct RenderBlock {
    data: Vec<u8>,
    runs: usize,
    stars: usize,
}

impl RenderBlock {
    pub fn new(compressed: &[u8], block: &Block) -> Result<Self> {
        let stars = block.stars as usize;
        let data = decompress(compressed, 4 + stars * (12 + RENDER))?;
        ensure!(data.len() >= 4, "a block is damaged");
        let runs = u32::from_le_bytes(data[..4].try_into().unwrap()) as usize;
        ensure!((1..=stars).contains(&runs), "a block is damaged");
        let out = Self { data, runs, stars };
        ensure!(
            out.data.len() == 4 + runs * 12 + stars * RENDER
                && out.runs().map(|(_, r)| r.len()).sum::<usize>() == stars
                && out.runs().next().is_some_and(|(cell, _)| cell == block.first_cell)
                && out.runs().all(|(cell, _)| is_valid_cell(cell)),
            "a block does not match index.bin"
        );
        Ok(out)
    }

    /// The cells in this block, and which of its stars they have.
    pub fn runs(&self) -> impl Iterator<Item = (u64, Range<usize>)> + '_ {
        let mut at = 0;
        self.data[4..4 + self.runs * 12].chunks_exact(12).map(move |h| {
            let stars = u32::from_le_bytes(h[8..].try_into().unwrap()) as usize;
            let run = at..at + stars;
            at = run.end;
            (u64::from_le_bytes(h[..8].try_into().unwrap()), run)
        })
    }

    /// One of the 14 bytes of all stars.
    #[inline]
    fn column(&self, byte: usize) -> &[u8] {
        let start = 4 + self.runs * 12 + byte * self.stars;
        &self.data[start..start + self.stars]
    }

    pub fn columns(&self) -> [&[u8]; RENDER] {
        std::array::from_fn(|b| self.column(b))
    }
}

/// Calls `found` with number and magnitude of the stars in a run. The files have the step from one to the next.
#[inline]
pub fn for_each_mag(columns: &[&[u8]; RENDER], run: Range<usize>, mut found: impl FnMut(usize, u16)) {
    let mut mag = 0u16;
    for i in run {
        mag = mag.wrapping_add(u16::from_le_bytes([columns[8][i], columns[9][i]]));
        found(i, mag);
    }
}

pub fn detail_block(compressed: &[u8], block: &Block) -> Result<Vec<u8>> {
    let bytes = block.stars as usize * DETAIL;
    let data = decompress(compressed, bytes)?;
    ensure!(data.len() == bytes, "a block does not match index.bin");
    Ok(data)
}

/// Write a block like the packer does. The stars are sorted by cell and magnitude, and their records have the
/// magnitude itself.
#[cfg(test)]
pub fn encode_render_block(stars: &[(u64, [u8; RENDER])], level: i32) -> Result<Vec<u8>> {
    let runs: Vec<_> = stars.chunk_by(|a, b| a.0 == b.0).collect();
    let mut out = (runs.len() as u32).to_le_bytes().to_vec();
    for run in &runs {
        out.extend(run[0].0.to_le_bytes());
        out.extend((run.len() as u32).to_le_bytes());
    }
    let mut steps = Vec::with_capacity(stars.len());
    for run in &runs {
        let mut last = 0;
        for (_, star) in *run {
            let mut star = *star;
            let mag = u16::from_le_bytes([star[8], star[9]]);
            star[8..10].copy_from_slice(&(mag - last).to_le_bytes());
            last = mag;
            steps.push(star);
        }
    }
    (0..RENDER).for_each(|b| out.extend(steps.iter().map(|s| s[b])));
    Ok(zstd::bulk::compress(&out, level)?)
}

desktop! {
/// The packed files, wherever they are.
pub struct Packed {
    pub contents: Arc<Contents>,
    source: Box<dyn ReadBlocks>,
}

impl Packed {
    pub fn new(contents: Arc<Contents>, source: Box<dyn ReadBlocks>) -> Self {
        Self { contents, source }
    }

    #[cfg(test)]
    pub fn load(&self, cube: Dr4Cube, distances: Dr4Distances) -> Result<Vec<Star3D>> {
        self.load_as(cube, distances, false)
    }

    /// Stars of a cube with the chosen kinds of distances. Only chunk files can be read `without_dust`.
    pub fn load_as(&self, cube: Dr4Cube, distances: Dr4Distances, without_dust: bool) -> Result<Vec<Star3D>> {
        let blocks = self.contents.blocks_of(cube);
        let render = self.source.read(&self.contents, Part::Render, blocks.clone())?;
        let detail = self.source.read(&self.contents, Part::Detail, blocks.clone())?;
        if cube.chunk_number().is_some() {
            // The index leaves out the ones with other kinds of distances.
            let stars = self.contents.blocks[blocks.start].stars as usize;
            return dr4_chunks::load(&render, &detail, stars, without_dust);
        }
        let (mut render, mut detail) = (&render[..], &detail[..]);
        let mut stars = Vec::new();
        for block in &self.contents.blocks[blocks] {
            let (r, rest) = render.split_at(block.bytes[0] as usize);
            render = rest;
            let (d, rest) = detail.split_at(block.bytes[1] as usize);
            detail = rest;
            let r = RenderBlock::new(r, block)?;
            let columns = r.columns();
            // Not needed if the cube starts right after this block.
            let mut details = None;
            for (key, run) in r.runs().filter(|(key, _)| (cube.first..=cube.last()).contains(key)) {
                if details.is_none() {
                    details = Some(detail_block(d, block)?);
                }
                let details = details.as_ref().unwrap();
                let (origin, size) = Dr4Cube { first: key, level: 0 }.origin_and_size();
                for_each_mag(&columns, run, |i, mag| {
                    if distances.include(columns[11][i]) {
                        let mut record: [u8; RENDER] = std::array::from_fn(|b| columns[b][i]);
                        record[8..10].copy_from_slice(&mag.to_le_bytes());
                        let detail: [u8; DETAIL] = std::array::from_fn(|b| details[b * r.stars + i]);
                        stars.push(star(&record, &detail, origin, size));
                    }
                });
            }
        }
        Ok(stars)
    }

    /// What there is to draw of neighboring chunks, one after the other.
    pub fn each_chunk(&self, chunks: Range<usize>, mut found: impl FnMut(&dr4_chunks::ChunkStars)) -> Result<()> {
        let data = self.source.read(&self.contents, Part::Render, chunks.clone())?;
        let mut left = &data[..];
        for block in &self.contents.blocks[chunks] {
            let (this, rest) = left.split_at(block.bytes[0] as usize);
            left = rest;
            found(&dr4_chunks::ChunkStars::new(this, block.stars as usize)?);
        }
        Ok(())
    }

    /// The same with their unpacked details, see [`dr4_chunks::detail_of`], but only of those chunks whose details
    /// and number of stars are `wanted`. The others take much less time.
    pub fn each_chunk_with_details(
        &self,
        chunks: Range<usize>,
        wanted: impl Fn(&[u8], usize) -> bool,
        mut found: impl FnMut(&dr4_chunks::ChunkStars, &[u8]),
    ) -> Result<()> {
        let data = self.source.read(&self.contents, Part::Detail, chunks.clone())?;
        let mut left = &data[..];
        let mut chosen = Vec::new();
        for (chunk, block) in chunks.clone().zip(&self.contents.blocks[chunks]) {
            let (this, rest) = left.split_at(block.bytes[1] as usize);
            left = rest;
            let details = dr4_chunks::unpack_details(this, block.stars as usize)?;
            if wanted(&details, block.stars as usize) {
                chosen.push((chunk, details));
            }
        }
        for run in chosen.chunk_by(|a, b| a.0 + 1 == b.0) {
            let mut details = run.iter().map(|(_, details)| details);
            self.each_chunk(run[0].0..run[run.len() - 1].0 + 1, |stars| found(stars, details.next().unwrap()))?;
        }
        Ok(())
    }

    /// Look at every star once, to choose later which cubes to load. `progress` counts the stars.
    pub fn make_index(&self, progress: &AtomicU64) -> Result<Dr4Index> {
        /// Blocks to read at once.
        const BLOCKS: usize = 32;
        let starts: Vec<usize> = (0..self.contents.blocks.len()).step_by(BLOCKS).collect();
        let parts: Vec<(Cells, Vec<BrightStar>)> = scan_threads()?.install(|| {
            let scan = |&start: &usize| {
                self.scan(start..(start + BLOCKS).min(self.contents.blocks.len()), progress)
            };
            starts.par_iter().map(scan).collect::<Result<_>>()
        })?;
        let (mut cells, mut bright): (Cells, Vec<BrightStar>) = Default::default();
        for (more, found) in parts {
            // The first cell may go on from the last block.
            more.into_iter().for_each(|cell| push_cell(&mut cells, cell));
            bright.extend(found);
        }
        ensure!(cells.windows(2).all(|w| w[0].0 < w[1].0), "the packed files are not in order");
        Ok(Dr4Index::from_cells(self.contents.version, &cells, bright))
    }

    fn scan(&self, blocks: Range<usize>, progress: &AtomicU64) -> Result<(Cells, Vec<BrightStar>)> {
        let data = self.source.read(&self.contents, Part::Render, blocks.clone())?;
        let mut data = &data[..];
        let (mut cells, mut bright): (Cells, Vec<BrightStar>) = Default::default();
        for block in &self.contents.blocks[blocks] {
            let (r, rest) = data.split_at(block.bytes[0] as usize);
            data = rest;
            let r = RenderBlock::new(r, block)?;
            let columns = r.columns();
            for (key, run) in r.runs() {
                let mut cell = CellSummary::new(key);
                for_each_mag(&columns, run, |i, mag| {
                    let position = || -> [u8; 8] { std::array::from_fn(|b| columns[b][i]) };
                    cell.add(mag, columns[11][i], position, &mut bright);
                });
                cell.finish(&mut cells);
            }
            progress.fetch_add(block.stars as u64, Ordering::Relaxed);
        }
        Ok((cells, bright))
    }
}

/// Where the index of a version of the packed files is kept, if there is none next to them.
pub fn own_index_path(cache_dir: &Path, checksum: u64) -> PathBuf {
    cache_dir.join(format!("dr4_octree_{checksum:016x}.bin"))
}

/// Open a folder with packed files. Their index is read from there, or from the app's own folder, or made.
pub fn open_folder(dir: &Path, cache_dir: &Path, progress: &AtomicU64) -> Result<(Packed, Dr4Map)> {
    let (folder, contents, chunks) = Folder::open(dir)?;
    let packed = Packed::new(Arc::new(contents), Box::new(folder));
    if let Some(index) = chunks {
        return Ok((packed, Dr4Map::Chunks(index)));
    }
    let own = own_index_path(cache_dir, packed.contents.checksum);
    let known = [&dir.join(OCTREE_FILE), &own]
        .into_iter()
        .find_map(|file| Dr4Index::read(file, packed.contents.version));
    let index = match known {
        Some(index) => index,
        None => {
            let index = packed.make_index(progress)?;
            index.save(&own)?;
            index
        }
    };
    Ok((packed, Dr4Map::Octree(index)))
}

/// `--index-dr4`: write the index next to the packed files, for a server that will have them.
pub fn write_octree(dir: &Path, cache_dir: &Path) -> Result<()> {
    let (_, Dr4Map::Octree(index)) = open_folder(dir, cache_dir, &AtomicU64::new(0))? else {
        anyhow::bail!("{} has chunk files, which need no {OCTREE_FILE}", dir.display());
    };
    let file = dir.join(OCTREE_FILE);
    index.save(&file)?;
    println!("{} is ready. A server needs it next to the other files.", file.display());
    Ok(())
}
} // desktop!

/// Write [`crate::dr4_store::test_stars`] like the packer does, but with smaller blocks, so that some cells
/// have several of them.
#[cfg(test)]
pub fn write_test_files(dir: &Path) -> Vec<Star3D> {
    let (fragments, stars) = crate::dr4_store::test_stars(RENDER);
    let mut records: Vec<(u64, [u8; RENDER], [u8; DETAIL])> = Vec::new();
    for ((cell, _), (render, detail)) in &fragments {
        let details = detail.chunks_exact(DETAIL);
        let both = render.chunks_exact(RENDER).zip(details);
        records.extend(both.map(|(r, d)| (*cell, r.try_into().unwrap(), d.try_into().unwrap())));
    }
    let mag = |r: &[u8; RENDER]| u16::from_le_bytes([r[8], r[9]]);
    records.sort_by_key(|(cell, r, _)| (*cell, mag(r)));
    let (mut render, mut detail, mut index) = (Vec::new(), Vec::new(), Vec::new());
    let blocks = records.chunks(700);
    let num_blocks = blocks.len();
    for block in blocks {
        let stars: Vec<_> = block.iter().map(|(cell, r, _)| (*cell, *r)).collect();
        let r = encode_render_block(&stars, 3).unwrap();
        let mut d = Vec::new();
        (0..DETAIL).for_each(|b| d.extend(block.iter().map(|(_, _, s)| s[b])));
        let d = zstd::bulk::compress(&d, 3).unwrap();
        index.extend(block[0].0.to_le_bytes());
        index.extend((render.len() as u64).to_le_bytes());
        index.extend((detail.len() as u64).to_le_bytes());
        let brightest = block.iter().map(|(_, r, _)| mag(r) as u32).min().unwrap();
        for n in [r.len() as u32, d.len() as u32, block.len() as u32, brightest] {
            index.extend(n.to_le_bytes());
        }
        render.extend(r);
        detail.extend(d);
    }
    let manifest = serde_json::json!({
        "stars": records.len(), "blocks": num_blocks, "checksum": "00000000000000ab",
        "render_record": {"bytes": RENDER}, "detail_record": {"bytes": DETAIL},
    });
    std::fs::create_dir_all(dir).unwrap();
    let files =
        [("render.bin", render), ("detail.bin", detail), ("index.bin", index), ("manifest.json", manifest.to_string().into())];
    for (name, data) in files {
        std::fs::write(dir.join(name), data).unwrap();
    }
    stars
}

/// The same stars as chunk files.
#[cfg(test)]
pub fn write_test_chunks(dir: &Path) -> Vec<Star3D> {
    write_test_chunks_as(dir, false, true)
}

/// Chunk files as they were before they were cut.
#[cfg(test)]
pub fn write_uncut_test_chunks(dir: &Path) -> Vec<Star3D> {
    write_test_chunks_as(dir, false, false)
}

/// The same stars in both orders.
#[cfg(test)]
pub fn write_both_test_chunks(dir: &Path, folders: [&str; 2]) -> Vec<Star3D> {
    write_test_chunks_as(&dir.join(folders[1]), true, true);
    write_test_chunks_as(&dir.join(folders[0]), false, true)
}

#[cfg(test)]
fn write_files(dir: &Path, files: Vec<(String, Vec<u8>)>) {
    for (name, data) in files {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, data).unwrap();
    }
}

#[cfg(test)]
fn write_test_chunks_as(dir: &Path, dust_free: bool, is_cut: bool) -> Vec<Star3D> {
    let (records, stars) = test_records();
    write_files(dir, dr4_chunks::test_files(&records, dust_free, is_cut));
    stars
}

/// Chunk files that also have these stars of `src/bright_stars.rs`, at wrong distances and with all kinds of them. Returns
/// how many stars there are.
#[cfg(test)]
pub fn write_test_chunks_with(dir: &Path, listed: &[Star3D]) -> usize {
    let (mut records, _) = test_records();
    for (i, s) in listed.iter().enumerate() {
        let position = s.pos().normalize().scale([150.0, 400.0, 1500.0][i / 3 % 3]);
        let mag = ((s.g_mag as f64 - 5.0 * position.norm().log10() + 25.0) * 1000.0).round() as u16;
        let mut r = [255; RENDER];
        r[8..10].copy_from_slice(&mag.to_le_bytes());
        (r[10], r[11]) = (80, ((i % 3 + 1) as u8) << 6);
        let mut d = [0; DETAIL];
        d[..8].copy_from_slice(&s.catalog_id.to_le_bytes());
        d[10..12].copy_from_slice(&((s.g_mag * 1000.0).round() as u16).to_le_bytes());
        records.push((position, r, d));
    }
    write_files(dir, dr4_chunks::test_files(&records, false, true));
    records.len()
}

#[cfg(test)]
type TestRecord = (crate::wcs::Vec3, [u8; RENDER], [u8; DETAIL]);

#[cfg(test)]
fn test_records() -> (Vec<TestRecord>, Vec<Star3D>) {
    let (fragments, stars) = crate::dr4_store::test_stars(RENDER);
    let mut records: Vec<TestRecord> = Vec::new();
    for ((cell, _), (render, detail)) in &fragments {
        let (origin, size) = Dr4Cube { first: *cell, level: 0 }.origin_and_size();
        for (r, d) in render.chunks_exact(RENDER).zip(detail.chunks_exact(DETAIL)) {
            let position = crate::dr4_store::position(r, origin, size);
            let mut r: [u8; RENDER] = r.try_into().unwrap();
            // No estimate, no dust, and more and more of it.
            [r[12], r[13]] = [[255, 255], [15, 8], [24, 14], [60, 40], [150, 130]][records.len() * 7 % 5];
            records.push((position, r, d.try_into().unwrap()));
        }
    }
    (records, stars)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dr4_store::{load_cube, write_test_store_as, LAYOUTS};

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dr4_packed_{}_{}", name, std::process::id()));
        // An earlier run may have left files, and process IDs are used again.
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn open_octree(files: &Path, cache: &Path, looked_at: &AtomicU64) -> (Packed, Dr4Index) {
        match open_folder(files, cache, looked_at).unwrap() {
            (packed, Dr4Map::Octree(index)) => (packed, index),
            _ => panic!("not packed files"),
        }
    }

    fn sorted(mut stars: Vec<Star3D>) -> Vec<Star3D> {
        stars.sort_by_key(|s| s.catalog_id);
        stars
    }

    #[test]
    fn test_packed_files_have_the_same_stars_as_the_store() {
        let dir = folder("same");
        let (store, files) = (dir.join("stars.db"), dir.join("packed"));
        write_test_store_as(&store, LAYOUTS[1]);
        let stars = write_test_files(&files);
        let looked_at = AtomicU64::new(0);
        let wanted = Dr4Index::open_sqlite(&store, &dir.join("index.bin"), &looked_at).unwrap();
        let (packed, index) = open_octree(&files, &dir, &AtomicU64::new(0));
        assert!(index.has_same_cubes(&wanted));
        let blocks = &packed.contents.blocks;
        assert!(blocks.windows(2).any(|w| w[0].first_cell == w[1].first_cell), "a cell has several blocks");
        let cubes = index.random_cubes(10_000);
        assert!(cubes.len() > 100);
        for cube in cubes {
            for d in Dr4Distances::CHOICES {
                let loaded = packed.load(cube, d).unwrap();
                assert_eq!(loaded.len() as u64, index.stars_in(cube, d));
                assert!(sorted(loaded) == sorted(load_cube(&store, cube, 5, d).unwrap()), "{cube:?}");
            }
        }
        for tier in 0..11 {
            let whole = Dr4Cube { first: tier << 57, level: 19 };
            let loaded = packed.load(whole, Dr4Distances::All).unwrap().len();
            assert_eq!(loaded, load_cube(&store, whole, 5, Dr4Distances::All).unwrap().len());
        }
        assert_eq!(stars.len(), 60_000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_index_is_made_once_or_read_from_next_to_the_files() {
        let dir = folder("once");
        let files = dir.join("packed");
        write_test_files(&files);
        let open = |cache: &str| {
            let looked_at = AtomicU64::new(0);
            let (_, index) = open_octree(&files, &dir.join(cache), &looked_at);
            (index, looked_at.into_inner())
        };
        let (first, looked_at) = open("a");
        assert_eq!(looked_at, 60_000);
        assert_eq!(open("a"), (first.clone(), 0));
        assert_eq!(open("b"), (first.clone(), 60_000));
        write_octree(&files, &dir.join("a")).unwrap();
        assert_eq!(open("c"), (first.clone(), 0));
        // The one of other files is not used.
        let other = Dr4Version::Packed { checksum: 5, stars: 60_000, blocks: 86 };
        let mut old = first.clone();
        old.version = other;
        old.save(&files.join(OCTREE_FILE)).unwrap();
        assert_eq!(open("d"), (first, 60_000));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_cut_chunk_files_have_the_same_stars_as_uncut_ones() {
        let dir = folder("cut");
        write_uncut_test_chunks(&dir.join("uncut"));
        write_test_chunks(&dir.join("cut"));
        let open = |name: &str| match open_folder(&dir.join(name), &dir, &AtomicU64::new(0)).unwrap() {
            (packed, Dr4Map::Chunks(index)) => (packed, index),
            _ => panic!("not chunk files"),
        };
        let ((uncut, _), (cut, index)) = (open("uncut"), open("cut"));
        assert_eq!(uncut.contents.blocks, cut.contents.blocks);
        assert_eq!(uncut.contents.version, cut.contents.version);
        for part in Part::BOTH {
            let sizes: Vec<u64> = cut.contents.files[part as usize].iter().map(|f| f.1).collect();
            assert!(sizes.len() > 3, "{sizes:?}");
            assert_eq!(uncut.contents.files[part as usize].bytes(), sizes.iter().sum::<u64>());
            // Also across the ends of files.
            let blocks = cut.contents.blocks.len();
            for from in (0..blocks).step_by(40) {
                let run = from..(from + 64).min(blocks);
                let read = |p: &Packed| p.source.read(&p.contents, part, run.clone()).unwrap();
                assert!(read(&uncut) == read(&cut), "{run:?}");
            }
        }
        for (cube, _) in index.chunks() {
            let load = |p: &Packed| format!("{:?}", p.load(cube, Dr4Distances::All).unwrap());
            assert_eq!(load(&uncut), load(&cut));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_damaged_files_are_reported() {
        let dir = folder("damaged");
        let error = |what: &str| {
            let error = open_folder(&dir, &dir.join("cache"), &AtomicU64::new(0)).err();
            format!("{:#}", error.unwrap_or_else(|| panic!("{what} is not noticed")))
        };
        assert!(error("no folder").contains("does not exist"));
        for (file, damage, expected) in [
            ("manifest.json", (|d| d.truncate(20)) as fn(&mut Vec<u8>), "manifest.json is damaged"),
            ("index.bin", |d| d.truncate(400), "index.bin does not have"),
            ("index.bin", |d| d[8] = 1, "index.bin is damaged"),
            ("index.bin", |d| d[7] = 0xff, "index.bin is damaged"),
            ("render.bin", |d| d.truncate(1_000), "render.bin has 1000 bytes"),
            ("render.bin", |d| d[..300].fill(0), ""),
        ] {
            write_test_files(&dir);
            let path = dir.join(file);
            let mut data = std::fs::read(&path).unwrap();
            damage(&mut data);
            std::fs::write(&path, data).unwrap();
            let found = error(file);
            assert!(found.contains(expected), "{found}");
        }
        std::fs::remove_file(dir.join("detail.bin")).unwrap();
        assert!(error("a missing file").contains("detail.bin"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
