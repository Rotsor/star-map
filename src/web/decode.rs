//! Turns blocks of the packed files into the stars that the graphics card keeps. This is the work of the
//! page's web workers (`web/worker.js`).

use super::start_files::{read_shell, shell_of, ShellHeader, NUM_SHELLS};
use crate::dr4_packed::{detail_block, for_each_mag, Block, RenderBlock};
use crate::dr4_store::{
    kind_of, position, Aabb, Dr4Cube, Dr4Distances, DETAIL, NUM_DISTANCE_KINDS,
};
use crate::wcs::Vec3;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

/// Steps along the longest side of a brick.
const POSITION_STEPS: f64 = ((1u32 << 24) - 1) as f64;
/// [`BrickHeader::mags`] has the magnitude of every star whose number is a multiple of this.
const MAG_STEP: usize = 64;
/// Bytes per star on the graphics card: three positions of 24 bits, each with a byte above them for the
/// color, the quality and the number of the file with bright stars, then the magnitude with the parallax
/// error above it. `stars.wgsl` reads them.
pub const GPU_STAR: usize = 16;
/// Parallax errors on the graphics card count tenths of a microarcsecond for stars of Gaia.
pub const GAIA_ERR_STEP: f32 = 1e-4;

/// What the page itself knows about some stars that are drawn together, the brightest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrickHeader {
    /// First cell and level.
    pub cube: Option<(u64, u8)>,
    pub stars: usize,
    /// The corner with the lowest coordinates, the lengths of the sides, and the step of positions, in pc.
    pub corner: [f64; 3],
    pub sides: [f64; 3],
    pub step: f64,
    /// Parallax errors are multiples of this, in mas.
    pub err_step: f32,
    /// Whether the parallax errors are there.
    pub has_errors: bool,
    /// The largest uncertainty of a distance in pc.
    pub max_sigma: f32,
    /// Stars by where their distance is from, and those that are in each of the files with bright stars.
    pub kinds: [usize; NUM_DISTANCE_KINDS],
    pub in_shells: [usize; NUM_SHELLS as usize],
    mags: Vec<u16>,
}

impl BrickHeader {
    /// The box around its stars, with room for rounding.
    pub fn aabb(&self) -> Aabb {
        let side = |i: usize| {
            let (lo, hi) = (self.corner[i], self.corner[i] + self.sides[i]);
            (lo - self.step - lo.abs() * 1e-6, hi + self.step + hi.abs() * 1e-6)
        };
        (side(0), side(1), side(2))
    }

    /// A number of leading stars that has all those brighter than this absolute magnitude.
    pub fn count_brighter_than(&self, abs_mag: f64) -> usize {
        let limit = (abs_mag + 20.0) * 1000.0;
        (self.mags.partition_point(|&m| (m as f64) < limit) * MAG_STEP).min(self.stars)
    }
}

/// A star before its position is rounded to steps of the brick.
#[derive(Debug, Clone, Copy)]
pub struct LooseStar {
    pub position: Vec3,
    pub mag: u16,
    pub color: u8,
    pub quality: u8,
    pub err: u16,
    pub shell: u8,
}

/// Uncertainty of the distance in pc from the parallax and its error, like `Star3D::dist_bounds_sigma`.
pub fn distance_sigma(distance: f64, err_mas: f64) -> f64 {
    let plx = 1000.0 / distance.max(0.01);
    let far = 1000.0 / (plx - err_mas).max(plx * 0.25).max(0.05);
    0.5 * (far - 1000.0 / (plx + err_mas))
}

