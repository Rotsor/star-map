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
/// color, the quality and whether another star is shown instead, then the magnitude with the parallax error above it. `stars.wgsl` reads
/// them.
pub const GPU_STAR: usize = 16;
/// Bytes per star for [`space_order`].
pub const ORDER: usize = 4;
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

/// A star with its position in steps from the corner of its brick.
#[derive(Debug, Clone, Copy)]
pub struct PlacedStar {
    /// Less than 2^24 each.
    pub steps: [u32; 3],
    pub mag: u16,
    pub color: u8,
    pub quality: u8,
    pub err: u16,
    /// Another star is shown instead, see `src/bright_stars.rs`.
    pub is_replaced: bool,
}

/// Uncertainty of the distance in pc from the parallax and its error, like `Star3D::dist_bounds_sigma`.
pub fn distance_sigma(distance: f64, err_mas: f64) -> f64 {
    let plx = 1000.0 / distance.max(0.01);
    let far = 1000.0 / (plx - err_mas).max(plx * 0.25).max(0.05);
    0.5 * (far - 1000.0 / (plx + err_mas))
}

/// How much blurrier blobs may be than the quality allows, so that all that a view needs fits on the graphics card.
/// `need` is the share of the room that the view needs with `coarser`, and `is_complete` says that nothing is
/// missing any more. Without this, parts would replace each other all the time.
pub fn next_coarser(coarser: f32, need: f32, is_complete: bool) -> f32 {
    if need > 0.97 {
        coarser * (need / 0.85).powf(1.5).clamp(1.25, 4.0)
    } else if need < 0.75 && is_complete {
        // This adds less than what is left, or it would go back and forth.
        (coarser / 1.25).max(1.0)
    } else {
        coarser
    }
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
    out.reserve(stars.len() * GPU_STAR);
    for s in stars {
        most = std::array::from_fn(|i| most[i].max(s.steps[i]));
        if has_errors && kind == 0 {
            let at = |i: usize| corner[i] + s.steps[i] as f64 * step;
            let distance = Vec3::new(at(0), at(1), at(2)).norm();
            max_sigma = max_sigma.max(distance_sigma(distance, s.err as f64 * err_step as f64));
        }
        let [x, y, z] = s.steps;
        let words = [
            x | (s.color as u32) << 24,
            y | (s.quality as u32) << 24,
            z | (s.is_replaced as u32) << 24,
            s.mag as u32 | (s.err as u32) << 16,
        ];
        out.extend(words.into_iter().flat_map(u32::to_le_bytes));
    }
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
        mags: stars.iter().step_by(MAG_STEP).map(|s| s.mag).collect(),
    }
}

