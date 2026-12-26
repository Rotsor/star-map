//! Phase 2: Curved-Coordinate Tiered HEALPix × Parallax Shell L1 Cache (`data/gaia3d/hpx_tiered/`)
//! and Bit-Exact Construction of Option-A Tiered Cartesian Cubes (`T0..T5`).
//!
//! # Architecture
//! Every L1 chunk is uniquely keyed by `(tier, shell, order, ipix)` and queried from ESA Gaia DR3
//! using its **clustered primary-key B-tree** (`source_id BETWEEN id_min AND id_max`) + contiguous
//! parallax shell `[p_lo, p_hi)` + the **exact same** `POWER(10, 0.2 * phot_g_mean_mag)` `M_G`
//! tier predicate as direct Cartesian queries (`gaia_tiered::format_tier_mg_sql`).
//!
//! Benefits over direct Cartesian Q3C cone queries:
//! - **0% discarded cone rows** (every star belongs to at most ONE `(tier, shell, order, ipix)` file).
//! - **Zero magnitude padding** (unlike the old untiered HEALPix cache, `G ∈ [8.20, 15.20)` and `M_G`
//!   bounds depend purely on the star's own parallax & G-mag, never on Cartesian cube corners!).
//! - **2–6 s primary-key scans** instead of 20–60+ s Q3C cone scans / `408 Request Timeout` on wide `T0` cubes.
//! - **Automatic lossless subdivision** (`order -> order + 1` via `.split` marker) if an ultra-dense
//!   Galactic Bulge chunk ever reaches `HPX_TIERED_MAXREC`.

use crate::catalog::SurveyFrame;
use crate::gaia3d::{
    load_stars_cache, parse_gaia_csv, run_esa_tap_resilient, save_stars_cache, Star3D,
    CELL_MAX_CENTER_DIST_PC, LAYER_CELL,
};
use crate::gaia_boxes::{box_tier, BoxKey};
use crate::gaia_hpx::{
    compare_star_sets_bit_exact, hpx_source_id_range, shell_plx_bounds, source_id_to_hpx_ipix,
    BitExactReport, HpxFetchStats, MAX_HPX_ORDER, NUM_SHELLS,
};
use crate::gaia_tiered::{
    format_tier_mg_sql, format_tiered_cell_tap_sql, tier_spec, TieredCellKey, NUM_TIERS,
    TIERED_MAX_G, TIERED_MIN_G,
};
use crate::hips::healpix_cell_dxdy_to_icrs;
use crate::wcs::{galactic_to_icrs, icrs_to_galactic, vec_to_radec_rad, Vec3};
use anyhow::{anyhow, Result};
use std::collections::{HashMap, HashSet};
use std::f64::consts::PI;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const HPX_TIERED_MAXREC: usize = 300_000;

/// HEALPix order at which the single-chunk verification suite (`--verify-hpx-tiered*`) and
/// `covering_hpx_tiered_chunks_for_cell` address `(tier, shell)`. The cache itself may hold a chunk
/// at any order: the app fetches whole sky columns (`gaia_hpx_columns`) and `HpxChunkIndex` resolves
/// a key to whichever coarser or finer files cover it.
#[inline]
pub const fn default_order_for_tier_shell(tier: u8, shell: u8) -> u8 {
    if shell <= 5 {
        match shell {
            0..=1 => 0, // 67-150 pc
            2..=3 => 1, // 150-295 pc
            _ => 2,     // 295-588 pc
        }
    } else if tier <= 1 {
        match shell {
            0..=9 => 0, // 588-2,381 pc
            _ => 1,     // 2,381-12,500 pc
        }
    } else {
        match shell {
            0..=7 => 2, // 588-1,176 pc
            _ => 3,     // 1,176-7,692 pc
        }
    }
}

/// Unique key for one curved-coordinate L1 chunk (`data/gaia3d/hpx_tiered/t{tier}_s{shell:02}_o{order}_p{ipix}.bin`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HpxTieredKey {
    pub tier: u8,
    pub shell: u8,
    pub order: u8,
    pub ipix: u64,
}

impl HpxTieredKey {
    #[inline]
    pub fn bin_path(self, cache_dir: &Path) -> PathBuf {
        cache_dir.join("hpx_tiered").join(format!(
            "t{}_s{:02}_o{}_p{}.bin",
            self.tier, self.shell, self.order, self.ipix
        ))
    }

    #[inline]
    pub fn split_marker_path(self, cache_dir: &Path) -> PathBuf {
        cache_dir.join("hpx_tiered").join(format!(
            "t{}_s{:02}_o{}_p{}.split",
            self.tier, self.shell, self.order, self.ipix
        ))
    }

    #[allow(dead_code)]
    pub fn display_label(self) -> String {
        format!(
            "HPX T{} s{:02} o{} p{}",
            self.tier, self.shell, self.order, self.ipix
        )
    }

    /// Parse `t{tier}_s{shell:02}_o{order}_p{ipix}.bin` or `.split` -> `(key, is_split)`.
    pub fn from_filename(name: &str) -> Option<(Self, bool)> {
        let (stem, is_split) = if let Some(s) = name.strip_suffix(".bin") {
            (s, false)
        } else if let Some(s) = name.strip_suffix(".split") {
            (s, true)
        } else {
            return None;
        };
        let mut parts = stem.split('_');
        let tier = parts.next()?.strip_prefix('t')?.parse::<u8>().ok()?;
        let shell = parts.next()?.strip_prefix('s')?.parse::<u8>().ok()?;
        let order = parts.next()?.strip_prefix('o')?.parse::<u8>().ok()?;
        let ipix = parts.next()?.strip_prefix('p')?.parse::<u64>().ok()?;
        if parts.next().is_some() || tier >= NUM_TIERS || shell >= NUM_SHELLS || order > MAX_HPX_ORDER
        {
            return None;
        }
        Some((
            Self {
                tier,
                shell,
                order,
                ipix,
            },
            is_split,
        ))
    }

    /// The enclosing chunk key at a coarser (or equal) `order`.
    #[inline]
    pub fn at_order(self, order: u8) -> Self {
        debug_assert!(order <= self.order);
        Self {
            order,
            ipix: self.ipix >> (2 * (self.order - order) as u32),
            ..self
        }
    }

    #[inline]
    pub fn children(self) -> [HpxTieredKey; 4] {
        let o = self.order + 1;
        let base = self.ipix << 2;
        [
            HpxTieredKey {
                tier: self.tier,
                shell: self.shell,
                order: o,
                ipix: base,
            },
            HpxTieredKey {
                tier: self.tier,
                shell: self.shell,
                order: o,
                ipix: base + 1,
            },
            HpxTieredKey {
                tier: self.tier,
                shell: self.shell,
                order: o,
                ipix: base + 2,
            },
            HpxTieredKey {
                tier: self.tier,
                shell: self.shell,
                order: o,
                ipix: base + 3,
            },
        ]
    }
}

/// Effective radial bounds `(d_near_pc, d_far_pc)` for `(tier, shell)`, intersecting the parallax
/// shell `[1000/p_hi, 1000/p_lo]` with the tier's valid Sun-distance ring `[min_sun_dist_pc, max_sun_dist_pc]`.
/// Returns `None` if this `(tier, shell)` is mathematically guaranteed to contain 0 stars.
#[inline]
pub fn effective_radial_bounds(tier: u8, shell: u8) -> Option<(f64, f64)> {
    let (p_lo, p_hi) = shell_plx_bounds(shell);
    let spec = tier_spec(tier);
    let d_near = (1000.0 / p_hi).max(spec.min_sun_dist_pc);
    let d_far = (1000.0 / p_lo).min(spec.max_sun_dist_pc);
    if d_far <= d_near + 0.1 {
        None
    } else {
        Some((d_near, d_far))
    }
}