/// Sort the stars by brightness and add their records to `out`.
pub fn pack(
    cube: Option<Dr4Cube>,
    mut stars: Vec<LooseStar>,
    err_step: f32,
    has_errors: bool,
    out: &mut Vec<u8>,
) -> BrickHeader {
    stars.sort_by_key(|s| s.mag);
    let axes = |p: Vec3| [p.x, p.y, p.z];
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    let mut max_sigma = 0.0f64;
    let (mut kinds, mut in_shells) = ([0; NUM_DISTANCE_KINDS], [0; NUM_SHELLS as usize]);
    for s in &stars {
        kinds[kind_of(s.quality)] += 1;
        if let Some(n) = in_shells.get_mut(s.shell as usize) {
            *n += 1;
        }
        for (i, v) in axes(s.position).into_iter().enumerate() {
            (lo[i], hi[i]) = (lo[i].min(v), hi[i].max(v));
        }
        if has_errors && kind_of(s.quality) == 0 {
            max_sigma = max_sigma.max(distance_sigma(s.position.norm(), s.err as f64 * err_step as f64));
        }
    }
    if stars.is_empty() {
        (lo, hi) = ([0.0; 3], [0.0; 3]);
    }
    let sides: [f64; 3] = std::array::from_fn(|i| hi[i] - lo[i]);
    let step = (sides.into_iter().fold(0.0, f64::max) / POSITION_STEPS).max(1e-9);
    out.reserve(stars.len() * GPU_STAR);
    for s in &stars {
        let at = axes(s.position);
        let [x, y, z] =
            std::array::from_fn(|i| ((at[i] - lo[i]) / step).round().clamp(0.0, POSITION_STEPS) as u32);
        let words = [
            x | (s.color as u32) << 24,
            y | (s.quality as u32) << 24,
            z | (s.shell as u32) << 24,
            s.mag as u32 | (s.err as u32) << 16,
        ];
        out.extend(words.into_iter().flat_map(u32::to_le_bytes));
    }
    BrickHeader {
        cube: cube.map(|c| (c.first, c.level)),
        stars: stars.len(),
        corner: lo,
        sides,
        step,
        err_step,
        has_errors,
        max_sigma: max_sigma as f32,
        kinds,
        in_shells,
        mags: stars.iter().step_by(MAG_STEP).map(|s| s.mag).collect(),
    }
}

/// Some neighbouring blocks, and the cubes to take out of them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CubesJob {
    pub blocks: Vec<Block>,
    /// First cell and level, in order. None of them overlap.
    pub cubes: Vec<(u64, u8)>,
    /// Which stars, as a place in [`Dr4Distances::CHOICES`].
    pub distances: usize,
}

/// The parts of `data` that belong to each block.
fn split<'a>(
    blocks: &'a [Block],
    part: usize,
    mut data: &'a [u8],
) -> impl Iterator<Item = Result<(&'a Block, &'a [u8])>> + 'a {
    blocks.iter().map(move |block| {
        let bytes = block.bytes[part] as usize;
        let (this, rest) = data.split_at_checked(bytes).context("a download is cut off")?;
        data = rest;
        Ok((block, this))
    })
}

/// The stars of all cubes of a job, one after the other. `detail` is only needed for parallax errors.
pub fn load_cubes(
    job: &CubesJob,
    render: &[u8],
    detail: Option<&[u8]>,
) -> Result<(Vec<BrickHeader>, Vec<u8>)> {
    let cubes: Vec<Dr4Cube> =
        job.cubes.iter().map(|&(first, level)| Dr4Cube { first, level }).collect();
    let distances = *Dr4Distances::CHOICES.get(job.distances).context("no such kind of distances")?;
    let mut stars: Vec<Vec<LooseStar>> = vec![Vec::new(); cubes.len()];
    let mut details = detail.map(|d| split(&job.blocks, 1, d));
    for block in split(&job.blocks, 0, render) {
        let (block, data) = block?;
        let detail = match &mut details {
            Some(parts) => {
                let (_, data) = parts.next().context("a download is cut off")??;
                Some(detail_block(data, block)?)
            }
            None => None,
        };
        let render = RenderBlock::new(data, block)?;
        let columns = render.columns();
        for (cell, run) in render.runs() {
            let at = cubes.partition_point(|c| c.last() < cell);
            if cubes.get(at).is_none_or(|c| cell < c.first) {
                continue;
            }
            let (origin, size) = Dr4Cube { first: cell, level: 0 }.origin_and_size();
            for_each_mag(&columns, run, |i, mag| {
                if !distances.include(columns[11][i]) {
                    return;
                }
                let bits: [u8; 8] = std::array::from_fn(|b| columns[b][i]);
                let position = position(&bits, origin, size);
                let n = block.stars as usize;
                let err = detail.as_ref().map_or(0, |d| u16::from_le_bytes([d[8 * n + i], d[9 * n + i]]));
                stars[at].push(LooseStar {
                    position,
                    mag,
                    color: columns[10][i],
                    quality: columns[11][i],
                    err,
                    shell: shell_of(mag, position),
                });
            });
        }
    }
    let mut out = Vec::with_capacity(stars.iter().map(Vec::len).sum::<usize>() * GPU_STAR);
    let pack = |(cube, stars)| pack(Some(cube), stars, GAIA_ERR_STEP, detail.is_some(), &mut out);
    let headers = cubes.into_iter().zip(stars).map(pack).collect();
    Ok((headers, out))
}

