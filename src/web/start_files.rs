//! Small files that the web version reads before anything else. They lie next to the page, and
//! `--export-web` makes them from the packed files of Gaia DR4 (see [`crate::dr4_packed`]).
//!
//! `index.bin` and `octree.bin` together are 19 MB, and even a view of the night sky from Earth needs 120 MB
//! of `render.bin`, because each cube has a few stars that are bright from here among thousands that are
//! not. So there are:
//!
//! - `cubes.bin`: both indexes in a compact form, without what only `detail.bin` needs.
//! - `details.bin`: that part, for the first time that a star is looked at.
//! - `stars0.bin` to `stars2.bin`: all stars up to an apparent magnitude in [`SHELL_G`] as seen from the
//!   Sun, without those in the files before. The first one also has all stars next to the Sun, and those that
//!   only Hipparcos has.
//!
//! All of them belong to one version of the packed files, which they name by its checksum.

use crate::dr4_packed::Contents;
use crate::dr4_store::{abs_mag, Content, Dr4Index, Node, NUM_DISTANCE_KINDS};
use crate::wcs::Vec3;
use anyhow::Result;
use serde::{Deserialize, Serialize};
#[cfg(any(test, target_arch = "wasm32"))]
use {
    super::decompress,
    crate::dr4_packed::Block,
    crate::dr4_store::{BrightStar, Dr4Cube, Dr4Version},
    anyhow::{ensure, Context},
};

/// Faintest `G` magnitudes in `stars0.bin` and so on. The first is enough for the view from Earth that the
/// page starts with, the others for a longer exposure.
pub const SHELL_G: [f64; 3] = [8.6, 9.6, 11.6];
/// All stars closer to the Sun than this, in parsecs, are in the first file too.
pub const NEAREST_PC: f64 = 2.0;
pub const NUM_SHELLS: u8 = SHELL_G.len() as u8;

/// Which of the files with bright stars has a star, or [`NUM_SHELLS`] for none of them. The export and the
/// page both ask this, and have to agree on every star.
pub fn shell_of(stored_mag: u16, position: Vec3) -> u8 {
    let distance = position.norm();
    // Next to the Sun, even faint stars can be bright from the camera. The page can tell that a cube has
    // nothing more to show only if there are none of them left in it.
    if distance < NEAREST_PC {
        return 0;
    }
    let g = abs_mag(stored_mag) + 5.0 * distance.log10() - 5.0;
    SHELL_G.iter().position(|&limit| g < limit).unwrap_or(SHELL_G.len()) as u8
}

/// A star that Gaia lacks, from the Hipparcos catalog.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HipparcosStar {
    pub hip: u64,
    pub position: [f32; 3],
    pub plx_err_mas: f32,
    pub g_mag: f32,
    pub bp_rp: f32,
}

/// The beginning of a file with bright stars. Blocks like those of `render.bin` follow, but with the
/// parallax error in the last two bytes of each star instead of dust.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShellHeader {
    pub checksum: String,
    /// First cell, number of stars and compressed bytes of each block.
    pub blocks: Vec<(u64, u32, u32)>,
    pub hipparcos: Vec<HipparcosStar>,
}

/// What `cubes.bin` says besides the indexes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CubesHeader {
    checksum: String,
    stars: u64,
    roots: u32,
    /// Sizes of the files with bright stars.
    pub shell_bytes: [u64; SHELL_G.len()],
}

pub fn checksum_text(checksum: u64) -> String {
    format!("{checksum:016x}")
}

/// The number of bytes to expect, then a zstd frame.
#[cfg(not(target_arch = "wasm32"))]
pub fn seal(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = (data.len() as u32).to_le_bytes().to_vec();
    out.extend(zstd::bulk::compress(data, 19)?);
    Ok(out)
}