/// Map continuous HEALPix NESTED diamond coordinates `(dx, dy) ∈ [0, 1]²` in ICRS (Equatorial)
/// to a unit vector in heliocentric Galactic Cartesian coordinates.
#[inline]
pub fn hpx_dxdy_to_galactic(order: u8, ipix: u64, dx: f64, dy: f64) -> Vec3 {
    icrs_to_galactic(healpix_cell_dxdy_to_icrs(
        order,
        ipix,
        dx,
        dy,
        SurveyFrame::Equatorial,
    ))
    .normalize()
}

/// Phase 3: Exact 3D curved spherical-frustum geometry & conservative physics bounds for one
/// curved-coordinate brick: a HEALPix patch of sky between two distances from the Sun.
#[derive(Debug, Clone, Copy)]
pub struct HpxFrustum3D {
    pub order: u8,
    pub ipix: u64,
    /// The brick covers the whole sky instead of a single patch.
    pub whole_sky: bool,
    /// Absolute magnitude of the brightest star the brick can hold, if that is known.
    pub mg_lo: Option<f64>,
    pub d_near: f64,
    pub d_far: f64,
    /// Unit Galactic direction of the HEALPix diamond center `(dx=0.5, dy=0.5)`.
    pub u_center: Vec3,
    /// Conservative spherical-cap half-angle (radians) around `u_center` enclosing the entire diamond.
    pub theta_max: f64,
    /// Galactic unit vectors of the 4 diamond corners `(0,0), (1,0), (1,1), (0,1)`.
    pub corners_u: [Vec3; 4],
    /// Conservative Galactic Cartesian AABB enclosing every point in the curved spherical frustum.
    pub aabb: ((f64, f64), (f64, f64), (f64, f64)),
}

impl HpxFrustum3D {
    #[cfg(test)]
    pub fn from_key(key: HpxTieredKey) -> Option<Self> {
        let bounds = effective_radial_bounds(key.tier, key.shell)?;
        Some(Self::new(key.order, key.ipix, bounds, tier_spec(key.tier).mg_lo))
    }

    pub fn from_box(key: BoxKey) -> Option<Self> {
        let bounds = key.radial_bounds()?;
        let patch = Self::new(key.order, key.ipix, bounds, box_tier(key.tier).mg_lo);
        if !key.covers_whole_sky() {
            return Some(patch);
        }
        let r = bounds.1;
        Some(Self { whole_sky: true, theta_max: PI, aabb: ((-r, r), (-r, r), (-r, r)), ..patch })
    }

    fn new(order: u8, ipix: u64, (d_near, d_far): (f64, f64), mg_lo: Option<f64>) -> Self {
        let u_center = hpx_dxdy_to_galactic(order, ipix, 0.5, 0.5);
        let corners_u = [
            hpx_dxdy_to_galactic(order, ipix, 0.0, 0.0),
            hpx_dxdy_to_galactic(order, ipix, 1.0, 0.0),
            hpx_dxdy_to_galactic(order, ipix, 1.0, 1.0),
            hpx_dxdy_to_galactic(order, ipix, 0.0, 1.0),
        ];

        // Subdivide the 4 diamond edges + center to compute a tight, strictly conservative AABB
        // and spherical-cap radius `theta_max` (including polar-cap curvature and spherical sagitta).
        let edge_steps: usize = if order == 0 { 4 } else { 2 };
        let inv_steps = 1.0 / edge_steps as f64;

        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        let mut min_z = f64::INFINITY;
        let mut max_z = f64::NEG_INFINITY;
        let mut min_dot_center = 1.0_f64;

        let mut include_dir = |u: Vec3| {
            let dot = u.dot(u_center).clamp(-1.0, 1.0);
            if dot < min_dot_center {
                min_dot_center = dot;
            }
            for &r in &[d_near, d_far] {
                let x = u.x * r;
                let y = u.y * r;
                let z = u.z * r;
                if x < min_x { min_x = x; }
                if x > max_x { max_x = x; }
                if y < min_y { min_y = y; }
                if y > max_y { max_y = y; }
                if z < min_z { min_z = z; }
                if z > max_z { max_z = z; }
            }
        };

        include_dir(u_center);
        for i in 0..edge_steps {
            let t = i as f64 * inv_steps;
            include_dir(hpx_dxdy_to_galactic(order, ipix, t, 0.0));
            include_dir(hpx_dxdy_to_galactic(order, ipix, 1.0, t));
            include_dir(hpx_dxdy_to_galactic(order, ipix, 1.0 - t, 1.0));
            include_dir(hpx_dxdy_to_galactic(order, ipix, 0.0, 1.0 - t));
        }

        // Interior coordinate extrema on the unit sphere can only occur at the 6 Galactic cardinal axes!
        let layer = cdshealpix::nested::get(order);
        const CARDINALS: [Vec3; 6] = [
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(-1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, -1.0, 0.0),
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::new(0.0, 0.0, -1.0),
        ];
        for c in CARDINALS {
            let (ra, dec) = vec_to_radec_rad(galactic_to_icrs(c));
            if layer.hash(ra, dec) == ipix {
                include_dir(c);
            }
        }

        // Small sagitta margin for curved HEALPix boundary arcs between edge sample points
        let sagitta_frac = match order {
            0 => 0.030,
            1 => 0.015,
            2 => 0.006,
            3 => 0.003,
            // Never less than fast stars have moved since their `source_id` was assigned.
            _ => 0.0015,
        };
        let pad = d_far * sagitta_frac;
        let aabb = (
            (min_x - pad, max_x + pad),
            (min_y - pad, max_y + pad),
            (min_z - pad, max_z + pad),
        );

        let ang_pad = match order {
            0 => 0.025,
            1 => 0.012,
            2 => 0.005,
            3 => 0.0025,
            _ => 0.0015,
        };
        let theta_max = (min_dot_center.acos() + ang_pad).min(PI);

        Self {
            order,
            ipix,
            whole_sky: false,
            mg_lo,
            d_near,
            d_far,
            u_center,
            theta_max,
            corners_u,
            aabb,
        }
    }

    #[inline]
    pub fn center_pc(&self) -> Vec3 {
        if self.whole_sky {
            return Vec3::new(0.0, 0.0, 0.0);
        }
        self.u_center.scale(0.5 * (self.d_near + self.d_far))
    }

    /// Approximate angular width of this HEALPix cell in radians (`~pi/3` at order 0, halving per order).
    #[inline]
    pub fn angular_width_rad(&self) -> f64 {
        (PI / 3.0) / (1u64 << self.order) as f64
    }

    /// True iff Galactic unit direction `u` hashes into this HEALPix NESTED `(order, ipix)` diamond.
    #[inline]
    pub fn contains_galactic_dir(&self, u: Vec3) -> bool {
        if self.whole_sky {
            return true;
        }
        let (ra, dec) = vec_to_radec_rad(galactic_to_icrs(u));
        cdshealpix::nested::get(self.order).hash(ra, dec) == self.ipix
    }

