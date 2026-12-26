//! Scale-Invariant Absolute-Magnitude (`M_G`) Tiered Cartesian Octree Cache for 3D Gaia DR3.
//!
//! # First-Principles Design (Option A: `2×` Cube Size / `1.5 mag` Step)
//! By the inverse-square law of light, moving `2×` closer to a star makes it `4×` brighter
//! (`5 * log10(2) ≈ 1.505 mag`). Pairing every `2×` octree cube halving with a `+1.5 mag`
//! absolute-magnitude step produces an **exposure-independent, scale-invariant** 3D hierarchy:
//! at any camera limiting magnitude `m_lim`, the ratio `d_horizon(tier) / L(tier)` is constant
//! across every level of the tree!
//!
//! | Tier | Cube Size `L` | `M_G` Band          | Valid Sun-Distance Ring |
//! |-----:|--------------:|---------------------|-------------------------|
//! | `0`  | `640 pc`      | `(-∞, -0.5)`        | `549.5 .. 12,500 pc`    |
//! | `1`  | `320 pc`      | `[-0.5, 1.0)`       | `275.4 .. 12,500 pc`    |
//! | `2`  | `160 pc`      | `[1.0, 2.5)`        | `138.0 .. 6,918 pc`     |
//! | `3`  | `80 pc`       | `[2.5, 4.0)`        | `69.2 .. 3,467 pc`      |
//! | `4`  | `40 pc`       | `[4.0, 5.5)`        | `66.67 .. 1,738 pc`     |
//! | `5`  | `20 pc`       | `[5.5, 7.0)`        | `66.67 .. 871 pc`       |
//!
//! All tiers query ESA Gaia DR3 over `parallax ∈ [0.08, 15.0)` mas, `parallax_over_error > 5`,
//! `8.20 <= phot_g_mean_mag < 15.20`, using the crash-proof algebraic form:
//! `parallax * POWER(10, 0.2 * phot_g_mean_mag) ∈ [K_lo, K_hi)` where `K(M) = 10^(0.2 * (M + 10))`.
//! (Avoids PostgreSQL `LOG10(negative_parallax)` HTTP 500 errors and keeps the exact same SQL
//! predicate across both direct Cartesian fetches and Phase-2 curved HEALPix reconstruction!)

use crate::gaia3d::{
    parse_gaia_csv, run_tap_query_maxrec, save_stars_cache, Star3D, CELL_MAX_CENTER_DIST_PC,
    ESA_TAP_URL, LAYER_CELL,
};
use crate::wcs::{galactic_to_icrs, vec_to_radec_deg, Vec3};
use anyhow::{anyhow, Result};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

pub const NUM_TIERS: u8 = 6;
pub const TIERED_MIN_G: f32 = 8.20;
pub const TIERED_MAX_G: f32 = 15.20;
pub const TIERED_MIN_PLX: f64 = 0.08;
pub const TIERED_MAX_PLX: f64 = 15.0;
pub const TIERED_MAXREC: usize = 250_000;

/// Metadata describing one scale-invariant `M_G` tier of the Cartesian octree.
#[derive(Debug, Clone, Copy)]
pub struct TierSpec {
    #[allow(dead_code)]
    pub tier: u8,
    pub size_pc: f64,
    /// Bright (lower) `M_G` bound (`None` for Tier 0 = `-∞`, bounded only by `G >= 8.2`).
    pub mg_lo: Option<f64>,
    /// Faint (upper, exclusive) `M_G` bound.
    pub mg_hi: f64,
    /// Exact SQL `K_lo = 10^(0.2 * (mg_lo + 10))` literal formatted to 6 decimals.
    pub k_lo_sql: Option<&'static str>,
    /// Exact SQL `K_hi = 10^(0.2 * (mg_hi + 10))` literal formatted to 6 decimals.
    pub k_hi_sql: &'static str,
    /// Minimum Sun distance (pc) where any star with `M_G < mg_hi` can have `G >= 8.2` (clamped >= 66.67).
    pub min_sun_dist_pc: f64,
    /// Maximum Sun distance (pc) where any star with `M_G >= mg_lo` can have `G < 15.2` (clamped <= 12500).
    pub max_sun_dist_pc: f64,
    pub label: &'static str,
}

