//! Downloads the boxes of [`crate::gaia_boxes`] from ESA.
//!
//! One query fetches many boxes: everything a view needs from one patch of sky, cut locally. A query
//! takes 4 s or more even for a handful of stars, and ESA scans all sources in the patch whatever else is
//! asked for, so the stars that the camera will need soon are fetched along:
//! - Up to 67 pc, one query gets all stars of the whole sky.
//! - Up to 588 pc, a patch of order 1 gets the tiers 0-5 of all shells, as moving the camera soon needs
//!   the rest anyway. Up to 220 pc that also goes for the tiers of the dwarfs.
//! - Beyond, queries are limited to the shells and tiers the view can show.

use crate::esa_tap::GaiaRow;
use crate::gaia3d::{save_stars_cache, Star3D};
use crate::gaia_boxes::{
    box_shell_plx, box_tier, can_hold_stars, cut_into_boxes, query_order, star_from_row,
    tier_and_shell, BoxKey, NEARBY_SHELLS, NUM_BOX_SHELLS, NUM_BOX_TIERS,
};
use crate::gaia_hpx::{hpx_source_id_range, MAX_HPX_ORDER};
use crate::gaia_hpx_columns::{run_queries, COLUMN_MAXREC, DENSE_PIXELS};
use crate::gaia_tiered::TIERED_MIN_G;
use anyhow::{anyhow, Result};
use std::collections::{BTreeMap, HashMap};
use std::ops::RangeInclusive;
use std::path::Path;

/// Shells between 67 and 588 pc, and those between 67 and 220 pc.
const COLUMN_SHELLS: RangeInclusive<u8> = 3..=8;
const DWARF_SHELLS: RangeInclusive<u8> = 3..=5;
const LAST_COLUMN_TIER: u8 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Patch {
    AllSky,
    /// HEALPix order and number.
    Pixel(u8, u64),
}

/// The stars of a patch of sky, in a range of tiers for each shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BoxJob {
    pub patch: Patch,
    /// Inclusive tier range wanted from each shell.
    tiers: [Option<(u8, u8)>; NUM_BOX_SHELLS as usize],
}

impl BoxJob {
    fn new(patch: Patch) -> Self {
        Self { patch, tiers: [None; NUM_BOX_SHELLS as usize] }
    }

    /// The patch in which a box is downloaded.
    fn patch_of(key: BoxKey) -> Patch {
        if key.shell < NEARBY_SHELLS {
            return Patch::AllSky;
        }
        let order = query_order(key.tier, key.shell).min(key.order);
        Patch::Pixel(order, key.at_order(order).ipix)
    }

    /// Widen the job so that it provides a box in its patch.
    fn request(&mut self, key: BoxKey) {
        let mut widen = |shells: RangeInclusive<u8>, tiers: (u8, u8)| {
            for shell in shells {
                let range = &mut self.tiers[shell as usize];
                let (lo, hi) = range.unwrap_or(tiers);
                *range = Some((lo.min(tiers.0), hi.max(tiers.1)));
            }
        };
        if key.shell < NEARBY_SHELLS {
            widen(0..=NEARBY_SHELLS - 1, (0, NUM_BOX_TIERS - 1));
        } else if key.tier <= LAST_COLUMN_TIER && COLUMN_SHELLS.contains(&key.shell) {
            widen(COLUMN_SHELLS, (0, LAST_COLUMN_TIER));
        } else if DWARF_SHELLS.contains(&key.shell) {
            widen(DWARF_SHELLS, (LAST_COLUMN_TIER + 1, NUM_BOX_TIERS - 1));
        } else {
            widen(key.shell..=key.shell, (key.tier, key.tier));
        }
    }