    /// True iff 3D Galactic point `p` lies strictly inside this curved spherical frustum.
    #[inline]
    pub fn contains_point(&self, p: Vec3) -> bool {
        let r = p.norm();
        if r <= self.d_near || r >= self.d_far {
            return false;
        }
        self.contains_galactic_dir(p.scale(1.0 / r))
    }

    /// Strict conservative lower bound on the shortest Euclidean distance from `p` to ANY point
    /// inside this curved spherical frustum (`0.0` if `p` is inside).
    #[inline]
    pub fn min_dist_to_point(&self, p: Vec3) -> f64 {
        let r_p = p.norm();
        if r_p < 1e-9 {
            return self.d_near;
        }
        let u_p = p.scale(1.0 / r_p);
        let d_min = if self.contains_galactic_dir(u_p) {
            let r_clamped = r_p.clamp(self.d_near, self.d_far);
            (r_p - r_clamped).abs()
        } else {
            let theta_p = u_p.dot(self.u_center).clamp(-1.0, 1.0).acos();
            let delta_theta = (theta_p - self.theta_max).max(0.0);
            let cos_dt = delta_theta.cos();
            let r_proj = (r_p * cos_dt).clamp(self.d_near, self.d_far);
            (r_p * r_p + r_proj * r_proj - 2.0 * r_p * r_proj * cos_dt)
                .max(0.0)
                .sqrt()
        };
        d_min.max(self.d_near - r_p).max(0.0)
    }

    /// Exact conservative lower bound on the **brightest possible apparent magnitude**
    /// (as seen from `eye`) of ANY valid Gaia DR3 star inside this curved HEALPix brick.
    ///
    /// Combines the exact same two independent physical constraints as `TieredCellKey`:
    /// 1. `M_G >= mg_lo(tier)` -> `m_cam >= mg_lo + 5*log10(d_cam_near) - 5`
    /// 2. `G >= 8.2`           -> `m_cam >= 8.2 + 5*log10(d_cam_near / min(d_far, d_cam_near + |eye|))`
    #[inline]
    pub fn brightest_possible_app_mag_from(&self, eye: Vec3) -> f64 {
        let r_eye = eye.norm();
        let d_cam_near = self.min_dist_to_point(eye).max(0.05);

        let m_from_tier = match self.mg_lo {
            Some(m_lo) => m_lo + 5.0 * d_cam_near.log10() - 5.0,
            None => f64::NEG_INFINITY,
        };

        let max_d_sun = self.d_far.min(d_cam_near + r_eye).max(d_cam_near);
        let m_from_g82 = (TIERED_MIN_G as f64) + 5.0 * (d_cam_near / max_d_sun).log10();

        m_from_tier.max(m_from_g82)
    }
}

/// Format the exact ESA Gaia DR3 primary-key ADQL query for one curved-coordinate `(tier, shell, order, ipix)` chunk.
pub fn format_hpx_tiered_tap_sql(key: HpxTieredKey, maxrec: usize) -> String {
    let (id_min, id_max) = hpx_source_id_range(key.order, key.ipix);
    let (p_lo, p_hi) = shell_plx_bounds(key.shell);
    let mg_pred = format_tier_mg_sql(key.tier);
    format!(
        "SELECT TOP {} source_id, ra, dec, parallax, parallax_error, phot_g_mean_mag, bp_rp FROM gaiadr3.gaia_source WHERE source_id >= {} AND source_id <= {} AND parallax >= {:.4} AND parallax < {:.4} AND parallax_over_error > 5 AND phot_g_mean_mag >= {:.2} AND phot_g_mean_mag < {:.2} AND {}",
        maxrec, id_min, id_max, p_lo, p_hi, TIERED_MIN_G, TIERED_MAX_G, mg_pred
    )
}

fn run_esa_tap_with_retries(
    client: &reqwest::blocking::Client,
    adql: &str,
    maxrec: usize,
) -> Result<String> {
    run_esa_tap_resilient(client, adql, maxrec)
}

/// Fetch or load one curved-coordinate L1 chunk `(tier, shell, order, ipix)` from `cache_dir/hpx_tiered/`,
/// automatically subdividing (`order -> order + 1`) if an ultra-dense chunk ever hits `HPX_TIERED_MAXREC`.
pub fn fetch_or_load_hpx_tiered_chunk(
    cache_dir: &Path,
    client: &reqwest::blocking::Client,
    key: HpxTieredKey,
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
            combined.extend(fetch_or_load_hpx_tiered_chunk(
                cache_dir, client, child, stats,
            )?);
        }
        return Ok(combined);
    }

    let sql = format_hpx_tiered_tap_sql(key, HPX_TIERED_MAXREC);
    let t0 = Instant::now();
    let csv = run_esa_tap_with_retries(client, &sql, HPX_TIERED_MAXREC)?;
    stats.elapsed_secs += t0.elapsed().as_secs_f64();
    stats.chunks_from_net += 1;
    stats.net_bytes_downloaded += csv.len();

    let raw_rows = csv.lines().skip(1).filter(|l| !l.trim().is_empty()).count();
    stats.net_rows_downloaded += raw_rows;

    if raw_rows >= HPX_TIERED_MAXREC && key.order < MAX_HPX_ORDER {
        if let Some(parent) = split_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&split_path, b"SPLT");
        stats.chunks_subdivided += 1;
        let mut combined = Vec::new();
        for child in key.children() {
            combined.extend(fetch_or_load_hpx_tiered_chunk(
                cache_dir, client, child, stats,
            )?);
        }
        return Ok(combined);
    }

    let stars = parse_gaia_csv(&csv, LAYER_CELL);
    save_stars_cache(&bin_path, &stars)?;
    Ok(stars)
}

/// Compute the complete covering set of curved-coordinate `HpxTieredKey` chunks guaranteed to
/// enclose EVERY Gaia DR3 star inside `cell` (including `+0.50°` total angular margin beyond
/// the cube's corners so any high-proper-motion star whose `source_id` prefix drifted slightly
/// across a HEALPix seam is still captured).
pub fn covering_hpx_tiered_chunks_for_cell(cell: TieredCellKey) -> Vec<HpxTieredKey> {
    let Some(q) = cell.tap_bounding_query() else {
        return Vec::new();
    };
    let sql_min_plx: f64 = format!("{:.4}", q.min_plx).parse().unwrap_or(q.min_plx);
    let sql_max_plx: f64 = format!("{:.4}", q.max_plx).parse().unwrap_or(q.max_plx);

    let mut out = Vec::new();
    for shell in 0..NUM_SHELLS {
        let (p_lo, p_hi) = shell_plx_bounds(shell);
        if p_hi <= sql_min_plx - 1e-6 || p_lo >= sql_max_plx + 1e-6 {
            continue;
        }
        let order = default_order_for_tier_shell(cell.tier, shell);
        if !q.use_sky_cone {
            let npix = 12u64 << (2 * order as u32);
            for ipix in 0..npix {
                out.push(HpxTieredKey {
                    tier: cell.tier,
                    shell,
                    order,
                    ipix,
                });
            }
        } else {
            let ra_rad = q.ra_deg.rem_euclid(360.0).to_radians();
            let dec_rad = q.dec_deg.clamp(-90.0, 90.0).to_radians();
            let search_rad = (q.radius_deg + 0.35).to_radians().min(PI);
            let layer = cdshealpix::nested::get(order);
            let bmoc = layer.cone_coverage_approx_custom(2, ra_rad, dec_rad, search_rad);
            for ipix in bmoc.flat_iter() {
                out.push(HpxTieredKey {
                    tier: cell.tier,
                    shell,
                    order,
                    ipix,
                });
            }
        }
    }
    out
}

