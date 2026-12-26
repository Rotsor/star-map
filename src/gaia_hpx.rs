//! Step 1 & Step 2 of the HEALPix × Parallax Shell 3D Gaia DR3 Cache Architecture.
//!
//! # Step 1 — L1 HEALPix × Parallax Shell Cache (`data/gaia3d/hpx/`)
//! Gaia DR3 `source_id` encodes the ICRS HEALPix NESTED order-12 pixel directly in its upper bits:
//! `ipix_12 = source_id >> 35`.
//! For any HEALPix NESTED order `k ∈ [0, 12]`, `shift = 59 - 2 * k`, so every star in pixel `ipix`
//! lies in the exact contiguous primary-key range:
//! `source_id >= (ipix << shift) AND source_id <= (((ipix + 1) << shift) - 1)`.
//!
//! Partitioning the sky into HEALPix NESTED cells and radial distance into 14 contiguous,
//! non-overlapping parallax shells (`[0.08, 15.0)` mas = `66.67 .. 12,500 pc`) lets ESA TAP
//! satisfy every chunk query via its clustered primary-key B-tree index with **0% discarded cone rows**.
//!
//! # Step 2 — Bit-Exact Cartesian `CellKey` Materialization & Differential Verification
//! `materialize_cartesian_cell_from_hpx` derives the exact 40 pc Galactic Cartesian voxel (`CellKey`)
//! purely from the L1 HEALPix cache, and `run_differential_verification` compares it star-for-star and
//! bit-for-bit against the legacy Cartesian cone+parallax TAP query on live ESA Gaia DR3 data.

use crate::gaia3d::{
    format_cell_tap_sql, load_stars_cache, parse_gaia_csv, run_tap_query_maxrec, save_stars_cache,
    CellKey, Star3D, ESA_TAP_URL, LAYER_CELL,
};
use crate::wcs::{galactic_to_icrs, vec_to_radec_deg, Vec3};
use anyhow::{anyhow, Result};
use std::collections::{HashMap, HashSet};
use std::f64::consts::PI;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Strictly descending parallax shell boundaries (milliarcseconds) partitioning
/// `[0.08, 15.0)` mas (`66.67 pc .. 12,500 pc`) into 14 strictly disjoint, zero-gap radial shells.
/// Shell `s` covers `parallax ∈ [SHELL_PLX_EDGES[s + 1], SHELL_PLX_EDGES[s])`.
pub const SHELL_PLX_EDGES: &[f64] = &[
    15.0,  // 66.67 pc  (strictly disjoint from local_65pc where parallax >= 15.0)
    10.0,  // 100.0 pc
    6.67,  // 149.9 pc
    4.54,  // 220.3 pc
    3.385, // 295.4 pc  (M7 @ 280 pc lives in shell 3)
    2.40,  // 416.7 pc
    1.70,  // 588.2 pc  (M6 @ 487 pc lives in shell 5)
    1.20,  // 833.3 pc
    0.85,  // 1,176.5 pc
    0.60,  // 1,666.7 pc (Lagoon M8 @ 1,250 pc lives in shell 8)
    0.42,  // 2,381.0 pc
    0.30,  // 3,333.3 pc
    0.20,  // 5,000.0 pc
    0.13,  // 7,692.3 pc
    0.08,  // 12,500.0 pc (past Galactic Center @ 8,178 pc)
];

pub const NUM_SHELLS: u8 = (SHELL_PLX_EDGES.len() - 1) as u8;
pub const MAX_HPX_ORDER: u8 = 8;
/// Row ceiling per HEALPix chunk query; if ever reached in an ultra-dense Galactic Bulge pixel,
/// the chunk is NOT cached truncated — instead it writes a `.split` marker and subdivides losslessly
/// into its 4 `order + 1` NESTED children.
pub const HPX_CHUNK_MAXREC: usize = 350_000;

/// Distance-adaptive base HEALPix NESTED order for radial shell `s`, keeping every 3D spherical
/// frustum roughly cubic (`~30–150 pc` wide across `67–3,300 pc`) and keeping chunk sizes small
/// and fast on ESA TAP.
#[inline]
pub const fn default_order_for_shell(shell: u8) -> u8 {
    match shell {
        0 => 0,      // 67–100 pc:     12 sky cells (~2k stars/chunk)
        1..=2 => 1,  // 100–220 pc:    48 sky cells (~1.6k–4.4k stars/chunk)
        3..=4 => 2,  // 220–417 pc:   192 sky cells (~2k–15k stars/chunk)
        5..=7 => 3,  // 417–1176 pc:  768 sky cells (~5k–30k stars/chunk)
        _ => 4,      // 1176–12500 pc: 3,072 sky cells
    }
}

/// Unique key for one L1 HEALPix × Parallax Shell chunk (`data/gaia3d/hpx/s{shell:02}_o{order}_p{ipix}.bin`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HpxShellKey {
    pub order: u8,
    pub ipix: u64,
    pub shell: u8,
}