pub const TIER_SPECS: [TierSpec; NUM_TIERS as usize] = [
    TierSpec {
        tier: 0,
        size_pc: 640.0,
        mg_lo: None,
        mg_hi: -0.5,
        k_lo_sql: None,
        k_hi_sql: "79.432823", // 10^(0.2 * 9.5)
        min_sun_dist_pc: 549.54,
        max_sun_dist_pc: 12_500.0,
        label: "T0 640pc (M<-0.5)",
    },
    TierSpec {
        tier: 1,
        size_pc: 320.0,
        mg_lo: Some(-0.5),
        mg_hi: 1.0,
        k_lo_sql: Some("79.432823"),
        k_hi_sql: "158.489319", // 10^(0.2 * 11.0)
        min_sun_dist_pc: 275.42,
        max_sun_dist_pc: 12_500.0,
        label: "T1 320pc (-0.5..1.0)",
    },
    TierSpec {
        tier: 2,
        size_pc: 160.0,
        mg_lo: Some(1.0),
        mg_hi: 2.5,
        k_lo_sql: Some("158.489319"),
        k_hi_sql: "316.227766", // 10^(0.2 * 12.5)
        min_sun_dist_pc: 138.04,
        max_sun_dist_pc: 6_918.31,
        label: "T2 160pc (1.0..2.5)",
    },
    TierSpec {
        tier: 3,
        size_pc: 80.0,
        mg_lo: Some(2.5),
        mg_hi: 4.0,
        k_lo_sql: Some("316.227766"),
        k_hi_sql: "630.957344", // 10^(0.2 * 14.0)
        min_sun_dist_pc: 69.18,
        max_sun_dist_pc: 3_467.37,
        label: "T3 80pc (2.5..4.0)",
    },
    TierSpec {
        tier: 4,
        size_pc: 40.0,
        mg_lo: Some(4.0),
        mg_hi: 5.5,
        k_lo_sql: Some("630.957344"),
        k_hi_sql: "1258.925412", // 10^(0.2 * 15.5)
        min_sun_dist_pc: 66.67,
        max_sun_dist_pc: 1_737.80,
        label: "T4 40pc (4.0..5.5)",
    },
    TierSpec {
        tier: 5,
        size_pc: 20.0,
        mg_lo: Some(5.5),
        mg_hi: 7.0,
        k_lo_sql: Some("1258.925412"),
        k_hi_sql: "2511.886432", // 10^(0.2 * 17.0)
        min_sun_dist_pc: 66.67,
        max_sun_dist_pc: 870.96,
        label: "T5 20pc (5.5..7.0)",
    },
];

#[inline]
pub fn tier_spec(tier: u8) -> &'static TierSpec {
    &TIER_SPECS[tier as usize]
}

/// Exact 3D Galactic Cartesian voxel `(tier, ix, iy, iz)` of side `tier_spec(tier).size_pc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TieredCellKey {
    pub tier: u8,
    pub ix: i32,
    pub iy: i32,
    pub iz: i32,
}

#[derive(Debug, Clone, Copy)]
pub struct TieredTapQuery {
    pub tier: u8,
    pub use_sky_cone: bool,
    pub ra_deg: f64,
    pub dec_deg: f64,
    pub radius_deg: f64,
    pub min_plx: f64,
    pub max_plx: f64,
    pub d_near_pc: f64,
    pub d_far_pc: f64,
}

impl TieredCellKey {
    #[inline]
    pub fn from_pos(tier: u8, p: Vec3) -> Self {
        let s = tier_spec(tier).size_pc;
        Self {
            tier,
            ix: (p.x / s).floor() as i32,
            iy: (p.y / s).floor() as i32,
            iz: (p.z / s).floor() as i32,
        }
    }

    #[inline]
    pub fn size_pc(self) -> f64 {
        tier_spec(self.tier).size_pc
    }

    #[allow(dead_code)]
    #[inline]
    pub fn circumradius_pc(self) -> f64 {
        self.size_pc() * 0.866_025_403_784_438_6 // 0.5 * sqrt(3)
    }

    #[inline]
    pub fn bounds_pc(self) -> ((f64, f64), (f64, f64), (f64, f64)) {
        let s = self.size_pc();
        let x0 = self.ix as f64 * s;
        let y0 = self.iy as f64 * s;
        let z0 = self.iz as f64 * s;
        ((x0, x0 + s), (y0, y0 + s), (z0, z0 + s))
    }

