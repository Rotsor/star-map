//! Sky-column fetching for the curved HEALPix cache (`data/gaia3d/hpx_tiered/`).
//!
//! # Why columns
//! A Gaia `source_id` starts with the star's HEALPix pixel, so an ESA query over one pixel is a scan
//! of one contiguous primary-key range. That scan has to visit every source in the pixel *whatever
//! the parallax or magnitude filter is*. Measured on the live archive, a query costs 2-3 s for the
//! scan and its overhead (much more towards the Galactic bulge) plus only about 15 ms per thousand
//! stars returned. Asking for one parallax shell at a time repeats the expensive part 14 times.
//!
//! One [`HpxColumnJob`] therefore fetches everything a view needs from an order-1 pixel at once and
//! splits it locally into the usual per-`(tier, shell)` chunk files. The full sky takes 48 queries:
//! - Shells 0-5 (67-588 pc) are always fetched completely. They are small, and moving the camera
//!   soon needs the rest of them anyway.
//! - Shells 6-13 are limited to the tiers the view can show. The dwarfs there number in the millions.
//!
//! The same job can also fetch deep boxes ([`crate::gaia_boxes`]), which have no limit on `G`. Beyond
//! 220 pc those have smaller patches of their own, because the camera sees faint stars only nearby.

use crate::esa_tap::{parse_gaia_fits, GaiaRow, TapFormat};
use crate::gaia3d::{
    init_esa_auth_from_env_or_disk, load_stars_cache, run_esa_tap_async_with_retries,
    save_stars_cache, Star3D,
};
use crate::gaia_boxes::{
    box_shell_plx, box_tier, cut_into_boxes, is_deep, query_order, star_from_row, tier_and_shell,
    BoxKey, NUM_BOX_SHELLS, NUM_BOX_TIERS,
};
use crate::gaia_hpx::{
    compare_star_sets_bit_exact, hpx_source_id_range, shell_plx_bounds, source_id_to_hpx_ipix,
    MAX_HPX_ORDER, NUM_SHELLS,
};
use crate::gaia_hpx_tiered::{effective_radial_bounds, HpxTieredKey};
use crate::gaia_tiered::{tier_spec, NUM_TIERS, TIERED_MAX_G, TIERED_MIN_G};
use crate::star_bricks::sort_brightest_first;
use anyhow::{anyhow, Result};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

/// Row ceiling per column query. A column that reaches it is re-fetched as its 4 child pixels.
pub const COLUMN_MAXREC: usize = 2_000_000;
/// HEALPix order of a sky column: 48 pixels of about 29 degrees.
const COLUMN_ORDER: u8 = 1;
const NEAR_SHELLS: u8 = 6;
/// The two order-1 pixels at the Galactic centre. The archive needs 25-50 s to scan either one in one
/// query, but only 3-6 s for each of its quarters, so these are fetched as 4 parallel queries.
const DENSE_PIXELS: [u64; 2] = [28, 41];
/// Patches of this order take reasonable time even at the Galactic centre.
const DENSE_QUERY_ORDER: u8 = 3;
/// Deep boxes in this many leading shells are always fetched together.
const NEARBY_DEEP_SHELLS: u8 = 3;

/// HEALPix order of the chunk files cut from a column. Distant dwarf chunks hold the most stars, so
/// they are kept smaller to stay cheap to load and cull.
#[inline]
pub const fn chunk_order(tier: u8, shell: u8) -> u8 {
    if shell >= NEAR_SHELLS && tier >= 2 {
        2
    } else {
        1
    }
}

/// Tier range wanted from each shell.
type ShellTiers<const N: usize> = [Option<(u8, u8)>; N];

/// Runs of neighbouring shells with the same tier range: `(first shell, last shell, tiers)`.
fn shell_runs<const N: usize>(tiers: ShellTiers<N>) -> Vec<(u8, u8, (u8, u8))> {
    let mut runs: Vec<(u8, u8, (u8, u8))> = Vec::new();
    for (shell, range) in (0u8..).zip(tiers) {
        let Some(range) = range else {
            continue;
        };
        match runs.last_mut() {
            Some((_, last, r)) if *last + 1 == shell && *r == range => *last = shell,
            _ => runs.push((shell, shell, range)),
        }
    }
    runs
}

fn widen(range: &mut Option<(u8, u8)>, tier: u8) {
    let (lo, hi) = range.unwrap_or((tier, tier));
    *range = Some((lo.min(tier), hi.max(tier)));
}

/// Sky pixel `(order, ipix)` of a column, independent of how much of it is requested.
pub type ColumnPixel = (u8, u64);

/// One ESA query: the stars of a sky pixel, in a range of tiers for each shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HpxColumnJob {
    pub order: u8,
    pub ipix: u64,
    /// Inclusive tier range wanted from each shell, for the files that end at `G < 15.2`.
    tiers: ShellTiers<{ NUM_SHELLS as usize }>,
    /// The same for deep boxes.
    deep: ShellTiers<{ NUM_BOX_SHELLS as usize }>,
}

impl HpxColumnJob {
    fn new((order, ipix): ColumnPixel) -> Self {
        let (tiers, deep) = ([None; NUM_SHELLS as usize], [None; NUM_BOX_SHELLS as usize]);
        Self { order, ipix, tiers, deep }
    }

