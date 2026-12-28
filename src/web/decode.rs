//! Turns chunks of [`crate::dr4_chunks`] into the stars that the graphics card keeps. This is the work of the
//! page's web workers (`web/worker.js`).

use crate::dr4_chunks::{detail_of, unpack_details, ChunkStars};
use crate::dr4_store::{kind_of, Aabb};
use crate::haze_tree;
use crate::wcs::Vec3;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

/// [`BrickHeader::mags`] has the magnitude of every star whose number is a multiple of this.
const MAG_STEP: usize = 64;
/// Bytes per star on the graphics card: three positions of 24 bits, each with a byte above them for the
/// color, the quality and nothing, then the magnitude with the parallax error above it. `stars.wgsl` reads
/// them.
pub const GPU_STAR: usize = 16;
/// Parallax errors on the graphics card count tenths of a microarcsecond for stars of Gaia.
pub const GAIA_ERR_STEP: f32 = 1e-4;

/// What the page itself knows about some stars that are drawn together, the brightest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrickHeader {
    pub stars: usize,
    /// The corner that positions count from, how far they go from there, and their step, in pc.
    pub corner: [f64; 3],
    pub sides: [f64; 3],
    pub step: f64,
    /// Parallax errors are multiples of this, in mas.
    pub err_step: f32,
    /// Whether the parallax errors are there.
    pub has_errors: bool,
    /// Whether magnitudes and colors are without the dust in front of the stars.
    pub without_dust: bool,
    /// The largest uncertainty of a distance in pc.
    pub max_sigma: f32,
    /// Where the distances are from, see [`kind_of`]. It is the same for all stars.
    pub kind: usize,
    /// As one blob of the haze: the light from a distance of 1 pc, its center, and the mean variance along the
    /// axes. See `haze_tree.rs`.
    pub light: f64,
    pub center: [f64; 3],
    pub variance: f64,
    /// The absolute magnitude of a star with the mean light of all of them.
    pub typical_mag: f64,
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

    /// How blurry it would be as one blob: its light times the square of its size on screen. `blur` in `haze.wgsl`.
    pub fn blur(&self, eye: Vec3, focal_points: f64) -> f64 {
        let [x, y, z] = self.center;
        let d2 = Vec3::new(x - eye.x, y - eye.y, z - eye.z).norm().powi(2) + self.variance;
        self.light / d2 * (self.variance / d2) * focal_points * focal_points
    }

    /// By how many magnitudes its brightest star and one of the last ones differ.
    #[cfg_attr(test, allow(dead_code))]
    pub fn mag_spread(&self) -> f64 {
        self.mags.first().zip(self.mags.last()).map_or(0.0, |(a, b)| (b - a) as f64 / 1000.0)
    }

    /// A number of leading stars that has all those brighter than this absolute magnitude.
    pub fn count_brighter_than(&self, abs_mag: f64) -> usize {
        let limit = (abs_mag + 20.0) * 1000.0;
        (self.mags.partition_point(|&m| (m as f64) < limit) * MAG_STEP).min(self.stars)
    }
}

/// A star with its position in steps from the corner of its brick.
#[derive(Debug, Clone, Copy)]
pub struct PlacedStar {
    /// Less than 2^24 each.
    pub steps: [u32; 3],
    pub mag: u16,
    pub color: u8,
    pub quality: u8,
    pub err: u16,
}

/// Uncertainty of the distance in pc from the parallax and its error, like `Star3D::dist_bounds_sigma`.
pub fn distance_sigma(distance: f64, err_mas: f64) -> f64 {
    let plx = 1000.0 / distance.max(0.01);
    let far = 1000.0 / (plx - err_mas).max(plx * 0.25).max(0.05);
    0.5 * (far - 1000.0 / (plx + err_mas))
}