    #[inline]
    pub fn center_pc(self) -> Vec3 {
        let s = self.size_pc();
        Vec3::new(
            (self.ix as f64 + 0.5) * s,
            (self.iy as f64 + 0.5) * s,
            (self.iz as f64 + 0.5) * s,
        )
    }

    /// True iff this cube touches the Solar System origin `(0, 0, 0)` (`ix, iy, iz ∈ {-1, 0}`).
    #[inline]
    pub fn is_origin_octant(self) -> bool {
        (self.ix == -1 || self.ix == 0)
            && (self.iy == -1 || self.iy == 0)
            && (self.iz == -1 || self.iz == 0)
    }

    /// The 8 cubes touching the Solar System origin for `tier` (fetched together via 1 all-sky parallax shell).
    pub fn origin_octant_cells(tier: u8) -> [TieredCellKey; 8] {
        let mut out = [TieredCellKey {
            tier,
            ix: 0,
            iy: 0,
            iz: 0,
        }; 8];
        let mut idx = 0;
        for ix in [-1, 0] {
            for iy in [-1, 0] {
                for iz in [-1, 0] {
                    out[idx] = TieredCellKey { tier, ix, iy, iz };
                    idx += 1;
                }
            }
        }
        out
    }

    /// Exact shortest Euclidean distance from `p` to this axis-aligned cube (`0.0` if `p` is inside).
    #[inline]
    pub fn min_dist_to_point(self, p: Vec3) -> f64 {
        let ((x0, x1), (y0, y1), (z0, z1)) = self.bounds_pc();
        let dx = p.x - p.x.clamp(x0, x1);
        let dy = p.y - p.y.clamp(y0, y1);
        let dz = p.z - p.z.clamp(z0, z1);
        (dx * dx + dy * dy + dz * dz).sqrt()
    }

    /// Exact Sun-distance range `(d_sun_near, d_sun_far)` across all points inside this cube.
    #[inline]
    pub fn sun_dist_bounds_pc(self) -> (f64, f64) {
        let ((x0, x1), (y0, y1), (z0, z1)) = self.bounds_pc();
        let sx = 0.0_f64.clamp(x0, x1);
        let sy = 0.0_f64.clamp(y0, y1);
        let sz = 0.0_f64.clamp(z0, z1);
        let d_near = (sx * sx + sy * sy + sz * sz).sqrt();
        let fx = x0.abs().max(x1.abs());
        let fy = y0.abs().max(y1.abs());
        let fz = z0.abs().max(z1.abs());
        let d_far = (fx * fx + fy * fy + fz * fz).sqrt();
        (d_near, d_far)
    }

    /// Exact conservative lower bound on the **brightest possible apparent magnitude**
    /// (as seen from `eye`) of ANY star inside this tiered cube!
    ///
    /// Combines TWO independent physical constraints that every star in this cube satisfies:
    /// 1. `M_G >= mg_lo(tier)`  -> `m_cam >= mg_lo + 5*log10(d_cam_near) - 5`
    /// 2. `G >= 8.2`            -> `m_cam >= 8.2 + 5*log10(d_cam_near / min(d_sun_far, d_cam_near + |eye|))`
    ///
    /// Note that when `eye == (0, 0, 0)` (Earth), constraint (2) evaluates identically to `8.2`
    /// on every cube of every tier — zero false triggers at naked-eye exposure!
    #[inline]
    pub fn brightest_possible_app_mag_from(self, eye: Vec3) -> f64 {
        let spec = tier_spec(self.tier);
        let eye_sun = eye.norm();
        // Every valid star `p` in this tier satisfies |p| >= spec.min_sun_dist_pc, so by reverse
        // triangle inequality |p - eye| >= spec.min_sun_dist_pc - |eye| as well as >= min_dist_to_point(eye)!
        let d_cam_near = self
            .min_dist_to_point(eye)
            .max(spec.min_sun_dist_pc - eye_sun)
            .max(0.05);
        let (_, d_sun_far) = self.sun_dist_bounds_pc();

        let m_from_tier = match spec.mg_lo {
            Some(m_lo) => m_lo + 5.0 * d_cam_near.log10() - 5.0,
            None => f64::NEG_INFINITY,
        };

        // By triangle inequality: |p| <= |p - eye| + |eye|, and |p| <= min(d_sun_far, max_sun_dist_pc)
        let max_d_sun = d_sun_far
            .min(spec.max_sun_dist_pc)
            .min(d_cam_near + eye_sun)
            .max(d_cam_near);
        let m_from_g82 = (TIERED_MIN_G as f64) + 5.0 * (d_cam_near / max_d_sun).log10();

        m_from_tier.max(m_from_g82)
    }