    fn whole(pixel: ColumnPixel) -> Self {
        Self { tiers: [Some((0, NUM_TIERS - 1)); NUM_SHELLS as usize], ..Self::new(pixel) }
    }

    /// Widen the job so that it provides `(tier, shell)`.
    fn request(&mut self, tier: u8, shell: u8) {
        if shell < NEAR_SHELLS {
            self.tiers[..NEAR_SHELLS as usize].fill(Some((0, NUM_TIERS - 1)));
        } else {
            widen(&mut self.tiers[shell as usize], tier);
        }
    }

    /// Widen the job so that it provides a box of the old or the new cache.
    fn request_box(&mut self, key: BoxKey) {
        if key.old_key().is_some() {
            self.request(key.tier, key.shell);
        } else if key.shell < NEARBY_DEEP_SHELLS {
            self.deep[..NEARBY_DEEP_SHELLS as usize].fill(Some((NUM_TIERS, NUM_BOX_TIERS - 1)));
        } else {
            widen(&mut self.deep[key.shell as usize], key.tier);
        }
    }

    #[inline]
    pub fn pixel(self) -> ColumnPixel {
        (self.order, self.ipix)
    }

    pub fn display_label(self) -> String {
        let label = |(a, b, (lo, hi)): &(u8, u8, (u8, u8))| format!("s{a:02}-{b:02}:T{lo}-{hi}");
        let runs: Vec<String> = shell_runs(self.tiers).iter().map(label).collect();
        let deep: Vec<String> = shell_runs(self.deep).iter().map(label).collect();
        let deep = if deep.is_empty() { deep } else { [vec!["deep".to_string()], deep].concat() };
        format!("HPX o{} p{} {}", self.order, self.ipix, [runs, deep].concat().join(" "))
    }

    /// True if finishing this job provides (at least part of) chunk `key`.
    pub fn covers(self, key: HpxTieredKey) -> bool {
        let common = self.order.min(key.order);
        self.tiers[key.shell as usize].is_some_and(|(lo, hi)| (lo..=hi).contains(&key.tier))
            && key.at_order(common).ipix == self.ipix >> (2 * (self.order - common) as u32)
    }

    /// Like [`Self::covers`], for a box of the old or the new cache.
    pub fn covers_box(self, key: BoxKey) -> bool {
        if let Some(old) = key.old_key() {
            return self.covers(old);
        }
        let common = self.order.min(key.order);
        self.deep[key.shell as usize].is_some_and(|(lo, hi)| (lo..=hi).contains(&key.tier))
            && key.at_order(common).ipix == self.ipix >> (2 * (self.order - common) as u32)
    }

    /// The `(tier, shell)` pairs of deep boxes this job fetches.
    fn deep_tier_shells(self) -> impl Iterator<Item = (u8, u8)> {
        (0u8..)
            .zip(self.deep)
            .filter_map(|(shell, range)| Some((shell, range?)))
            .flat_map(|(shell, (lo, hi))| (lo..=hi).map(move |tier| (tier, shell)))
            .filter(|&(tier, shell)| is_deep(tier, shell))
    }

    /// The `(tier, shell)` pairs this job fetches, skipping those that cannot contain stars.
    fn tier_shells(self) -> impl Iterator<Item = (u8, u8)> {
        (0u8..)
            .zip(self.tiers)
            .filter_map(|(shell, range)| Some((shell, range?)))
            .flat_map(|(shell, (lo, hi))| (lo..=hi).map(move |tier| (tier, shell)))
            .filter(|&(tier, shell)| effective_radial_bounds(tier, shell).is_some())
    }

    /// Every chunk this job produces.
    pub fn chunk_keys(self) -> Vec<HpxTieredKey> {
        self.tier_shells()
            .flat_map(|(tier, shell)| {
                let order = chunk_order(tier, shell).max(self.order);
                let shift = 2 * (order - self.order) as u32;
                (0..1u64 << shift).map(move |sub| HpxTieredKey {
                    tier,
                    shell,
                    order,
                    ipix: (self.ipix << shift) + sub,
                })
            })
            .collect()
    }

    fn children(self) -> [HpxColumnJob; 4] {
        std::array::from_fn(|i| HpxColumnJob {
            order: self.order + 1,
            ipix: (self.ipix << 2) + i as u64,
            ..self
        })
    }

    /// The archive queries that together return this column's stars.
    fn queries(self) -> Vec<HpxColumnJob> {
        let dense = |order: u8| {
            order < DENSE_QUERY_ORDER
                && order >= COLUMN_ORDER
                && DENSE_PIXELS.contains(&(self.ipix >> (2 * (order - COLUMN_ORDER))))
        };
        if dense(self.order) {
            self.children().to_vec()
        } else {
            vec![self]
        }
    }