/// Add the records of stars to `out`, which come with the brightest first.
pub fn pack(
    stars: &[PlacedStar],
    corner: [f64; 3],
    step: f64,
    err_step: f32,
    has_errors: bool,
    out: &mut Vec<u8>,
) -> BrickHeader {
    let kind = stars.first().map_or(0, |s| kind_of(s.quality));
    let (mut most, mut max_sigma) = ([0u32; 3], 0.0f64);
    let (mut light, mut sums, mut squares) = (0.0, [0.0f64; 3], 0.0);
    out.reserve(stars.len() * GPU_STAR);
    for s in stars {
        most = std::array::from_fn(|i| most[i].max(s.steps[i]));
        if has_errors && kind == 0 {
            let at = |i: usize| corner[i] + s.steps[i] as f64 * step;
            let distance = Vec3::new(at(0), at(1), at(2)).norm();
            max_sigma = max_sigma.max(distance_sigma(distance, s.err as f64 * err_step as f64));
        }
        let flux = 10f64.powf(-0.4 * (crate::dr4_store::abs_mag(s.mag) - 5.0 - 2.5));
        light += flux;
        for i in 0..3 {
            let at = s.steps[i] as f64 * step;
            sums[i] += flux * at;
            squares += flux * at * at;
        }
        let [x, y, z] = s.steps;
        let words = [
            x | (s.color as u32) << 24,
            y | (s.quality as u32) << 24,
            z,
            s.mag as u32 | (s.err as u32) << 16,
        ];
        out.extend(words.into_iter().flat_map(u32::to_le_bytes));
    }
    let mean = sums.map(|v| v / f64::max(light, 1e-300));
    BrickHeader {
        stars: stars.len(),
        corner,
        sides: most.map(|v| v as f64 * step),
        step,
        err_step,
        has_errors,
        without_dust: false,
        max_sigma: max_sigma as f32,
        kind,
        light,
        typical_mag: 7.5 - 2.5 * (light / stars.len().max(1) as f64).max(1e-30).log10(),
        center: std::array::from_fn(|i| corner[i] + mean[i]),
        variance: ((squares / f64::max(light, 1e-300) - mean.iter().map(|v| v * v).sum::<f64>()) / 3.0).max(0.0),
        mags: stars.iter().step_by(MAG_STEP).map(|s| s.mag).collect(),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChunksJob {
    /// How many stars each has, and compressed bytes in both files.
    pub chunks: Vec<(u16, [u16; 2])>,
    pub without_dust: bool,
}

/// The stars of all chunks of a job, one after the other. `detail` is only needed for parallax errors.
pub fn load_chunks(
    job: &ChunksJob,
    mut render: &[u8],
    mut detail: Option<&[u8]>,
) -> Result<(Vec<BrickHeader>, Vec<u8>)> {
    fn take<'a>(data: &mut &'a [u8], bytes: u16) -> Result<&'a [u8]> {
        let (this, rest) = data.split_at_checked(bytes as usize).context("a download is cut off")?;
        *data = rest;
        Ok(this)
    }
    let all: usize = job.chunks.iter().map(|(stars, _)| *stars as usize).sum();
    let mut out = Vec::with_capacity(all * GPU_STAR);
    let mut headers = Vec::with_capacity(job.chunks.len());
    let mut placed = Vec::new();
    for &(stars, bytes) in &job.chunks {
        let stars = stars as usize;
        let chunk = ChunkStars::new(take(&mut render, bytes[0])?, stars)?;
        let details = detail.as_mut().map(|d| unpack_details(take(d, bytes[1])?, stars)).transpose()?;
        placed.clear();
        chunk.each(|i, s| {
            let err = details.as_ref().map_or(0, |d| u16::from_le_bytes([d[8 * stars + i], d[9 * stars + i]]));
            let s = if job.without_dust { s.without_dust() } else { s };
            let (steps, mag, color, quality) = (s.steps, s.mag, s.color, s.quality);
            placed.push(PlacedStar { steps, mag, color, quality, err });
        });
        if job.without_dust {
            // Others can be the brightest ones now.
            placed.sort_by_key(|s| s.mag);
        }
        let corner = [chunk.corner.x, chunk.corner.y, chunk.corner.z];
        let header = pack(&placed, corner, chunk.step, GAIA_ERR_STEP, details.is_some(), &mut out);
        headers.push(BrickHeader { without_dust: job.without_dust, ..header });
    }
    Ok((headers, out))
}

/// Look up which star of Gaia one on the graphics card is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdentifyJob {
    /// How many its chunk has.
    pub stars: u16,
    pub steps: [u32; 3],
    /// With or without dust.
    pub mag: u16,
}

/// What the files say about a star.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    pub source_id: u64,
    pub plx_err_mas: f32,
    pub g_mag: f32,
    /// Its absolute magnitude and color as stored: as it looks, and without dust.
    pub looks: [(u16, u8); 2],
}