/// Mark the stars of a brick that others are shown instead of. `records` are those for the graphics card.
pub fn mark_replaced(header: &BrickHeader, records: &mut [u8], replaced: &[Vec3]) {
    let here = crate::bright_stars::within(replaced, header.aabb());
    if here.is_empty() {
        return;
    }
    for star in records.chunks_exact_mut(GPU_STAR) {
        let at = |i: usize| {
            let word = u32::from_le_bytes(star[4 * i..4 * i + 4].try_into().unwrap());
            header.corner[i] + (word & 0xff_ffff) as f64 * header.step
        };
        if crate::bright_stars::is_at(&here, Vec3::new(at(0), at(1), at(2)), header.step) {
            star[11] = 1;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChunksJob {
    /// How many stars each has, and compressed bytes in both files.
    pub chunks: Vec<(u16, [u16; 2])>,
    pub without_dust: bool,
}

/// Divide stars into halves, and those again, eight times, so that each half is compact. Returns the numbers of the
/// stars, those of each part next to each other. `chunk_haze.wgsl` makes blobs of them.
pub fn space_order(stars: &[PlacedStar]) -> Vec<u32> {
    fn divide(stars: &[PlacedStar], order: &mut [u32], levels: usize) {
        if levels == 0 || order.len() < 2 {
            return;
        }
        let (mut lo, mut hi) = ([u32::MAX; 3], [0; 3]);
        for &n in order.iter() {
            let at = stars[n as usize].steps;
            (lo, hi) = (std::array::from_fn(|i| at[i].min(lo[i])), std::array::from_fn(|i| at[i].max(hi[i])));
        }
        let axis = (0..3).max_by_key(|&i| hi[i] - lo[i]).unwrap();
        let half = order.len() / 2;
        order.select_nth_unstable_by_key(half, |&n| stars[n as usize].steps[axis]);
        let (first, second) = order.split_at_mut(half);
        divide(stars, first, levels - 1);
        divide(stars, second, levels - 1);
    }
    let mut order: Vec<u32> = (0..stars.len() as u32).collect();
    divide(stars, &mut order, 8);
    order
}

/// The stars of all chunks of a job, one after the other, and then [`space_order`] of each. `detail` is only needed for parallax errors.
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
    let mut out = Vec::with_capacity(all * (GPU_STAR + ORDER));
    let mut orders = Vec::with_capacity(all * ORDER);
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
            placed.push(PlacedStar { steps, mag, color, quality, err, is_replaced: false });
        });
        if job.without_dust {
            // Others can be the brightest ones now.
            placed.sort_by_key(|s| s.mag);
        }
        let corner = [chunk.corner.x, chunk.corner.y, chunk.corner.z];
        let header = pack(&placed, corner, chunk.step, GAIA_ERR_STEP, details.is_some(), &mut out);
        orders.extend(space_order(&placed).into_iter().flat_map(u32::to_le_bytes));
        headers.push(BrickHeader { without_dust: job.without_dust, ..header });
    }
    out.append(&mut orders);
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
    /// Pages, then the first page of the layer below chunks.
    Pages(Vec<HazePage>, u32),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HazePage {
    pub page: u32,
    /// Compressed.
    pub bytes: u32,
    /// The first page of the layer below it.
    pub next: u32,
    /// The first pairs of the pieces that are needed, or nothing for the whole page.
    pub pieces: Option<Vec<u32>>,
}