    /// Runs of neighbouring shells with the same tier range: `(first shell, last shell, tiers)`.
    fn shell_runs(self) -> Vec<(u8, u8, (u8, u8))> {
        let mut runs: Vec<(u8, u8, (u8, u8))> = Vec::new();
        for (shell, range) in (0u8..).zip(self.tiers) {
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

    pub fn display_label(self) -> String {
        let patch = match self.patch {
            Patch::AllSky => "all sky".to_string(),
            Patch::Pixel(order, ipix) => format!("o{} p{}", order, ipix),
        };
        let runs = self.shell_runs();
        let runs = runs.iter().map(|(a, b, (lo, hi))| format!(" s{a:02}-{b:02}:T{lo}-{hi}"));
        format!("Boxes {}{}", patch, runs.collect::<String>())
    }

    /// True if finishing this job provides box `key`.
    pub fn covers(self, key: BoxKey) -> bool {
        let in_patch = match self.patch {
            Patch::AllSky => true,
            Patch::Pixel(order, ipix) => key.order >= order && key.at_order(order).ipix == ipix,
        };
        in_patch
            && self.tiers[key.shell as usize].is_some_and(|(lo, hi)| (lo..=hi).contains(&key.tier))
    }

    /// The `(tier, shell)` pairs this job fetches, skipping those that cannot contain stars.
    fn tier_shells(self) -> impl Iterator<Item = (u8, u8)> {
        (0u8..)
            .zip(self.tiers)
            .filter_map(|(shell, range)| Some((shell, range?)))
            .flat_map(|(shell, (lo, hi))| (lo..=hi).map(move |tier| (tier, shell)))
            .filter(|&(tier, shell)| can_hold_stars(tier, shell))
    }

    /// The same job for each quarter of the patch.
    fn quarters(self) -> Option<[BoxJob; 4]> {
        let Patch::Pixel(order, ipix) = self.patch else {
            return None;
        };
        (order < MAX_HPX_ORDER).then(|| {
            std::array::from_fn(|i| Self {
                patch: Patch::Pixel(order + 1, (ipix << 2) + i as u64),
                ..self
            })
        })
    }

    /// The archive queries that together return this job's stars. ESA takes long for wide patches at the
    /// Galactic centre, and sometimes gives up on them.
    fn queries(self) -> Vec<BoxJob> {
        let dense = match self.patch {
            Patch::Pixel(1, ipix) => DENSE_PIXELS.contains(&ipix),
            Patch::Pixel(2, ipix) => DENSE_PIXELS.contains(&(ipix >> 2)),
            _ => false,
        };
        match self.quarters().filter(|_| dense) {
            Some(quarters) => quarters.to_vec(),
            None => vec![self],
        }
    }

    fn tap_sql(self, maxrec: usize) -> String {
        const K: &str = "parallax * POWER(10, 0.2 * phot_g_mean_mag)";
        // Slightly more than needed at each edge. `tier_and_shell` decides where a star belongs.
        let shells: Vec<String> = self
            .shell_runs()
            .into_iter()
            .map(|(first, last, (tier_lo, tier_hi))| {
                let (p_lo, p_hi) = (box_shell_plx(last).0, box_shell_plx(first).1);
                let (k_lo, k_hi) = (box_tier(tier_lo).k_lo, box_tier(tier_hi).k_hi);
                let mut clause = format!("(parallax >= {:.6}", p_lo - 1e-6);
                if p_hi.is_finite() {
                    clause += &format!(" AND parallax < {:.6}", p_hi + 1e-6);
                }
                if k_lo > 0.0 {
                    clause += &format!(" AND {K} >= {:.6}", k_lo * (1.0 - 1e-7));
                }
                if k_hi.is_finite() {
                    clause += &format!(" AND {K} < {:.6}", k_hi * (1.0 + 1e-7));
                }
                clause + ")"
            })
            .collect();
        let patch = match self.patch {
            Patch::AllSky => String::new(),
            Patch::Pixel(order, ipix) => {
                let (first, last) = hpx_source_id_range(order, ipix);
                format!("source_id >= {} AND source_id <= {} AND ", first, last)
            }
        };
        format!(
            "SELECT TOP {} source_id, ra, dec, parallax, parallax_error, phot_g_mean_mag, bp_rp FROM gaiadr3.gaia_source WHERE {}parallax_over_error > 5 AND phot_g_mean_mag >= {:.2} AND ({})",
            maxrec, patch, TIERED_MIN_G, shells.join(" OR ")
        )
    }

    /// Cut downloaded rows into the job's boxes.
    fn cut(self, rows: &[GaiaRow]) -> Vec<(BoxKey, Vec<Star3D>)> {
        let mut stars: BTreeMap<(u8, u8), Vec<Star3D>> =
            self.tier_shells().map(|tier_shell| (tier_shell, Vec::new())).collect();
        for r in rows {
            if let Some(list) = tier_and_shell(r).and_then(|ts| stars.get_mut(&ts)) {
                list.push(star_from_row(r));
            }
        }
        let (order, patches) = match self.patch {
            Patch::AllSky => (0, 0..12),
            Patch::Pixel(order, ipix) => (order, ipix..ipix + 1),
        };
        stars
            .into_iter()
            .flat_map(|(ts, stars)| cut_into_boxes(ts, order, patches.clone(), stars))
            .collect()
    }
}

/// Turn missing boxes (most important first) into the fewest jobs that provide them, in the same
/// priority order.
pub fn plan_box_jobs(missing: &[BoxKey]) -> Vec<BoxJob> {
    let mut jobs: Vec<BoxJob> = Vec::new();
    let mut by_patch: HashMap<Patch, usize> = HashMap::new();
    for &key in missing {
        let patch = BoxJob::patch_of(key);
        let slot = *by_patch.entry(patch).or_insert_with(|| {
            jobs.push(BoxJob::new(patch));
            jobs.len() - 1
        });
        jobs[slot].request(key);
    }
    jobs
}

/// What one job produced. `boxes` is valid even when `error` is set.
#[derive(Default)]
pub struct BoxResult {
    pub boxes: Vec<BoxKey>,
    pub rows: usize,
    pub error: Option<String>,
}

/// Returns the stars of a job and counts them, or `None` if they were too many.
type Fetch<'a> = dyn Fn(BoxJob, &mut usize) -> Result<Option<Vec<GaiaRow>>> + 'a;

/// Fetch the boxes of a job from ESA and write them to the cache.
pub fn fetch_boxes(cache_dir: &Path, job: BoxJob) -> BoxResult {
    store_boxes(cache_dir, job, &|job, row_count| {
        let queries = job.queries().into_iter();
        let queries = queries.map(|q| (q.display_label(), q.tap_sql(COLUMN_MAXREC)));
        run_queries(queries.collect(), row_count)
    })
}

/// Write the boxes of a job to the cache, with stars from `fetch`.
pub fn store_boxes(cache_dir: &Path, job: BoxJob, fetch: &Fetch) -> BoxResult {
    let mut out = BoxResult::default();
    if let Err(e) = store_into(cache_dir, job, fetch, &mut out) {
        out.error = Some(e.to_string());
    }
    out
}

fn store_into(cache_dir: &Path, job: BoxJob, fetch: &Fetch, out: &mut BoxResult) -> Result<()> {
    let Some(rows) = fetch(job, &mut out.rows)? else {
        // Nothing of a truncated result is saved.
        let quarters = job.quarters();
        for quarter in quarters.ok_or_else(|| anyhow!("{}: too many stars", job.display_label()))? {
            store_into(cache_dir, quarter, fetch, out)?;
        }
        return Ok(());
    };
    for (key, stars) in job.cut(&rows) {
        save_stars_cache(&key.path(cache_dir), &stars)?;
        out.boxes.push(key);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gaia3d::load_stars_cache;
    use crate::gaia_boxes::{box_order, BoxIndex};

    fn key(tier: u8, shell: u8, order: u8, ipix: u64) -> BoxKey {
        BoxKey { tier, shell, order, ipix, part: 0 }
    }

    fn row(source_id: u64, parallax: f64, g_mag: f32) -> GaiaRow {
        let (ra, dec, parallax_error) = (10.0, 5.0, 0.01);
        GaiaRow { source_id, ra, dec, parallax, parallax_error, g_mag, bp_rp: 1.0 }
    }

    #[test]
    fn test_every_missing_box_is_fetched_by_one_job() {
        let mut missing = Vec::new();
        for tier in 0..NUM_BOX_TIERS {
            for shell in (0..NUM_BOX_SHELLS).filter(|&s| can_hold_stars(tier, s)) {
                let order = box_order(tier, shell);
                assert!(order >= query_order(tier, shell));
                let patches = if shell == 0 { 1 } else { 12u64 << (2 * order) };
                missing.extend((0..5).map(|i| key(tier, shell, order, i * 7_919 % patches)));
            }
        }
        let jobs = plan_box_jobs(&missing);
        for &k in &missing {
            assert_eq!(jobs.iter().filter(|j| j.covers(k)).count(), 1, "{:?}", k);
        }
        // Whatever a job is said to provide, it fetches and cuts.
        for job in &jobs {
            let boxes: Vec<BoxKey> = job.cut(&[]).into_iter().map(|(k, _)| k).collect();
            for &k in missing.iter().filter(|&&k| job.covers(k) && k.radial_bounds().is_some()) {
                assert_eq!(boxes.iter().filter(|b| k.is_within(**b)).count(), 1, "{:?}", k);
            }
        }
        assert_eq!(jobs.iter().filter(|j| j.patch == Patch::AllSky).count(), 1);
    }

    #[test]
    fn test_whole_sky_up_to_588_pc_needs_49_wide_queries() {
        let mut missing = Vec::new();
        for tier in 0..=5 {
            for shell in (0..=8).filter(|&s| can_hold_stars(tier, s)) {
                let order = box_order(tier, shell);
                let patches = if shell == 0 { 1 } else { 12u64 << (2 * order) };
                missing.extend((0..patches).map(|p| key(tier, shell, order, p)));
            }
        }
        assert_eq!(plan_box_jobs(&missing).len(), 49);
    }

    #[test]
    fn test_plan_keeps_priority_and_fetches_what_is_needed_soon() {
        let missing = [
            key(5, 12, 4, 9 << 6),
            key(4, 4, 1, 9),
            key(6, 4, 1, 9),
            key(3, 12, 3, 9 << 4),
            key(7, 7, 3, 9 << 4),
            key(8, 1, 0, 3),
        ];
        let jobs = plan_box_jobs(&missing);
        let patches: Vec<Patch> = jobs.iter().map(|j| j.patch).collect();
        let pixel = Patch::Pixel;
        assert_eq!(patches, [pixel(3, 9 << 4), pixel(1, 9), pixel(2, 9 << 2), Patch::AllSky]);
        assert_eq!(jobs[0].shell_runs(), [(12, 12, (3, 5))]);
        assert_eq!(jobs[1].shell_runs(), [(3, 5, (0, 8)), (6, 8, (0, 5))]);
        assert_eq!(jobs[2].shell_runs(), [(7, 7, (7, 7))]);
        assert_eq!(jobs[3].shell_runs(), [(0, 2, (0, 8))]);
    }

    #[test]
    fn test_sql_has_no_limit_on_brightness_from_earth() {
        let jobs = plan_box_jobs(&[key(8, 1, 0, 3), key(4, 4, 1, 9), key(6, 12, 5, 9 << 8)]);
        let near = jobs[0].tap_sql(1000);
        assert!(near.contains("AND ((parallax >= 14.999999))"), "{}", near);
        assert!(!near.contains("source_id >="));
        let wide = jobs[1].tap_sql(1000);
        assert!(wide.contains("(parallax >= 1.699999 AND parallax < 15.000001 AND parallax * POWER"));
        assert!(wide.contains("< 2511.88"));
        for sql in jobs.iter().map(|j| j.tap_sql(1000)) {
            assert!(sql.contains("phot_g_mean_mag >= 8.20") && sql.contains("TOP 1000 "));
            assert!(!sql.contains("phot_g_mean_mag <"), "{}", sql);
        }
    }

    #[test]
    fn test_centre_of_the_galaxy_is_fetched_in_quarters() {
        for (patch, count) in [
            (Patch::Pixel(1, 28), 4),
            (Patch::Pixel(2, 41 << 2), 4),
            (Patch::Pixel(3, 28 << 4), 1),
            (Patch::Pixel(1, 7), 1),
            (Patch::AllSky, 1),
        ] {
            assert_eq!(BoxJob::new(patch).queries().len(), count, "{:?}", patch);
        }
    }

    #[test]
    fn test_truncated_result_is_never_saved_as_complete() {
        let dir = std::env::temp_dir().join(format!("truncated_{}", std::process::id()));
        let pixel = 9u64 << 4;
        let id = |sub: u64, i: u64| ((pixel << 2 | sub) << (59 - 8)) + i;
        let archive: Vec<GaiaRow> =
            (0..40u64).map(|i| row(id(i % 4, i), 0.5 + 0.001 * i as f64, 17.5)).collect();
        let job = plan_box_jobs(&[key(5, 12, 4, pixel << 2)])[0];
        // Patches of order 3 have too many stars, and one of the smaller ones cannot be downloaded.
        let result = store_boxes(&dir, job, &|query: BoxJob, _: &mut usize| {
            let Patch::Pixel(order, ipix) = query.patch else {
                panic!("wrong patch");
            };
            if order == 3 {
                return Ok(None);
            }
            if ipix == pixel << 2 | 2 {
                return Err(anyhow!("offline"));
            }
            let (first, last) = hpx_source_id_range(order, ipix);
            let inside = |r: &&GaiaRow| (first..=last).contains(&r.source_id);
            Ok(Some(archive.iter().filter(inside).copied().collect()))
        });
        assert_eq!(result.error.as_deref(), Some("offline"));
        assert!(result.boxes.iter().all(|k| k.order == 4 && k.ipix >> 2 == pixel));
        let on_disk = |k: &BoxKey| load_stars_cache(&k.path(&dir)).unwrap().len();
        let stars: usize = result.boxes.iter().map(on_disk).sum();
        assert_eq!(stars, 20, "only the two complete patches before the failure");
        assert_eq!(BoxIndex::scan(&dir).len(), result.boxes.len());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