pub fn identify(job: &IdentifyJob, render: &[u8], detail: &[u8]) -> Result<Option<Identity>> {
    let stars = job.stars as usize;
    let (chunk, details) = (ChunkStars::new(render, stars)?, unpack_details(detail, stars)?);
    let mut found = None;
    chunk.each(|i, s| {
        let looks = [s, s.without_dust()].map(|s| (s.mag, s.color));
        if s.steps == job.steps && looks.iter().any(|(mag, _)| *mag == job.mag) {
            found = found.or(Some((i, looks)));
        }
    });
    Ok(found.map(|(i, looks)| {
        let star = detail_of(&details, stars, i);
        let number = |i: usize| u16::from_le_bytes([star[i], star[i + 1]]);
        Identity {
            source_id: u64::from_le_bytes(star[..8].try_into().unwrap()),
            plx_err_mas: number(8) as f32 / 10_000.0,
            g_mag: number(10) as f32 / 1000.0,
            looks,
        }
    }))
}

/// Unpack pages of `index.bin`, given how many chunks and bytes each has.
pub fn load_pages(pages: &[(usize, u32)], mut data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for &(chunks, bytes) in pages {
        let (this, rest) = data.split_at_checked(bytes as usize).context("a download is cut off")?;
        data = rest;
        out.extend(crate::dr4_chunks::unpack_page(this, chunks)?);
    }
    ensure!(data.is_empty(), "a download is too long");
    Ok(out)
}

/// What to unpack of the haze files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum HazeJob {
    /// The sizes of this many pages.
    Index(usize),
    /// Pages with their compressed bytes and the first page of the layer below them, then the first page of
    /// the layer below chunks.
    Pages(Vec<(u32, u32, u32)>, u32),
}