    pub fn tap_sql(self, maxrec: usize) -> String {
        const K: &str = "parallax * POWER(10, 0.2 * phot_g_mean_mag)";
        let (id_min, id_max) = hpx_source_id_range(self.order, self.ipix);
        let shells: Vec<String> = shell_runs(self.tiers)
            .into_iter()
            .map(|(first, last, (tier_lo, tier_hi))| {
                let p_lo = shell_plx_bounds(last).0;
                let p_hi = shell_plx_bounds(first).1;
                let brighter_bound = tier_spec(tier_lo)
                    .k_lo_sql
                    .map(|k_lo| format!(" AND {} >= {}", K, k_lo))
                    .unwrap_or_default();
                format!(
                    "(parallax >= {:.4} AND parallax < {:.4}{} AND {} < {})",
                    p_lo, p_hi, brighter_bound, K, tier_spec(tier_hi).k_hi_sql
                )
            })
            .collect();
        // Slightly more than needed, because `cut_into_boxes` decides what belongs to a box.
        let deep = shell_runs(self.deep).into_iter().map(|(first, last, (tier_lo, tier_hi))| {
            let p_lo = box_shell_plx(last).0 - 1e-6;
            let p_hi = box_shell_plx(first).1 + 1e-6;
            let (k_lo, k_hi) = (box_tier(tier_lo).k_lo, box_tier(tier_hi).k_hi);
            let mut clause = format!("(parallax >= {p_lo:.6} AND parallax < {p_hi:.6}");
            if k_lo > 0.0 {
                clause += &format!(" AND {K} >= {:.6}", k_lo * (1.0 - 1e-7));
            }
            if k_hi.is_finite() {
                clause += &format!(" AND {K} < {:.6}", k_hi * (1.0 + 1e-7));
            }
            clause + ")"
        });
        let limited = format!(
            "phot_g_mean_mag < {:.2} AND ({})",
            TIERED_MAX_G,
            shells.join(" OR ")
        );
        let deep: Vec<String> = deep.collect();
        let wanted = match (shells.is_empty(), deep.is_empty()) {
            (_, true) => limited,
            (true, false) => format!("({})", deep.join(" OR ")),
            (false, false) => format!("(({}) OR {})", limited, deep.join(" OR ")),
        };
        format!(
            "SELECT TOP {} source_id, ra, dec, parallax, parallax_error, phot_g_mean_mag, bp_rp FROM gaiadr3.gaia_source WHERE source_id >= {} AND source_id <= {} AND parallax_over_error > 5 AND phot_g_mean_mag >= {:.2} AND {}",
            maxrec, id_min, id_max, TIERED_MIN_G, wanted
        )
    }
}

/// Sky pixels of the columns that together provide a chunk.
fn column_pixels(
    key: HpxTieredKey,
    is_split: impl Fn(HpxTieredKey) -> bool,
) -> Vec<ColumnPixel> {
    if key.order < COLUMN_ORDER {
        let shift = 2 * (COLUMN_ORDER - key.order) as u32;
        (0..1u64 << shift).map(|sub| (COLUMN_ORDER, (key.ipix << shift) + sub)).collect()
    } else {
        let mut order = COLUMN_ORDER;
        while order < key.order && is_split(key.at_order(order)) {
            order += 1;
        }
        vec![(order, key.at_order(order).ipix)]
    }
}

/// Collects wanted boxes into one job per sky pixel, in the order in which the pixels first occur.
#[derive(Default)]
struct Plan {
    jobs: Vec<HpxColumnJob>,
    by_pixel: HashMap<ColumnPixel, usize>,
}

impl Plan {
    fn job(&mut self, pixel: ColumnPixel) -> &mut HpxColumnJob {
        let slot = *self.by_pixel.entry(pixel).or_insert_with(|| {
            self.jobs.push(HpxColumnJob::new(pixel));
            self.jobs.len() - 1
        });
        &mut self.jobs[slot]
    }
}

/// Turn missing chunks (most important first) into the fewest column queries that provide them,
/// in the same priority order. `is_split` tells whether a column at that chunk's pixel is known to
/// exceed [`COLUMN_MAXREC`], in which case its child pixels are requested instead.
pub fn plan_column_jobs(
    missing: &[HpxTieredKey],
    is_split: impl Fn(HpxTieredKey) -> bool,
) -> Vec<HpxColumnJob> {
    let mut plan = Plan::default();
    for &key in missing {
        for pixel in column_pixels(key, &is_split) {
            plan.job(pixel).request(key.tier, key.shell);
        }
    }
    plan.jobs
}

/// The same for boxes of the old and the new cache.
pub fn plan_box_jobs(
    missing: &[BoxKey],
    is_split: impl Fn(HpxTieredKey) -> bool,
) -> Vec<HpxColumnJob> {
    let mut plan = Plan::default();
    for &key in missing {
        let pixels = match key.old_key() {
            Some(old) => column_pixels(old, &is_split),
            None => {
                let order = query_order(key.shell).min(key.order);
                vec![(order, key.at_order(order).ipix)]
            }
        };
        for pixel in pixels {
            plan.job(pixel).request_box(key);
        }
    }
    plan.jobs
}

fn is_usable(r: &GaiaRow) -> bool {
    r.parallax > 0.0 && r.ra.is_finite() && r.dec.is_finite() && r.g_mag.is_finite()
}