#[cfg(any(test, target_arch = "wasm32"))]
pub fn unseal(file: &[u8]) -> Result<Vec<u8>> {
    let (bytes, data) = file.split_first_chunk().context("a start file is empty")?;
    let bytes = u32::from_le_bytes(*bytes) as usize;
    ensure!(bytes <= 1 << 28, "a start file is damaged");
    let out = decompress(data, bytes)?;
    ensure!(out.len() == bytes, "a start file is damaged");
    Ok(out)
}

/// Lists of numbers, each with its lowest bytes first, then the next ones. That compresses best.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct Columns(Vec<u8>);

#[cfg(not(target_arch = "wasm32"))]
impl Columns {
    fn bytes(&mut self, bytes: &[u8]) {
        self.0.extend((bytes.len() as u32).to_le_bytes());
        self.0.extend(bytes);
    }

    fn numbers<const N: usize>(&mut self, numbers: impl Iterator<Item = [u8; N]>) {
        let numbers: Vec<[u8; N]> = numbers.collect();
        self.0.extend((numbers.len() as u32).to_le_bytes());
        (0..N).for_each(|b| self.0.extend(numbers.iter().map(|n| n[b])));
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
struct Reader<'a>(&'a [u8]);

#[cfg(any(test, target_arch = "wasm32"))]
impl<'a> Reader<'a> {
    fn take(&mut self, bytes: usize) -> Result<&'a [u8]> {
        let (part, rest) = self.0.split_at_checked(bytes).context("a start file is cut off")?;
        self.0 = rest;
        Ok(part)
    }

    fn bytes(&mut self) -> Result<&'a [u8]> {
        let n = u32::from_le_bytes(self.take(4)?.try_into().unwrap());
        self.take(n as usize)
    }

    fn numbers<const N: usize>(&mut self) -> Result<Vec<[u8; N]>> {
        let n = u32::from_le_bytes(self.take(4)?.try_into().unwrap()) as usize;
        let data = self.take(n.checked_mul(N).context("a start file is damaged")?)?;
        Ok((0..n).map(|i| std::array::from_fn(|b| data[b * n + i])).collect())
    }

    fn u16s(&mut self) -> Result<Vec<u16>> {
        Ok(self.numbers()?.into_iter().map(u16::from_le_bytes).collect())
    }

    fn u32s(&mut self) -> Result<Vec<u32>> {
        Ok(self.numbers()?.into_iter().map(u32::from_le_bytes).collect())
    }

    fn u64s(&mut self) -> Result<Vec<u64>> {
        Ok(self.numbers()?.into_iter().map(u64::from_le_bytes).collect())
    }
}

/// Numbers and brightest stars of a leaf as they are stored: what each kind of distances adds.
#[cfg(not(target_arch = "wasm32"))]
fn leaf_steps(c: &Content) -> ([u32; NUM_DISTANCE_KINDS], [u16; NUM_DISTANCE_KINDS]) {
    let ([a, b, c0], [x, y, z]) = (c.stars, c.brightest);
    ([a, b - a, c0 - b], [z, y.wrapping_sub(z), x.wrapping_sub(y)])
}

#[cfg(any(test, target_arch = "wasm32"))]
fn leaf_content(stars: [u32; NUM_DISTANCE_KINDS], mags: [u16; NUM_DISTANCE_KINDS]) -> Content {
    let (y, two) = (mags[0].wrapping_add(mags[1]), stars[0].saturating_add(stars[1]));
    Content {
        stars: [stars[0], two, two.saturating_add(stars[2])],
        brightest: [y.wrapping_add(mags[2]), y, mags[0]],
    }
}