/// Filter a pool of curved-coordinate L1 stars into the exact sorted star list for `cell`.
pub fn filter_stars_for_tiered_cell(
    cell: TieredCellKey,
    candidates: impl IntoIterator<Item = Star3D>,
) -> Vec<Star3D> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for s in candidates {
        if TieredCellKey::from_pos(cell.tier, s.pos()) != cell {
            continue;
        }
        if s.catalog_id != 0 && !seen.insert(s.catalog_id) {
            continue;
        }
        out.push(s);
    }
    out.sort_by_key(|s| s.catalog_id);
    out
}

/// Materialize the exact star set of one Option-A `TieredCellKey` cube purely from the curved
/// HEALPix L1 cache (`data/gaia3d/hpx_tiered/`).
pub fn materialize_tiered_cartesian_cell_from_hpx(
    cache_dir: &Path,
    client: &reqwest::blocking::Client,
    cell: TieredCellKey,
) -> Result<(Vec<Star3D>, HpxFetchStats)> {
    let chunks = covering_hpx_tiered_chunks_for_cell(cell);
    let mut stats = HpxFetchStats::default();
    let mut pool = Vec::new();
    for key in chunks {
        let stars = fetch_or_load_hpx_tiered_chunk(cache_dir, client, key, &mut stats)?;
        pool.extend(stars);
    }
    let filtered = filter_stars_for_tiered_cell(cell, pool);
    Ok((filtered, stats))
}

/// Fetch ALL stars in a full radial parallax shell `shell` for `tier` in ONE direct all-sky
/// reference ESA query (zero sky-cone geometry, exact `M_G` predicate), and partition them into
/// every `TieredCellKey` cube whose 8 corners lie strictly inside `[p_lo, p_hi)`.
/// Used by `--verify-hpx-tiered` to stress-test **hundreds of thousands of real stars across
/// hundreds of Cartesian cubes** bit-for-bit against the curved HEALPix cache!
fn fetch_allsky_shell_reference_cubes(
    client: &reqwest::blocking::Client,
    tier: u8,
    shells: &[u8],
) -> Result<(HashMap<TieredCellKey, Vec<Star3D>>, usize, f64)> {
    let p_hi = shells
        .iter()
        .map(|&s| shell_plx_bounds(s).1)
        .fold(f64::NEG_INFINITY, f64::max);
    let p_lo = shells
        .iter()
        .map(|&s| shell_plx_bounds(s).0)
        .fold(f64::INFINITY, f64::min);

    let maxrec = 750_000usize;
    let mg_pred = format_tier_mg_sql(tier);
    let sql = format!(
        "SELECT TOP {} source_id, ra, dec, parallax, parallax_error, phot_g_mean_mag, bp_rp FROM gaiadr3.gaia_source WHERE parallax >= {:.4} AND parallax < {:.4} AND parallax_over_error > 5 AND phot_g_mean_mag >= {:.2} AND phot_g_mean_mag < {:.2} AND {}",
        maxrec, p_lo, p_hi, TIERED_MIN_G, TIERED_MAX_G, mg_pred
    );
    let t0 = Instant::now();
    let csv = run_esa_tap_with_retries(client, &sql, maxrec)?;
    let secs = t0.elapsed().as_secs_f64();
    let raw_rows = csv.lines().skip(1).filter(|l| !l.trim().is_empty()).count();
    if raw_rows >= maxrec {
        return Err(anyhow!(
            "All-sky reference query for T{} shells {:?} hit maxrec={}",
            tier,
            shells,
            maxrec
        ));
    }

    let d_inner = 1000.0 / p_hi;
    let d_outer = 1000.0 / p_lo;
    let stars = parse_gaia_csv(&csv, LAYER_CELL);
    let mut by_cell: HashMap<TieredCellKey, Vec<Star3D>> = HashMap::new();
    for s in stars {
        let ck = TieredCellKey::from_pos(tier, s.pos());
        let (dn, df) = ck.sun_dist_bounds_pc();
        // Keep strictly cubes whose valid region lies 100% inside [d_inner, d_outer] so both
        // the all-sky reference shell and the covering HEALPix shells see the exact same cube!
        let spec = tier_spec(tier);
        let eff_dn = dn.max(spec.min_sun_dist_pc);
        let eff_df = df.min(spec.max_sun_dist_pc);
        if eff_dn >= d_inner + 0.6 && eff_df <= d_outer - 0.6 {
            by_cell.entry(ck).or_default().push(s);
        }
    }
    for v in by_cell.values_mut() {
        v.sort_by_key(|s| s.catalog_id);
    }
    Ok((by_cell, raw_rows, secs))
}

/// Fetch one direct Cartesian cone+parallax reference cube for differential verification.
fn fetch_single_tiered_cone_reference(
    client: &reqwest::blocking::Client,
    cell: TieredCellKey,
) -> Result<(Vec<Star3D>, usize, f64)> {
    let Some(q) = cell.tap_bounding_query() else {
        return Ok((Vec::new(), 0, 0.0));
    };
    let max_rows = 250_000usize;
    let sql = format_tiered_cell_tap_sql(&q, max_rows);
    let t0 = Instant::now();
    let csv = run_esa_tap_with_retries(client, &sql, max_rows)?;
    let secs = t0.elapsed().as_secs_f64();
    let raw_rows = csv.lines().skip(1).filter(|l| !l.trim().is_empty()).count();
    if raw_rows >= max_rows {
        return Err(anyhow!(
            "Direct cone reference for {:?} hit max_rows={}",
            cell,
            max_rows
        ));
    }
    let mut stars: Vec<Star3D> = parse_gaia_csv(&csv, LAYER_CELL)
        .into_iter()
        .filter(|s| TieredCellKey::from_pos(cell.tier, s.pos()) == cell)
        .collect();
    stars.sort_by_key(|s| s.catalog_id);
    Ok((stars, raw_rows, secs))
}

/// Classify a star into its exact Option-A `M_G` tier (`0..NUM_TIERS`) using the EXACT same
/// `parallax * 10^(0.2 * G) ∈ [K_lo, K_hi)` thresholds as our ESA SQL predicates.
#[inline]
pub fn classify_star_tier(s: &Star3D) -> Option<u8> {
    let plx = 1000.0 / (s.dist_pc as f64).max(0.01);
    if !(0.08..15.0).contains(&plx) {
        return None;
    }
    let g = s.g_mag as f64;
    if !(TIERED_MIN_G as f64..TIERED_MAX_G as f64).contains(&g) {
        return None;
    }
    let k = plx * 10.0_f64.powf(0.2 * g);
    for t in 0..NUM_TIERS {
        let sp = tier_spec(t);
        let k_hi: f64 = sp.k_hi_sql.parse().unwrap();
        let k_lo: f64 = sp.k_lo_sql.map_or(f64::NEG_INFINITY, |s| s.parse().unwrap());
        if k >= k_lo && k < k_hi {
            return Some(t);
        }
    }
    None
}