/// Cut downloaded rows into the job's deep boxes.
fn cut_deep_boxes(job: HpxColumnJob, rows: &[GaiaRow]) -> Vec<(BoxKey, Vec<Star3D>)> {
    let mut stars: BTreeMap<(u8, u8), Vec<Star3D>> =
        job.deep_tier_shells().map(|tier_shell| (tier_shell, Vec::new())).collect();
    for r in rows.iter().filter(|r| is_usable(r)) {
        if let Some(list) = tier_and_shell(r).and_then(|tier_shell| stars.get_mut(&tier_shell)) {
            list.push(star_from_row(r));
        }
    }
    let pixel = job.pixel();
    stars.into_iter().flat_map(|(key, stars)| cut_into_boxes(key, pixel, stars)).collect()
}

/// Split downloaded rows into the job's chunks. Uses the same 64-bit `parallax * 10^(0.2 G)` tier
/// test and parallax shell edges as the SQL. Every chunk gets an entry, even when it is empty.
fn split_into_chunks(job: HpxColumnJob, rows: &[GaiaRow]) -> Vec<(HpxTieredKey, Vec<Star3D>)> {
    /// `TIERED_MAX_G` as the SQL compares it: in double precision.
    const MAX_G: f64 = 15.20;
    let mut chunks: Vec<(HpxTieredKey, Vec<Star3D>)> =
        job.chunk_keys().into_iter().map(|k| (k, Vec::new())).collect();
    let slot_of: HashMap<HpxTieredKey, usize> =
        chunks.iter().enumerate().map(|(i, (k, _))| (*k, i)).collect();
    let k_hi: [f64; NUM_TIERS as usize] =
        std::array::from_fn(|t| tier_spec(t as u8).k_hi_sql.parse().unwrap());
    for r in rows {
        if !is_usable(r) || r.g_mag as f64 >= MAX_G {
            continue;
        }
        let k = r.parallax * 10.0_f64.powf(0.2 * r.g_mag as f64);
        let Some(tier) = k_hi.iter().position(|&hi| k < hi) else {
            continue;
        };
        let Some(shell) = (0..NUM_SHELLS).find(|&s| {
            let (lo, hi) = shell_plx_bounds(s);
            r.parallax >= lo && r.parallax < hi
        }) else {
            continue;
        };
        let tier = tier as u8;
        let order = chunk_order(tier, shell).max(job.order);
        let ipix = source_id_to_hpx_ipix(r.source_id, order);
        if let Some(&slot) = slot_of.get(&HpxTieredKey { tier, shell, order, ipix }) {
            chunks[slot].1.push(star_from_row(r));
        }
    }
    for (_, stars) in &mut chunks {
        sort_brightest_first(stars);
    }
    chunks
}

/// What one column job produced. `chunks` and `split` are valid even when `error` is set.
#[derive(Default)]
pub struct HpxColumnResult {
    /// Chunk files written to the cache.
    pub chunks: Vec<HpxTieredKey>,
    /// Files with deep boxes written to the cache.
    pub deep: Vec<BoxKey>,
    /// Chunks whose pixel exceeded the row ceiling and now live one order finer.
    pub split: Vec<HpxTieredKey>,
    pub rows: usize,
    pub error: Option<String>,
}

pub struct HpxColumnMsg {
    pub job: HpxColumnJob,
    pub result: HpxColumnResult,
}

/// Fetch one column from ESA and persist its chunks.
pub fn fetch_column(cache_dir: &Path, job: HpxColumnJob) -> HpxColumnResult {
    store_column(cache_dir, job, &fetch_rows)
}

/// Persist the chunks of one column. `fetch` returns the stars of a job and counts them, or `None` if
/// they were too many.
pub fn store_column(cache_dir: &Path, job: HpxColumnJob, fetch: &Fetch) -> HpxColumnResult {
    let mut out = HpxColumnResult::default();
    if let Err(e) = fetch_column_into(cache_dir, job, fetch, &mut out) {
        out.error = Some(e.to_string());
    }
    out
}

/// Download the stars of a column. `None` if a query reached the row limit.
fn fetch_rows(job: HpxColumnJob, row_count: &mut usize) -> Result<Option<Vec<GaiaRow>>> {
    let fetch = |query: HpxColumnJob| {
        let (body, count) = run_esa_tap_async_with_retries(
            &query.display_label(),
            &query.tap_sql(COLUMN_MAXREC),
            COLUMN_MAXREC,
            TapFormat::Fits,
        )?;
        let rows = if count < COLUMN_MAXREC { Some(parse_gaia_fits(&body)?) } else { None };
        Ok((rows, count))
    };
    let results: Vec<Result<(Option<Vec<GaiaRow>>, usize)>> = std::thread::scope(|scope| {
        let threads: Vec<_> =
            job.queries().into_iter().map(|query| scope.spawn(move || fetch(query))).collect();
        threads
            .into_iter()
            .map(|t| t.join().unwrap_or_else(|_| Err(anyhow!("Column download thread panicked"))))
            .collect()
    });
    let mut all = Some(Vec::new());
    for result in results {
        let (rows, count) = result?;
        *row_count += count;
        all = all.zip(rows).map(|(mut all, rows)| {
            all.extend(rows);
            all
        });
    }
    Ok(all)
}

type Fetch<'a> = dyn Fn(HpxColumnJob, &mut usize) -> Result<Option<Vec<GaiaRow>>> + 'a;