/// Make `cubes.bin`.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_cubes(
    contents: &Contents,
    index: &Dr4Index,
    shell_bytes: [u64; SHELL_G.len()],
) -> Result<Vec<u8>> {
    let header = CubesHeader {
        checksum: checksum_text(contents.checksum),
        stars: contents.blocks.iter().map(|b| b.stars as u64).sum(),
        roots: index.roots,
        shell_bytes,
    };
    let mut out = Columns::default();
    out.bytes(&serde_json::to_vec(&header)?);
    let firsts = contents.blocks.iter().map(|b| b.first_cell);
    let steps = firsts.scan(0, |last, cell| Some(cell - std::mem::replace(last, cell)));
    out.numbers(steps.map(u64::to_le_bytes));
    out.numbers(contents.blocks.iter().map(|b| b.bytes[0].to_le_bytes()));
    out.numbers(contents.blocks.iter().map(|b| b.stars.to_le_bytes()));

    // Which of the eight parts of each cube exist, in the order of the nodes. That says where they all are.
    let roots = &index.nodes[..index.roots as usize];
    out.numbers(roots.iter().map(|n| [n.cube.tier()]));
    let children = |n: &Node| {
        index.nodes[n.children as usize..][..n.num_children as usize].iter().fold(0u8, |mask, c| {
            mask | 1 << ((c.cube.first - n.cube.first) >> (3 * c.cube.level))
        })
    };
    out.numbers(index.nodes.iter().map(|n| [children(n)]));
    let leaves = || index.nodes.iter().filter(|n| n.num_children == 0).map(|n| leaf_steps(&n.content));
    for i in 0..NUM_DISTANCE_KINDS {
        out.numbers(leaves().map(|(stars, _)| stars[i].to_le_bytes()));
        out.numbers(leaves().map(|(_, mags)| mags[i].to_le_bytes()));
    }
    seal(&out.0)
}

/// Read `cubes.bin`. The blocks have no sizes for `detail.bin` yet, see [`read_details`].
#[cfg(any(test, target_arch = "wasm32"))]
pub fn read_cubes(file: &[u8]) -> Result<(CubesHeader, Contents, Dr4Index)> {
    let data = unseal(file)?;
    let mut data = Reader(&data);
    let header: CubesHeader = serde_json::from_slice(data.bytes()?)?;
    let checksum = u64::from_str_radix(&header.checksum, 16)?;
    let (steps, bytes, stars) = (data.u64s()?, data.u32s()?, data.u32s()?);
    ensure!(steps.len() == bytes.len() && steps.len() == stars.len(), "cubes.bin is damaged");
    let (mut first_cell, mut offset) = (0u64, 0u64);
    let blocks: Vec<Block> = steps
        .iter()
        .zip(bytes.iter().zip(&stars))
        .map(|(step, (&bytes, &stars))| {
            first_cell = first_cell.wrapping_add(*step);
            let block = Block { first_cell, offsets: [offset, 0], bytes: [bytes, 0], stars, brightest: 0 };
            offset += bytes as u64;
            block
        })
        .collect();
    let version = Dr4Version::Packed { checksum, stars: header.stars, blocks: blocks.len() as u64 };

    let tiers = data.numbers::<1>()?;
    let masks = data.numbers::<1>()?;
    let mut nodes: Vec<Node> = Vec::with_capacity(masks.len());
    let empty = |cube| Node { cube, content: Content::EMPTY, children: 0, num_children: 0 };
    nodes.extend(tiers.iter().map(|[tier]| empty(Dr4Cube::whole_tier(*tier))));
    // The children of a cube follow those of its earlier neighbours, except that all below the first child
    // comes before all below the second. So this is the same recursion that made the nodes.
    fn grow(nodes: &mut Vec<Node>, masks: &[[u8; 1]], at: usize) -> Result<()> {
        let [mask] = *masks.get(at).context("cubes.bin is damaged")?;
        if mask == 0 {
            return Ok(());
        }
        let cube = nodes[at].cube;
        ensure!(cube.level > 0, "cubes.bin is damaged");
        let first = nodes.len();
        for (_, child) in cube.children().enumerate().filter(|(i, _)| mask >> i & 1 == 1) {
            nodes.push(Node { cube: child, content: Content::EMPTY, children: 0, num_children: 0 });
        }
        nodes[at].children = first as u32;
        nodes[at].num_children = mask.count_ones() as u8;
        (first..first + mask.count_ones() as usize).try_for_each(|i| grow(nodes, masks, i))
    }
    for root in 0..tiers.len() {
        grow(&mut nodes, &masks, root)?;
    }
    ensure!(nodes.len() == masks.len() && header.roots as usize == tiers.len(), "cubes.bin is damaged");

    let mut columns = Vec::new();
    for _ in 0..NUM_DISTANCE_KINDS {
        columns.push((data.u32s()?, data.u16s()?));
    }
    let mut leaf = 0;
    for node in nodes.iter_mut().filter(|n| n.num_children == 0) {
        let get = |i: usize| -> Option<(u32, u16)> {
            let (stars, mags): &(Vec<u32>, Vec<u16>) = &columns[i];
            Some((*stars.get(leaf)?, *mags.get(leaf)?))
        };
        let parts = [get(0), get(1), get(2)];
        ensure!(parts.iter().all(Option::is_some), "cubes.bin is damaged");
        let parts = parts.map(Option::unwrap);
        node.content = leaf_content(parts.map(|p| p.0), parts.map(|p| p.1));
        leaf += 1;
    }
    // Children always come after their parent.
    for i in (0..nodes.len()).rev().filter(|&i| masks[i] != [0]) {
        let mut sum = Content::EMPTY;
        let children = nodes[i].children as usize..;
        nodes[children][..nodes[i].num_children as usize].iter().for_each(|c| sum.add(&c.content));
        nodes[i].content = sum;
    }
    // The page gets the Hipparcos stars that Gaia lacks, and need not compare them again.
    let bright: Vec<BrightStar> = Vec::new();
    let index = Dr4Index { version, nodes, roots: tiers.len() as u32, bright };
    Ok((header, Contents { version, checksum, blocks }, index))
}