impl HpxShellKey {
    #[inline]
    pub fn bin_path(self, cache_dir: &Path) -> PathBuf {
        cache_dir
            .join("hpx")
            .join(format!("s{:02}_o{}_p{}.bin", self.shell, self.order, self.ipix))
    }

    #[inline]
    pub fn split_marker_path(self, cache_dir: &Path) -> PathBuf {
        cache_dir
            .join("hpx")
            .join(format!("s{:02}_o{}_p{}.split", self.shell, self.order, self.ipix))
    }

    #[inline]
    pub fn children(self) -> [HpxShellKey; 4] {
        let o = self.order + 1;
        let base = self.ipix << 2;
        [
            HpxShellKey { order: o, ipix: base, shell: self.shell },
            HpxShellKey { order: o, ipix: base + 1, shell: self.shell },
            HpxShellKey { order: o, ipix: base + 2, shell: self.shell },
            HpxShellKey { order: o, ipix: base + 3, shell: self.shell },
        ]
    }
}

/// Parallax interval `(p_lo, p_hi)` in mas for `shell` (`parallax >= p_lo AND parallax < p_hi`).
#[inline]
pub fn shell_plx_bounds(shell: u8) -> (f64, f64) {
    let idx = shell as usize;
    assert!(idx + 1 < SHELL_PLX_EDGES.len(), "Invalid HEALPix shell index {}", shell);
    (SHELL_PLX_EDGES[idx + 1], SHELL_PLX_EDGES[idx])
}

/// Distance interval `(d_near_pc, d_far_pc)` corresponding to `shell_plx_bounds(shell)`.
#[allow(dead_code)]
#[inline]
pub fn shell_dist_bounds_pc(shell: u8) -> (f64, f64) {
    let (p_lo, p_hi) = shell_plx_bounds(shell);
    (1000.0 / p_hi, 1000.0 / p_lo)
}

/// G-magnitude ceiling for `shell`, padded by `+70 pc` (> 40*sqrt(3) ≈ 69.28 pc cube diagonal)
/// so that EVERY 40 pc Cartesian `CellKey` intersecting `shell` has `cell_q.max_g <= shell_max_g(shell)`
/// (even after `.2` decimal SQL formatting!).
#[inline]
pub fn shell_max_g(shell: u8) -> f32 {
    let (p_lo, _) = shell_plx_bounds(shell);
    let d_hi = 1000.0 / p_lo;
    (6.5 + 5.0 * (d_hi + 70.0).log10() - 5.0).clamp(10.5, 15.2) as f32
}

/// Exact Gaia DR3 `source_id` inclusive range `[id_min, id_max]` for ICRS HEALPix NESTED `(order, ipix)`.
/// Official Gaia DR3 bit layout: `ipix_12 = source_id >> 35`, so at order `k ∈ [0, 12]`, `shift = 59 - 2*k`.
#[inline]
pub fn hpx_source_id_range(order: u8, ipix: u64) -> (u64, u64) {
    debug_assert!(order <= 12);
    let max_pix = 12u64 << (2 * order as u32);
    debug_assert!(ipix < max_pix, "ipix {} out of range for order {}", ipix, order);
    let shift = 59 - 2 * (order as u32);
    let id_min = ipix << shift;
    let id_max = ((ipix + 1) << shift) - 1;
    (id_min, id_max)
}

/// Extract the ICRS HEALPix NESTED pixel index at `order ∈ [0, 12]` directly from a Gaia DR3 `source_id`.
#[inline]
pub fn source_id_to_hpx_ipix(source_id: u64, order: u8) -> u64 {
    debug_assert!(order <= 12);
    source_id >> (59 - 2 * (order as u32))
}

/// Format the exact ESA Gaia DR3 primary-key range ADQL query for one L1 HEALPix × Parallax Shell chunk.
pub fn format_hpx_tap_sql(key: HpxShellKey, maxrec: usize) -> String {
    let (id_min, id_max) = hpx_source_id_range(key.order, key.ipix);
    let (p_lo, p_hi) = shell_plx_bounds(key.shell);
    let max_g = shell_max_g(key.shell);
    format!(
        "SELECT TOP {} source_id, ra, dec, parallax, parallax_error, phot_g_mean_mag, bp_rp FROM gaiadr3.gaia_source WHERE source_id >= {} AND source_id <= {} AND parallax >= {:.4} AND parallax < {:.4} AND parallax_over_error > 5 AND phot_g_mean_mag >= 8.20 AND phot_g_mean_mag < {:.2}",
        maxrec, id_min, id_max, p_lo, p_hi, max_g
    )
}

#[derive(Debug, Default, Clone)]
pub struct HpxFetchStats {
    pub chunks_requested: usize,
    pub chunks_from_disk: usize,
    pub chunks_from_net: usize,
    pub chunks_subdivided: usize,
    pub net_rows_downloaded: usize,
    pub net_bytes_downloaded: usize,
    pub elapsed_secs: f64,
}