    pub fn dataset_key(self) -> String {
        format!("tcell_{}_{}_{}_{}", self.tier, self.ix, self.iy, self.iz)
    }

    pub fn cache_rel_path(self) -> String {
        format!("tiered_cells/t{}_{}_{}_{}.bin", self.tier, self.ix, self.iy, self.iz)
    }

    pub fn from_cache_filename(name: &str) -> Option<Self> {
        let stem = name.strip_prefix('t')?.strip_suffix(".bin")?;
        let mut parts = stem.split('_');
        let tier = parts.next()?.parse::<u8>().ok()?;
        if tier >= NUM_TIERS {
            return None;
        }
        let ix = parts.next()?.parse::<i32>().ok()?;
        let iy = parts.next()?.parse::<i32>().ok()?;
        let iz = parts.next()?.parse::<i32>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self { tier, ix, iy, iz })
    }

    /// Compute the exact bounding ESA TAP query enclosing every valid star in this tiered cube,
    /// or `None` if this cube is mathematically guaranteed to contain 0 stars in `self.tier`.
    pub fn tap_bounding_query(self) -> Option<TieredTapQuery> {
        let spec = tier_spec(self.tier);
        let (d_sun_near, d_sun_far) = self.sun_dist_bounds_pc();
        if d_sun_far <= spec.min_sun_dist_pc + 0.1 || d_sun_near >= spec.max_sun_dist_pc - 0.1 {
            return None;
        }
        let c = self.center_pc();
        if c.norm() > CELL_MAX_CENTER_DIST_PC + spec.size_pc {
            return None;
        }

        let d_near = d_sun_near.max(spec.min_sun_dist_pc);
        let d_far = d_sun_far.min(spec.max_sun_dist_pc);
        if d_far <= d_near + 0.1 {
            return None;
        }

        let min_plx = (1000.0 / (d_far + 0.5)).max(TIERED_MIN_PLX);
        let max_plx = (1000.0 / (d_near - 0.5).max(1.0)).min(TIERED_MAX_PLX);
        if max_plx <= min_plx {
            return None;
        }

        if self.is_origin_octant() {
            // Origin-touching cubes span an octant of the sky; query the thin all-sky parallax ring
            // covering all 8 origin cubes in 1 single fast request (zero sky-cone degeneracy!).
            let d_far_oct = spec.size_pc * 1.732_050_807_568_877_2;
            let d_far_all = d_far_oct.min(spec.max_sun_dist_pc);
            let min_plx_all = (1000.0 / (d_far_all + 0.5)).max(TIERED_MIN_PLX);
            let max_plx_all = (1000.0 / (spec.min_sun_dist_pc - 0.5).max(1.0)).min(TIERED_MAX_PLX);
            return Some(TieredTapQuery {
                tier: self.tier,
                use_sky_cone: false,
                ra_deg: 0.0,
                dec_deg: 0.0,
                radius_deg: 180.0,
                min_plx: min_plx_all,
                max_plx: max_plx_all,
                d_near_pc: spec.min_sun_dist_pc,
                d_far_pc: d_far_all,
            });
        }

        let ((x0, x1), (y0, y1), (z0, z1)) = self.bounds_pc();
        let u_c = c.normalize();
        let mut min_dot = 1.0_f64;
        for &x in &[x0, x1] {
            for &y in &[y0, y1] {
                for &z in &[z0, z1] {
                    let p = Vec3::new(x, y, z);
                    let dn = p.norm();
                    if dn > 1e-6 {
                        let dot = p.scale(1.0 / dn).dot(u_c);
                        if dot < min_dot {
                            min_dot = dot;
                        }
                    }
                }
            }
        }
        let radius_deg = min_dot.clamp(-1.0, 1.0).acos().to_degrees() + 0.15;
        let (ra_deg, dec_deg) = vec_to_radec_deg(galactic_to_icrs(u_c));

        Some(TieredTapQuery {
            tier: self.tier,
            use_sky_cone: radius_deg <= 42.0,
            ra_deg,
            dec_deg,
            radius_deg,
            min_plx,
            max_plx,
            d_near_pc: d_near,
            d_far_pc: d_far,
        })
    }
}