/// Make `details.bin`: sizes in the file of the same name in the packed files, and brightest stars.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_details(contents: &Contents) -> Result<Vec<u8>> {
    let mut out = Columns::default();
    out.numbers([contents.checksum.to_le_bytes()].into_iter());
    out.numbers(contents.blocks.iter().map(|b| b.bytes[1].to_le_bytes()));
    out.numbers(contents.blocks.iter().map(|b| (b.brightest as u16).to_le_bytes()));
    seal(&out.0)
}

/// Fill in what [`read_cubes`] left out.
#[cfg(any(test, target_arch = "wasm32"))]
pub fn read_details(file: &[u8], contents: &mut Contents) -> Result<()> {
    let data = unseal(file)?;
    let mut data = Reader(&data);
    ensure!(data.u64s()? == [contents.checksum], "details.bin is about other stars than cubes.bin");
    let (bytes, brightest) = (data.u32s()?, data.u16s()?);
    let n = contents.blocks.len();
    ensure!(bytes.len() == n && brightest.len() == n, "details.bin is damaged");
    let mut offset = 0;
    for (block, (bytes, brightest)) in contents.blocks.iter_mut().zip(bytes.into_iter().zip(brightest)) {
        (block.offsets[1], block.bytes[1], block.brightest) = (offset, bytes, brightest as u32);
        offset += bytes as u64;
    }
    Ok(())
}

/// Split a file with bright stars into its beginning and the compressed blocks.
#[cfg(any(test, target_arch = "wasm32"))]
pub fn read_shell(file: &[u8]) -> Result<(ShellHeader, &[u8])> {
    let mut data = Reader(file);
    let header: ShellHeader = serde_json::from_slice(&unseal(data.bytes()?)?)?;
    let bytes: u64 = header.blocks.iter().map(|b| b.2 as u64).sum();
    ensure!(bytes == data.0.len() as u64, "a file with bright stars is damaged");
    Ok((header, data.0))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn write_shell(header: &ShellHeader, blocks: &[Vec<u8>]) -> Result<Vec<u8>> {
    let mut out = Columns::default();
    out.bytes(&seal(&serde_json::to_vec(header)?)?);
    Ok([out.0, blocks.concat()].concat())
}