/// The stars of a file with bright stars, except those from Hipparcos.
pub fn load_shell(shell: u8, file: &[u8]) -> Result<(ShellHeader, Vec<BrickHeader>, Vec<u8>)> {
    ensure!(shell < NUM_SHELLS, "no such file with bright stars");
    let (header, mut data) = read_shell(file)?;
    let (mut bricks, mut out) = (Vec::new(), Vec::new());
    for &(first_cell, stars, bytes) in &header.blocks {
        let (this, rest) = data.split_at(bytes as usize);
        data = rest;
        let render = RenderBlock::new(this, &Block { first_cell, stars, ..Block::default() })?;
        let columns = render.columns();
        let mut loose = Vec::with_capacity(stars as usize);
        for (cell, run) in render.runs() {
            let (origin, size) = Dr4Cube { first: cell, level: 0 }.origin_and_size();
            for_each_mag(&columns, run, |i, mag| {
                let bits: [u8; 8] = std::array::from_fn(|b| columns[b][i]);
                loose.push(LooseStar {
                    position: position(&bits, origin, size),
                    mag,
                    color: columns[10][i],
                    quality: columns[11][i],
                    err: u16::from_le_bytes([columns[12][i], columns[13][i]]),
                    shell,
                });
            });
        }
        bricks.push(pack(None, loose, GAIA_ERR_STEP, true, &mut out));
    }
    Ok((header, bricks, out))
}

/// Look up which star of Gaia one on the graphics card is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdentifyJob {
    pub blocks: Vec<Block>,
    pub position: [f64; 3],
    /// How far the position can be off along each axis, in pc.
    pub tolerance: f64,
    pub mag: u16,
    pub color: u8,
    pub quality: u8,
}

/// What `detail.bin` says about a star.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    pub source_id: u64,
    pub plx_err_mas: f32,
    pub g_mag: f32,
}

pub fn identify(job: &IdentifyJob, render: &[u8], detail: &[u8]) -> Result<Option<Identity>> {
    let [x, y, z] = job.position;
    let wanted = Vec3::new(x, y, z);
    // The tolerance is along each axis.
    let mut best: Option<(f64, Identity)> = None;
    let reach = job.tolerance * 3.0f64.sqrt();
    for (r, d) in split(&job.blocks, 0, render).zip(split(&job.blocks, 1, detail)) {
        let ((block, r), (_, d)) = (r?, d?);
        let render = RenderBlock::new(r, block)?;
        let columns = render.columns();
        let mut details = None;
        for (cell, run) in render.runs() {
            let cube = Dr4Cube { first: cell, level: 0 };
            let ((x0, x1), (y0, y1), (z0, z1)) = cube.aabb();
            let inside = |v: f64, lo: f64, hi: f64| (lo - reach..=hi + reach).contains(&v);
            if !(inside(x, x0, x1) && inside(y, y0, y1) && inside(z, z0, z1)) {
                continue;
            }
            let (origin, size) = cube.origin_and_size();
            let mut found = Vec::new();
            for_each_mag(&columns, run, |i, mag| {
                if (mag, columns[10][i], columns[11][i]) == (job.mag, job.color, job.quality) {
                    let bits: [u8; 8] = std::array::from_fn(|b| columns[b][i]);
                    let away = position(&bits, origin, size).sub(wanted).norm();
                    if away <= reach && best.as_ref().is_none_or(|(least, _)| away < *least) {
                        found.push((away, i));
                    }
                }
            });
            let Some((away, i)) = found.into_iter().min_by(|a, b| a.0.total_cmp(&b.0)) else {
                continue;
            };
            if details.is_none() {
                details = Some(detail_block(d, block)?);
            }
            let details = details.as_ref().unwrap();
            let star: [u8; DETAIL] = std::array::from_fn(|b| details[b * block.stars as usize + i]);
            let number = |i: usize| u16::from_le_bytes([star[i], star[i + 1]]);
            let identity = Identity {
                source_id: u64::from_le_bytes(star[..8].try_into().unwrap()),
                plx_err_mas: number(8) as f32 / 10_000.0,
                g_mag: number(10) as f32 / 1000.0,
            };
            best = Some((away, identity));
        }
    }
    Ok(best.map(|(_, identity)| identity))
}