/// Run an ESA TAP query with explicit `MAXREC` and exponential backoff retries for transient HTTP 503s.
fn run_esa_tap_with_retries(
    client: &reqwest::blocking::Client,
    adql: &str,
    maxrec: usize,
) -> Result<String> {
    const BACKOFF_MS: &[u64] = &[2_000, 4_000, 8_000, 15_000];
    let mut last_err = match run_tap_query_maxrec(client, ESA_TAP_URL, adql, maxrec) {
        Ok(csv) => return Ok(csv),
        Err(e) => e,
    };
    for &wait_ms in BACKOFF_MS {
        std::thread::sleep(Duration::from_millis(wait_ms));
        match run_tap_query_maxrec(client, ESA_TAP_URL, adql, maxrec) {
            Ok(csv) => return Ok(csv),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

/// Fetch or load one L1 HEALPix × Parallax Shell chunk from `cache_dir/hpx/`,
/// automatically subdividing (`order -> order + 1`) if an ultra-dense chunk ever reaches `HPX_CHUNK_MAXREC`.
pub fn fetch_or_load_hpx_chunk(
    cache_dir: &Path,
    client: &reqwest::blocking::Client,
    key: HpxShellKey,
    stats: &mut HpxFetchStats,
) -> Result<Vec<Star3D>> {
    stats.chunks_requested += 1;

    let bin_path = key.bin_path(cache_dir);
    if bin_path.exists() {
        if let Ok(stars) = load_stars_cache(&bin_path) {
            stats.chunks_from_disk += 1;
            return Ok(stars);
        }
    }

    let split_path = key.split_marker_path(cache_dir);
    if split_path.exists() && key.order < MAX_HPX_ORDER {
        stats.chunks_subdivided += 1;
        let mut combined = Vec::new();
        for child in key.children() {
            combined.extend(fetch_or_load_hpx_chunk(cache_dir, client, child, stats)?);
        }
        return Ok(combined);
    }

    let q_esa = format_hpx_tap_sql(key, HPX_CHUNK_MAXREC);
    let t0 = Instant::now();
    let csv = run_esa_tap_with_retries(client, &q_esa, HPX_CHUNK_MAXREC)?;
    stats.elapsed_secs += t0.elapsed().as_secs_f64();
    stats.chunks_from_net += 1;
    stats.net_bytes_downloaded += csv.len();

    let raw_rows = csv.lines().skip(1).filter(|l| !l.trim().is_empty()).count();
    stats.net_rows_downloaded += raw_rows;

    if raw_rows >= HPX_CHUNK_MAXREC && key.order < MAX_HPX_ORDER {
        if let Some(parent) = split_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&split_path, b"SPLT");
        stats.chunks_subdivided += 1;
        let mut combined = Vec::new();
        for child in key.children() {
            combined.extend(fetch_or_load_hpx_chunk(cache_dir, client, child, stats)?);
        }
        return Ok(combined);
    }

    let stars = parse_gaia_csv(&csv, LAYER_CELL);
    save_stars_cache(&bin_path, &stars)?;
    Ok(stars)
}

/// Compute the complete covering set of L1 `HpxShellKey` chunks guaranteed to enclose EVERY
/// Gaia DR3 star inside `cell` (including a `+0.35°` angular safety margin on top of
/// `cell.tap_bounding_query()`'s `+0.15°` so high-proper-motion stars whose `source_id`
/// HEALPix pixel sits slightly across a pixel seam from J2016 `(ra, dec)` are never missed).
pub fn covering_hpx_chunks_for_cell(cell: CellKey) -> Vec<HpxShellKey> {
    let Some(q) = cell.tap_bounding_query() else {
        return Vec::new();
    };
    let sql_min_plx: f64 = format!("{:.4}", q.min_plx).parse().unwrap_or(q.min_plx);
    let sql_max_plx: f64 = format!("{:.4}", q.max_plx).parse().unwrap_or(q.max_plx);

    let ra_rad = q.ra_deg.rem_euclid(360.0).to_radians();
    let dec_rad = q.dec_deg.clamp(-90.0, 90.0).to_radians();
    // q.radius_deg already adds +0.15°; add +0.35° more (= +0.50° / 1800" total padding)
    let search_rad = (q.radius_deg + 0.35).to_radians().min(PI);

    let mut out = Vec::new();
    for shell in 0..NUM_SHELLS {
        let (p_lo, p_hi) = shell_plx_bounds(shell);
        // Shell [p_lo, p_hi) overlaps [sql_min_plx, sql_max_plx)
        if p_hi <= sql_min_plx - 1e-6 || p_lo >= sql_max_plx + 1e-6 {
            continue;
        }
        let order = default_order_for_shell(shell);
        let layer = cdshealpix::nested::get(order);
        let bmoc = layer.cone_coverage_approx_custom(2, ra_rad, dec_rad, search_rad);
        for ipix in bmoc.flat_iter() {
            out.push(HpxShellKey { order, ipix, shell });
        }
    }
    out
}

/// Filter a pool of L1 HEALPix stars into the EXACT star set of a single 40 pc Cartesian `CellKey`,
/// matching the legacy `CellKey::tap_bounding_query()` SQL thresholds down to the exact `.2` / `.4`
/// decimal formatting evaluated by ESA PostgreSQL.
pub fn filter_stars_for_cartesian_cell(
    cell: CellKey,
    candidates: impl IntoIterator<Item = Star3D>,
    max_g_override: Option<f32>,
) -> Vec<Star3D> {
    let Some(q) = cell.tap_bounding_query() else {
        return Vec::new();
    };
    let sql_min_g: f64 = format!("{:.2}", q.min_g).parse().unwrap_or(q.min_g as f64);
    let raw_max_g = max_g_override.unwrap_or(q.max_g);
    let sql_max_g: f64 = format!("{:.2}", raw_max_g).parse().unwrap_or(raw_max_g as f64);

    let mut seen_ids = HashSet::new();
    let mut out = Vec::new();
    for s in candidates {
        if CellKey::from_pos(s.pos()) != cell {
            continue;
        }
        let g = s.g_mag as f64;
        if g < sql_min_g || g >= sql_max_g {
            continue;
        }
        if s.catalog_id != 0 && !seen_ids.insert(s.catalog_id) {
            continue;
        }
        out.push(s);
    }
    out.sort_by_key(|s| s.catalog_id);
    out
}

/// Step 2: Materialize the EXACT star list of a 40 pc Cartesian voxel (`CellKey`) purely from the
/// Step 1 L1 HEALPix × Parallax Shell cache (`data/gaia3d/hpx/`).
pub fn materialize_cartesian_cell_from_hpx(
    cache_dir: &Path,
    client: &reqwest::blocking::Client,
    cell: CellKey,
    max_g_override: Option<f32>,
) -> Result<(Vec<Star3D>, HpxFetchStats)> {
    let chunks = covering_hpx_chunks_for_cell(cell);
    let mut stats = HpxFetchStats::default();
    let mut all_candidates = Vec::new();
    for key in chunks {
        let stars = fetch_or_load_hpx_chunk(cache_dir, client, key, &mut stats)?;
        all_candidates.extend(stars);
    }
    let filtered = filter_stars_for_cartesian_cell(cell, all_candidates, max_g_override);
    Ok((filtered, stats))
}

/// Detailed bit-level comparison between two star sets for the same `CellKey`.
#[derive(Debug, Clone)]
pub struct BitExactReport {
    pub old_count: usize,
    pub new_count: usize,
    pub only_in_old: Vec<Star3D>,
    pub only_in_new: Vec<Star3D>,
    pub field_bit_mismatches: Vec<(u64, String)>,
}

impl BitExactReport {
    pub fn is_bit_perfect(&self) -> bool {
        self.only_in_old.is_empty()
            && self.only_in_new.is_empty()
            && self.field_bit_mismatches.is_empty()
    }
}

/// Compare two `Star3D` lists star-for-star (by `catalog_id`) and bit-for-bit across EVERY field.
pub fn compare_star_sets_bit_exact(old_stars: &[Star3D], new_stars: &[Star3D]) -> BitExactReport {
    let mut old_map: HashMap<u64, Star3D> = HashMap::with_capacity(old_stars.len());
    for &s in old_stars {
        old_map.insert(s.catalog_id, s);
    }
    let mut new_map: HashMap<u64, Star3D> = HashMap::with_capacity(new_stars.len());
    for &s in new_stars {
        new_map.insert(s.catalog_id, s);
    }

    let mut only_in_old = Vec::new();
    let mut only_in_new = Vec::new();
    let mut field_bit_mismatches = Vec::new();

    for (&id, &o) in &old_map {
        match new_map.get(&id) {
            None => only_in_old.push(o),
            Some(&n) => {
                let mut diffs = Vec::new();
                if o.x.to_bits() != n.x.to_bits() {
                    diffs.push(format!("x: {} != {}", o.x, n.x));
                }
                if o.y.to_bits() != n.y.to_bits() {
                    diffs.push(format!("y: {} != {}", o.y, n.y));
                }
                if o.z.to_bits() != n.z.to_bits() {
                    diffs.push(format!("z: {} != {}", o.z, n.z));
                }
                if o.dist_pc.to_bits() != n.dist_pc.to_bits() {
                    diffs.push(format!("dist_pc: {} != {}", o.dist_pc, n.dist_pc));
                }
                if o.plx_err_mas.to_bits() != n.plx_err_mas.to_bits() {
                    diffs.push(format!("plx_err: {} != {}", o.plx_err_mas, n.plx_err_mas));
                }
                if o.abs_mag.to_bits() != n.abs_mag.to_bits() {
                    diffs.push(format!("abs_mag: {} != {}", o.abs_mag, n.abs_mag));
                }
                if o.g_mag.to_bits() != n.g_mag.to_bits() {
                    diffs.push(format!("g_mag: {} != {}", o.g_mag, n.g_mag));
                }
                if o.bp_rp.to_bits() != n.bp_rp.to_bits() {
                    diffs.push(format!("bp_rp: {} != {}", o.bp_rp, n.bp_rp));
                }
                if o.color_rgb != n.color_rgb {
                    diffs.push(format!("rgb: {:?} != {:?}", o.color_rgb, n.color_rgb));
                }
                if o.layer != n.layer {
                    diffs.push(format!("layer: {} != {}", o.layer, n.layer));
                }
                if !diffs.is_empty() {
                    field_bit_mismatches.push((id, diffs.join(", ")));
                }
            }
        }
    }

    for (&id, &n) in &new_map {
        if !old_map.contains_key(&id) {
            only_in_new.push(n);
        }
    }

    only_in_old.sort_by_key(|s| s.catalog_id);
    only_in_new.sort_by_key(|s| s.catalog_id);
    field_bit_mismatches.sort_by_key(|(id, _)| *id);

    BitExactReport {
        old_count: old_stars.len(),
        new_count: new_stars.len(),
        only_in_old,
        only_in_new,
        field_bit_mismatches,
    }
}

/// Fetch one 40 pc Cartesian `CellKey` using the exact legacy cone+parallax ESA TAP query,
/// returning `(stars_in_cell, raw_cone_rows, raw_bytes, elapsed_secs)`.
pub fn fetch_cartesian_cell_legacy_direct(
    client: &reqwest::blocking::Client,
    cell: CellKey,
) -> Result<(Vec<Star3D>, usize, usize, f64)> {
    let Some(q) = cell.tap_bounding_query() else {
        return Ok((Vec::new(), 0, 0, 0.0));
    };
    // Use generous MAXREC (200k) so the legacy baseline itself is never truncated on dense cubes
    let max_rows = 200_000usize;
    let q_esa = format_cell_tap_sql(&q, max_rows);
    let t0 = Instant::now();
    let csv = run_esa_tap_with_retries(client, &q_esa, max_rows)?;
    let elapsed = t0.elapsed().as_secs_f64();
    let raw_bytes = csv.len();
    let raw_rows = csv.lines().skip(1).filter(|l| !l.trim().is_empty()).count();
    if raw_rows >= max_rows {
        return Err(anyhow!(
            "Legacy cone query for {:?} hit max_rows={} (would invalidate reference)",
            cell,
            max_rows
        ));
    }

    let mut stars: Vec<Star3D> = parse_gaia_csv(&csv, LAYER_CELL)
        .into_iter()
        .filter(|s| CellKey::from_pos(s.pos()) == cell)
        .collect();
    stars.sort_by_key(|s| s.catalog_id);
    Ok((stars, raw_rows, raw_bytes, elapsed))
}

/// CLI entrypoint (`--verify-hpx-cartesian`):
/// Runs live Step-1 + Step-2 bit-exact differential verification across a diverse battery of real
/// 40 pc Cartesian cubes spanning inner/mid/outer shells, shell boundaries, mixed HEALPix orders
/// (1, 2, 3, 4), open clusters (M7, M6), high Galactic latitude, and deep Galactic Plane.
pub fn run_differential_verification(data_root: &Path) -> Result<()> {
    let cache_dir = data_root.join("gaia3d");
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(150))
        .user_agent("RomanStarMapExplorer/0.2")
        .build()?;

    // 1. First verify Gaia DR3 `source_id >> (59 - 2*order)` vs `cdshealpix` across our real local All-Sky catalog!
    let allsky_path = cache_dir.join("allsky_g82.bin");
    if allsky_path.exists() {
        if let Ok(allsky) = load_stars_cache(&allsky_path) {
            let mut checked = 0usize;
            let mut exact_o2 = 0usize;
            for s in allsky.iter().take(5000) {
                if s.catalog_id == 0 || s.dist_pc < 1.0 {
                    continue;
                }
                let inv = 1.0 / s.dist_pc;
                let g = Vec3::new(
                    (s.x * inv) as f64,
                    (s.y * inv) as f64,
                    (s.z * inv) as f64,
                );
                let (ra_deg, dec_deg) = vec_to_radec_deg(galactic_to_icrs(g));
                let ipix_sid = source_id_to_hpx_ipix(s.catalog_id, 2);
                let ipix_pos = cdshealpix::nested::get(2)
                    .hash(ra_deg.rem_euclid(360.0).to_radians(), dec_deg.to_radians());
                checked += 1;
                if ipix_sid == ipix_pos {
                    exact_o2 += 1;
                }
            }
            println!(
                "[Sanity] Verified Gaia DR3 source_id HEALPix bit layout on {} real all-sky stars: {}/{} exact order-2 match ({:.3}%; tiny delta = proper motion across seam, covered by +0.50 deg margin)",
                checked,
                exact_o2,
                checked,
                100.0 * exact_o2 as f64 / checked.max(1) as f64
            );
        }
    }

    // 2. Diverse battery of real 40 pc Cartesian voxels across shells, orders & densities
    let test_cases: Vec<(&str, CellKey)> = vec![
        (
            "Inner mixed-order seam (Shell 0 o0 + Shell 1 o1 @ ~100 pc)",
            CellKey::from_pos(Vec3::new(92.0, 20.0, 25.0)),
        ),
        (
            "High Galactic Latitude sparse (Shell 1-2 o1 @ ~155 pc)",
            CellKey::from_pos(Vec3::new(15.0, -10.0, 152.0)),
        ),
        (
            "Shell 2/3 seam straddler (o1 + o2 across plx=4.54 @ ~220 pc)",
            CellKey::from_pos(Vec3::new(215.0, -15.0, -15.0)),
        ),
        (
            "M7 Ptolemy's Cluster core (Shell 3 o2 @ ~280 pc)",
            CellKey::from_pos(Vec3::new(278.4, -20.2, -21.9)),
        ),
        (
            "M6 Butterfly Cluster core (Shell 5 o3 @ ~487 pc)",
            CellKey::from_pos(Vec3::new(480.0, -35.0, -10.0)),
        ),
        (
            "Deep Lagoon M8 region (Shell 8 o4 @ ~1250 pc)",
            CellKey::from_pos(Vec3::new(1240.0, 120.0, -25.0)),
        ),
    ];

    println!(
        "\n=== Step 1 & Step 2 Bit-Exact Differential Verification (Legacy Cartesian vs L1 HEALPix) ==="
    );
    let mut all_passed = true;
    let mut total_stars_verified = 0usize;
    let mut total_old_cone_rows = 0usize;
    let mut total_kept_rows = 0usize;

    for (label, cell) in &test_cases {
        let q = cell
            .tap_bounding_query()
            .ok_or_else(|| anyhow!("Test cell {:?} has no valid TAP bounding query", cell))?;
        let chunks = covering_hpx_chunks_for_cell(*cell);
        println!(
            "\n--- {} | {:?} (d={:.1}..{:.1} pc, max_g={:.2}, {} HPX chunks) ---",
            label,
            cell,
            q.d_near_pc,
            q.d_far_pc,
            q.max_g,
            chunks.len()
        );

        let (old_stars, old_raw_rows, old_bytes, old_secs) =
            fetch_cartesian_cell_legacy_direct(&client, *cell)?;
        let (new_stars, hpx_stats) =
            materialize_cartesian_cell_from_hpx(&cache_dir, &client, *cell, None)?;

        let report = compare_star_sets_bit_exact(&old_stars, &new_stars);
        let kept = old_stars.len();
        let waste_pct = if old_raw_rows > 0 {
            100.0 * (old_raw_rows.saturating_sub(kept)) as f64 / old_raw_rows as f64
        } else {
            0.0
        };

        total_stars_verified += kept;
        total_old_cone_rows += old_raw_rows;
        total_kept_rows += kept;

        println!(
            "  OLD (Cartesian cone): {} stars in cell / {} raw cone rows ({:.1}% discarded!), {:.2} MB in {:.2}s",
            kept,
            old_raw_rows,
            waste_pct,
            old_bytes as f64 / 1_048_576.0,
            old_secs
        );
        println!(
            "  NEW (L1 HEALPix):     {} stars in cell | chunks: {} total ({} disk, {} net, {} split) | net: {} rows, {:.2} MB in {:.2}s",
            new_stars.len(),
            hpx_stats.chunks_requested,
            hpx_stats.chunks_from_disk,
            hpx_stats.chunks_from_net,
            hpx_stats.chunks_subdivided,
            hpx_stats.net_rows_downloaded,
            hpx_stats.net_bytes_downloaded as f64 / 1_048_576.0,
            hpx_stats.elapsed_secs
        );

        if report.is_bit_perfect() {
            println!("  RESULT: [PASS] BIT-PERFECT ({} / {} stars, 0 missing, 0 extra, 0 bit diffs)", report.old_count, report.new_count);
        } else {
            all_passed = false;
            println!(
                "  RESULT: [FAIL] old={}, new={}, only_in_old={}, only_in_new={}, bit_mismatches={}",
                report.old_count,
                report.new_count,
                report.only_in_old.len(),
                report.only_in_new.len(),
                report.field_bit_mismatches.len()
            );
            for s in report.only_in_old.iter().take(5) {
                let ipix2 = source_id_to_hpx_ipix(s.catalog_id, 2);
                println!(
                    "    ONLY IN OLD: id={} pos=({:.3},{:.3},{:.3}) d={:.3} plx={:.5} g={:.4} ipix_o2={}",
                    s.catalog_id,
                    s.x,
                    s.y,
                    s.z,
                    s.dist_pc,
                    s.parallax_mas(),
                    s.g_mag,
                    ipix2
                );
            }
            for s in report.only_in_new.iter().take(5) {
                let ipix2 = source_id_to_hpx_ipix(s.catalog_id, 2);
                println!(
                    "    ONLY IN NEW: id={} pos=({:.3},{:.3},{:.3}) d={:.3} plx={:.5} g={:.4} ipix_o2={}",
                    s.catalog_id,
                    s.x,
                    s.y,
                    s.z,
                    s.dist_pc,
                    s.parallax_mas(),
                    s.g_mag,
                    ipix2
                );
            }
            for (id, msg) in report.field_bit_mismatches.iter().take(5) {
                println!("    BIT DIFF id={}: {}", id, msg);
            }
        }

        // 3. Also cross-check against existing on-disk `data/gaia3d/cells/c40_*.bin` if present!
        let existing_disk = cache_dir.join(cell.cache_rel_path());
        if existing_disk.exists() {
            if let Ok(disk_stars_raw) = load_stars_cache(&existing_disk) {
                // Existing disk cell might have been populated by a deeper Shell/Super-block max_g;
                // clip both to cell.tap_bounding_query().max_g for an apples-to-apples bit-exact check.
                let disk_stars = filter_stars_for_cartesian_cell(*cell, disk_stars_raw, None);
                let disk_rep = compare_star_sets_bit_exact(&disk_stars, &new_stars);
                if disk_rep.is_bit_perfect() {
                    println!(
                        "  DISK CACHE CROSS-CHECK ({}): [PASS] BIT-PERFECT ({} stars)",
                        cell.cache_rel_path(),
                        disk_rep.old_count
                    );
                } else {
                    println!(
                        "  DISK CACHE CROSS-CHECK ({}): [NOTE] disk={}, hpx={}, only_disk={}, only_hpx={}, diffs={}",
                        cell.cache_rel_path(),
                        disk_rep.old_count,
                        disk_rep.new_count,
                        disk_rep.only_in_old.len(),
                        disk_rep.only_in_new.len(),
                        disk_rep.field_bit_mismatches.len()
                    );
                }
            }
        }
    }

    println!("\n=== SUMMARY ===");
    println!(
        "Cells tested: {} | Total verified stars: {} | Legacy cone waste across tested cells: {:.1}% ({} kept / {} downloaded)",
        test_cases.len(),
        total_stars_verified,
        if total_old_cone_rows > 0 {
            100.0 * (total_old_cone_rows.saturating_sub(total_kept_rows)) as f64
                / total_old_cone_rows as f64
        } else {
            0.0
        },
        total_kept_rows,
        total_old_cone_rows
    );

    if all_passed {
        println!("ALL {} CELLS ARE 100% BIT-PERFECT!", test_cases.len());
        Ok(())
    } else {
        Err(anyhow!("One or more cells failed bit-exact differential verification"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wcs::radec_deg_to_vec;

    #[test]
    fn test_hpx_source_id_range_and_bit_roundtrip() {
        for order in 0..=8u8 {
            let npix = 12u64 << (2 * order as u32);
            for &ipix in &[0, 1, npix / 3, npix / 2, npix - 1] {
                let (lo, hi) = hpx_source_id_range(order, ipix);
                assert!(lo < hi);
                assert_eq!(source_id_to_hpx_ipix(lo, order), ipix);
                assert_eq!(source_id_to_hpx_ipix(hi, order), ipix);
                assert_eq!(source_id_to_hpx_ipix(lo + (hi - lo) / 2, order), ipix);
                // Must fit comfortably in signed 64-bit SQL BIGINT
                assert!(hi < i64::MAX as u64);
                // Adjacent ranges must be strictly contiguous with zero gap or overlap
                if ipix + 1 < npix {
                    let (next_lo, _) = hpx_source_id_range(order, ipix + 1);
                    assert_eq!(hi + 1, next_lo);
                }
            }
        }
        // Children at order+1 must partition parent's source_id range with zero gap or overlap
        let parent = HpxShellKey { order: 2, ipix: 42, shell: 3 };
        let (p_lo, p_hi) = hpx_source_id_range(parent.order, parent.ipix);
        let kids = parent.children();
        let (c0_lo, _) = hpx_source_id_range(kids[0].order, kids[0].ipix);
        let (_, c3_hi) = hpx_source_id_range(kids[3].order, kids[3].ipix);
        assert_eq!(p_lo, c0_lo);
        assert_eq!(p_hi, c3_hi);
        for w in kids.windows(2) {
            let (_, a_hi) = hpx_source_id_range(w[0].order, w[0].ipix);
            let (b_lo, _) = hpx_source_id_range(w[1].order, w[1].ipix);
            assert_eq!(a_hi + 1, b_lo);
        }
    }

    #[test]
    fn test_shells_partition_and_max_g_dominates_every_cartesian_cell() {
        // Shells must be strictly descending and cover [0.08, 15.0]
        assert!((SHELL_PLX_EDGES[0] - 15.0).abs() < 1e-12);
        assert!((SHELL_PLX_EDGES[SHELL_PLX_EDGES.len() - 1] - 0.08).abs() < 1e-12);
        for w in SHELL_PLX_EDGES.windows(2) {
            assert!(w[0] > w[1], "SHELL_PLX_EDGES must be strictly descending");
        }

        // Verify across a wide grid of Cartesian cells (70 pc .. 9,500 pc, all octants + poles + seam)
        let test_positions = [
            Vec3::new(45.0, 45.0, 5.0), // straddles d = 66.67 pc (plx = 15.0)
            Vec3::new(82.0, 5.0, 5.0),
            Vec3::new(95.0, -25.0, 30.0),
            Vec3::new(150.0, 120.0, -90.0),
            Vec3::new(215.0, -15.0, -15.0),
            Vec3::new(278.4, -20.2, -21.9),
            Vec3::new(480.0, -35.0, -10.0),
            Vec3::new(-650.0, 420.0, 200.0),
            Vec3::new(0.0, 0.0, 1100.0),
            Vec3::new(1240.0, 120.0, -25.0),
            Vec3::new(4500.0, -1500.0, 300.0),
            Vec3::new(8178.0, 0.0, 0.0),
        ];

        for p in test_positions {
            let cell = CellKey::from_pos(p);
            let q = cell.tap_bounding_query().expect("valid cell query");
            let chunks = covering_hpx_chunks_for_cell(cell);
            assert!(!chunks.is_empty(), "Covering chunks must be non-empty for {:?}", cell);

            let chunk_set: HashSet<HpxShellKey> = chunks.iter().copied().collect();
            let cell_max_g_2: f64 = format!("{:.2}", q.max_g).parse().unwrap();

            // 1. Every covering shell's max_g (after .2 SQL rounding) must be >= cell's max_g!
            for &ch in &chunks {
                let smg_2: f64 = format!("{:.2}", shell_max_g(ch.shell)).parse().unwrap();
                assert!(
                    smg_2 >= cell_max_g_2,
                    "Shell {} max_g ({:.2}) < cell {:?} max_g ({:.2})",
                    ch.shell,
                    smg_2,
                    cell,
                    cell_max_g_2
                );
            }

            // 2. Sample a 5x5x5 grid of points inside the cube: EVERY point's (shell, ipix)
            //    must be strictly contained in `covering_hpx_chunks_for_cell(cell)`!
            let ((x0, x1), (y0, y1), (z0, z1)) = cell.bounds_pc();
            for ix in 0..=4 {
                for iy in 0..=4 {
                    for iz in 0..=4 {
                        let v = Vec3::new(
                            x0 + (x1 - x0) * (ix as f64 * 0.25),
                            y0 + (y1 - y0) * (iy as f64 * 0.25),
                            z0 + (z1 - z0) * (iz as f64 * 0.25),
                        );
                        let d = v.norm();
                        let plx = 1000.0 / d;
                        if plx >= 15.0 || plx < 0.08 {
                            continue;
                        }
                        let shell = (0..NUM_SHELLS)
                            .find(|&s| {
                                let (lo, hi) = shell_plx_bounds(s);
                                plx >= lo && plx < hi
                            })
                            .expect("plx in [0.08, 15.0) must match a shell");
                        let order = default_order_for_shell(shell);
                        let (ra_deg, dec_deg) = vec_to_radec_deg(galactic_to_icrs(v.normalize()));
                        let ipix = cdshealpix::nested::get(order).hash(
                            ra_deg.rem_euclid(360.0).to_radians(),
                            dec_deg.to_radians(),
                        );
                        let need = HpxShellKey { order, ipix, shell };
                        assert!(
                            chunk_set.contains(&need),
                            "Cube {:?} point {:?} (plx={:.4}) fell in {:?}, MISSING from covering_hpx_chunks_for_cell!",
                            cell,
                            v,
                            plx,
                            need
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn test_filter_and_bit_exact_comparison_synthetic() {
        let cell = CellKey::from_pos(Vec3::new(278.4, -20.2, -21.9));
        let q = cell.tap_bounding_query().unwrap();
        let c = cell.center_pc();
        let (ra, dec) = vec_to_radec_deg(galactic_to_icrs(c.normalize()));

        // Star inside cell & below max_g -> kept
        let s_in = Star3D::from_icrs(10001, ra, dec, c.norm(), 0.02, 11.5, 0.7, LAYER_CELL);
        // Star inside cell & above max_g -> filtered out
        let s_faint = Star3D::from_icrs(10002, ra, dec, c.norm(), 0.02, q.max_g + 0.15, 0.7, LAYER_CELL);
        // Star outside cell -> filtered out
        let far_vec = galactic_to_icrs(Vec3::new(c.x + 80.0, c.y, c.z).normalize());
        let (ra2, dec2) = vec_to_radec_deg(far_vec);
        let s_out = Star3D::from_icrs(10003, ra2, dec2, (c.x + 80.0).hypot(c.y).hypot(c.z), 0.02, 10.0, 0.5, LAYER_CELL);
        let _ = radec_deg_to_vec(ra, dec); // keep import used cleanly

        let materialized = filter_stars_for_cartesian_cell(cell, vec![s_in, s_faint, s_out, s_in], None);
        assert_eq!(materialized.len(), 1);
        assert_eq!(materialized[0].catalog_id, 10001);

        let ok_rep = compare_star_sets_bit_exact(&[s_in], &materialized);
        assert!(ok_rep.is_bit_perfect());

        // Mutate a single ULP bit -> must be caught by bit-exact comparator!
        let mut perturbed = s_in;
        perturbed.x = f32::from_bits(perturbed.x.to_bits() + 1);
        let bad_rep = compare_star_sets_bit_exact(&[s_in], &[perturbed]);
        assert!(!bad_rep.is_bit_perfect());
        assert_eq!(bad_rep.field_bit_mismatches.len(), 1);
    }
}
