//! Downloads the boxes of [`crate::gaia_boxes`] from ESA.
//!
//! One query fetches many boxes: everything a view needs from one patch of sky, cut locally. A query
//! takes 4 s or more even for a handful of stars, and ESA scans all sources in the patch whatever else is
//! asked for, so the stars that the camera will need soon are fetched along:
//! - Up to 67 pc, one query gets all stars of the whole sky.
//! - Up to 588 pc, a patch of order 1 gets the tiers 0-5 of all shells, as moving the camera soon needs
//!   the rest anyway. Up to 220 pc that also goes for the tiers of the dwarfs.
//! - Beyond, queries are limited to the shells and tiers the view can show.

use crate::esa_tap::{parse_gaia_fits, Aborted, GaiaRow, TapFormat};
use crate::gaia3d::{
    init_esa_auth_from_env_or_disk, init_tap_query_log, load_stars_cache,
    run_esa_tap_async_with_retries_unless, save_stars_cache, Star3D,
};
use crate::gaia_boxes::{
    box_shell_plx, box_tier, can_hold_stars, cut_into_boxes, query_order, star_from_row,
    tier_and_shell, BoxKey, BASE_CATALOG_G, NEARBY_SHELLS, NUM_BOX_SHELLS, NUM_BOX_TIERS,
};
use crate::gaia_hpx::{hpx_source_id_range, MAX_HPX_ORDER};
use crate::wcs::{galactic_to_icrs, vec_to_radec_deg, Vec3};
use anyhow::{anyhow, Result};
use std::collections::{BTreeMap, HashMap};
use std::ops::RangeInclusive;
use std::path::Path;

/// Shells between 67 and 588 pc, and those between 67 and 220 pc.
const COLUMN_SHELLS: RangeInclusive<u8> = 3..=8;
const DWARF_SHELLS: RangeInclusive<u8> = 3..=5;
const LAST_COLUMN_TIER: u8 = 5;
/// Patches at the Galactic centre, as order and number. As a single query, ESA needs up to a minute for
/// each of them and sometimes gives up.
const SLOW_PATCHES: [(u8, u64); 4] = [(1, 28), (1, 40), (1, 41), (2, 112)];

/// Row ceiling per query. A patch that reaches it is fetched again as its 4 quarters.
const QUERY_MAXREC: usize = 2_000_000;