/// The sizes, or pages and pieces for the graphics card, one after the other.
pub fn load_haze(job: &HazeJob, mut data: &[u8]) -> Result<Vec<u8>> {
    match job {
        &HazeJob::Index(pages) => {
            ensure!(pages <= haze_tree::MAX_PAGES, "the index of the haze is damaged");
            let columns = crate::dr4_chunks::decompress(data, 4 * pages)?;
            ensure!(columns.len() == 4 * pages, "the index of the haze has the wrong size");
            Ok((0..pages).flat_map(|i| [0, 1, 2, 3].map(|b| columns[b * pages + i])).collect())
        }
        HazeJob::Pages(pages, below_chunks) => {
            let mut out = Vec::new();
            for HazePage { page, bytes, next, pieces } in pages {
                let (this, rest) = data.split_at_checked(*bytes as usize).context("a download is cut off")?;
                data = rest;
                let this = crate::dr4_chunks::decompress(this, haze_tree::MAX_PAGE_DATA)?;
                let start = out.len();
                let bytes = pieces.as_ref().map_or(haze_tree::PAGE_BYTES, |p| p.len() * haze_tree::PIECE_BYTES);
                out.resize(start + bytes, 0);
                match pieces {
                    Some(pieces) => haze_tree::read_pieces(&this, *page, *next, pieces, &mut out[start..])?,
                    None => haze_tree::read_page(&this, *page, *next, *below_chunks, &mut out[start..])?,
                }
            }
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dr4_packed::{open_folder, write_test_chunks_with};
    use crate::gaia3d::{Star3D, LAYER_CURATED};
    use crate::dr4_source::Dr4Map;
    use crate::dr4_store::{abs_mag, distance_range, Dr4Distances};
    use std::sync::atomic::AtomicU64;

    #[test]
    fn test_parts_of_a_chunk_are_compact() {
        let mut seed = 1u32;
        let mut random = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 12
        };
        for num_stars in [0, 1, 2, 63, 64, 100, 2048] {
            let place = |_| PlacedStar { steps: [random(), random(), random()], mag: 0, color: 0, quality: 0, err: 0, is_replaced: false };
            let stars: Vec<PlacedStar> = (0..num_stars).map(place).collect();
            let order = space_order(&stars);
            let mut all = order.clone();
            all.sort_unstable();
            assert!(all.into_iter().eq(0..num_stars as u32));
            if num_stars == 2048 {
                // Four of these 64 parts lie along each axis.
                for part in order.chunks(32) {
                    let side = |i: usize| {
                        let along = || part.iter().map(|&n| stars[n as usize].steps[i]);
                        along().max().unwrap() - along().min().unwrap()
                    };
                    assert!((0..3).all(|i| side(i) < 1 << 19), "{:?} of 2^20", [side(0), side(1), side(2)]);
                }
            }
        }
    }

    #[test]
    fn test_haze_settles_on_blobs_that_fit() {
        // Four times the tolerance leaves about half to two thirds of the pages.
        for power in [0.2, 0.3, 0.5, 0.8] {
            let mut coarser = 1.0;
            // The camera goes to places that need different amounts of room.
            for all in [0.3, 1.1, 3.0, 0.9, 1.6, 0.96, 0.2f32] {
                let need = |coarser: f32| all * coarser.powf(-power);
                let steps: Vec<f32> = (0..60)
                    .map(|_| {
                        coarser = next_coarser(coarser, need(coarser), true);
                        coarser
                    })
                    .collect();
                assert!(steps[40..].iter().all(|&c| c == coarser), "back and forth at {all}, {power}: {steps:?}");
                assert!(need(coarser) <= 0.97 && (coarser == 1.0 || need(coarser) >= 0.75), "{all}, {power}");
            }
            assert_eq!(coarser, 1.0);
        }
        // Before everything is there, a view can need more than it seems.
        assert_eq!(next_coarser(2.0, 0.1, false), 2.0);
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
        let listed: Vec<Star3D> = crate::bright_stars::stars(false).iter().filter(|s| s.layer != LAYER_CURATED).step_by(29).copied().collect();
        write_test_chunks_with(&dir, &listed);
        let (packed, index) = open_folder(&dir, &dir, &AtomicU64::new(0)).unwrap();
        let Dr4Map::Chunks(index) = index else { panic!("not chunk files") };
        let [pages, render, detail] = index
            .files
            .clone()
            .map(|list| list.iter().flat_map(|(path, _)| std::fs::read(dir.join(path)).unwrap()).collect::<Vec<u8>>());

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
        assert_eq!(index.replaced.len(), listed.len());
        let mut num_replaced = 0;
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
            let (stars, orders) = stars.split_at(stars.len() / (GPU_STAR + ORDER) * GPU_STAR);
            assert_eq!(orders.len(), headers.iter().map(|h| h.stars * ORDER).sum::<usize>());
            let mut marked = Vec::new();
            let mut left = stars;
            for h in &headers {
                let (this, rest) = left.split_at(h.stars * GPU_STAR);
                left = rest;
                let mut this = this.to_vec();
                mark_replaced(h, &mut this, &index.replaced);
                marked.push(this);
            }
            let mut words = stars.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
            for (n, (h, (cube, _))) in headers.iter().zip(neighbours).enumerate() {
                let mut wanted = packed.load_as(*cube, Dr4Distances::All, without_dust).unwrap();
                wanted.sort_by(|a, b| a.abs_mag.total_cmp(&b.abs_mag));
                assert_eq!((h.stars, h.without_dust), (wanted.len(), without_dust));
                assert_eq!(Some(h.kind as u8), index.kind(*cube));
                // Exactly those stars are marked that the list has.
                for (record, s) in marked[n].chunks_exact(GPU_STAR).zip(&wanted) {
                    let is_listed = crate::bright_stars::replaces(s.catalog_id);
                    assert_eq!(record[11] != 0, is_listed, "{s:?}");
                    num_replaced += is_listed as usize;
                }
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
        assert!(num_replaced > 20, "only {num_replaced}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