/// Format the exact crash-proof `M_G` SQL predicate for `tier`:
/// `parallax * POWER(10, 0.2 * phot_g_mean_mag) ∈ [K_lo, K_hi)`.
/// Shared between direct Cartesian fetches (Phase 1) and curved HEALPix fetches (Phase 2).
pub fn format_tier_mg_sql(tier: u8) -> String {
    let spec = tier_spec(tier);
    match spec.k_lo_sql {
        Some(k_lo) => format!(
            "parallax * POWER(10, 0.2 * phot_g_mean_mag) >= {} AND parallax * POWER(10, 0.2 * phot_g_mean_mag) < {}",
            k_lo, spec.k_hi_sql
        ),
        None => format!(
            "parallax * POWER(10, 0.2 * phot_g_mean_mag) < {}",
            spec.k_hi_sql
        ),
    }
}

/// Format the exact ESA Gaia DR3 ADQL query for one `TieredTapQuery`.
pub fn format_tiered_cell_tap_sql(q: &TieredTapQuery, max_rows: usize) -> String {
    let mg_pred = format_tier_mg_sql(q.tier);
    if q.use_sky_cone {
        format!(
            "SELECT TOP {} source_id, ra, dec, parallax, parallax_error, phot_g_mean_mag, bp_rp FROM gaiadr3.gaia_source WHERE 1=CONTAINS(POINT('ICRS', ra, dec), CIRCLE('ICRS', {:.4}, {:.4}, {:.3})) AND parallax >= {:.4} AND parallax < {:.4} AND parallax_over_error > 5 AND phot_g_mean_mag >= {:.2} AND phot_g_mean_mag < {:.2} AND {}",
            max_rows,
            q.ra_deg,
            q.dec_deg,
            q.radius_deg,
            q.min_plx,
            q.max_plx,
            TIERED_MIN_G,
            TIERED_MAX_G,
            mg_pred,
        )
    } else {
        format!(
            "SELECT TOP {} source_id, ra, dec, parallax, parallax_error, phot_g_mean_mag, bp_rp FROM gaiadr3.gaia_source WHERE parallax >= {:.4} AND parallax < {:.4} AND parallax_over_error > 5 AND phot_g_mean_mag >= {:.2} AND phot_g_mean_mag < {:.2} AND {}",
            max_rows,
            q.min_plx,
            q.max_plx,
            TIERED_MIN_G,
            TIERED_MAX_G,
            mg_pred,
        )
    }
}

/// Unit of work fetched by the tiered Cartesian streamer (either one cube OR the 8 origin-touching
/// cubes of a tier fetched in a single all-sky parallax-ring query).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TieredFetchJob {
    SingleCell(TieredCellKey),
    OriginOctant(u8),
}

impl TieredFetchJob {
    pub fn for_cell(cell: TieredCellKey) -> Self {
        if cell.is_origin_octant() {
            Self::OriginOctant(cell.tier)
        } else {
            Self::SingleCell(cell)
        }
    }

    pub fn contains_cell(self, cell: TieredCellKey) -> bool {
        match self {
            Self::SingleCell(c) => c == cell,
            Self::OriginOctant(t) => cell.tier == t && cell.is_origin_octant(),
        }
    }

    pub fn display_label(self) -> String {
        match self {
            Self::SingleCell(c) => format!(
                "{} ({},{},{})",
                tier_spec(c.tier).label,
                c.ix,
                c.iy,
                c.iz
            ),
            Self::OriginOctant(t) => format!("{} origin octant", tier_spec(t).label),
        }
    }

    pub fn representative_cell(self) -> TieredCellKey {
        match self {
            Self::SingleCell(c) => c,
            Self::OriginOctant(t) => TieredCellKey {
                tier: t,
                ix: 0,
                iy: 0,
                iz: 0,
            },
        }
    }
}

pub struct TieredFetchMsg {
    pub job: TieredFetchJob,
    pub result: Result<(Vec<TieredCellKey>, usize, usize), String>,
}