/// The sizes, or pages for the graphics card.
pub fn load_haze(job: &HazeJob, mut data: &[u8]) -> Result<Vec<u8>> {
    match job {
        &HazeJob::Index(pages) => {
            ensure!(pages <= haze_tree::MAX_PAGES, "the index of the haze is damaged");
            let columns = crate::dr4_chunks::decompress(data, 4 * pages)?;
            ensure!(columns.len() == 4 * pages, "the index of the haze has the wrong size");
            Ok((0..pages).flat_map(|i| [0, 1, 2, 3].map(|b| columns[b * pages + i])).collect())
        }
        HazeJob::Pages(pages, below_chunks) => {
            let mut out = vec![0; pages.len() * haze_tree::PAGE_BYTES];
            for (&(page, bytes, next), out) in pages.iter().zip(out.chunks_exact_mut(haze_tree::PAGE_BYTES)) {
                let (this, rest) = data.split_at_checked(bytes as usize).context("a download is cut off")?;
                data = rest;
                let this = crate::dr4_chunks::decompress(this, haze_tree::MAX_PAGE_DATA)?;
                haze_tree::read_page(&this, page, next, *below_chunks, out)?;
            }
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dr4_packed::{open_folder, write_test_chunks};
    use crate::dr4_source::Dr4Map;
    use crate::dr4_store::{abs_mag, distance_range, Dr4Distances};
    use std::sync::atomic::AtomicU64;

    #[test]
    fn test_blur_of_a_chunk_is_that_of_one_blob() {
        // Two equal stars of absolute magnitude 0, 2 pc apart, seen from 100 pc.
        let mag = (0..=u16::MAX).min_by(|&a, &b| abs_mag(a).abs().total_cmp(&abs_mag(b).abs())).unwrap();
        let star = |x| PlacedStar { steps: [x, 0, 0], mag, color: 0, quality: 0, err: 0 };
        let header = pack(&[star(0), star(200)], [10.0, 0.0, 0.0], 0.01, 1.0, false, &mut Vec::new());
        assert!((header.center[0] - 11.0).abs() < 1e-9 && header.center[1].abs() < 1e-9);
        // The variance is 1 along one axis.
        assert!((header.variance - 1.0 / 3.0).abs() < 1e-9);
        let blur = header.blur(Vec3::new(111.0, 0.0, 0.0), 1000.0);
        let expected = 2.0 * 1000.0 / 1e4 * (1.0 / 3.0 / 1e4) * 1000.0f64.powi(2);
        assert!((blur / expected - 1.0).abs() < 1e-3, "{blur} instead of {expected}");
    }

    #[test]
    fn test_index_of_the_haze_is_unpacked() {
        let sizes = [70_000u32, 5, 1 << 24];
        let bytes = sizes.map(u32::to_le_bytes);
        let columns: Vec<u8> = (0..4).flat_map(|b| bytes.map(|s| s[b])).collect();
        let packed = zstd::bulk::compress(&columns, 3).unwrap();
        assert_eq!(load_haze(&HazeJob::Index(3), &packed).unwrap(), bytes.concat());
        assert!(load_haze(&HazeJob::Index(4), &packed).is_err());
    }

    #[test]
    fn test_chunks_have_the_same_stars_as_on_the_desktop() {
        let dir = std::env::temp_dir().join(format!("web_chunks_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_test_chunks(&dir);
        let (packed, index) = open_folder(&dir, &dir, &AtomicU64::new(0)).unwrap();
        let Dr4Map::Chunks(index) = index else { panic!("not chunk files") };
        let [render, detail, pages] =
            ["render.bin", "detail.bin", "index.bin"].map(|n| std::fs::read(dir.join(n)).unwrap());

        // Pages can also be read one by one.
        let mut other = index.clone();
        for (i, p) in index.pages.iter().enumerate() {
            let range = p.range();
            let data = &pages[range.start as usize..range.end as usize];
            let page = load_pages(&[(p.num_chunks(), data.len() as u32)], data).unwrap();
            other.set_page(i, &page).unwrap();
            assert!(other.set_page(i, &page[1..]).is_err());
        }
        assert_eq!(index, other);

        let all: Vec<_> = index.chunks().map(|(cube, chunk)| (cube, *chunk)).collect();
        assert!(all.len() > 600);
        for (i, neighbours) in all.chunks(5).step_by(3).enumerate() {
            let without_dust = i % 2 == 1;
            let chunks = neighbours.iter().map(|(_, c)| (c.stars, c.bytes)).collect();
            let job = ChunksJob { chunks, without_dust };
            let part = |file: usize, data: &[u8]| {
                let first = index.range(neighbours[0].0, file).unwrap().start as usize;
                let last = index.range(neighbours.last().unwrap().0, file).unwrap().end as usize;
                data[first..last].to_vec()
            };
            let (render, detail) = (part(0, &render), part(1, &detail));
            let (headers, stars) = load_chunks(&job, &render, Some(&detail)).unwrap();
            assert!(load_chunks(&job, &render[1..], None).is_err());
            let mut words = stars.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
            for (n, (h, (cube, _))) in headers.iter().zip(neighbours).enumerate() {
                let mut wanted = packed.load_as(*cube, Dr4Distances::All, without_dust).unwrap();
                wanted.sort_by(|a, b| a.abs_mag.total_cmp(&b.abs_mag));
                assert_eq!((h.stars, h.without_dust), (wanted.len(), without_dust));
                assert_eq!(Some(h.kind as u8), index.kind(*cube));
                let mine: Vec<[u32; 4]> =
                    wanted.iter().map(|_| std::array::from_fn(|_| words.next().unwrap())).collect();
                for (w, s) in mine.iter().zip(&wanted) {
                    let at = |i: usize| h.corner[i] + (w[i] & 0xff_ffff) as f64 * h.step;
                    assert_eq!([at(0) as f32, at(1) as f32, at(2) as f32], [s.x, s.y, s.z]);
                    assert_eq!(abs_mag(w[3] as u16) as f32, s.abs_mag);
                    assert_eq!(crate::dr4_store::bp_rp((w[0] >> 24) as u8), s.bp_rp);
                    assert!(distance_range(h.aabb(), s.pos()).0 == 0.0);
                    if s.plx_err_mas >= 0.0 {
                        assert!(((w[3] >> 16) as f32 * h.err_step - s.plx_err_mas).abs() < 1e-6);
                    }
                }
                for limit in [-5.0, 0.0, 3.3, 8.0, 20.0] {
                    let brighter = wanted.iter().filter(|s| (s.abs_mag as f64) < limit).count();
                    let count = h.count_brighter_than(limit);
                    assert!((brighter..=(brighter + 64).min(h.stars)).contains(&count));
                }
                // A star can be looked up by what is on the graphics card.
                if n == 0 {
                    let (w, s) = (mine[mine.len() / 2], &wanted[mine.len() / 2]);
                    let steps = std::array::from_fn(|i| w[i] & 0xff_ffff);
                    let job = IdentifyJob { stars: h.stars as u16, steps, mag: w[3] as u16 };
                    let bytes = neighbours[0].1.bytes.map(usize::from);
                    let found = identify(&job, &render[..bytes[0]], &detail[..bytes[1]]).unwrap().unwrap();
                    assert_eq!((found.source_id, found.g_mag), (s.catalog_id, s.g_mag));
                    let (mag, color) = found.looks[without_dust as usize];
                    assert_eq!((mag, color), (w[3] as u16, (w[0] >> 24) as u8));
                }
            }
            assert!(words.next().is_none());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