/// Run archive queries, each a label and its SQL with [`QUERY_MAXREC`], at the same time. Returns their
/// stars together, or `None` if a query reached the row limit.
fn run_queries(
    queries: Vec<(String, String)>,
    is_final: fn(&anyhow::Error) -> bool,
    row_count: &mut usize,
) -> Result<Option<Vec<GaiaRow>>> {
    let fetch = |(label, sql): (String, String)| {
        let (body, count) = run_esa_tap_async_with_retries_unless(
            &label,
            &sql,
            QUERY_MAXREC,
            TapFormat::Fits,
            is_final,
        )?;
        let rows = if count < QUERY_MAXREC { Some(parse_gaia_fits(&body)?) } else { None };
        Ok((rows, count))
    };
    let results: Vec<Result<(Option<Vec<GaiaRow>>, usize)>> = std::thread::scope(|scope| {
        let threads: Vec<_> =
            queries.into_iter().map(|query| scope.spawn(move || fetch(query))).collect();
        threads
            .into_iter()
            .map(|t| t.join().unwrap_or_else(|_| Err(anyhow!("Download thread panicked"))))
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
        let slow = |patch| matches!(patch, Patch::Pixel(o, p) if SLOW_PATCHES.contains(&(o, p)));
        match self.quarters().filter(|_| slow(self.patch)) {
            Some(quarters) => quarters.into_iter().flat_map(Self::queries).collect(),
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
            maxrec, patch, BASE_CATALOG_G, shells.join(" OR ")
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

/// Returns the stars of a job and counts them, or `None` if it has to be split into smaller ones.
type Fetch<'a> = dyn Fn(BoxJob, &mut usize) -> Result<Option<Vec<GaiaRow>>> + 'a;

/// Fetch the boxes of a job from ESA and write them to the cache.
pub fn fetch_boxes(cache_dir: &Path, job: BoxJob) -> BoxResult {
    store_boxes(cache_dir, job, &|job, row_count| {
        let queries = job.queries().into_iter();
        let queries = queries.map(|q| (q.display_label(), q.tap_sql(QUERY_MAXREC)));
        let result = run_queries(queries.collect(), |e| e.is::<Aborted>(), row_count);
        match result {
            // Too slow. Trying the same again would only take another minute.
            Err(e) if e.is::<Aborted>() && job.quarters().is_some() => Ok(None),
            result => result,
        }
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
        // Nothing of an incomplete result is saved.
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

/// Part of space to compare with a direct query, in Galactic degrees and parsecs from the Sun.
struct Place {
    label: &'static str,
    l_b_radius: (f64, f64, f64),
    distances: (f64, f64),
    abs_mags: (f64, f64),
}

/// `--verify-boxes`: download boxes at a few places into a scratch folder. Compare them star by star with
/// one direct query for each place, which knows nothing about boxes, patches or tiers. With `only`, check
/// just the places with that text in their name.
pub fn run_live_check(data_root: &Path, only: Option<&str>) -> Result<()> {
    init_esa_auth_from_env_or_disk(&data_root.join("gaia3d"));
    init_tap_query_log(&data_root.join("gaia3d"));
    let scratch = std::env::temp_dir().join(format!("verify_boxes_{}", std::process::id()));
    let place = |label, l_b_radius, distances, abs_mags| {
        Place { label, l_b_radius, distances, abs_mags }
    };
    let places = [
        place("2,000 pc away in the plane", (53.8, 0.6, 1.5), (1_850.0, 2_150.0), (3.7, 7.6)),
        place("towards the centre", (2.0, -3.0, 0.8), (1_000.0, 1_300.0), (1.5, 6.5)),
        place("near the pole", (30.0, 80.0, 5.0), (250.0, 750.0), (5.2, 11.0)),
        place("around the Sun", (180.0, -20.0, 180.0), (3.0, 66.0), (5.0, 17.0)),
        place("beyond 6,000 pc", (290.0, -2.0, 1.5), (6_000.0, 14_000.0), (-7.0, 0.5)),
    ];
    let wanted = |p: &Place| only.is_none_or(|text| p.label.contains(text));
    let places: Vec<Place> = places.into_iter().filter(wanted).collect();
    let results: Vec<Result<String>> = std::thread::scope(|scope| {
        let run = |i: usize, place| {
            let dir = scratch.join(i.to_string());
            scope.spawn(move || check_place(&dir, place))
        };
        let threads: Vec<_> = places.iter().enumerate().map(|(i, p)| run(i, p)).collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let _ = std::fs::remove_dir_all(&scratch);
    let mut failed = 0;
    for (place, result) in places.iter().zip(results) {
        failed += result.is_err() as usize;
        println!("{:<28} {}", place.label, result.unwrap_or_else(|e| format!("FAILED: {}", e)));
    }
    if failed > 0 {
        return Err(anyhow!("{} of {} places failed", failed, places.len()));
    }
    println!("The boxes hold exactly the stars that direct queries return.");
    Ok(())
}

fn check_place(dir: &Path, place: &Place) -> Result<String> {
    let (l, b, radius) = place.l_b_radius;
    let ((d_lo, d_hi), (m_lo, m_hi)) = (place.distances, place.abs_mags);
    let direction = |l: f64, b: f64| {
        let (l, b) = (l.to_radians(), b.to_radians());
        Vec3::new(b.cos() * l.cos(), b.cos() * l.sin(), b.sin())
    };
    let axis = direction(l, b);
    let (ra, dec) = vec_to_radec_deg(galactic_to_icrs(axis));
    // ESA takes very long to test positions in a large part of the sky.
    let circle = if radius < 180.0 {
        format!("1=CONTAINS(POINT('ICRS', ra, dec), CIRCLE('ICRS', {ra}, {dec}, {radius})) AND ")
    } else {
        String::new()
    };
    let sql = format!(
        "SELECT TOP {QUERY_MAXREC} source_id, ra, dec, parallax, parallax_error, phot_g_mean_mag, bp_rp FROM gaiadr3.gaia_source WHERE {circle}parallax > {} AND parallax < {} AND parallax_over_error > 5 AND phot_g_mean_mag >= 8.2 AND phot_g_mean_mag < {} AND parallax * POWER(10, 0.2 * phot_g_mean_mag) > {} AND parallax * POWER(10, 0.2 * phot_g_mean_mag) < {}",
        1000.0 / d_hi,
        1000.0 / d_lo,
        // Follows from the other limits, but ESA is much faster with it.
        m_hi + 5.0 * d_hi.log10() - 5.0 + 0.01,
        10f64.powf(0.2 * (m_lo + 10.0)),
        10f64.powf(0.2 * (m_hi + 10.0)),
    );
    let direct = run_queries(vec![(format!("Direct: {}", place.label), sql)], |_| false, &mut 0)?
        .ok_or_else(|| anyhow!("the direct query is truncated"))?;

    // The boxes at a dense grid of points, and a little around the place.
    let (right, up) = {
        let right = axis.cross(Vec3::new(0.3, 0.5, 0.8)).normalize();
        (right, right.cross(axis))
    };
    let mut missing = Vec::new();
    for tier in 0..NUM_BOX_TIERS {
        let t = box_tier(tier);
        if t.mg_hi.is_some_and(|hi| hi <= m_lo) || t.mg_lo.is_some_and(|lo| lo >= m_hi) {
            continue;
        }
        for i in 0..41 * 41 * 41 {
            let grid = |i: i32| (i % 41) as f64 / 20.0 - 1.0;
            let u = if radius < 180.0 {
                let reach = (radius * 1.02).to_radians().tan();
                let (x, y) = (grid(i) * reach, grid(i / 41) * reach);
                axis.add(right.scale(x)).add(up.scale(y)).normalize()
            } else {
                direction(180.0 * grid(i), 90.0 * grid(i / 41))
            };
            let r = d_lo + (d_hi - d_lo) * (grid(i / 1681) * 0.5 + 0.5);
            missing.extend(BoxKey::at(tier, u, r));
        }
    }
    missing.sort_unstable();
    missing.dedup();
    let jobs = plan_box_jobs(&missing);
    let mut in_boxes: HashMap<u64, Star3D> = HashMap::new();
    for &job in &jobs {
        let result = fetch_boxes(dir, job);
        if let Some(e) = result.error {
            return Err(anyhow!("{}: {}", job.display_label(), e));
        }
        for key in result.boxes {
            for star in load_stars_cache(&key.path(dir))? {
                if in_boxes.insert(star.catalog_id, star).is_some() {
                    return Err(anyhow!("star {} is in two boxes", star.catalog_id));
                }
            }
        }
    }

    for row in &direct {
        let expected = star_from_row(row);
        let Some(star) = in_boxes.get(&row.source_id) else {
            return Err(anyhow!("star {} is in no box: {:?}", row.source_id, expected));
        };
        if format!("{:?}", star) != format!("{:?}", expected) {
            return Err(anyhow!("star {} differs: {:?}, not {:?}", row.source_id, star, expected));
        }
    }
    // Leave out stars so close to the edge that single precision cannot tell on which side they are.
    const EDGE: f64 = 1e-5;
    let clearly_inside = |s: &&Star3D| {
        let (r, mag) = (s.dist_pc as f64, s.abs_mag as f64);
        r > d_lo * (1.0 + EDGE)
            && r < d_hi * (1.0 - EDGE)
            && mag > m_lo + EDGE
            && mag < m_hi - EDGE
            && (radius >= 180.0
                || s.pos().normalize().dot(axis).acos().to_degrees() < radius - 1e-4)
    };
    let inside = in_boxes.values().filter(clearly_inside).count();
    if inside > direct.len() || inside + 10 < direct.len() {
        return Err(anyhow!("boxes have {} stars there, not {}", inside, direct.len()));
    }
    let faint = direct.iter().filter(|r| r.g_mag >= 15.2).count();
    Ok(format!(
        "{:>7} stars are the same, {:>6} of them with G >= 15.2 ({} queries for the boxes)",
        direct.len(),
        faint,
        jobs.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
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
            (Patch::Pixel(1, 28), 7),
            (Patch::Pixel(1, 40), 4),
            (Patch::Pixel(2, 112), 4),
            (Patch::Pixel(2, 41 << 2), 1),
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