fn run_esa_tap_with_retries(
    client: &reqwest::blocking::Client,
    adql: &str,
    maxrec: usize,
) -> Result<String> {
    const BACKOFF_MS: &[u64] = &[2_000, 4_000, 8_000];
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

/// Fetch one `TieredFetchJob` directly from ESA Gaia DR3 TAP, partition strictly into exact
/// `TieredCellKey` buckets, persist to `data/gaia3d/tiered_cells/t{tier}_{ix}_{iy}_{iz}.bin`,
/// and return `(populated_keys, raw_rows_downloaded, kept_stars)`.
pub fn fetch_tiered_cartesian_job(
    cache_dir: &Path,
    job: TieredFetchJob,
) -> Result<(Vec<TieredCellKey>, usize, usize)> {
    let rep = job.representative_cell();
    let Some(q) = rep.tap_bounding_query() else {
        return Ok((Vec::new(), 0, 0));
    };

    let timeout_secs = match q.tier {
        0 | 1 => 95,
        2 | 3 => 75,
        _ => 55,
    };
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent("RomanStarMapExplorer/0.2")
        .build()?;

    let sql = format_tiered_cell_tap_sql(&q, TIERED_MAXREC);
    let csv = run_esa_tap_with_retries(&client, &sql, TIERED_MAXREC)?;
    let raw_rows = csv.lines().skip(1).filter(|l| !l.trim().is_empty()).count();
    if raw_rows >= TIERED_MAXREC {
        return Err(anyhow!(
            "Tiered query {} hit MAXREC={} (refusing to cache truncated cube)",
            job.display_label(),
            TIERED_MAXREC
        ));
    }

    let stars = parse_gaia_csv(&csv, LAYER_CELL);
    let targets: Vec<TieredCellKey> = match job {
        TieredFetchJob::SingleCell(c) => vec![c],
        TieredFetchJob::OriginOctant(t) => TieredCellKey::origin_octant_cells(t).to_vec(),
    };

    let mut buckets: HashMap<TieredCellKey, Vec<Star3D>> =
        targets.iter().map(|&c| (c, Vec::new())).collect();
    let mut kept = 0usize;
    for s in stars {
        let ck = TieredCellKey::from_pos(q.tier, s.pos());
        if let Some(v) = buckets.get_mut(&ck) {
            v.push(s);
            kept += 1;
        }
    }

    let mut populated = Vec::with_capacity(targets.len());
    for c in targets {
        let mut leaf_stars = buckets.remove(&c).unwrap_or_default();
        leaf_stars.sort_by_key(|s| s.catalog_id);
        let p = cache_dir.join(c.cache_rel_path());
        if !p.exists() {
            save_stars_cache(&p, &leaf_stars)?;
        }
        populated.push(c);
    }

    Ok((populated, raw_rows, kept))
}

/// CLI live probe (`--probe-tiered-cartesian`): fetches one real cube from each tier (T0..T5)
/// along the M7 / M6 / Lagoon sightline, verifying live ESA query speed, star counts, and `M_G` bounds.
pub fn run_tiered_cartesian_live_probe(data_root: &Path) -> Result<()> {
    let cache_dir = data_root.join("gaia3d");
    let _ = fs::create_dir_all(cache_dir.join("tiered_cells"));

    let samples: [(&str, TieredCellKey); 6] = [
        ("T0 (640 pc, M_G < -0.5) near Lagoon", TieredCellKey::from_pos(0, Vec3::new(1240.0, 120.0, -25.0))),
        ("T1 (320 pc, -0.5..1.0) near M6/Lagoon", TieredCellKey::from_pos(1, Vec3::new(480.0, -35.0, -10.0))),
        ("T2 (160 pc, 1.0..2.5) near M7", TieredCellKey::from_pos(2, Vec3::new(278.4, -20.2, -21.9))),
        ("T3 (80 pc, 2.5..4.0) near M7", TieredCellKey::from_pos(3, Vec3::new(278.4, -20.2, -21.9))),
        ("T4 (40 pc, 4.0..5.5) near M7", TieredCellKey::from_pos(4, Vec3::new(278.4, -20.2, -21.9))),
        ("T5 (20 pc, 5.5..7.0) near M7", TieredCellKey::from_pos(5, Vec3::new(278.4, -20.2, -21.9))),
    ];

    println!("=== Live ESA Probe: Option-A Scale-Invariant Tiered Cartesian Octree (T0..T5) ===");
    for (label, cell) in samples {
        let job = TieredFetchJob::for_cell(cell);
        let t0 = Instant::now();
        let (keys, raw_rows, kept) = fetch_tiered_cartesian_job(&cache_dir, job)?;
        let secs = t0.elapsed().as_secs_f64();
        let spec = tier_spec(cell.tier);
        let waste = if raw_rows > 0 {
            100.0 * (raw_rows.saturating_sub(kept)) as f64 / raw_rows as f64
        } else {
            0.0
        };
        println!(
            "  {} | {:?} -> {} kept / {} raw ({:.1}% cone waste), {} file(s) in {:.2}s [M_G {:?}..{:.1}]",
            label, cell, kept, raw_rows, waste, keys.len(), secs, spec.mg_lo, spec.mg_hi
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wcs::radec_deg_to_vec;

    #[test]
    fn test_tier_specs_exact_power_constants_and_scale_invariance() {
        // Verify every SQL K constant matches 10^(0.2*(M+10)) to 6 decimal places!
        for spec in &TIER_SPECS {
            let k_hi_exact = 10.0_f64.powf(0.2 * (spec.mg_hi + 10.0));
            let k_hi_parsed: f64 = spec.k_hi_sql.parse().unwrap();
            assert!(
                (k_hi_exact - k_hi_parsed).abs() < 2e-6,
                "Tier {} k_hi mismatch: {} vs {}",
                spec.tier,
                k_hi_exact,
                k_hi_parsed
            );
            if let Some(m_lo) = spec.mg_lo {
                let k_lo_exact = 10.0_f64.powf(0.2 * (m_lo + 10.0));
                let k_lo_parsed: f64 = spec.k_lo_sql.unwrap().parse().unwrap();
                assert!((k_lo_exact - k_lo_parsed).abs() < 2e-6);
            }
            // Verify algebraic equivalence: plx * 10^(0.2 * G) < K(M) <=> G + 5*log10(plx) - 10 < M
            for plx in [0.15_f64, 1.2, 3.57, 12.0] {
                let g_boundary = spec.mg_hi - 5.0 * plx.log10() + 10.0;
                let g_brighter = g_boundary - 1e-4;
                let g_fainter = g_boundary + 1e-4;
                assert!(plx * 10.0_f64.powf(0.2 * g_brighter) < k_hi_parsed);
                assert!(plx * 10.0_f64.powf(0.2 * g_fainter) > k_hi_parsed);
            }
        }

        // Verify strict scale-invariance across T1..T5: d_horizon(tier) / L(tier) is constant!
        let m_lim = 11.0_f64;
        let mut ratios = Vec::new();
        for t in 1..NUM_TIERS {
            let spec = tier_spec(t);
            let m_lo = spec.mg_lo.unwrap();
            let d_horizon = 10.0_f64.powf((m_lim - m_lo + 5.0) / 5.0);
            ratios.push(d_horizon / spec.size_pc);
        }
        let r0 = ratios[0];
        for r in &ratios {
            assert!(
                (r - r0).abs() / r0 < 0.02,
                "Scale invariance violated: ratios={:?}",
                ratios
            );
        }

        // Verify contiguous disjoint tier chaining
        for t in 0..(NUM_TIERS - 1) {
            assert_eq!(TIER_SPECS[t as usize].mg_hi, TIER_SPECS[(t + 1) as usize].mg_lo.unwrap());
            assert_eq!(TIER_SPECS[t as usize].k_hi_sql, TIER_SPECS[(t + 1) as usize].k_lo_sql.unwrap());
            assert!((TIER_SPECS[t as usize].size_pc - 2.0 * TIER_SPECS[(t + 1) as usize].size_pc).abs() < 1e-9);
        }
    }

    #[test]
    fn test_brightest_possible_app_mag_exact_at_earth_and_conservative_everywhere() {
        let earth = Vec3::new(0.0, 0.0, 0.0);
        // From Earth at naked-eye m_lim=6.5, EVERY cube in EVERY tier has brightest_possible >= 8.2!
        let probe_points = [
            Vec3::new(90.0, 20.0, -10.0),
            Vec3::new(278.4, -20.2, -21.9),
            Vec3::new(480.0, -35.0, -10.0),
            Vec3::new(1240.0, 120.0, -25.0),
            Vec3::new(4000.0, -500.0, 200.0),
        ];
        for tier in 0..NUM_TIERS {
            for &p in &probe_points {
                let cell = TieredCellKey::from_pos(tier, p);
                let m_earth = cell.brightest_possible_app_mag_from(earth);
                assert!(
                    m_earth >= 8.1999,
                    "From Earth, {:?} must have brightest_possible >= 8.2, got {:.4}",
                    cell,
                    m_earth
                );
            }
        }

        // From arbitrary camera positions, brightest_possible_app_mag_from(eye) MUST be <= true app_mag
        // of ANY valid star inside the cube (G >= 8.2 and M_G >= mg_lo)!
        let cameras = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(240.0, -10.0, 30.0),
            Vec3::new(600.0, 150.0, -80.0),
        ];
        for tier in 0..NUM_TIERS {
            let spec = tier_spec(tier);
            let cell = TieredCellKey::from_pos(tier, Vec3::new(310.0, -40.0, 25.0));
            let ((x0, x1), (y0, y1), (z0, z1)) = cell.bounds_pc();
            for &eye in &cameras {
                let bound = cell.brightest_possible_app_mag_from(eye);
                for ix in 0..=2 {
                    for iy in 0..=2 {
                        for iz in 0..=2 {
                            let pt = Vec3::new(
                                x0 + (x1 - x0) * (ix as f64 * 0.5),
                                y0 + (y1 - y0) * (iy as f64 * 0.5),
                                z0 + (z1 - z0) * (iz as f64 * 0.5),
                            );
                            let d_sun = pt.norm().max(0.1);
                            if d_sun < spec.min_sun_dist_pc || d_sun > spec.max_sun_dist_pc {
                                continue;
                            }
                            let d_cam = pt.sub(eye).norm().max(0.05);
                            // Brightest valid star at `pt` has G >= 8.2 AND M_G >= mg_lo
                            let m_g_min_from_g82 = 8.2 - 5.0 * d_sun.log10() + 5.0;
                            let m_g_star = spec.mg_lo.map_or(m_g_min_from_g82, |lo| lo.max(m_g_min_from_g82));
                            let true_app = m_g_star + 5.0 * d_cam.log10() - 5.0;
                            assert!(
                                bound <= true_app + 1e-6,
                                "Lower bound {:.4} exceeded true app_mag {:.4} for {:?} eye={:?} pt={:?}",
                                bound,
                                true_app,
                                cell,
                                eye,
                                pt
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn test_tiered_cell_filename_and_bounding_cone_enclosure() {
        let c = TieredCellKey {
            tier: 3,
            ix: -4,
            iy: 12,
            iz: -1,
        };
        assert_eq!(TieredCellKey::from_cache_filename("t3_-4_12_-1.bin"), Some(c));
        assert_eq!(TieredCellKey::from_cache_filename("t9_0_0_0.bin"), None);
        assert_eq!(TieredCellKey::from_cache_filename("c40_0_0_0.bin"), None);

        // Verify bounding cone encloses all 8 corners for non-origin cubes across all 6 tiers
        let positions = [
            (0, Vec3::new(1240.0, 120.0, -25.0)),
            (1, Vec3::new(650.0, -80.0, 40.0)),
            (2, Vec3::new(340.0, -30.0, -20.0)),
            (3, Vec3::new(278.4, -20.2, -21.9)),
            (4, Vec3::new(278.4, -20.2, -21.9)),
            (5, Vec3::new(278.4, -20.2, -21.9)),
        ];
        for (tier, pos) in positions {
            let cell = TieredCellKey::from_pos(tier, pos);
            let q = cell.tap_bounding_query().expect("valid tiered query");
            if q.use_sky_cone {
                let cone_dir = radec_deg_to_vec(q.ra_deg, q.dec_deg);
                let cos_rad = q.radius_deg.to_radians().cos();
                let ((x0, x1), (y0, y1), (z0, z1)) = cell.bounds_pc();
                for &x in &[x0, x1] {
                    for &y in &[y0, y1] {
                        for &z in &[z0, z1] {
                            let v = Vec3::new(x, y, z);
                            let u = galactic_to_icrs(v.normalize()).normalize();
                            assert!(u.dot(cone_dir) >= cos_rad);
                        }
                    }
                }
            }
        }
    }
}