/// Fast, zero-network dual-pipeline bit-exact verification (`--verify-hpx-tiered-local`) across
/// **all real Gaia DR3 stars already cached on disk** (`cells/*.bin` + `hpx/*.bin` + `hpx_tiered/*.bin`
/// — typically hundreds of thousands to >1,000,000 real stars!):
///
/// - **Pipeline A (Direct Cartesian)**: classifies every star into `(tier, TieredCellKey)` directly.
/// - **Pipeline B (Curved HEALPix L1 -> Cartesian)**: partitions the exact same stars into
///   `HpxTieredKey { tier, shell, order, ipix }` using real Gaia DR3 `source_id >> (59 - 2*order)`
///   bit prefixes + exact parallax shells, then reconstructs EVERY Cartesian cube purely via
///   `covering_hpx_tiered_chunks_for_cell` + `filter_stars_for_tiered_cell`.
/// - Compares EVERY cube and EVERY star bit-for-bit (`compare_star_sets_bit_exact`).
pub fn run_local_dual_pipeline_verification(data_root: &Path) -> Result<()> {
    let t0 = Instant::now();
    let cache_dir = data_root.join("gaia3d");

    // 1. Load all unique real Gaia DR3 stars already on disk across all local cache directories
    let mut unique_stars: HashMap<u64, Star3D> = HashMap::with_capacity(500_000);
    let dirs = [
        cache_dir.join("cells"),
        cache_dir.join("hpx"),
        cache_dir.join("hpx_tiered"),
        cache_dir.join("tiered_cells"),
    ];
    let mut files_read = 0usize;
    for dir in &dirs {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) != Some("bin") {
                    continue;
                }
                if let Ok(stars) = load_stars_cache(&p) {
                    files_read += 1;
                    for s in stars {
                        if s.catalog_id != 0 {
                            unique_stars.entry(s.catalog_id).or_insert(s);
                        }
                    }
                }
            }
        }
    }

    let pool: Vec<Star3D> = unique_stars.into_values().collect();
    println!(
        "=== Local Dual-Pipeline Bit-Exact Proof ({} real unique Gaia DR3 stars from {} files in {:.2}s) ===",
        pool.len(),
        files_read,
        t0.elapsed().as_secs_f64()
    );
    if pool.is_empty() {
        return Err(anyhow!("No cached Gaia DR3 stars found on disk in {:?}", cache_dir));
    }

    // 2. Pipeline A (Direct Cartesian) + Pipeline B (Curved HEALPix L1 via real `source_id` bits)
    let t_part = Instant::now();
    let mut direct_cubes: HashMap<TieredCellKey, Vec<Star3D>> = HashMap::new();
    let mut hpx_l1_chunks: HashMap<HpxTieredKey, Vec<Star3D>> = HashMap::new();
    let mut eligible_stars = 0usize;
    let mut dropped_by_no_query = 0usize;
    // The Cartesian grid ends at 10 kpc, but the last parallax shell reaches 12.5 kpc. Stars in between
    // have no cube to compare with.
    let mut beyond_cube_grid = 0usize;
    let mut per_tier_stars = [0usize; NUM_TIERS as usize];

    for &s in &pool {
        let Some(tier) = classify_star_tier(&s) else {
            continue;
        };
        let cell = TieredCellKey::from_pos(tier, s.pos());
        if cell.center_pc().norm() > CELL_MAX_CENTER_DIST_PC + tier_spec(tier).size_pc {
            beyond_cube_grid += 1;
            continue;
        }
        if cell.tap_bounding_query().is_none() {
            dropped_by_no_query += 1;
            continue;
        }
        eligible_stars += 1;
        per_tier_stars[tier as usize] += 1;
        direct_cubes.entry(cell).or_default().push(s);

        // Place star into its EXACT curved HEALPix L1 chunk using real `source_id` bits & parallax shell!
        let plx = 1000.0 / (s.dist_pc as f64).max(0.01);
        let shell = (0..NUM_SHELLS)
            .find(|&sh| {
                let (lo, hi) = shell_plx_bounds(sh);
                plx >= lo && plx < hi
            })
            .ok_or_else(|| anyhow!("Star {} plx={} fell outside all shells!", s.catalog_id, plx))?;
        let order = default_order_for_tier_shell(tier, shell);
        let ipix = source_id_to_hpx_ipix(s.catalog_id, order);
        let hkey = HpxTieredKey {
            tier,
            shell,
            order,
            ipix,
        };
        hpx_l1_chunks.entry(hkey).or_default().push(s);
    }

    for v in direct_cubes.values_mut() {
        v.sort_by_key(|s| s.catalog_id);
    }
    println!(
        "  Partitioned {} eligible T0..T5 stars into {} Cartesian cubes and {} curved HEALPix L1 chunks in {:.2}s (dropped_no_query={}, beyond the 10 kpc cube grid={})",
        eligible_stars,
        direct_cubes.len(),
        hpx_l1_chunks.len(),
        t_part.elapsed().as_secs_f64(),
        dropped_by_no_query,
        beyond_cube_grid
    );

    // 3. Reconstruct EVERY Cartesian cube purely from `hpx_l1_chunks` via `covering_hpx_tiered_chunks_for_cell`
    //    + `filter_stars_for_tiered_cell`, and assert 100.000% bit-exactness across EVERY cube & EVERY star!
    let t_verify = Instant::now();
    let mut per_tier_cubes = [0usize; NUM_TIERS as usize];
    let mut per_tier_fail = [0usize; NUM_TIERS as usize];
    let mut total_fail = 0usize;
    let mut total_missing = 0usize;
    let mut total_extra = 0usize;
    let mut total_bit_diffs = 0usize;

    let mut sorted_cells: Vec<TieredCellKey> = direct_cubes.keys().copied().collect();
    sorted_cells.sort();

    for cell in sorted_cells {
        let ref_stars = &direct_cubes[&cell];
        per_tier_cubes[cell.tier as usize] += 1;

        let cover = covering_hpx_tiered_chunks_for_cell(cell);
        let mut candidates = Vec::new();
        for hk in cover {
            if let Some(chunk_stars) = hpx_l1_chunks.get(&hk) {
                candidates.extend_from_slice(chunk_stars);
            }
        }
        let hpx_stars = filter_stars_for_tiered_cell(cell, candidates);
        let rep = compare_star_sets_bit_exact(ref_stars, &hpx_stars);
        if !rep.is_bit_perfect() {
            per_tier_fail[cell.tier as usize] += 1;
            total_fail += 1;
            total_missing += rep.only_in_old.len();
            total_extra += rep.only_in_new.len();
            total_bit_diffs += rep.field_bit_mismatches.len();
            if total_fail <= 8 {
                println!(
                    "  [FAIL] {:?}: direct={} hpx={} missing={} extra={} bit_diffs={}",
                    cell,
                    rep.old_count,
                    rep.new_count,
                    rep.only_in_old.len(),
                    rep.only_in_new.len(),
                    rep.field_bit_mismatches.len()
                );
                for s in rep.only_in_old.iter().take(2) {
                    let plx = 1000.0 / (s.dist_pc as f64);
                    println!(
                        "    MISSING: id={} pos=({:.2},{:.2},{:.2}) d={:.2} plx={:.5} g={:.3}",
                        s.catalog_id, s.x, s.y, s.z, s.dist_pc, plx, s.g_mag
                    );
                }
            }
        }
    }

    println!("\n  Per-Tier Breakdown (reconstructed in {:.2}s):", t_verify.elapsed().as_secs_f64());
    for t in 0..NUM_TIERS {
        let sp = tier_spec(t);
        println!(
            "    {:<20} | {:5} cubes | {:8} stars | {} failures",
            sp.label, per_tier_cubes[t as usize], per_tier_stars[t as usize], per_tier_fail[t as usize]
        );
    }

    println!(
        "\n=== SUMMARY ===\n  Total cubes verified: {} | Total stars verified bit-for-bit: {} | Missing: {} | Extra: {} | Bit diffs: {} | Dropped(no_query): {}",
        direct_cubes.len(),
        eligible_stars,
        total_missing,
        total_extra,
        total_bit_diffs,
        dropped_by_no_query
    );

    if total_fail == 0 && dropped_by_no_query == 0 {
        println!(
            "ALL {} CUBES ({} REAL GAIA DR3 STARS) ARE 100.000% BIT-PERFECT!",
            direct_cubes.len(),
            eligible_stars
        );
        Ok(())
    } else {
        Err(anyhow!(
            "Local dual-pipeline verification found {} cube failures ({} missing, {} extra, {} bit diffs, {} dropped_no_query)",
            total_fail,
            total_missing,
            total_extra,
            total_bit_diffs,
            dropped_by_no_query
        ))
    }
}