fn fetch_column_into(
    cache_dir: &Path,
    job: HpxColumnJob,
    fetch: &Fetch,
    out: &mut HpxColumnResult,
) -> Result<()> {
    let rows = fetch(job, &mut out.rows)?;
    if rows.is_none() && job.order < MAX_HPX_ORDER {
        for (tier, shell) in job.tier_shells() {
            let key = HpxTieredKey { tier, shell, order: job.order, ipix: job.ipix };
            let marker = key.split_marker_path(cache_dir);
            if let Some(dir) = marker.parent() {
                fs::create_dir_all(dir)?;
            }
            fs::write(&marker, b"SPLT")?;
            out.split.push(key);
        }
        for child in job.children() {
            fetch_column_into(cache_dir, child, fetch, out)?;
        }
        return Ok(());
    }

    let rows = rows.ok_or_else(|| anyhow!("{} has too many stars", job.display_label()))?;
    for (key, stars) in split_into_chunks(job, &rows) {
        save_stars_cache(&key.bin_path(cache_dir), &stars)?;
        out.chunks.push(key);
    }
    for (key, stars) in cut_deep_boxes(job, &rows) {
        save_stars_cache(&key.path(cache_dir), &stars)?;
        out.deep.push(key);
    }
    Ok(())
}

/// In-memory index of the chunk files on disk, at whatever mix of HEALPix orders they were fetched.
#[derive(Default)]
pub struct HpxChunkIndex {
    chunks: HashSet<HpxTieredKey>,
    split: HashSet<HpxTieredKey>,
    /// Every coarser pixel above a cached chunk or split marker.
    above: HashSet<HpxTieredKey>,
}

impl HpxChunkIndex {
    pub fn scan(cache_dir: &Path) -> Self {
        let mut index = Self::default();
        if let Ok(entries) = fs::read_dir(cache_dir.join("hpx_tiered")) {
            for entry in entries.flatten() {
                match entry.file_name().to_str().and_then(HpxTieredKey::from_filename) {
                    Some((key, true)) => index.insert_split(key),
                    Some((key, false)) => index.insert(key),
                    None => {}
                }
            }
        }
        index
    }

    pub fn len(&self) -> usize {
        self.chunks.len()
    }

    pub fn insert(&mut self, key: HpxTieredKey) {
        self.chunks.insert(key);
        for order in (0..key.order).rev() {
            if !self.above.insert(key.at_order(order)) {
                break;
            }
        }
    }

    pub fn insert_split(&mut self, key: HpxTieredKey) {
        self.split.insert(key);
        self.above.insert(key);
        for order in 0..key.order {
            self.above.insert(key.at_order(order));
        }
    }

    pub fn remove(&mut self, key: HpxTieredKey) {
        self.chunks.remove(&key);
    }

    #[inline]
    pub fn is_cached(&self, key: HpxTieredKey) -> bool {
        self.chunks.contains(&key)
    }

    /// True if `key` is cached and no coarser cached chunk contains it.
    pub fn is_coarsest_cached(&self, key: HpxTieredKey) -> bool {
        (0..=key.order).map(|o| key.at_order(o)).find(|&k| self.is_cached(k)) == Some(key)
    }

    #[inline]
    pub fn is_split(&self, key: HpxTieredKey) -> bool {
        self.split.contains(&key)
    }

    /// True if a traversal looking for `key`'s stars has to look at its 4 children: nothing is
    /// cached at `key` itself, and it is either coarser than the chunks a column gives or already has
    /// finer data below it.
    #[inline]
    pub fn must_descend(&self, key: HpxTieredKey) -> bool {
        key.order < MAX_HPX_ORDER
            && (key.order < chunk_order(key.tier, key.shell) || self.above.contains(&key))
    }

    /// Collect the cached chunks that together cover `key` into `found`, and the parts that are not
    /// cached into `missing`.
    pub fn resolve(
        &self,
        key: HpxTieredKey,
        found: &mut Vec<HpxTieredKey>,
        missing: &mut Vec<HpxTieredKey>,
    ) {
        if effective_radial_bounds(key.tier, key.shell).is_none() {
            return;
        }
        if let Some(hit) = (0..=key.order).map(|o| key.at_order(o)).find(|&k| self.is_cached(k)) {
            found.push(hit);
        } else if self.above.contains(&key) && key.order < MAX_HPX_ORDER {
            for child in key.children() {
                self.resolve(child, found, missing);
            }
        } else {
            missing.push(key);
        }
    }
}