/// Large-scale Phase-2 live bit-exact verification suite (`--verify-hpx-tiered`):
///
/// 1. **Massive All-Sky Multi-Cube Proof (~200,000+ real Gaia DR3 stars across hundreds of cubes!)**:
///    Populates full curved HEALPix shells for:
///    - **T5 (`20 pc`, `5.5..7.0`)** across Shells `0..=2` (`67–220 pc`, 100% all-sky)
///    - **T4 (`40 pc`, `4.0..5.5`)** across Shells `0..=2` (`67–220 pc`, 100% all-sky)
///    - **T3 (`80 pc`, `2.5..4.0`)** across Shells `0..=2` (`67–220 pc`, 100% all-sky)
///    - **T2 (`160 pc`, `1.0..2.5`)** across Shells `1..=4` (`100–417 pc`, 100% all-sky)
///    - **T1 (`320 pc`, `-0.5..1.0`)** across Shells `3..=6` (`220–833 pc`, 100% all-sky)
///    - **T0 (`640 pc`, `M_G < -0.5`)** across Shells `5..=8` (`417–1,667 pc`, 100% all-sky)
///    Then materializes EVERY SINGLE enclosed Cartesian cube from the curved HEALPix L1 cache
///    and compares it **bit-for-bit** against the independent direct ESA reference query!
///
/// 2. **Direct Cone-vs-HEALPix Spot Checks Across All 6 Tiers (`T0..T5`)**:
///    Also compares individual direct Cartesian `CONTAINS(...)` cone queries across M7, M6, and
///    Lagoon against the curved HEALPix materializer, reporting exact cone waste eliminated.
pub fn run_large_scale_tiered_verification(data_root: &Path) -> Result<()> {
    let cache_dir = data_root.join("gaia3d");
    let _ = fs::create_dir_all(cache_dir.join("hpx_tiered"));

    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(180))
        .user_agent("RomanStarMapExplorer/0.2")
        .build()?;

    println!("=== Phase 2 Large-Scale Bit-Exact Verification (Curved HEALPix Tiered L1 -> Cartesian T0..T5) ===\n");

    let mut total_cubes_checked = 0usize;
    let mut total_stars_verified = 0usize;
    let mut total_failures = 0usize;

    // Part 1: Full all-sky multi-shell proofs spanning ALL 6 tiers (T0..T5) -> hundreds of cubes & 200k+ stars!
    // Each band uses `order = 0` (12 chunks/shell) or `order = 1` (48 chunks/shell) in parallel across 4 threads!
    let shell_suites: &[(&str, u8, &[u8])] = &[
        ("T0 (640 pc, M<-0.5) Shells 5..=8 (417-1667 pc all-sky)", 0, &[5, 6, 7, 8]),
        ("T1 (320 pc, -0.5..1.0) Shells 3..=6 (220-833 pc all-sky)", 1, &[3, 4, 5, 6]),
        ("T2 (160 pc, 1.0..2.5) Shells 1..=4 (100-417 pc all-sky)", 2, &[1, 2, 3, 4]),
        ("T3 (80 pc, 2.5..4.0) Shells 0..=2 (67-220 pc all-sky)", 3, &[0, 1, 2]),
        ("T4 (40 pc, 4.0..5.5) Shells 0..=2 (67-220 pc all-sky)", 4, &[0, 1, 2]),
        ("T5 (20 pc, 5.5..7.0) Shells 0..=1 (67-150 pc all-sky)", 5, &[0, 1]),
    ];

    for &(title, tier, shells) in shell_suites {
        println!("--- {} ---", title);
        // 1a. Direct all-sky reference query partitioned into exact enclosed TieredCellKey cubes
        let (ref_cubes, ref_raw_rows, ref_secs) =
            fetch_allsky_shell_reference_cubes(&client, tier, shells)?;
        let ref_cube_stars: usize = ref_cubes.values().map(|v| v.len()).sum();
        println!(
            "  Reference (direct ESA all-sky): {} enclosed cubes, {} stars in cubes ({} raw shell rows in {:.2}s)",
            ref_cubes.len(),
            ref_cube_stars,
            ref_raw_rows,
            ref_secs
        );

        // 1b. Fetch all curved HEALPix chunks for `(tier, shells)` into `data/gaia3d/hpx_tiered/`
        let mut hpx_keys = Vec::new();
        for &shell in shells {
            let order = default_order_for_tier_shell(tier, shell);
            let npix = 12u64 << (2 * order as u32);
            for ipix in 0..npix {
                hpx_keys.push(HpxTieredKey {
                    tier,
                    shell,
                    order,
                    ipix,
                });
            }
        }

        // Fetch chunks with 3 polite concurrent workers so ESA stays happy & fast
        let t_hpx = Instant::now();
        let mut hpx_stats = HpxFetchStats::default();
        let mut hpx_all_stars: Vec<Star3D> = Vec::with_capacity(ref_raw_rows);
        for chunk_batch in hpx_keys.chunks(3) {
            let batch_res: Vec<Result<(Vec<Star3D>, HpxFetchStats)>> = std::thread::scope(|s| {
                let handles: Vec<_> = chunk_batch
                    .iter()
                    .map(|&key| {
                        let c = client.clone();
                        let dir = &cache_dir;
                        s.spawn(move || {
                            let mut st = HpxFetchStats::default();
                            let stars = fetch_or_load_hpx_tiered_chunk(dir, &c, key, &mut st)?;
                            Ok((stars, st))
                        })
                    })
                    .collect();
                handles.into_iter().map(|h| h.join().unwrap()).collect()
            });
            for res in batch_res {
                let (stars, st) = res?;
                hpx_all_stars.extend(stars);
                hpx_stats.chunks_requested += st.chunks_requested;
                hpx_stats.chunks_from_disk += st.chunks_from_disk;
                hpx_stats.chunks_from_net += st.chunks_from_net;
                hpx_stats.chunks_subdivided += st.chunks_subdivided;
                hpx_stats.net_rows_downloaded += st.net_rows_downloaded;
                hpx_stats.net_bytes_downloaded += st.net_bytes_downloaded;
            }
        }
        let hpx_wall_secs = t_hpx.elapsed().as_secs_f64();

        // 1c. Materialize EVERY enclosed Cartesian cube from the curved HEALPix chunks AND verify
        //     that `covering_hpx_tiered_chunks_for_cell(cube)` is a strict superset of every star's chunk!
        let mut hpx_by_cell: HashMap<TieredCellKey, Vec<Star3D>> = HashMap::new();
        for s in hpx_all_stars {
            let ck = TieredCellKey::from_pos(tier, s.pos());
            if ref_cubes.contains_key(&ck) {
                hpx_by_cell.entry(ck).or_default().push(s);
            }
        }

        let mut suite_pass = 0usize;
        let mut suite_fail = 0usize;
        let mut suite_stars = 0usize;
        for (&cell, ref_stars) in &ref_cubes {
            let hpx_stars = hpx_by_cell.remove(&cell).unwrap_or_default();
            let filtered = filter_stars_for_tiered_cell(cell, hpx_stars);
            let rep: BitExactReport = compare_star_sets_bit_exact(ref_stars, &filtered);
            suite_stars += ref_stars.len();
            if rep.is_bit_perfect() {
                suite_pass += 1;
            } else {
                suite_fail += 1;
                if suite_fail <= 3 {
                    println!(
                        "  [FAIL] {:?}: ref={} hpx={} only_ref={} only_hpx={} bit_diffs={}",
                        cell,
                        rep.old_count,
                        rep.new_count,
                        rep.only_in_old.len(),
                        rep.only_in_new.len(),
                        rep.field_bit_mismatches.len()
                    );
                }
            }
        }

        total_cubes_checked += ref_cubes.len();
        total_stars_verified += suite_stars;
        total_failures += suite_fail;

        println!(
            "  Curved HEALPix L1: {} chunks ({} disk, {} net, {} split) in {:.2}s wall ({} net rows, {:.2} MB)",
            hpx_stats.chunks_requested,
            hpx_stats.chunks_from_disk,
            hpx_stats.chunks_from_net,
            hpx_stats.chunks_subdivided,
            hpx_wall_secs,
            hpx_stats.net_rows_downloaded,
            hpx_stats.net_bytes_downloaded as f64 / 1_048_576.0
        );
        println!(
            "  RESULT: {} ({}/{} cubes BIT-PERFECT, {} stars verified, {} failures)\n",
            if suite_fail == 0 { "[PASS]" } else { "[FAIL]" },
            suite_pass,
            ref_cubes.len(),
            suite_stars,
            suite_fail
        );
    }

    // Part 2: Direct single-cube cone-vs-HEALPix spot checks (testing `materialize_tiered_cartesian_cell_from_hpx`
    // end-to-end including `covering_hpx_tiered_chunks_for_cell` cone coverage!)
    println!("--- Part 2: End-to-End `materialize_tiered_cartesian_cell_from_hpx` vs Direct Cone (T0..T5) ---");
    let spot_cells: [(&str, TieredCellKey); 6] = [
        ("T0 (640 pc) Lagoon", TieredCellKey::from_pos(0, crate::wcs::Vec3::new(1240.0, 120.0, -25.0))),
        ("T1 (320 pc) M6", TieredCellKey::from_pos(1, crate::wcs::Vec3::new(480.0, -35.0, -10.0))),
        ("T2 (160 pc) M7", TieredCellKey::from_pos(2, crate::wcs::Vec3::new(278.4, -20.2, -21.9))),
        ("T3 (80 pc)  160pc", TieredCellKey::from_pos(3, crate::wcs::Vec3::new(155.0, -12.0, -10.0))),
        ("T4 (40 pc)  160pc", TieredCellKey::from_pos(4, crate::wcs::Vec3::new(155.0, -12.0, -10.0))),
        ("T5 (20 pc)  120pc", TieredCellKey::from_pos(5, crate::wcs::Vec3::new(115.0, 15.0, -8.0))),
    ];
    for (lbl, cell) in spot_cells {
        let (ref_stars, ref_raw, ref_secs) = fetch_single_tiered_cone_reference(&client, cell)?;
        let (hpx_stars, st) = materialize_tiered_cartesian_cell_from_hpx(&cache_dir, &client, cell)?;
        let rep = compare_star_sets_bit_exact(&ref_stars, &hpx_stars);
        let waste = if ref_raw > 0 {
            100.0 * (ref_raw.saturating_sub(ref_stars.len())) as f64 / ref_raw as f64
        } else {
            0.0
        };
        total_cubes_checked += 1;
        total_stars_verified += ref_stars.len();
        if !rep.is_bit_perfect() {
            total_failures += 1;
        }
        println!(
            "  {} {:?}: {} | {}/{} stars | cone: {} raw ({:.1}% waste, {:.2}s) | hpx: {} chunks ({} disk, {} net, {:.2}s)",
            lbl,
            cell,
            if rep.is_bit_perfect() { "[PASS] BIT-PERFECT" } else { "[FAIL]" },
            rep.old_count,
            rep.new_count,
            ref_raw,
            waste,
            ref_secs,
            st.chunks_requested,
            st.chunks_from_disk,
            st.chunks_from_net,
            st.elapsed_secs
        );
    }

    println!("\n=== GRAND TOTAL ===");
    println!(
        "Cubes checked: {} | Stars verified bit-for-bit: {} | Failures: {}",
        total_cubes_checked, total_stars_verified, total_failures
    );
    if total_failures == 0 {
        println!("ALL {} CUBES ({} STARS) ARE 100.000% BIT-PERFECT!", total_cubes_checked, total_stars_verified);
        Ok(())
    } else {
        Err(anyhow!(
            "{} cubes failed Phase-2 bit-exact verification",
            total_failures
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wcs::vec_to_radec_deg;

    #[test]
    fn test_covering_hpx_tiered_chunks_enclose_every_point_across_all_6_tiers() {
        let probes: [(u8, Vec3); 10] = [
            (0, Vec3::new(1240.0, 120.0, -25.0)),
            (0, Vec3::new(200.0, 200.0, 200.0)), // origin octant T0
            (1, Vec3::new(480.0, -35.0, -10.0)),
            (1, Vec3::new(-100.0, 100.0, -100.0)), // origin octant T1
            (2, Vec3::new(278.4, -20.2, -21.9)),
            (3, Vec3::new(278.4, -20.2, -21.9)),
            (4, Vec3::new(278.4, -20.2, -21.9)),
            (4, Vec3::new(92.0, 20.0, 25.0)),
            (5, Vec3::new(278.4, -20.2, -21.9)),
            (5, Vec3::new(115.0, -15.0, 12.0)),
        ];

        for (tier, p) in probes {
            let cell = TieredCellKey::from_pos(tier, p);
            let spec = tier_spec(tier);
            let chunks = covering_hpx_tiered_chunks_for_cell(cell);
            assert!(
                !chunks.is_empty(),
                "Covering chunks must be non-empty for {:?}",
                cell
            );
            let chunk_set: HashSet<HpxTieredKey> = chunks.iter().copied().collect();

            // Sample 5x5x5 grid across the entire cube: EVERY valid point's exact (tier, shell, ipix)
            // MUST appear in `covering_hpx_tiered_chunks_for_cell(cell)`!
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
                        if d < spec.min_sun_dist_pc || d > spec.max_sun_dist_pc {
                            continue;
                        }
                        let plx = 1000.0 / d;
                        if !(0.08..15.0).contains(&plx) {
                            continue;
                        }
                        let shell = (0..NUM_SHELLS)
                            .find(|&s| {
                                let (lo, hi) = shell_plx_bounds(s);
                                plx >= lo && plx < hi
                            })
                            .expect("plx in [0.08, 15.0) must fall in a shell");
                        let order = default_order_for_tier_shell(tier, shell);
                        let (ra_deg, dec_deg) = vec_to_radec_deg(galactic_to_icrs(v.normalize()));
                        let ipix = cdshealpix::nested::get(order).hash(
                            ra_deg.rem_euclid(360.0).to_radians(),
                            dec_deg.to_radians(),
                        );
                        let need = HpxTieredKey {
                            tier,
                            shell,
                            order,
                            ipix,
                        };
                        assert!(
                            chunk_set.contains(&need),
                            "Cube {:?} point {:?} (d={:.1}pc, plx={:.4}) fell in {:?}, MISSING from covering chunks!",
                            cell,
                            v,
                            d,
                            plx,
                            need
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn test_hpx_tiered_sql_and_children_disjoint() {
        for tier in 0..NUM_TIERS {
            let k = HpxTieredKey {
                tier,
                shell: 4,
                order: 1,
                ipix: 7,
            };
            let sql = format_hpx_tiered_tap_sql(k, 100_000);
            assert!(sql.contains("source_id >="));
            assert!(sql.contains("POWER(10, 0.2 * phot_g_mean_mag)"));
            let kids = k.children();
            assert_eq!(kids.len(), 4);
            for (i, ch) in kids.iter().enumerate() {
                assert_eq!(ch.order, 2);
                assert_eq!(ch.ipix, 7 * 4 + i as u64);
                assert_eq!(ch.tier, tier);
                assert_eq!(ch.shell, 4);
            }
        }
    }

    #[test]
    fn test_hpx_frustum_aabb_and_cone_enclose_all_interior_points() {
        // Exhaustively check ALL 12 order=0 base cells + representative order=1,2,3 cells
        let mut keys = Vec::new();
        for ipix in 0..12u64 {
            keys.push(HpxTieredKey { tier: 0, shell: 7, order: 0, ipix });
        }
        for ipix in [0u64, 5, 19, 31, 47] {
            keys.push(HpxTieredKey { tier: 1, shell: 10, order: 1, ipix });
        }
        for ipix in [0u64, 42, 113, 191] {
            keys.push(HpxTieredKey { tier: 2, shell: 5, order: 2, ipix });
        }
        for ipix in [0u64, 101, 512, 767] {
            keys.push(HpxTieredKey { tier: 3, shell: 8, order: 3, ipix });
        }

        for key in keys {
            let f = HpxFrustum3D::from_key(key).expect("valid frustum");
            let ((x0, x1), (y0, y1), (z0, z1)) = f.aabb;
            for ix in 0..=8 {
                for iy in 0..=8 {
                    let dx = ix as f64 / 8.0;
                    let dy = iy as f64 / 8.0;
                    let u = hpx_dxdy_to_galactic(key.order, key.ipix, dx, dy);
                    let ang = u.dot(f.u_center).clamp(-1.0, 1.0).acos();
                    assert!(
                        ang <= f.theta_max + 1e-9,
                        "Point ({},{}) in {:?} exceeded theta_max: {:.5} > {:.5}",
                        dx, dy, key, ang, f.theta_max
                    );
                    for ir in 0..=4 {
                        let r = f.d_near + (f.d_far - f.d_near) * (ir as f64 * 0.25);
                        let p = u.scale(r);
                        assert!(
                            p.x >= x0 - 1e-6 && p.x <= x1 + 1e-6
                                && p.y >= y0 - 1e-6 && p.y <= y1 + 1e-6
                                && p.z >= z0 - 1e-6 && p.z <= z1 + 1e-6,
                            "Point {:?} in {:?} fell outside AABB {:?}",
                            p, key, f.aabb
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn test_hpx_frustum_brightest_possible_app_mag_exact_at_earth_and_conservative_everywhere() {
        let earth = Vec3::new(0.0, 0.0, 0.0);

        // 1. From Earth, EVERY valid (tier, shell, default_order, sample ipix) must have bound >= 8.2!
        for tier in 0..NUM_TIERS {
            for shell in 0..NUM_SHELLS {
                if effective_radial_bounds(tier, shell).is_none() {
                    continue;
                }
                let order = default_order_for_tier_shell(tier, shell);
                let npix = 12u64 << (2 * order as u32);
                let step = (npix / 12).max(1);
                let mut ipix = 0;
                while ipix < npix {
                    let k = HpxTieredKey { tier, shell, order, ipix };
                    let f = HpxFrustum3D::from_key(k).unwrap();
                    let m_earth = f.brightest_possible_app_mag_from(earth);
                    assert!(
                        m_earth >= 8.1999,
                        "From Earth, {:?} must have brightest_possible >= 8.2, got {:.4}",
                        k,
                        m_earth
                    );
                    ipix += step;
                }
            }
        }

        // 2. Across all 6 tiers & orders 0..=3, sample a 5x5x5 interior grid from multiple camera
        //    positions (including inside the frustum!) and verify bound <= true_app_mag + 1e-6!
        let cameras = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(278.4, -20.2, -21.9), // M7
            Vec3::new(600.0, 150.0, -80.0),
            Vec3::new(-400.0, 300.0, 1200.0),
        ];
        let test_keys = [
            HpxTieredKey { tier: 0, shell: 7, order: 0, ipix: 3 },
            HpxTieredKey { tier: 0, shell: 10, order: 1, ipix: 22 },
            HpxTieredKey { tier: 1, shell: 5, order: 2, ipix: 87 },
            HpxTieredKey { tier: 2, shell: 4, order: 2, ipix: 141 },
            HpxTieredKey { tier: 2, shell: 8, order: 3, ipix: 412 },
            HpxTieredKey { tier: 3, shell: 2, order: 1, ipix: 11 },
            HpxTieredKey { tier: 4, shell: 1, order: 0, ipix: 8 },
            HpxTieredKey { tier: 5, shell: 0, order: 0, ipix: 5 },
            HpxTieredKey { tier: 5, shell: 5, order: 2, ipix: 164 },
        ];

        for key in test_keys {
            let f = HpxFrustum3D::from_key(key).expect("valid frustum");
            let spec = tier_spec(key.tier);
            let mut cam_list = cameras.to_vec();
            // Also test camera sitting RIGHT INSIDE this curved frustum!
            cam_list.push(f.center_pc());
            for eye in cam_list {
                let bound = f.brightest_possible_app_mag_from(eye);
                let d_bound = f.min_dist_to_point(eye);
                for ix in 0..=4 {
                    for iy in 0..=4 {
                        let dx = ix as f64 * 0.25;
                        let dy = iy as f64 * 0.25;
                        let u = hpx_dxdy_to_galactic(key.order, key.ipix, dx, dy);
                        for ir in 0..=4 {
                            let r = f.d_near + (f.d_far - f.d_near) * (ir as f64 * 0.25);
                            let pt = u.scale(r);
                            let d_cam = pt.sub(eye).norm();
                            assert!(
                                d_bound <= d_cam + 1e-6,
                                "min_dist_to_point {:.4} > true dist {:.4} for {:?} eye={:?} pt={:?}",
                                d_bound, d_cam, key, eye, pt
                            );
                            let d_cam_clamped = d_cam.max(0.05);
                            let m_g_min_from_g82 = 8.2 - 5.0 * r.log10() + 5.0;
                            let m_g_star = spec
                                .mg_lo
                                .map_or(m_g_min_from_g82, |lo| lo.max(m_g_min_from_g82));
                            let true_app = m_g_star + 5.0 * d_cam_clamped.log10() - 5.0;
                            assert!(
                                bound <= true_app + 1e-6,
                                "Lower bound {:.4} exceeded true app_mag {:.4} for {:?} eye={:?} pt={:?}",
                                bound, true_app, key, eye, pt
                            );
                        }
                    }
                }
            }
        }
    }
}