/// `--verify-hpx-columns`: fetch a few sky columns live into a scratch directory, compare every star
/// bit for bit with the chunks already in the user's cache, and report how long the queries took.
/// The cache itself is only read.
pub fn run_live_column_verification(data_root: &Path) -> Result<()> {
    const COLUMNS: usize = 5;
    let cache_dir = data_root.join("gaia3d");
    let index = HpxChunkIndex::scan(&cache_dir);
    init_esa_auth_from_env_or_disk(&cache_dir);

    // Whole columns: the quartered pixels, then those with the most reference chunks already cached.
    let mut jobs: Vec<(usize, HpxColumnJob)> = (0..12u64 << (2 * COLUMN_ORDER))
        .map(|ipix| {
            let job = HpxColumnJob::whole((COLUMN_ORDER, ipix));
            (index.chunks.iter().filter(|&&k| job.covers(k)).count(), job)
        })
        .filter(|(cached, _)| *cached > 0)
        .collect();
    jobs.sort_by_key(|(cached, job)| {
        (!DENSE_PIXELS.contains(&job.ipix), std::cmp::Reverse(*cached), job.ipix)
    });
    jobs.truncate(COLUMNS);
    if jobs.is_empty() {
        return Err(anyhow!("No chunks cached in {:?} to compare with", cache_dir));
    }

    let scratch = std::env::temp_dir().join(format!("hpx_columns_{}", std::process::id()));
    println!("Fetching {} complete sky columns...", jobs.len());
    let queue = Mutex::new(jobs.into_iter());
    let compared = Mutex::new((0usize, 0usize));
    let all_start = Instant::now();
    let outcome: Result<Vec<()>> = std::thread::scope(|scope| {
        let worker = || -> Result<()> {
            loop {
                let Some((_, job)) = queue.lock().unwrap().next() else {
                    return Ok(());
                };
                let start = Instant::now();
                let fetched = fetch_column(&scratch, job);
                let seconds = start.elapsed().as_secs_f64();
                if let Some(e) = fetched.error {
                    return Err(anyhow!("{}: {}", job.display_label(), e));
                }
                let (chunks, stars) = compare_with_cache(&cache_dir, &index, &scratch, &fetched.chunks)?;
                println!(
                    "  pixel {:>2} {:>5.1} s  {:>7} stars in {:>2} chunks | {} chunks, {} stars match the cache",
                    job.ipix, seconds, fetched.rows, fetched.chunks.len(), chunks, stars
                );
                let mut total = compared.lock().unwrap();
                *total = (total.0 + chunks, total.1 + stars);
            }
        };
        let handles: Vec<_> = (0..COLUMNS).map(|_| scope.spawn(worker)).collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let _ = fs::remove_dir_all(&scratch);
    outcome?;
    let (chunks, stars) = *compared.lock().unwrap();
    println!(
        "BIT-EXACT: {} stars of {} cached chunks reproduced in {:.1} s",
        stars, chunks, all_start.elapsed().as_secs_f64()
    );
    Ok(())
}

/// Compare fetched chunks with cached ones of the same or any finer/coarser order.
fn compare_with_cache(
    cache_dir: &Path,
    index: &HpxChunkIndex,
    fetched_dir: &Path,
    fetched: &[HpxTieredKey],
) -> Result<(usize, usize)> {
    let (mut chunks, mut total) = (0, 0);
    for &new_key in fetched {
        let new_stars = load_stars_cache(&new_key.bin_path(fetched_dir))?;
        for &old_key in &index.chunks {
            let common = old_key.order.min(new_key.order);
            if (old_key.tier, old_key.shell) != (new_key.tier, new_key.shell)
                || old_key.at_order(common) != new_key.at_order(common)
            {
                continue;
            }
            // Compare only the sky both chunks have in common.
            let within = |stars: &[Star3D], k: HpxTieredKey| -> Vec<Star3D> {
                let inside = |s: &&Star3D| source_id_to_hpx_ipix(s.catalog_id, k.order) == k.ipix;
                stars.iter().filter(inside).copied().collect()
            };
            let old_stars = within(&load_stars_cache(&old_key.bin_path(cache_dir))?, new_key);
            let report = compare_star_sets_bit_exact(&old_stars, &within(&new_stars, old_key));
            if !report.is_bit_perfect() {
                return Err(anyhow!(
                    "{} differs from the cache: {} stars missing, {} extra, {} changed (e.g. {:?})",
                    new_key.display_label(),
                    report.only_in_old.len(),
                    report.only_in_new.len(),
                    report.field_bit_mismatches.len(),
                    report.field_bit_mismatches.first()
                ));
            }
            chunks += 1;
            total += old_stars.len();
        }
    }
    Ok((chunks, total))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gaia_hpx_tiered::default_order_for_tier_shell;

    fn key(tier: u8, shell: u8, order: u8, ipix: u64) -> HpxTieredKey {
        HpxTieredKey { tier, shell, order, ipix }
    }

    #[test]
    fn test_full_sky_needs_48_queries() {
        let mut missing = Vec::new();
        for tier in 0..NUM_TIERS {
            for shell in 0..NUM_SHELLS {
                if effective_radial_bounds(tier, shell).is_some() {
                    let order = default_order_for_tier_shell(tier, shell);
                    missing.extend((0..12u64 << (2 * order)).map(|p| key(tier, shell, order, p)));
                }
            }
        }
        let jobs = plan_column_jobs(&missing, |_| false);
        assert_eq!(jobs.len(), 48);
        for k in missing {
            assert!(jobs.iter().any(|j| j.covers(k)), "{:?} is not fetched by any job", k);
        }
    }

    #[test]
    fn test_plan_keeps_priority_trims_far_shells_and_descends_into_split_pixels() {
        let missing =
            [key(3, 7, 2, 90), key(4, 2, 1, 5), key(2, 9, 3, 90 * 4 + 1), key(5, 0, 0, 1)];
        let jobs = plan_column_jobs(&missing, |_| false);
        // Most important first. The order-0 chunk covers pixels 4..8, of which 5 is already planned.
        let pixels: Vec<ColumnPixel> = jobs.iter().map(|j| j.pixel()).collect();
        assert_eq!(pixels, [(1, 22), (1, 5), (1, 4), (1, 6), (1, 7)]);
        assert_eq!(shell_runs(jobs[0].tiers), [(7, 7, (3, 3)), (9, 9, (2, 2))]);
        assert_eq!(shell_runs(jobs[1].tiers), [(0, 5, (0, 5))]);

        let deep = plan_column_jobs(&[key(2, 9, 3, 361)], |k| k == key(2, 9, 1, 22));
        assert_eq!(deep[0].pixel(), (2, 90));
    }

    #[test]
    fn test_dense_columns_are_fetched_in_quarters() {
        assert_eq!(HpxColumnJob::whole((1, 7)).queries().len(), 1);
        for ipix in DENSE_PIXELS {
            let job = HpxColumnJob::whole((1, ipix));
            let ranges: Vec<(u64, u64)> =
                job.queries().iter().map(|q| hpx_source_id_range(q.order, q.ipix)).collect();
            assert_eq!(ranges.len(), 4);
            // The quarters cover the pixel exactly, without gaps or overlaps.
            assert_eq!((ranges[0].0, ranges[3].1), hpx_source_id_range(1, ipix));
            assert!(ranges.windows(2).all(|w| w[0].1 + 1 == w[1].0));
            assert!(job.queries().iter().all(|q| q.tiers == job.tiers));
        }
    }

    #[test]
    fn test_column_sql_has_one_clause_per_shell_run() {
        let mut job = HpxColumnJob::new((1, 7));
        job.request(4, 2);
        for (tier, shell) in [(0, 6), (3, 6), (2, 7), (2, 8)] {
            job.request(tier, shell);
        }
        let sql = job.tap_sql(1000);
        assert_eq!(shell_runs(job.tiers), [(0, 5, (0, 5)), (6, 6, (0, 3)), (7, 8, (2, 2))]);
        assert!(sql.contains("(parallax >= 1.7000 AND parallax < 15.0000 AND parallax * POWER"));
        assert_eq!(sql.matches(" OR ").count(), 2);
        // Only the last run starts at a tier with a bright limit.
        assert_eq!(sql.matches(">= 158.489319").count(), 1);
        assert_eq!(sql.matches("TOP 1000 ").count(), 1);
    }

    #[test]
    fn test_split_into_chunks_matches_shells_and_tiers_exactly() {
        let mut job = HpxColumnJob::new((1, 9));
        job.request(4, 1);
        job.request(3, 6);
        let shift = 59 - 2;
        let mut rows = Vec::new();
        for i in 0..4_000u64 {
            let t = i as f64 / 4_000.0;
            rows.push(GaiaRow {
                // Spread over all 4 child pixels, which get their own far dwarf chunks.
                source_id: (9u64 << shift) + ((i % 4) << (shift - 2)) + i,
                ra: 10.0 + t,
                dec: 5.0 - t,
                parallax: 1.0 + 13.99 * t,
                parallax_error: 0.01,
                g_mag: (8.2 + 6.99 * ((i * 37) % 4_000) as f64 / 4_000.0) as f32,
                bp_rp: if i % 50 == 0 { f32::NAN } else { 0.9 },
            });
        }
        rows[3].g_mag = f32::NAN;
        let chunks = split_into_chunks(job, &rows);
        assert_eq!(chunks.len(), job.chunk_keys().len());
        let mut kept = 0;
        for (k, stars) in &chunks {
            kept += stars.len();
            assert!(stars.windows(2).all(|w| w[0].abs_mag <= w[1].abs_mag));
            let (lo, hi) = shell_plx_bounds(k.shell);
            for s in stars {
                assert_eq!(source_id_to_hpx_ipix(s.catalog_id, k.order), k.ipix);
                let r = &rows[(s.catalog_id & ((1u64 << (shift - 2)) - 1)) as usize];
                assert!(r.parallax >= lo && r.parallax < hi);
                let kk = r.parallax * 10f64.powf(0.2 * r.g_mag as f64);
                let spec = tier_spec(k.tier);
                assert!(kk < spec.k_hi_sql.parse().unwrap());
                assert!(spec.k_lo_sql.map_or(true, |lo| kk >= lo.parse().unwrap()));
                assert!(s.bp_rp.is_finite());
            }
        }
        let expected = rows
            .iter()
            .filter(|r| r.g_mag.is_finite())
            .filter(|r| {
                let k = r.parallax * 10f64.powf(0.2 * r.g_mag as f64);
                let (p_lo, p_hi) = shell_plx_bounds(6);
                let t3 = tier_spec(3);
                let in_t3 = k >= t3.k_lo_sql.unwrap().parse().unwrap()
                    && k < t3.k_hi_sql.parse().unwrap();
                (r.parallax >= 1.7 && k < 2511.886432)
                    || (r.parallax >= p_lo && r.parallax < p_hi && in_t3)
            })
            .count();
        assert!(chunks.iter().filter(|(k, v)| k.order == 2 && !v.is_empty()).count() == 4);
        assert_eq!(kept, expected);
    }

    fn dwarf(source_id: u64, parallax: f64, g_mag: f32) -> GaiaRow {
        let (ra, dec, parallax_error) = (10.0, 5.0, 0.01);
        GaiaRow { source_id, ra, dec, parallax, parallax_error, g_mag, bp_rp: 1.0 }
    }

    #[test]
    fn test_nearby_dwarfs_come_with_the_columns_and_distant_ones_in_small_patches() {
        let deep = |tier, shell, order, ipix| BoxKey { tier, shell, order, ipix, part: 0 };
        let near = deep(6, 1, 3, 9 << 4);
        let missing = [key(4, 1, 1, 9).into(), near, deep(5, 9, 4, 9 << 6), deep(3, 9, 3, 9 << 4)];
        let jobs = plan_box_jobs(&missing, |_| false);
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].pixel(), (1, 9));
        assert_eq!(shell_runs(jobs[0].tiers), [(0, 5, (0, 5))]);
        assert_eq!(shell_runs(jobs[0].deep), [(0, 2, (6, 8))]);
        assert_eq!(jobs[1].pixel(), (3, 9 << 4));
        assert_eq!(shell_runs(jobs[1].deep), [(9, 9, (3, 5))]);
        for k in missing {
            assert_eq!(jobs.iter().filter(|j| j.covers_box(k)).count(), 1, "{:?}", k);
        }
        // Only the old files have a limit on `G`.
        let sql = jobs[0].tap_sql(1000);
        assert!(sql.contains("AND ((phot_g_mean_mag < 15.20 AND ((parallax >= 1.7000"), "{}", sql);
        assert!(sql.contains(")) OR (parallax >= 4.539999 AND parallax < 15.000001"), "{}", sql);
        assert!(!jobs[1].tap_sql(1000).contains("phot_g_mean_mag <"));
    }

    #[test]
    fn test_truncated_result_is_never_saved_as_complete() {
        let dir = std::env::temp_dir().join(format!("truncated_{}", std::process::id()));
        let pixel = 9u64 << 4;
        let id = |sub: u64, i: u64| ((pixel << 2 | sub) << (59 - 8)) + i;
        let archive: Vec<GaiaRow> = (0..40u64)
            .map(|i| dwarf(id(i % 4, i), 0.5 + 0.001 * i as f64, 17.5))
            .collect();
        let mut job = HpxColumnJob::new((3, pixel));
        job.request_box(BoxKey { tier: 5, shell: 9, order: 3, ipix: pixel, part: 0 });
        // Patches of order 3 have too many stars, and one of the smaller ones cannot be downloaded.
        let result = store_column(&dir, job, &|query: HpxColumnJob, _: &mut usize| {
            if query.order == 3 {
                return Ok(None);
            }
            if query.ipix == pixel << 2 | 2 {
                return Err(anyhow!("offline"));
            }
            let (first, last) = hpx_source_id_range(query.order, query.ipix);
            Ok(Some(
                archive.iter().filter(|r| (first..=last).contains(&r.source_id)).copied().collect(),
            ))
        });
        assert_eq!(result.error.as_deref(), Some("offline"));
        assert!(result.deep.iter().all(|k| k.order == 4 && k.ipix >> 2 == pixel));
        let stars: usize = result
            .deep
            .iter()
            .map(|k| load_stars_cache(&k.path(&dir)).unwrap().len())
            .sum();
        assert_eq!(stars, 20, "only the two complete patches before the failure");
        let index = crate::gaia_boxes::DeepIndex::scan(&dir);
        assert_eq!(index.len(), result.deep.len());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_index_resolves_across_mixed_orders() {
        let mut index = HpxChunkIndex::default();
        let resolve = |index: &HpxChunkIndex, k| {
            let (mut found, mut missing) = (Vec::new(), Vec::new());
            index.resolve(k, &mut found, &mut missing);
            (found, missing)
        };
        // Finer chunks answer for a coarser key, with only the gaps reported missing.
        index.insert(key(3, 1, 1, 8));
        index.insert(key(3, 1, 1, 9));
        assert!(index.must_descend(key(3, 1, 0, 2)));
        let (found, missing) = resolve(&index, key(3, 1, 0, 2));
        assert_eq!(found, [key(3, 1, 1, 8), key(3, 1, 1, 9)]);
        assert_eq!(missing, [key(3, 1, 1, 10), key(3, 1, 1, 11)]);
        // A coarser chunk answers for a finer key.
        index.insert(key(2, 9, 2, 40));
        assert_eq!(resolve(&index, key(2, 9, 3, 163)), (vec![key(2, 9, 2, 40)], vec![]));
        assert!(!index.must_descend(key(2, 9, 2, 41)));
        // An overflowed pixel is only ever answered by its children.
        index.insert_split(key(2, 9, 2, 41));
        assert!(index.must_descend(key(2, 9, 2, 41)));
        assert_eq!(resolve(&index, key(2, 9, 2, 41)).1.len(), 4);
    }

    #[test]
    fn test_job_covers_coarser_and_finer_chunks_of_its_pixel_only() {
        let mut job = HpxColumnJob::new((1, 9));
        job.request(0, 0);
        assert!(job.covers(key(4, 1, 0, 2)));
        assert!(job.covers(key(4, 4, 2, 38)));
        assert!(!job.covers(key(4, 4, 2, 40)));
        assert!(!job.covers(key(4, 6, 2, 38)), "far shells are only fetched on request");
    }
}
