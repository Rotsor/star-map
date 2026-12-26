use crate::constellations::{all_constellations, Constellation};
use crate::gaia_hpx::{MAX_HPX_ORDER, NUM_SHELLS};
use crate::gaia_hpx_tiered::{
    covering_hpx_tiered_chunks_for_cell, default_order_for_tier_shell, effective_radial_bounds,
    fetch_hpx_band_for_app, filter_stars_for_tiered_cell, hpx_dxdy_to_galactic,
    load_hpx_tiered_chunk_from_disk, HpxBandFetchMsg, HpxBandJob, HpxFrustum3D, HpxTieredKey,
};
use crate::gaia_tiered::{
    tier_spec, TieredCellKey, NUM_TIERS, TIERED_MAX_G, TIERED_MIN_G,
};
use crate::wcs::{galactic_to_icrs, icrs_to_galactic, radec_deg_to_vec, vec_to_radec_deg, Vec3};
use anyhow::{anyhow, Result};
use crossbeam_channel::{unbounded, Receiver, Sender};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::f64::consts::PI;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const PC_TO_LY: f64 = 3.261563777;
const CACHE_MAGIC: &[u8; 4] = b"G3D3";
const STAR_RECORD_BYTES: usize = 41;

const IRSA_TAP_URL: &str = "https://irsa.ipac.caltech.edu/TAP/sync";
pub(crate) const ESA_TAP_URL: &str = "https://gea.esac.esa.int/tap-server/tap/sync";
pub(crate) const ESA_TAP_ASYNC_URL: &str = "https://gea.esac.esa.int/tap-server/tap/async";
const ESA_LOGIN_URL: &str = "https://gea.esac.esa.int/tap-server/login";
const ESA_LOGOUT_URL: &str = "https://gea.esac.esa.int/tap-server/logout";
const GAVO_TAP_URL: &str = "https://dc.g-vo.org/tap/sync";

/// Precomputed bright Hipparcos star missing from Gaia DR3, ready for 2D Gaia sky-map patching.
#[derive(Debug, Clone, Copy)]
pub struct BrightStar2D {
    pub icrs_unit: Vec3,
    pub v_mag: f32,
    pub color_rgb: [u8; 3],
}

/// Source layer tag for a 3D star.
pub const LAYER_ALLSKY: u8 = 0;
pub const LAYER_LOCAL: u8 = 1;
pub const LAYER_CURATED: u8 = 3;
pub const LAYER_CELL: u8 = 4;

/// 3D spatial voxel grid constants for lazy on-demand Gaia DR3 streaming.
pub const CELL_SIZE_PC: f64 = 40.0;
#[allow(dead_code)]
pub const CELL_HALF_PC: f64 = CELL_SIZE_PC * 0.5;
#[allow(dead_code)]
pub const CELL_CIRCUMRADIUS_PC: f64 = 34.64101615137755; // 20 * sqrt(3)
pub const CELL_MIN_CENTER_DIST_PC: f64 = 68.0;
/// Outer ceiling for 3D Gaia voxel streaming (reaches past the Galactic Center at 8,178 pc!).
pub const CELL_MAX_CENTER_DIST_PC: f64 = 10_000.0;
/// Outer radius of the one-shot all-sky spherical parallax shell 1 (`66.7–220 pc`, zero sky-cone waste).
#[allow(dead_code)]
pub const INNER_SHELL_MAX_PC: f64 = 220.0;
/// Outer radius of spherical parallax shell 2 (`d_far ∈ (220, 295] pc`, queried over `150–295.4 pc` so
/// every straddling 40 pc cube's inner corner `d_near >= 220 - 40*sqrt(3) = 150.7 pc` is 100% enclosed!).
#[allow(dead_code)]
pub const MID_SHELL_MAX_PC: f64 = 295.0;
#[allow(dead_code)]
pub const MID_SHELL_MIN_PLX: f64 = 3.385; // 1000 / 295.4 pc
#[allow(dead_code)]
pub const MID_SHELL_MAX_PLX: f64 = 6.670; // 1000 / 149.9 pc
#[allow(dead_code)]
pub const MID_SHELL_MAX_G: f32 = 13.88; // M_G <= 6.5 at 295.4 pc is 13.85 < 13.88

/// Exact 3D Galactic Cartesian voxel `(ix, iy, iz)` of side `CELL_SIZE_PC` (40 pc).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CellKey {
    pub ix: i32,
    pub iy: i32,
    pub iz: i32,
}

#[derive(Debug, Clone, Copy)]
pub struct CellTapQuery {
    pub ra_deg: f64,
    pub dec_deg: f64,
    pub radius_deg: f64,
    pub min_plx: f64,
    pub max_plx: f64,
    pub min_g: f32,
    pub max_g: f32,
    pub max_rows: usize,
    pub d_near_pc: f64,
    pub d_far_pc: f64,
}

impl CellKey {
    #[inline]
    pub fn from_pos(p: Vec3) -> Self {
        Self {
            ix: (p.x / CELL_SIZE_PC).floor() as i32,
            iy: (p.y / CELL_SIZE_PC).floor() as i32,
            iz: (p.z / CELL_SIZE_PC).floor() as i32,
        }
    }

    #[inline]
    pub fn bounds_pc(self) -> ((f64, f64), (f64, f64), (f64, f64)) {
        let x0 = self.ix as f64 * CELL_SIZE_PC;
        let y0 = self.iy as f64 * CELL_SIZE_PC;
        let z0 = self.iz as f64 * CELL_SIZE_PC;
        ((x0, x0 + CELL_SIZE_PC), (y0, y0 + CELL_SIZE_PC), (z0, z0 + CELL_SIZE_PC))
    }

    #[inline]
    pub fn center_pc(self) -> Vec3 {
        Vec3::new(
            (self.ix as f64 + 0.5) * CELL_SIZE_PC,
            (self.iy as f64 + 0.5) * CELL_SIZE_PC,
            (self.iz as f64 + 0.5) * CELL_SIZE_PC,
        )
    }

    #[allow(dead_code)]
    #[inline]
    pub fn contains_star(self, s: &Star3D) -> bool {
        let ((x0, x1), (y0, y1), (z0, z1)) = self.bounds_pc();
        let x = s.x as f64;
        let y = s.y as f64;
        let z = s.z as f64;
        x >= x0 && x < x1 && y >= y0 && y < y1 && z >= z0 && z < z1
    }

    #[allow(dead_code)]
    pub fn dataset_key(self) -> String {
        format!("cell_{}_{}_{}", self.ix, self.iy, self.iz)
    }

    pub fn cache_rel_path(self) -> String {
        format!("cells/c40_{}_{}_{}.bin", self.ix, self.iy, self.iz)
    }

    #[allow(dead_code)]
    pub fn from_cache_filename(name: &str) -> Option<Self> {
        let stem = name.strip_prefix("c40_")?.strip_suffix(".bin")?;
        let mut parts = stem.split('_');
        let ix = parts.next()?.parse::<i32>().ok()?;
        let iy = parts.next()?.parse::<i32>().ok()?;
        let iz = parts.next()?.parse::<i32>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self { ix, iy, iz })
    }

    #[allow(dead_code)]
    pub fn from_dataset_key(key: &str) -> Option<Self> {
        let rest = key.strip_prefix("cell_")?;
        let mut parts = rest.split('_');
        let ix = parts.next()?.parse::<i32>().ok()?;
        let iy = parts.next()?.parse::<i32>().ok()?;
        let iz = parts.next()?.parse::<i32>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self { ix, iy, iz })
    }

    /// Compute the exact bounding ICRS sky cone + parallax slice + adaptive G-mag ceiling
    /// guaranteed to enclose every point inside this 40 pc Galactic Cartesian cube.
    pub fn tap_bounding_query(self) -> Option<CellTapQuery> {
        let c = self.center_pc();
        let d_center = c.norm();
        if d_center < CELL_MIN_CENTER_DIST_PC || d_center > CELL_MAX_CENTER_DIST_PC {
            return None;
        }
        let ((x0, x1), (y0, y1), (z0, z1)) = self.bounds_pc();
        let u_c = c.normalize();

        // Closest point in the axis-aligned cube to the Solar System origin (0,0,0)
        let cx_near = 0.0_f64.clamp(x0, x1);
        let cy_near = 0.0_f64.clamp(y0, y1);
        let cz_near = 0.0_f64.clamp(z0, z1);
        let d_near_raw = (cx_near * cx_near + cy_near * cy_near + cz_near * cz_near).sqrt();

        // Exact angular radius & far distance across all 8 corners of the cube
        let mut min_dot = 1.0_f64;
        let mut d_far = 0.0_f64;
        for &x in &[x0, x1] {
            for &y in &[y0, y1] {
                for &z in &[z0, z1] {
                    let p = Vec3::new(x, y, z);
                    let dn = p.norm();
                    if dn > d_far {
                        d_far = dn;
                    }
                    if dn > 1e-6 {
                        let dot = p.scale(1.0 / dn).dot(u_c);
                        if dot < min_dot {
                            min_dot = dot;
                        }
                    }
                }
            }
        }
        // Keep disjoint from SolarNeighborhood (< 66.67 pc, parallax >= 15.0 mas)
        let d_near = d_near_raw.max(66.67);
        if d_far <= d_near + 0.5 {
            return None;
        }
        let radius_deg = min_dot.clamp(-1.0, 1.0).acos().to_degrees() + 0.15;
        if radius_deg > 35.0 {
            return None;
        }

        let (ra_deg, dec_deg) = vec_to_radec_deg(galactic_to_icrs(u_c));
        let min_plx = (1000.0 / (d_far + 0.5)).max(0.08);
        let max_plx = (1000.0 / (d_near - 0.5).max(1.0)).min(15.0);
        if max_plx <= min_plx {
            return None;
        }
        // Complete down to intrinsic M_G = 6.5 (all O/B/A/F/G and early-K stars), capped at G <= 15.2
        let max_g = (6.5 + 5.0 * d_far.log10() - 5.0).clamp(10.5, 15.2) as f32;
        Some(CellTapQuery {
            ra_deg,
            dec_deg,
            radius_deg,
            min_plx,
            max_plx,
            min_g: 8.2,
            max_g,
            max_rows: 15000,
            d_near_pc: d_near,
            d_far_pc: d_far,
        })
    }
}

/// Power-of-two octree-aligned super-block of `span × span × span` leaf `CellKey` voxels
/// (`span = 0` → all-sky 67–220 pc spherical parallax shell; `1` → 40 pc / 1 cell; `2` → 80 pc / 8 cells;
/// `4` → 160 pc / 64 cells; `8` → 320 pc / 512 cells).
/// Fetches an entire subtree in a single ESA Gaia TAP query and persists all leaf `c40_*.bin` files to disk!
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BatchKey {
    pub bx: i32,
    pub by: i32,
    pub bz: i32,
    pub span: i32,
}

#[allow(dead_code)]
impl BatchKey {
    /// Special sentinel batch representing the one-shot all-sky `66.7–220 pc` spherical parallax shell.
    #[inline]
    pub const fn inner_shell() -> Self {
        Self {
            bx: 0,
            by: 0,
            bz: 0,
            span: 0,
        }
    }

    /// Special sentinel batch representing the one-shot all-sky `220–295 pc` spherical parallax shell
    /// (queried over `150–295.4 pc` so every cube with `220 < d_far <= 295` has 100% of its corners enclosed!).
    #[inline]
    pub const fn mid_shell() -> Self {
        Self {
            bx: 0,
            by: 0,
            bz: 0,
            span: -1,
        }
    }

    #[inline]
    pub const fn is_inner_shell(self) -> bool {
        self.span == 0
    }

    #[inline]
    pub const fn is_mid_shell(self) -> bool {
        self.span == -1
    }

    #[inline]
    pub const fn is_shell(self) -> bool {
        self.span <= 0
    }

    /// True iff this 40 pc leaf cube lies 100% inside the `66.7–220 pc` all-sky spherical parallax shell.
    pub fn cell_fits_inner_shell(cell: CellKey) -> bool {
        cell.tap_bounding_query()
            .is_some_and(|q| q.d_far_pc <= INNER_SHELL_MAX_PC)
    }

    /// True iff this 40 pc leaf cube belongs strictly to Shell 2 (`220 < d_far <= 295 pc`) with all 8 corners
    /// strictly inside `[150.5, 295.0] pc` (zero overlap with Shell 1, zero clipped inner corners!).
    pub fn cell_fits_mid_shell(cell: CellKey) -> bool {
        cell.tap_bounding_query().is_some_and(|q| {
            q.d_far_pc > INNER_SHELL_MAX_PC
                && q.d_far_pc <= MID_SHELL_MAX_PC
                && q.d_near_pc >= 150.5
        })
    }

    /// Every 40 pc leaf voxel completely enclosed inside the `66.7–220 pc` spherical parallax shell.
    pub fn inner_shell_cells() -> Vec<CellKey> {
        let r = (INNER_SHELL_MAX_PC / CELL_SIZE_PC).ceil() as i32;
        let mut out = Vec::with_capacity(520);
        for ix in -r..r {
            for iy in -r..r {
                for iz in -r..r {
                    let c = CellKey { ix, iy, iz };
                    if Self::cell_fits_inner_shell(c) {
                        out.push(c);
                    }
                }
            }
        }
        out
    }

    /// Every 40 pc leaf voxel belonging strictly to Shell 2 (`220 < d_far <= 295 pc`, 100% enclosed in `[150, 295] pc`).
    pub fn mid_shell_cells() -> Vec<CellKey> {
        let r = (MID_SHELL_MAX_PC / CELL_SIZE_PC).ceil() as i32;
        let mut out = Vec::with_capacity(750);
        for ix in -r..r {
            for iy in -r..r {
                for iz in -r..r {
                    let c = CellKey { ix, iy, iz };
                    if Self::cell_fits_mid_shell(c) {
                        out.push(c);
                    }
                }
            }
        }
        out
    }

    #[inline]
    pub fn enclosing(cell: CellKey, span: i32) -> Self {
        debug_assert!(span == 1 || span == 2 || span == 4 || span == 8);
        Self {
            bx: cell.ix.div_euclid(span) * span,
            by: cell.iy.div_euclid(span) * span,
            bz: cell.iz.div_euclid(span) * span,
            span,
        }
    }

    #[inline]
    pub fn contains_cell(self, cell: CellKey) -> bool {
        if self.is_inner_shell() {
            return Self::cell_fits_inner_shell(cell);
        }
        if self.is_mid_shell() {
            return Self::cell_fits_mid_shell(cell);
        }
        cell.ix >= self.bx
            && cell.ix < self.bx + self.span
            && cell.iy >= self.by
            && cell.iy < self.by + self.span
            && cell.iz >= self.bz
            && cell.iz < self.bz + self.span
    }

    #[inline]
    pub fn overlaps(self, other: BatchKey) -> bool {
        if self == other {
            return true;
        }
        // Shell 1 (d_far <= 220) and Shell 2 (220 < d_far <= 295) are strictly disjoint!
        if self.is_shell() && other.is_shell() {
            return false;
        }
        if self.is_shell() {
            return other.child_cells().into_iter().any(|c| self.contains_cell(c));
        }
        if other.is_shell() {
            return self.child_cells().into_iter().any(|c| other.contains_cell(c));
        }
        self.bx < other.bx + other.span
            && other.bx < self.bx + self.span
            && self.by < other.by + other.span
            && other.by < self.by + self.span
            && self.bz < other.bz + other.span
            && other.bz < self.bz + self.span
    }

    #[inline]
    pub fn bounds_pc(self) -> ((f64, f64), (f64, f64), (f64, f64)) {
        let s = self.span as f64 * CELL_SIZE_PC;
        let x0 = self.bx as f64 * CELL_SIZE_PC;
        let y0 = self.by as f64 * CELL_SIZE_PC;
        let z0 = self.bz as f64 * CELL_SIZE_PC;
        ((x0, x0 + s), (y0, y0 + s), (z0, z0 + s))
    }

    #[inline]
    pub fn center_pc(self) -> Vec3 {
        let half = 0.5 * self.span as f64;
        Vec3::new(
            (self.bx as f64 + half) * CELL_SIZE_PC,
            (self.by as f64 + half) * CELL_SIZE_PC,
            (self.bz as f64 + half) * CELL_SIZE_PC,
        )
    }

    pub fn leaf_count(self) -> usize {
        if self.is_inner_shell() {
            Self::inner_shell_cells().len()
        } else if self.is_mid_shell() {
            Self::mid_shell_cells().len()
        } else {
            (self.span * self.span * self.span) as usize
        }
    }

    pub fn child_cells(self) -> Vec<CellKey> {
        if self.is_inner_shell() {
            return Self::inner_shell_cells();
        }
        if self.is_mid_shell() {
            return Self::mid_shell_cells();
        }
        let mut out = Vec::with_capacity((self.span * self.span * self.span) as usize);
        for dx in 0..self.span {
            for dy in 0..self.span {
                for dz in 0..self.span {
                    out.push(CellKey {
                        ix: self.bx + dx,
                        iy: self.by + dy,
                        iz: self.bz + dz,
                    });
                }
            }
        }
        out
    }

    pub fn display_label(self) -> String {
        if self.is_inner_shell() {
            return "All-Sky Shell 1 (67–220 pc)".to_string();
        }
        if self.is_mid_shell() {
            return "All-Sky Shell 2 (220–295 pc)".to_string();
        }
        format!(
            "{}×{}×{} batch ({},{},{})",
            self.span, self.span, self.span, self.bx, self.by, self.bz
        )
    }

    /// Exact bounding ICRS sky cone + parallax shell + adaptive G-mag ceiling enclosing
    /// all `span³` child 40 pc voxels, with geometric guardrails near the Solar System.
    pub fn tap_bounding_query(self) -> Option<CellTapQuery> {
        if self.is_shell() {
            return None;
        }
        if self.span == 1 {
            return CellKey {
                ix: self.bx,
                iy: self.by,
                iz: self.bz,
            }
            .tap_bounding_query();
        }
        let c = self.center_pc();
        let d_center = c.norm();
        if d_center > CELL_MAX_CENTER_DIST_PC {
            return None;
        }
        let ((x0, x1), (y0, y1), (z0, z1)) = self.bounds_pc();
        let cx_near = 0.0_f64.clamp(x0, x1);
        let cy_near = 0.0_f64.clamp(y0, y1);
        let cz_near = 0.0_f64.clamp(z0, z1);
        let d_near_raw = (cx_near * cx_near + cy_near * cy_near + cz_near * cz_near).sqrt();

        // Keep multi-cell super-blocks safely away from the Solar System origin so cones stay tight
        let (min_d_near, max_rad_deg, max_rows) = match self.span {
            2 => (72.0, 28.0, 100_000),
            4 => (170.0, 25.0, 400_000),
            8 => (340.0, 25.0, 700_000),
            _ => return None,
        };
        if d_near_raw < min_d_near {
            return None;
        }

        let u_c = c.normalize();
        let mut min_dot = 1.0_f64;
        let mut d_far = 0.0_f64;
        for &x in &[x0, x1] {
            for &y in &[y0, y1] {
                for &z in &[z0, z1] {
                    let p = Vec3::new(x, y, z);
                    let dn = p.norm();
                    if dn > d_far {
                        d_far = dn;
                    }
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
        if radius_deg > max_rad_deg {
            return None;
        }
        let d_near = d_near_raw.max(66.67);
        let (ra_deg, dec_deg) = vec_to_radec_deg(galactic_to_icrs(u_c));
        let min_plx = (1000.0 / (d_far + 0.5)).max(0.08);
        let max_plx = (1000.0 / (d_near - 0.5).max(1.0)).min(15.0);
        if max_plx <= min_plx {
            return None;
        }
        let max_g = (6.5 + 5.0 * d_far.log10() - 5.0).clamp(10.5, 15.2) as f32;
        Some(CellTapQuery {
            ra_deg,
            dec_deg,
            radius_deg,
            min_plx,
            max_plx,
            min_g: 8.2,
            max_g,
            max_rows,
            d_near_pc: d_near,
            d_far_pc: d_far,
        })
    }

    /// Partition raw stars into exact non-overlapping child `CellKey` buckets (discarding outside-box cone stars).
    pub fn partition_stars(self, stars: Vec<Star3D>) -> Vec<(CellKey, Vec<Star3D>)> {
        let children = self.child_cells();
        let mut buckets: HashMap<CellKey, Vec<Star3D>> =
            children.iter().map(|&c| (c, Vec::new())).collect();
        for s in stars {
            let ck = CellKey::from_pos(s.pos());
            if let Some(v) = buckets.get_mut(&ck) {
                v.push(s);
            }
        }
        children
            .into_iter()
            .map(|c| {
                let v = buckets.remove(&c).unwrap_or_default();
                (c, v)
            })
            .collect()
    }
}

#[allow(dead_code)]
enum BatchOutcome {
    /// Successfully fetched, partitioned into all leaf `CellKey` buckets, and persisted to `cells/c40_*.bin`.
    /// Main thread registers these keys in `known_disk_cells` and streams only visible leaves into RAM!
    PopulatedDiskCells(Vec<CellKey>),
    /// Query hit the `TOP N` row ceiling on a multi-cell batch; split to `span / 2` without caching partial data.
    TruncatedNeedsSplit,
}

#[allow(dead_code)]
struct BatchFetchMsg {
    batch: BatchKey,
    result: Result<BatchOutcome, String>,
}

/// Format the exact ESA Gaia DR3 ADQL cone+parallax query for a Cartesian `CellTapQuery`.
/// Shared between live Cartesian batch streaming and the Step-2 HEALPix differential verifier
/// so both sides execute the exact same SQL predicate.
pub(crate) fn format_cell_tap_sql(q: &CellTapQuery, max_rows: usize) -> String {
    format!(
        "SELECT TOP {} source_id, ra, dec, parallax, parallax_error, phot_g_mean_mag, bp_rp FROM gaiadr3.gaia_source WHERE 1=CONTAINS(POINT('ICRS', ra, dec), CIRCLE('ICRS', {:.4}, {:.4}, {:.3})) AND parallax >= {:.4} AND parallax < {:.4} AND parallax_over_error > 5 AND phot_g_mean_mag >= {:.2} AND phot_g_mean_mag < {:.2}",
        max_rows, q.ra_deg, q.dec_deg, q.radius_deg, q.min_plx, q.max_plx, q.min_g, q.max_g
    )
}

/// Fetch either the one-shot all-sky `66.7–220 pc` spherical parallax shell OR an octree super-block
/// (`1×1×1`, `2×2×2`, `4×4×4`, or `8×8×8` of 40 pc voxels) in a SINGLE ESA Gaia TAP query,
/// detect `TOP N` truncation losslessly, partition into exact 40 pc leaf cells, and persist all leaves to disk.
#[allow(dead_code)]
fn fetch_spatial_batch(cache_dir: &Path, batch: BatchKey) -> Result<BatchOutcome> {
    if batch.is_inner_shell() {
        let client = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(12))
            .timeout(Duration::from_secs(150))
            .user_agent("RomanStarMapExplorer/0.2")
            .build()?;

        // All-sky spherical shell 1: 66.7–220 pc (parallax 4.54..15.0 mas, M_G <= 6.5 -> G < 13.25)
        // ZERO sky-cone waste! Covers all ~494 inner 40 pc voxels in one ESA query (~15–25 s).
        // CRITICAL: Must pass MAXREC in TAP POST form or ESA silently truncates anonymous sync queries at 50,000 rows!
        let maxrec = 700_000usize;
        let q_esa = "SELECT TOP 700000 source_id, ra, dec, parallax, parallax_error, phot_g_mean_mag, bp_rp FROM gaiadr3.gaia_source WHERE parallax >= 4.5400 AND parallax < 15.0000 AND parallax_over_error > 5 AND phot_g_mean_mag >= 8.20 AND phot_g_mean_mag < 13.25";
        let csv = run_tap_query_maxrec(&client, ESA_TAP_URL, q_esa, maxrec)
            .or_else(|_| {
                std::thread::sleep(Duration::from_millis(1500));
                run_tap_query_maxrec(&client, ESA_TAP_URL, q_esa, maxrec)
            })
            .or_else(|_| {
                std::thread::sleep(Duration::from_millis(3000));
                run_tap_query_maxrec(&client, ESA_TAP_URL, q_esa, maxrec)
            })?;

        let raw_rows = csv.lines().skip(1).filter(|l| !l.trim().is_empty()).count();
        if raw_rows >= maxrec {
            return Ok(BatchOutcome::TruncatedNeedsSplit);
        }

        let stars = parse_gaia_csv(&csv, LAYER_CELL);
        let partitioned = batch.partition_stars(stars);
        let mut keys = Vec::with_capacity(partitioned.len());
        for (cell, leaf_stars) in &partitioned {
            let p = cache_dir.join(cell.cache_rel_path());
            if !p.exists() {
                let _ = save_stars_cache(&p, leaf_stars);
            }
            keys.push(*cell);
        }
        let _ = fs::write(cache_dir.join("cells").join(".inner_shell_220.done"), b"1");
        return Ok(BatchOutcome::PopulatedDiskCells(keys));
    }

    if batch.is_mid_shell() {
        let client = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(12))
            .timeout(Duration::from_secs(180))
            .user_agent("RomanStarMapExplorer/0.2")
            .build()?;

        // All-sky spherical shell 2: writes strictly every 40 pc cube with `220 < d_far <= 295 pc`.
        // Queried over `150–295.4 pc` (`parallax 3.385..6.670`) so every cube straddling the 220 pc boundary
        // has 100% of its inner corners (`d_near >= 220 - 40*sqrt(3) = 150.7 pc`) completely enclosed!
        let maxrec = 1_100_000usize;
        let q_esa = format!(
            "SELECT TOP {} source_id, ra, dec, parallax, parallax_error, phot_g_mean_mag, bp_rp FROM gaiadr3.gaia_source WHERE parallax >= {:.4} AND parallax <= {:.4} AND parallax_over_error > 5 AND phot_g_mean_mag >= 8.20 AND phot_g_mean_mag < {:.2}",
            maxrec, MID_SHELL_MIN_PLX, MID_SHELL_MAX_PLX, MID_SHELL_MAX_G
        );
        let csv = run_tap_query_maxrec(&client, ESA_TAP_URL, &q_esa, maxrec)
            .or_else(|_| {
                std::thread::sleep(Duration::from_millis(1500));
                run_tap_query_maxrec(&client, ESA_TAP_URL, &q_esa, maxrec)
            })
            .or_else(|_| {
                std::thread::sleep(Duration::from_millis(3000));
                run_tap_query_maxrec(&client, ESA_TAP_URL, &q_esa, maxrec)
            })?;

        let raw_rows = csv.lines().skip(1).filter(|l| !l.trim().is_empty()).count();
        if raw_rows >= maxrec {
            return Ok(BatchOutcome::TruncatedNeedsSplit);
        }

        let stars = parse_gaia_csv(&csv, LAYER_CELL);
        let partitioned = batch.partition_stars(stars);
        let mut keys = Vec::with_capacity(partitioned.len());
        for (cell, leaf_stars) in &partitioned {
            let p = cache_dir.join(cell.cache_rel_path());
            if !p.exists() {
                let _ = save_stars_cache(&p, leaf_stars);
            }
            keys.push(*cell);
        }
        let _ = fs::write(cache_dir.join("cells").join(".mid_shell_295.done"), b"1");
        return Ok(BatchOutcome::PopulatedDiskCells(keys));
    }

    let Some(q) = batch.tap_bounding_query() else {
        return Ok(BatchOutcome::PopulatedDiskCells(Vec::new()));
    };

    let timeout_secs = match batch.span {
        8 => 150,
        4 => 120,
        2 => 80,
        _ => 45,
    };
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent("RomanStarMapExplorer/0.2")
        .build()?;

    let q_esa = format_cell_tap_sql(&q, q.max_rows);

    // ESA Q3C spatial index ONLY (IRSA times out on spatial CONTAINS cones, stalling worker slots for 75s!).
    // Pass MAXREC explicitly so ESA does NOT silently truncate responses at its 50,000-row default!
    let csv = run_tap_query_maxrec(&client, ESA_TAP_URL, &q_esa, q.max_rows)
        .or_else(|_| {
            std::thread::sleep(Duration::from_millis(1500));
            run_tap_query_maxrec(&client, ESA_TAP_URL, &q_esa, q.max_rows)
        })
        .or_else(|_| {
            std::thread::sleep(Duration::from_millis(3000));
            run_tap_query_maxrec(&client, ESA_TAP_URL, &q_esa, q.max_rows)
        })?;

    let raw_rows = csv.lines().skip(1).filter(|l| !l.trim().is_empty()).count();
    if batch.span > 1 && raw_rows >= q.max_rows {
        return Ok(BatchOutcome::TruncatedNeedsSplit);
    }

    let stars = parse_gaia_csv(&csv, LAYER_CELL);
    let partitioned = batch.partition_stars(stars);

    // Persist every valid leaf cell to `data/gaia3d/cells/c40_{ix}_{iy}_{iz}.bin` (without clobbering existing files)
    let mut keys = Vec::with_capacity(partitioned.len());
    for (cell, leaf_stars) in &partitioned {
        let p = cache_dir.join(cell.cache_rel_path());
        if !p.exists() {
            let _ = save_stars_cache(&p, leaf_stars);
        }
        keys.push(*cell);
    }
    Ok(BatchOutcome::PopulatedDiskCells(keys))
}

/// Single 3D star in heliocentric Galactic Cartesian coordinates (parsecs).
/// `+X` points toward the Galactic Center (l=0°, b=0°),
/// `+Y` points along Galactic rotation (l=90°, b=0°),
/// `+Z` points toward the North Galactic Pole (b=+90°).
#[derive(Debug, Clone, Copy)]
pub struct Star3D {
    /// Official Gaia DR3 64-bit `source_id` (when `layer != LAYER_CURATED`) or Hipparcos `HIP` number (when `layer == LAYER_CURATED`).
    pub catalog_id: u64,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub dist_pc: f32,
    /// Gaia DR3 parallax 1-sigma uncertainty in milliarcseconds (mas).
    pub plx_err_mas: f32,
    pub abs_mag: f32,
    pub g_mag: f32,
    pub bp_rp: f32,
    pub color_rgb: [u8; 3],
    pub layer: u8,
}

impl Star3D {
    #[allow(clippy::too_many_arguments)]
    pub fn from_icrs(
        catalog_id: u64,
        ra_deg: f64,
        dec_deg: f64,
        dist_pc: f64,
        plx_err_mas: f32,
        g_mag: f32,
        bp_rp: f32,
        layer: u8,
    ) -> Self {
        let g = icrs_to_galactic(radec_deg_to_vec(ra_deg, dec_deg));
        let d = dist_pc.max(0.01);
        let abs_mag = g_mag - 5.0 * (d as f32).log10() + 5.0;
        let clean_bprp = if bp_rp.is_finite() { bp_rp } else { 0.82 };
        let clean_err = if plx_err_mas.is_finite() && plx_err_mas >= 0.0 {
            plx_err_mas
        } else {
            0.0
        };
        Self {
            catalog_id,
            x: (g.x * d) as f32,
            y: (g.y * d) as f32,
            z: (g.z * d) as f32,
            dist_pc: d as f32,
            plx_err_mas: clean_err,
            abs_mag,
            g_mag,
            bp_rp: clean_bprp,
            color_rgb: bp_rp_to_rgb(clean_bprp),
            layer,
        }
    }

    /// Official catalog designation (`"HIP 32349"` or `"Gaia DR3 40399..."`).
    pub fn catalog_designation(&self) -> String {
        if self.catalog_id == 0 {
            if self.layer == LAYER_CURATED {
                "Hipparcos Star".to_string()
            } else {
                "Gaia DR3 Star".to_string()
            }
        } else if self.layer == LAYER_CURATED {
            format!("HIP {}", self.catalog_id)
        } else {
            format!("Gaia DR3 {}", self.catalog_id)
        }
    }

    /// Human-readable display identity and concise copyable text:
    /// e.g. `("Sirius (α CMa • HIP 32349)", "Sirius (HIP 32349)")` or `("Gaia DR3 4039...", "Gaia DR3 4039...")`.
    pub fn identity_and_copy_text(&self) -> (String, String) {
        let cat = self.catalog_designation();
        if let Some((name, bayer)) = lookup_star_common_name(self) {
            let disp = if bayer.is_empty() {
                format!("{} ({})", name, cat)
            } else {
                format!("{} ({} • {})", name, bayer, cat)
            };
            let copy = format!("{} ({})", name, cat);
            (disp, copy)
        } else {
            (cat.clone(), cat)
        }
    }

    /// Parallax in milliarcseconds (`1000 / dist_pc`).
    #[inline]
    pub fn parallax_mas(&self) -> f32 {
        1000.0 / self.dist_pc.max(0.01)
    }

    /// Relative parallax uncertainty (`sigma_plx / plx`, e.g. `0.02` = 2%).
    #[inline]
    pub fn parallax_rel_err(&self) -> f32 {
        if self.plx_err_mas <= 0.0 {
            return 0.0;
        }
        (self.plx_err_mas / self.parallax_mas()).clamp(0.0, 1.0)
    }

    /// Asymmetric radial distance bounds `(d_near_pc, d_far_pc)` at `±sigma * parallax_error`
    /// along the Solar System -> Star line of sight.
    #[inline]
    pub fn dist_bounds_sigma(&self, sigma: f32) -> (f32, f32) {
        if self.plx_err_mas <= 1e-6 || sigma <= 0.0 {
            return (self.dist_pc, self.dist_pc);
        }
        let plx = self.parallax_mas();
        let dp = self.plx_err_mas * sigma;
        let d_near = 1000.0 / (plx + dp);
        // Clamp denominator gently when sigma*err approaches plx (e.g. 3σ on noisy distant star)
        let plx_low = (plx - dp).max(plx * 0.25).max(0.05);
        let d_far = 1000.0 / plx_low;
        (d_near, d_far)
    }

    #[allow(dead_code)]
    #[inline]
    pub fn pos(&self) -> Vec3 {
        Vec3::new(self.x as f64, self.y as f64, self.z as f64)
    }
}

/// Convert Gaia `BP - RP` color index into an accurate, visually rich stellar RGB color.
pub fn bp_rp_to_rgb(bp_rp: f32) -> [u8; 3] {
    // Control stops: (bp_rp, R, G, B)
    const STOPS: &[(f32, [f32; 3])] = &[
        (-0.50, [145.0, 188.0, 255.0]), // O / early B scorching blue
        (0.00, [198.0, 222.0, 255.0]),  // A0 Vega blue-white
        (0.45, [242.0, 246.0, 255.0]),  // F5 pure white
        (0.82, [255.0, 240.0, 214.0]),  // G2 Sun warm white
        (1.30, [255.0, 206.0, 146.0]),  // K2 golden orange
        (2.00, [255.0, 158.0, 96.0]),   // K7/M0 orange-red
        (3.40, [255.0, 112.0, 72.0]),   // M4+ deep red dwarf
    ];
    let c = bp_rp.clamp(STOPS[0].0, STOPS[STOPS.len() - 1].0);
    for w in STOPS.windows(2) {
        let (x0, c0) = w[0];
        let (x1, c1) = w[1];
        if c <= x1 {
            let t = ((c - x0) / (x1 - x0)).clamp(0.0, 1.0);
            return [
                (c0[0] + (c1[0] - c0[0]) * t).round().clamp(0.0, 255.0) as u8,
                (c0[1] + (c1[1] - c0[1]) * t).round().clamp(0.0, 255.0) as u8,
                (c0[2] + (c1[2] - c0[2]) * t).round().clamp(0.0, 255.0) as u8,
            ];
        }
    }
    [255, 240, 214]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Landmark3DKind {
    SolarSystem,
    OpenCluster,
    Nebula,
    Star,
    GalacticCenter,
}

impl Landmark3DKind {
    pub fn color(self) -> egui::Color32 {
        match self {
            Landmark3DKind::SolarSystem => egui::Color32::from_rgb(255, 214, 92),
            Landmark3DKind::OpenCluster => egui::Color32::from_rgb(105, 224, 255),
            Landmark3DKind::Nebula => egui::Color32::from_rgb(255, 148, 212),
            Landmark3DKind::Star => egui::Color32::from_rgb(235, 232, 198),
            Landmark3DKind::GalacticCenter => egui::Color32::from_rgb(255, 130, 115),
        }
    }

    pub fn glyph(self) -> &'static str {
        match self {
            Landmark3DKind::SolarSystem => "☀",
            Landmark3DKind::OpenCluster => "✦",
            Landmark3DKind::Nebula => "◇",
            Landmark3DKind::Star => "★",
            Landmark3DKind::GalacticCenter => "◎",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Landmark3D {
    pub id: &'static str,
    pub name: &'static str,
    pub short_name: &'static str,
    pub kind: Landmark3DKind,
    pub ra_deg: f64,
    pub dec_deg: f64,
    pub dist_pc: f64,
    /// Characteristic physical radius in parsecs (used for cluster halo / fly-to framing).
    pub radius_pc: f64,
    /// Higher priority wins when labels compete for screen space.
    pub priority: u8,
    pub note: &'static str,
}

impl Landmark3D {
    pub fn pos_pc(&self) -> Vec3 {
        if self.dist_pc <= 1e-6 {
            return Vec3::new(0.0, 0.0, 0.0);
        }
        let g = icrs_to_galactic(radec_deg_to_vec(self.ra_deg, self.dec_deg));
        g.scale(self.dist_pc)
    }

    pub fn ideal_cam_distance(&self) -> f64 {
        match self.kind {
            Landmark3DKind::SolarSystem => 180.0,
            Landmark3DKind::OpenCluster => (self.radius_pc * 5.2).clamp(25.0, 140.0),
            Landmark3DKind::Nebula => (self.radius_pc * 5.5).clamp(35.0, 220.0),
            Landmark3DKind::Star => (self.dist_pc * 0.35).clamp(12.0, 90.0),
            Landmark3DKind::GalacticCenter => 1800.0,
        }
    }
}

/// Curated, non-noisy set of 3D Milky Way landmarks (Solar System, M7, major nearby clusters & reference stars).
pub fn all_3d_landmarks() -> Vec<Landmark3D> {
    vec![
        Landmark3D {
            id: "solar_system",
            name: "Solar System (Sun)",
            short_name: "Solar System",
            kind: Landmark3DKind::SolarSystem,
            ra_deg: 0.0,
            dec_deg: 0.0,
            dist_pc: 0.0,
            radius_pc: 0.5,
            priority: 100,
            note: "Origin (0, 0, 0) of our heliocentric Galactic 3D map.",
        },
        Landmark3D {
            id: "m7",
            name: "M7 — Ptolemy's Cluster (NGC 6475)",
            short_name: "M7 (Ptolemy's Cluster)",
            kind: Landmark3DKind::OpenCluster,
            ra_deg: 268.463,
            dec_deg: -34.793,
            dist_pc: 280.0,
            radius_pc: 11.0,
            priority: 99,
            note: "Brilliant ~220-Myr open cluster in Scorpius (~280 pc / 913 ly), sitting right in front of the Milky Way bulge.",
        },
        Landmark3D {
            id: "pleiades",
            name: "Pleiades (M45)",
            short_name: "Pleiades (M45)",
            kind: Landmark3DKind::OpenCluster,
            ra_deg: 56.75,
            dec_deg: 24.117,
            dist_pc: 136.0,
            radius_pc: 6.5,
            priority: 90,
            note: "Iconic Seven Sisters open cluster of hot blue B-type stars (~136 pc / 444 ly).",
        },
        Landmark3D {
            id: "hyades",
            name: "Hyades Cluster",
            short_name: "Hyades",
            kind: Landmark3DKind::OpenCluster,
            ra_deg: 66.75,
            dec_deg: 15.87,
            dist_pc: 47.0,
            radius_pc: 5.5,
            priority: 87,
            note: "Nearest open star cluster to the Solar System (~47 pc / 153 ly) in Taurus.",
        },
        Landmark3D {
            id: "m6",
            name: "M6 — Butterfly Cluster (NGC 6405)",
            short_name: "M6 (Butterfly)",
            kind: Landmark3DKind::OpenCluster,
            ra_deg: 265.083,
            dec_deg: -32.253,
            dist_pc: 487.0,
            radius_pc: 7.0,
            priority: 86,
            note: "M7's sky neighbor in Scorpius — looks right beside M7 in 2D, yet lies ~207 pc farther behind it in 3D!",
        },
        Landmark3D {
            id: "orion_m42",
            name: "Orion Nebula (M42)",
            short_name: "Orion (M42)",
            kind: Landmark3DKind::Nebula,
            ra_deg: 83.822,
            dec_deg: -5.391,
            dist_pc: 412.0,
            radius_pc: 12.0,
            priority: 88,
            note: "Nearest massive star-forming complex (~412 pc / 1,344 ly) in the Orion Arm.",
        },
        Landmark3D {
            id: "beehive_m44",
            name: "Beehive Cluster (M44 / Praesepe)",
            short_name: "Beehive (M44)",
            kind: Landmark3DKind::OpenCluster,
            ra_deg: 130.10,
            dec_deg: 19.67,
            dist_pc: 186.0,
            radius_pc: 5.5,
            priority: 82,
            note: "Rich nearby open cluster in Cancer (~186 pc / 607 ly).",
        },
        Landmark3D {
            id: "antares",
            name: "Antares (α Scorpii)",
            short_name: "Antares",
            kind: Landmark3DKind::Star,
            ra_deg: 247.352,
            dec_deg: -26.432,
            dist_pc: 170.0,
            radius_pc: 3.0,
            priority: 76,
            note: "Red supergiant heart of Scorpius (~170 pc / 554 ly), part of the Scorpius-Centaurus OB association on the way toward M7.",
        },
        Landmark3D {
            id: "sirius",
            name: "Sirius (α Canis Majoris)",
            short_name: "Sirius",
            kind: Landmark3DKind::Star,
            ra_deg: 101.287,
            dec_deg: -16.716,
            dist_pc: 2.64,
            radius_pc: 0.4,
            priority: 74,
            note: "Brightest star in Earth's night sky (~2.64 pc / 8.6 ly).",
        },
        Landmark3D {
            id: "alpha_cen",
            name: "Alpha Centauri",
            short_name: "α Centauri",
            kind: Landmark3DKind::Star,
            ra_deg: 219.902,
            dec_deg: -60.834,
            dist_pc: 1.34,
            radius_pc: 0.3,
            priority: 72,
            note: "Closest star system to the Solar System (~1.34 pc / 4.37 ly).",
        },
        Landmark3D {
            id: "vega",
            name: "Vega (α Lyrae)",
            short_name: "Vega",
            kind: Landmark3DKind::Star,
            ra_deg: 279.235,
            dec_deg: 38.784,
            dist_pc: 7.68,
            radius_pc: 0.5,
            priority: 66,
            note: "Bright A0V standard star (~7.68 pc / 25.0 ly) in Lyra.",
        },
        Landmark3D {
            id: "arcturus",
            name: "Arcturus (α Boötis)",
            short_name: "Arcturus",
            kind: Landmark3DKind::Star,
            ra_deg: 213.915,
            dec_deg: 19.182,
            dist_pc: 11.26,
            radius_pc: 0.6,
            priority: 64,
            note: "Brightest orange giant in the northern celestial hemisphere (~11.3 pc / 36.7 ly).",
        },
        Landmark3D {
            id: "betelgeuse",
            name: "Betelgeuse (α Orionis)",
            short_name: "Betelgeuse",
            kind: Landmark3DKind::Star,
            ra_deg: 88.793,
            dec_deg: 7.407,
            dist_pc: 168.0,
            radius_pc: 3.0,
            priority: 69,
            note: "Red supergiant shoulder of Orion (~168 pc / 548 ly).",
        },
        Landmark3D {
            id: "rigel",
            name: "Rigel (β Orionis)",
            short_name: "Rigel",
            kind: Landmark3DKind::Star,
            ra_deg: 78.634,
            dec_deg: -8.202,
            dist_pc: 264.0,
            radius_pc: 3.0,
            priority: 65,
            note: "Blue supergiant illuminating the Witch Head Nebula (~264 pc / 860 ly).",
        },
        Landmark3D {
            id: "lagoon_m8",
            name: "Lagoon Nebula (M8)",
            short_name: "Lagoon (M8)",
            kind: Landmark3DKind::Nebula,
            ra_deg: 270.904,
            dec_deg: -24.387,
            dist_pc: 1250.0,
            radius_pc: 25.0,
            priority: 77,
            note: "Giant emission nebula in the Sagittarius Arm (~1,250 pc / 4,075 ly).",
        },
        Landmark3D {
            id: "carina_ngc3372",
            name: "Carina Nebula (NGC 3372)",
            short_name: "Carina Nebula",
            kind: Landmark3DKind::Nebula,
            ra_deg: 161.265,
            dec_deg: -59.684,
            dist_pc: 2350.0,
            radius_pc: 35.0,
            priority: 75,
            note: "Colossal star-forming complex in the Carina-Sagittarius Arm (~2,350 pc / 7,660 ly).",
        },
        Landmark3D {
            id: "coma_mel111",
            name: "Coma Star Cluster (Mel 111)",
            short_name: "Coma Cluster",
            kind: Landmark3DKind::OpenCluster,
            ra_deg: 186.25,
            dec_deg: 26.0,
            dist_pc: 86.0,
            radius_pc: 6.5,
            priority: 81,
            note: "Second-nearest naked-eye open cluster (~86 pc / 280 ly) high above the Galactic plane.",
        },
        Landmark3D {
            id: "ic2602",
            name: "Southern Pleiades (IC 2602)",
            short_name: "S. Pleiades",
            kind: Landmark3DKind::OpenCluster,
            ra_deg: 160.74,
            dec_deg: -64.40,
            dist_pc: 152.0,
            radius_pc: 6.0,
            priority: 80,
            note: "Bright young open cluster in Carina (~152 pc / 496 ly) around Theta Carinae.",
        },
        Landmark3D {
            id: "alpha_persei",
            name: "Alpha Persei Cluster (Mel 20)",
            short_name: "α Persei Cluster",
            kind: Landmark3DKind::OpenCluster,
            ra_deg: 51.08,
            dec_deg: 49.0,
            dist_pc: 175.0,
            radius_pc: 8.5,
            priority: 79,
            note: "Young moving open cluster surrounding supergiant Mirfak (~175 pc / 570 ly).",
        },
        Landmark3D {
            id: "ngc2516",
            name: "Southern Beehive (NGC 2516)",
            short_name: "NGC 2516",
            kind: Landmark3DKind::OpenCluster,
            ra_deg: 119.52,
            dec_deg: -60.75,
            dist_pc: 409.0,
            radius_pc: 8.0,
            priority: 76,
            note: "Rich southern open cluster (~409 pc / 1,334 ly) in Carina, often called the Diamond Cluster.",
        },
        Landmark3D {
            id: "double_cluster",
            name: "Double Cluster (h & χ Persei)",
            short_name: "Double Cluster",
            kind: Landmark3DKind::OpenCluster,
            ra_deg: 35.0,
            dec_deg: 57.13,
            dist_pc: 2300.0,
            radius_pc: 22.0,
            priority: 74,
            note: "Famous twin supergiant-rich open clusters (~2,300 pc / 7,500 ly) in the Perseus Arm.",
        },
        Landmark3D {
            id: "helix_nebula",
            name: "Helix Nebula (NGC 7293)",
            short_name: "Helix Nebula",
            kind: Landmark3DKind::Nebula,
            ra_deg: 337.411,
            dec_deg: -20.837,
            dist_pc: 200.0,
            radius_pc: 1.5,
            priority: 73,
            note: "Nearest bright planetary nebula (~200 pc / 650 ly) — the 'Eye of God' in Aquarius.",
        },
        Landmark3D {
            id: "ring_nebula",
            name: "Ring Nebula (M57)",
            short_name: "Ring (M57)",
            kind: Landmark3DKind::Nebula,
            ra_deg: 283.396,
            dec_deg: 33.029,
            dist_pc: 787.0,
            radius_pc: 2.0,
            priority: 70,
            note: "Iconic glowing planetary nebula shell (~787 pc / 2,567 ly) in Lyra.",
        },
        Landmark3D {
            id: "north_america_neb",
            name: "North America Nebula (NGC 7000)",
            short_name: "N. America Neb.",
            kind: Landmark3DKind::Nebula,
            ra_deg: 314.70,
            dec_deg: 44.33,
            dist_pc: 795.0,
            radius_pc: 22.0,
            priority: 72,
            note: "Vast glowing H II star-forming complex (~795 pc / 2,590 ly) next to Deneb in Cygnus.",
        },
        Landmark3D {
            id: "rosette_nebula",
            name: "Rosette Nebula (NGC 2244)",
            short_name: "Rosette Nebula",
            kind: Landmark3DKind::Nebula,
            ra_deg: 97.98,
            dec_deg: 4.94,
            dist_pc: 1550.0,
            radius_pc: 20.0,
            priority: 71,
            note: "Sculpted emission nebula & young star cluster (~1,550 pc / 5,055 ly) in Monoceros.",
        },
        Landmark3D {
            id: "barnards_star",
            name: "Barnard's Star",
            short_name: "Barnard's Star",
            kind: Landmark3DKind::Star,
            ra_deg: 269.452,
            dec_deg: 4.693,
            dist_pc: 1.83,
            radius_pc: 0.25,
            priority: 62,
            note: "Second-closest star system to Earth (~1.83 pc / 5.96 ly) — fastest proper-motion star in the sky.",
        },
        Landmark3D {
            id: "procyon",
            name: "Procyon (α Canis Minoris)",
            short_name: "Procyon",
            kind: Landmark3DKind::Star,
            ra_deg: 114.825,
            dec_deg: 5.225,
            dist_pc: 3.51,
            radius_pc: 0.4,
            priority: 61,
            note: "Nearby bright F5 star + white dwarf binary (~3.51 pc / 11.4 ly).",
        },
        Landmark3D {
            id: "altair",
            name: "Altair (α Aquilae)",
            short_name: "Altair",
            kind: Landmark3DKind::Star,
            ra_deg: 297.696,
            dec_deg: 8.868,
            dist_pc: 5.13,
            radius_pc: 0.4,
            priority: 60,
            note: "Rapidly spinning bright vertex of the Summer Triangle (~5.13 pc / 16.7 ly).",
        },
        Landmark3D {
            id: "aldebaran",
            name: "Aldebaran (α Tauri)",
            short_name: "Aldebaran",
            kind: Landmark3DKind::Star,
            ra_deg: 68.980,
            dec_deg: 16.509,
            dist_pc: 20.4,
            radius_pc: 0.8,
            priority: 63,
            note: "Orange giant (~20.4 pc / 66.5 ly) sitting halfway in front of the Hyades cluster.",
        },
        Landmark3D {
            id: "canopus",
            name: "Canopus (α Carinae)",
            short_name: "Canopus",
            kind: Landmark3DKind::Star,
            ra_deg: 95.988,
            dec_deg: -52.696,
            dist_pc: 95.0,
            radius_pc: 2.0,
            priority: 67,
            note: "Second-brightest star in Earth's night sky (~95 pc / 310 ly), a luminous A9 bright giant.",
        },
        Landmark3D {
            id: "polaris",
            name: "Polaris (α Ursae Minoris)",
            short_name: "Polaris",
            kind: Landmark3DKind::Star,
            ra_deg: 37.954,
            dec_deg: 89.264,
            dist_pc: 133.0,
            radius_pc: 2.5,
            priority: 68,
            note: "North Star & nearest Cepheid variable supergiant (~133 pc / 433 ly).",
        },
        Landmark3D {
            id: "deneb",
            name: "Deneb (α Cygni)",
            short_name: "Deneb",
            kind: Landmark3DKind::Star,
            ra_deg: 310.358,
            dec_deg: 45.280,
            dist_pc: 802.0,
            radius_pc: 6.0,
            priority: 66,
            note: "Extraordinarily luminous blue-white supergiant (~802 pc / 2,615 ly) crowning Cygnus.",
        },
        Landmark3D {
            id: "galactic_center",
            name: "Galactic Center (Sgr A*)",
            short_name: "Galactic Center",
            kind: Landmark3DKind::GalacticCenter,
            ra_deg: 266.417,
            dec_deg: -29.008,
            dist_pc: 8178.0,
            radius_pc: 120.0,
            priority: 83,
            note: "Dynamical center of the Milky Way (~8,178 pc / 26,670 ly along Galactic +X).",
        },
    ]
}

/// Match bright / famous stars against an embedded IAU Proper Name + Bayer designation table
/// (works seamlessly for both Hipparcos and Gaia DR3 stars via J2000 ICRS direction).
pub fn lookup_star_common_name(star: &Star3D) -> Option<(&'static str, &'static str)> {
    // (ra_deg, dec_deg, max_mag, name, bayer)
    const NAMED: &[(f64, f64, f32, &str, &str)] = &[
        (101.287, -16.716, 1.5, "Sirius", "α CMa"),
        (95.988, -52.696, 1.5, "Canopus", "α Car"),
        (219.902, -60.834, 2.0, "Alpha Centauri", "α Cen"),
        (213.915, 19.182, 1.5, "Arcturus", "α Boo"),
        (279.235, 38.784, 1.5, "Vega", "α Lyr"),
        (79.172, 45.998, 1.5, "Capella", "α Aur"),
        (78.634, -8.202, 1.5, "Rigel", "β Ori"),
        (114.825, 5.225, 2.0, "Procyon", "α CMi"),
        (24.429, -57.237, 2.0, "Achernar", "α Eri"),
        (88.793, 7.407, 2.0, "Betelgeuse", "α Ori"),
        (210.956, -60.373, 2.0, "Hadar", "β Cen"),
        (297.696, 8.868, 2.0, "Altair", "α Aql"),
        (186.650, -63.099, 2.5, "Acrux", "α Cru"),
        (68.980, 16.509, 2.5, "Aldebaran", "α Tau"),
        (247.352, -26.432, 2.5, "Antares", "α Sco"),
        (201.298, -11.161, 2.5, "Spica", "α Vir"),
        (116.329, 28.026, 2.5, "Pollux", "β Gem"),
        (344.413, -29.622, 2.5, "Fomalhaut", "α PsA"),
        (310.358, 45.280, 2.5, "Deneb", "α Cyg"),
        (191.930, -59.689, 2.5, "Mimosa", "β Cru"),
        (152.093, 11.967, 2.5, "Regulus", "α Leo"),
        (104.656, -28.972, 3.0, "Adhara", "ε CMa"),
        (113.649, 31.888, 3.0, "Castor", "α Gem"),
        (187.791, -57.113, 3.0, "Gacrux", "γ Cru"),
        (263.402, -37.104, 3.0, "Shaula", "λ Sco"),
        (81.283, 6.350, 3.0, "Bellatrix", "γ Ori"),
        (81.573, 28.607, 3.0, "Elnath", "β Tau"),
        (138.300, -69.717, 3.0, "Miaplacidus", "β Car"),
        (84.053, -1.202, 3.0, "Alnilam", "ε Ori"),
        (332.058, -46.961, 3.0, "Alnair", "α Gru"),
        (85.190, -1.943, 3.0, "Alnitak", "ζ Ori"),
        (193.507, 55.960, 3.0, "Alioth", "ε UMa"),
        (165.932, 61.751, 3.0, "Dubhe", "α UMa"),
        (51.081, 49.861, 3.0, "Mirfak", "α Per"),
        (107.098, -26.393, 3.0, "Wezen", "δ CMa"),
        (264.330, -42.998, 3.0, "Sargas", "θ Sco"),
        (276.043, -34.385, 3.0, "Kaus Australis", "ε Sgr"),
        (125.629, -59.510, 3.0, "Avior", "ε Car"),
        (206.885, 49.313, 3.0, "Alkaid", "η UMa"),
        (89.882, 44.947, 3.0, "Menkalinan", "β Aur"),
        (252.166, -69.028, 3.0, "Atria", "α TrA"),
        (99.428, 16.399, 3.0, "Alhena", "γ Gem"),
        (306.412, -56.735, 3.0, "Peacock", "α Pav"),
        (131.176, -54.709, 3.0, "Alsephina", "δ Vel"),
        (95.675, -17.956, 3.2, "Mirzam", "β CMa"),
        (141.897, -8.659, 3.2, "Alphard", "α Hya"),
        (37.954, 89.264, 3.2, "Polaris", "α UMi"),
        (31.793, 23.462, 3.2, "Hamal", "α Ari"),
        (154.993, 19.841, 3.2, "Algieba", "γ Leo"),
        (10.897, -17.987, 3.2, "Diphda", "β Cet"),
        (283.816, -26.297, 3.2, "Nunki", "σ Sgr"),
        (211.671, -36.370, 3.2, "Menkent", "θ Cen"),
        (17.433, 35.621, 3.2, "Mirach", "β And"),
        (2.097, 29.091, 3.2, "Alpheratz", "α And"),
        (86.939, -9.670, 3.2, "Saiph", "κ Ori"),
        (222.676, 74.156, 3.2, "Kochab", "β UMi"),
        (263.734, 12.560, 3.2, "Rasalhague", "α Oph"),
        (47.042, 40.956, 3.5, "Algol", "β Per"),
        (30.975, 42.330, 3.5, "Almach", "γ And"),
        (177.265, 14.572, 3.5, "Denebola", "β Leo"),
        (10.127, 56.537, 3.5, "Schedar", "α Cas"),
        (2.295, 59.150, 3.5, "Caph", "β Cas"),
        (14.177, 60.717, 3.5, "Tsih (Gamma Cas)", "γ Cas"),
        (21.454, 60.235, 3.8, "Ruchbah", "δ Cas"),
        (28.599, 63.670, 4.5, "Segin", "ε Cas"),
        (165.460, 56.382, 3.5, "Merak", "β UMa"),
        (178.458, 53.695, 3.5, "Phecda", "γ UMa"),
        (183.857, 57.033, 4.5, "Megrez", "δ UMa"),
        (200.981, 54.925, 3.5, "Mizar", "ζ UMa"),
        (83.002, -0.299, 3.5, "Mintaka", "δ Ori"),
        (83.784, 9.934, 4.5, "Meissa", "λ Ori"),
        (305.557, 40.257, 3.5, "Sadr", "γ Cyg"),
        (292.680, 27.960, 4.2, "Albireo", "β Cyg"),
        (311.553, 33.970, 3.8, "Gienah Cygni", "ε Cyg"),
        (296.244, 45.131, 4.0, "Fawaris", "δ Cyg"),
        (241.359, -19.805, 3.8, "Acrab (Graffias)", "β Sco"),
        (240.083, -22.622, 3.5, "Dschubba", "δ Sco"),
        (262.691, -37.296, 3.8, "Lesath", "υ Sco"),
        (252.541, -34.293, 3.5, "Larawag", "ε Sco"),
        (275.249, -29.828, 3.8, "Kaus Media", "δ Sgr"),
        (276.993, -25.422, 3.8, "Kaus Borealis", "λ Sgr"),
        (271.452, -30.424, 4.0, "Alnasl", "γ Sgr"),
        (285.653, -29.880, 3.8, "Ascella", "ζ Sgr"),
        (346.190, 15.205, 3.8, "Markab", "α Peg"),
        (345.944, 28.083, 3.8, "Scheat", "β Peg"),
        (3.309, 15.184, 3.8, "Algenib", "γ Peg"),
        (326.046, 9.875, 3.8, "Enif", "ε Peg"),
        (168.527, 20.524, 3.8, "Zosma", "δ Leo"),
        (168.560, 15.430, 4.5, "Chertan", "θ Leo"),
        (296.565, 10.613, 4.0, "Tarazed", "γ Aql"),
        (298.828, 6.407, 4.8, "Alshain", "β Aql"),
        (282.520, 33.363, 4.5, "Sheliak", "β Lyr"),
        (284.736, 32.690, 4.5, "Sulafat", "γ Lyr"),
        (110.031, 21.982, 4.5, "Wasat", "δ Gem"),
        (100.983, 25.131, 4.2, "Mebsuta", "ε Gem"),
        (95.740, 22.514, 4.2, "Tejat", "μ Gem"),
        (183.786, -58.749, 4.0, "Imai", "δ Cru"),
        (139.273, -59.275, 3.5, "Aspidiske", "ι Car"),
        (190.379, -48.960, 3.5, "Muhlifain", "γ Cen"),
        (230.182, 71.834, 4.2, "Pherkad", "γ UMi"),
        (263.054, 86.586, 5.2, "Yildun", "δ UMi"),
        (111.024, -29.303, 3.8, "Aludra", "η CMa"),
        (84.411, 21.143, 4.0, "Tianguan", "ζ Tau"),
        (67.154, 19.180, 4.5, "Ain", "ε Tau"),
        (64.948, 15.628, 4.8, "Prima Hyadum", "γ Tau"),
        (56.871, 24.105, 4.0, "Alcyone (Pleiades)", "η Tau"),
        (269.452, 4.693, 10.5, "Barnard's Star", ""),
    ];
    if star.dist_pc <= 0.05 {
        return None;
    }
    let inv = 1.0 / star.dist_pc;
    let icrs = galactic_to_icrs(Vec3::new(
        (star.x * inv) as f64,
        (star.y * inv) as f64,
        (star.z * inv) as f64,
    ))
    .normalize();
    // 0.045 deg (~160") catches high-proper-motion stars across J1991.25 -> J2016.0
    let cos_tol = 0.045_f64.to_radians().cos();
    let mut best: Option<(f64, (&'static str, &'static str))> = None;
    for &(ra, dec, max_mag, name, bayer) in NAMED {
        if star.g_mag > max_mag {
            continue;
        }
        let u = radec_deg_to_vec(ra, dec);
        let dot = icrs.dot(u);
        if dot >= cos_tol && best.map_or(true, |(bd, _)| dot > bd) {
            best = Some((dot, (name, bayer)));
        }
    }
    best.map(|(_, pair)| pair)
}

/// Curated bright stars (G < 3.0) fallback used only while Hipparcos catalog loads.
pub fn curated_bright_stars() -> Vec<Star3D> {
    // (hipno, ra_deg, dec_deg, dist_pc, plx_err_mas, g_mag, bp_rp)
    const BRIGHT: &[(u64, f64, f64, f64, f32, f32, f32)] = &[
        (32349, 101.287, -16.716, 2.64, 1.34, -1.46, 0.00),   // Sirius
        (30438, 95.988, -52.696, 95.0, 0.56, -0.74, 0.25),    // Canopus
        (71683, 219.902, -60.834, 1.34, 1.30, -0.01, 0.85),   // Alpha Centauri A
        (69673, 213.915, 19.182, 11.26, 0.54, -0.05, 1.45),   // Arcturus
        (91262, 279.235, 38.784, 7.68, 0.36, 0.03, 0.00),     // Vega
        (24608, 79.172, 45.998, 13.12, 0.46, 0.08, 0.98),     // Capella
        (24436, 78.634, -8.202, 264.0, 0.34, 0.13, -0.03),    // Rigel
        (37279, 114.825, 5.225, 3.51, 0.85, 0.34, 0.55),      // Procyon
        (7588, 24.429, -57.237, 42.8, 0.57, 0.46, -0.18),     // Achernar
        (27989, 88.793, 7.407, 168.0, 0.76, 0.50, 2.15),      // Betelgeuse
        (68702, 210.956, -60.373, 120.0, 0.51, 0.61, -0.25),  // Hadar
        (97649, 297.696, 8.868, 5.13, 0.53, 0.76, 0.28),      // Altair
        (60718, 186.650, -63.099, 98.0, 0.67, 0.76, -0.26),   // Acrux
        (21421, 68.980, 16.509, 20.4, 0.80, 0.86, 1.85),      // Aldebaran
        (80763, 247.352, -26.432, 170.0, 0.64, 0.96, 2.18),   // Antares
        (65474, 201.298, -11.161, 77.0, 0.86, 0.97, -0.26),   // Spica
        (37826, 116.329, 28.026, 10.36, 0.27, 1.14, 1.18),    // Pollux
        (113368, 344.413, -29.622, 7.70, 0.48, 1.16, 0.10),   // Fomalhaut
        (102098, 310.358, 45.280, 802.0, 0.20, 1.25, 0.12),   // Deneb
        (62434, 191.930, -59.689, 85.0, 0.55, 1.25, -0.25),   // Mimosa
        (49669, 152.093, 11.967, 24.3, 0.35, 1.35, -0.12),    // Regulus
        (85927, 263.402, -37.104, 175.0, 0.65, 1.62, -0.24),  // Shaula
        (86228, 264.330, -42.998, 92.0, 0.42, 1.86, 0.52),    // Sargas
        (90185, 276.043, -34.385, 44.0, 0.45, 1.85, -0.02),   // Kaus Australis
        (11767, 37.954, 89.264, 133.0, 0.11, 1.98, 0.76),     // Polaris
        (25336, 81.283, 6.350, 77.0, 0.50, 1.64, -0.24),      // Bellatrix
        (26311, 84.053, -1.202, 610.0, 0.25, 1.69, -0.20),    // Alnilam
        (26727, 85.190, -1.943, 387.0, 0.40, 1.77, -0.22),    // Alnitak
    ];
    BRIGHT
        .iter()
        .map(|&(hip, ra, dec, d, err, g, bprp)| {
            Star3D::from_icrs(hip, ra, dec, d, err, g, bprp, LAYER_CURATED)
        })
        .collect()
}

// =========================================================================
// BINARY CACHE (`G3D3`, includes Gaia source_id / HIP ID & parallax_error)
// =========================================================================

pub fn save_stars_cache(path: &Path, stars: &[Star3D]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut buf = Vec::with_capacity(8 + stars.len() * STAR_RECORD_BYTES);
    buf.extend_from_slice(CACHE_MAGIC);
    buf.extend_from_slice(&(stars.len() as u32).to_le_bytes());
    for s in stars {
        buf.extend_from_slice(&s.catalog_id.to_le_bytes());
        buf.extend_from_slice(&s.x.to_le_bytes());
        buf.extend_from_slice(&s.y.to_le_bytes());
        buf.extend_from_slice(&s.z.to_le_bytes());
        buf.extend_from_slice(&s.dist_pc.to_le_bytes());
        buf.extend_from_slice(&s.plx_err_mas.to_le_bytes());
        buf.extend_from_slice(&s.abs_mag.to_le_bytes());
        buf.extend_from_slice(&s.g_mag.to_le_bytes());
        buf.extend_from_slice(&s.bp_rp.to_le_bytes());
        buf.push(s.layer);
    }
    let tmp = path.with_extension("bin.tmp");
    fs::write(&tmp, &buf)?;
    let _ = fs::rename(&tmp, path).or_else(|_| {
        fs::copy(&tmp, path)?;
        let _ = fs::remove_file(&tmp);
        Ok::<(), std::io::Error>(())
    });
    Ok(())
}

pub fn load_stars_cache(path: &Path) -> Result<Vec<Star3D>> {
    let bytes = fs::read(path)?;
    if bytes.len() < 8 || &bytes[0..4] != CACHE_MAGIC {
        return Err(anyhow!("Outdated or invalid Gaia3D cache header in {:?}", path));
    }
    let count = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let expected = 8 + count * STAR_RECORD_BYTES;
    if bytes.len() != expected {
        return Err(anyhow!(
            "Truncated Gaia3D cache {:?}: {} != {}",
            path,
            bytes.len(),
            expected
        ));
    }
    let mut out = Vec::with_capacity(count);
    let mut off = 8;
    for _ in 0..count {
        let f = |o: usize| f32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
        let catalog_id = u64::from_le_bytes([
            bytes[off],
            bytes[off + 1],
            bytes[off + 2],
            bytes[off + 3],
            bytes[off + 4],
            bytes[off + 5],
            bytes[off + 6],
            bytes[off + 7],
        ]);
        let x = f(off + 8);
        let y = f(off + 12);
        let z = f(off + 16);
        let dist_pc = f(off + 20);
        let plx_err_mas = f(off + 24);
        let abs_mag = f(off + 28);
        let g_mag = f(off + 32);
        let bp_rp = f(off + 36);
        let layer = bytes[off + 40];
        off += STAR_RECORD_BYTES;
        out.push(Star3D {
            catalog_id,
            x,
            y,
            z,
            dist_pc,
            plx_err_mas,
            abs_mag,
            g_mag,
            bp_rp,
            color_rgb: bp_rp_to_rgb(bp_rp),
            layer,
        });
    }
    Ok(out)
}

pub(crate) fn parse_gaia_csv(csv: &str, layer: u8) -> Vec<Star3D> {
    let mut out = Vec::new();
    let mut lines = csv.lines();
    let Some(_header) = lines.next() else {
        return out;
    };
    for line in lines {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut cols = line.split(',');
        let catalog_id = cols
            .next()
            .and_then(|s| s.trim().trim_matches('"').parse::<u64>().ok())
            .unwrap_or(0);
        let Some(ra) = cols.next().and_then(|s| s.trim().parse::<f64>().ok()) else {
            continue;
        };
        let Some(dec) = cols.next().and_then(|s| s.trim().parse::<f64>().ok()) else {
            continue;
        };
        let Some(plx) = cols.next().and_then(|s| s.trim().parse::<f64>().ok()) else {
            continue;
        };
        let plx_err = cols
            .next()
            .and_then(|s| s.trim().parse::<f32>().ok())
            .unwrap_or(0.0);
        let Some(g_mag) = cols.next().and_then(|s| s.trim().parse::<f32>().ok()) else {
            continue;
        };
        let bp_rp = cols
            .next()
            .and_then(|s| s.trim().parse::<f32>().ok())
            .unwrap_or(0.82);
        if !plx.is_finite() || plx <= 0.05 || !ra.is_finite() || !dec.is_finite() {
            continue;
        }
        let dist_pc = 1000.0 / plx;
        if dist_pc > 15000.0 {
            continue;
        }
        out.push(Star3D::from_icrs(
            catalog_id, ra, dec, dist_pc, plx_err, g_mag, bp_rp, layer,
        ));
    }
    out
}

fn run_tap_query(client: &reqwest::blocking::Client, url: &str, adql: &str) -> Result<String> {
    run_tap_query_maxrec(client, url, adql, 100_000)
}

pub(crate) fn run_tap_query_maxrec(
    client: &reqwest::blocking::Client,
    url: &str,
    adql: &str,
    maxrec: usize,
) -> Result<String> {
    let maxrec_s = maxrec.to_string();
    let resp = client
        .post(url)
        .form(&[
            ("REQUEST", "doQuery"),
            ("LANG", "ADQL"),
            ("FORMAT", "csv"),
            ("MAXREC", maxrec_s.as_str()),
            ("QUERY", adql),
        ])
        .send()?;
    if !resp.status().is_success() {
        return Err(anyhow!("TAP {} returned HTTP {}", url, resp.status()));
    }
    let body = resp.text()?;
    let head = body.lines().next().unwrap_or("").to_ascii_lowercase();
    if !head.contains("ra") || !head.contains("dec") {
        let snippet: String = body.chars().take(160).collect();
        return Err(anyhow!("Unexpected TAP response: {}", snippet));
    }
    Ok(body)
}

#[derive(Default)]
struct EsaAuthState {
    username: Option<String>,
    password: Option<String>,
    jsession_cookie: Option<String>,
}

static ESA_AUTH: OnceLock<Mutex<EsaAuthState>> = OnceLock::new();

fn esa_auth_lock() -> &'static Mutex<EsaAuthState> {
    ESA_AUTH.get_or_init(|| Mutex::new(EsaAuthState::default()))
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedEsaCreds {
    username: String,
    password: String,
}

fn esa_creds_path(cache_dir: &Path) -> PathBuf {
    cache_dir.join("esa_credentials.json")
}

/// Perform HTTP login against `https://gea.esac.esa.int/tap-server/login` and return `JSESSIONID=...`.
fn perform_esa_login(username: &str, password: &str) -> Result<String> {
    let client = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(25))
        .user_agent("RomanStarMapExplorer/0.2")
        .build()?;
    let resp = client
        .post(ESA_LOGIN_URL)
        .form(&[("username", username), ("password", password)])
        .send()?;
    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(anyhow!("ESA login rejected (HTTP {}): check username/password", status));
    }
    if !status.is_success() && !status.is_redirection() {
        return Err(anyhow!("ESA login failed (HTTP {})", status));
    }
    for val in resp.headers().get_all(reqwest::header::SET_COOKIE) {
        if let Ok(s) = val.to_str() {
            for part in s.split(';') {
                let p = part.trim();
                if p.starts_with("JSESSIONID=") && p.len() > "JSESSIONID=".len() {
                    return Ok(p.to_string());
                }
            }
        }
    }
    Err(anyhow!("ESA login returned HTTP {} without JSESSIONID cookie (invalid credentials?)", status))
}

/// Load ESA Gaia credentials (without blocking startup on network) from env vars
/// (`ESA_GAIA_USER` + `ESA_GAIA_PASS`) or gitignored `data/gaia3d/esa_credentials.json`.
pub fn init_esa_auth_from_env_or_disk(cache_dir: &Path) {
    let mut guard = esa_auth_lock().lock().unwrap();
    if guard.username.is_some() {
        return;
    }
    if let (Ok(u), Ok(p)) = (std::env::var("ESA_GAIA_USER"), std::env::var("ESA_GAIA_PASS")) {
        if !u.trim().is_empty() && !p.is_empty() {
            guard.username = Some(u.trim().to_string());
            guard.password = Some(p);
            return;
        }
    }
    let path = esa_creds_path(cache_dir);
    if let Ok(txt) = fs::read_to_string(&path) {
        if let Ok(creds) = serde_json::from_str::<SavedEsaCreds>(&txt) {
            if !creds.username.trim().is_empty() && !creds.password.is_empty() {
                guard.username = Some(creds.username.trim().to_string());
                guard.password = Some(creds.password);
            }
        }
    }
}

/// Sign in to an ESA Gaia Archive account, verify the `JSESSIONID` cookie live, and optionally save
/// credentials to gitignored `data/gaia3d/esa_credentials.json`.
pub fn esa_login_and_save(
    cache_dir: &Path,
    username: &str,
    password: &str,
    remember: bool,
) -> Result<String> {
    let user = username.trim().to_string();
    if user.is_empty() || password.is_empty() {
        return Err(anyhow!("Enter both ESA username and password"));
    }
    let cookie = perform_esa_login(&user, password)?;
    {
        let mut guard = esa_auth_lock().lock().unwrap();
        guard.username = Some(user.clone());
        guard.password = Some(password.to_string());
        guard.jsession_cookie = Some(cookie);
    }
    if remember {
        let path = esa_creds_path(cache_dir);
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let payload = serde_json::to_string_pretty(&SavedEsaCreds {
            username: user.clone(),
            password: password.to_string(),
        })?;
        let _ = fs::write(&path, payload);
    }
    Ok(user)
}

/// Sign out of ESA Gaia Archive and remove any locally stored `esa_credentials.json`.
pub fn esa_logout(cache_dir: &Path) {
    let cookie = {
        let mut guard = esa_auth_lock().lock().unwrap();
        guard.username = None;
        guard.password = None;
        guard.jsession_cookie.take()
    };
    let _ = fs::remove_file(esa_creds_path(cache_dir));
    if let Some(c) = cookie {
        std::thread::spawn(move || {
            if let Ok(client) = reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
            {
                let _ = client
                    .post(ESA_LOGOUT_URL)
                    .header(reqwest::header::COOKIE, c)
                    .send();
            }
        });
    }
}

/// Currently configured ESA Gaia Archive username (if signed in or configured via env/disk).
pub fn esa_signed_in_user() -> Option<String> {
    esa_auth_lock().lock().unwrap().username.clone()
}

fn get_esa_session_cookie(force_relogin: bool) -> Option<String> {
    let (user, pass, existing) = {
        let guard = esa_auth_lock().lock().unwrap();
        (
            guard.username.clone(),
            guard.password.clone(),
            guard.jsession_cookie.clone(),
        )
    };
    if !force_relogin {
        if let Some(c) = existing {
            return Some(c);
        }
    }
    let (u, p) = (user?, pass?);
    if let Ok(cookie) = perform_esa_login(&u, &p) {
        let mut guard = esa_auth_lock().lock().unwrap();
        guard.jsession_cookie = Some(cookie.clone());
        return Some(cookie);
    }
    None
}

static TAP_LOG_PATH: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

fn tap_log_lock() -> &'static Mutex<Option<PathBuf>> {
    TAP_LOG_PATH.get_or_init(|| Mutex::new(None))
}

pub fn init_tap_query_log(cache_dir: &Path) {
    let mut g = tap_log_lock().lock().unwrap();
    *g = Some(cache_dir.join("tap_query.log"));
}

#[allow(clippy::too_many_arguments)]
fn append_tap_query_log(
    label: &str,
    status: &str,
    auth: &str,
    total_s: f64,
    submit_s: f64,
    queued_s: f64,
    exec_s: f64,
    dl_s: f64,
    polls: usize,
    rows: usize,
    bytes: usize,
    adql: &str,
) {
    let path_opt = tap_log_lock().lock().unwrap().clone();
    let Some(path) = path_opt else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let secs_today = epoch % 86_400;
    let hh = secs_today / 3600;
    let mm = (secs_today % 3600) / 60;
    let ss = secs_today % 60;
    let clean_status = status.replace('\n', " ").replace('\r', " ");
    let clean_sql = adql.replace('\n', " ").replace('\r', " ");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(
            f,
            "{:02}:{:02}:{:02}Z (t={}) | label=\"{}\" | status={} | auth={} | total={:.2}s (submit={:.2}s queued={:.2}s exec={:.2}s dl={:.2}s polls={}) | rows={} | bytes={} | sql=\"{}\"",
            hh,
            mm,
            ss,
            epoch,
            label,
            clean_status,
            auth,
            total_s,
            submit_s,
            queued_s,
            exec_s,
            dl_s,
            polls,
            rows,
            bytes,
            clean_sql
        );
    }
}

/// Execute an ESA Gaia DR3 query unconditionally via IVOA UWS `TAP/async` (attaching `JSESSIONID`
/// when signed into an ESA Gaia Archive account, logging per-phase timings to `tap_query.log`,
/// and cleanly deleting the job after download).
pub(crate) fn run_esa_tap_async_labeled(
    label: &str,
    adql: &str,
    maxrec: usize,
    max_wait_secs: u64,
) -> Result<String> {
    let t_start = std::time::Instant::now();
    let auth_tag = esa_signed_in_user().unwrap_or_else(|| "anon".to_string());

    let no_redir = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(45))
        .user_agent("RomanStarMapExplorer/0.2")
        .build()?;
    let dl_client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(180))
        .user_agent("RomanStarMapExplorer/0.2")
        .build()?;

    let mut cookie = get_esa_session_cookie(false);
    let maxrec_s = maxrec.to_string();

    let submit = |ck: &Option<String>| {
        let mut req = no_redir.post(ESA_TAP_ASYNC_URL).form(&[
            ("REQUEST", "doQuery"),
            ("LANG", "ADQL"),
            ("FORMAT", "csv"),
            ("PHASE", "RUN"),
            ("MAXREC", maxrec_s.as_str()),
            ("QUERY", adql),
        ]);
        if let Some(c) = ck {
            req = req.header(reqwest::header::COOKIE, c.as_str());
        }
        req.send()
    };

    let mut resp = match submit(&cookie) {
        Ok(r) => r,
        Err(e) => {
            let tot = t_start.elapsed().as_secs_f64();
            append_tap_query_log(label, &format!("ERR(submit:{})", e), &auth_tag, tot, tot, 0.0, 0.0, 0.0, 0, 0, 0, adql);
            return Err(e.into());
        }
    };
    if (resp.status() == reqwest::StatusCode::UNAUTHORIZED
        || resp.status() == reqwest::StatusCode::FORBIDDEN)
        && cookie.is_some()
    {
        cookie = get_esa_session_cookie(true);
        resp = submit(&cookie)?;
    }

    let t_submitted = std::time::Instant::now();
    let submit_s = (t_submitted - t_start).as_secs_f64();

    let status = resp.status();
    if status != reqwest::StatusCode::SEE_OTHER && !status.is_success() {
        let err = format!("HTTP_{}", status.as_u16());
        append_tap_query_log(label, &err, &auth_tag, submit_s, submit_s, 0.0, 0.0, 0.0, 0, 0, 0, adql);
        return Err(anyhow!("ESA TAP/async submit returned HTTP {}", status));
    }
    let job_url = resp
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
        .ok_or_else(|| anyhow!("ESA TAP/async missing Location header (HTTP {})", status))?;

    let phase_url = format!("{}/phase", job_url.trim_end_matches('/'));
    let result_url = format!("{}/results/result", job_url.trim_end_matches('/'));
    let deadline = std::time::Instant::now() + Duration::from_secs(max_wait_secs);

    let with_cookie = |mut rb: reqwest::blocking::RequestBuilder, ck: &Option<String>| {
        if let Some(c) = ck {
            rb = rb.header(reqwest::header::COOKIE, c.as_str());
        }
        rb
    };

    let mut poll_ms = 800u64;
    let mut polls = 0usize;
    let mut t_first_exec: Option<std::time::Instant> = None;
    let mut saw_queued = false;
    loop {
        std::thread::sleep(Duration::from_millis(poll_ms));
        poll_ms = (poll_ms + 250).min(2_000);
        if std::time::Instant::now() > deadline {
            let _ = with_cookie(dl_client.delete(&job_url), &cookie).send();
            let now_i = std::time::Instant::now();
            let queued_s = match t_first_exec {
                Some(te) => (te - t_submitted).as_secs_f64(),
                None => (now_i - t_submitted).as_secs_f64(),
            };
            let exec_s = match t_first_exec {
                Some(te) => (now_i - te).as_secs_f64(),
                None => 0.0,
            };
            append_tap_query_log(
                label,
                &format!("TIMEOUT({}s)", max_wait_secs),
                &auth_tag,
                (now_i - t_start).as_secs_f64(),
                submit_s,
                queued_s,
                exec_s,
                0.0,
                polls,
                0,
                0,
                adql,
            );
            return Err(anyhow!("ESA TAP/async timed out after {}s", max_wait_secs));
        }
        polls += 1;
        let phase_resp = match with_cookie(dl_client.get(&phase_url), &cookie).send() {
            Ok(r) => r,
            Err(_) => continue,
        };
        if !phase_resp.status().is_success() {
            continue;
        }
        let phase = phase_resp.text().unwrap_or_default();
        match phase.trim() {
            "QUEUED" | "PENDING" => {
                saw_queued = true;
            }
            "EXECUTING" => {
                if t_first_exec.is_none() {
                    t_first_exec = Some(std::time::Instant::now());
                }
            }
            "COMPLETED" => break,
            "ERROR" | "ABORTED" => {
                let err_detail = with_cookie(
                    dl_client.get(format!("{}/error", job_url.trim_end_matches('/'))),
                    &cookie,
                )
                .send()
                .and_then(|r| r.text())
                .unwrap_or_default();
                let _ = with_cookie(dl_client.delete(&job_url), &cookie).send();
                let snippet: String = err_detail.chars().take(180).collect();
                let now_i = std::time::Instant::now();
                append_tap_query_log(
                    label,
                    &format!("{}:{}", phase.trim(), snippet),
                    &auth_tag,
                    (now_i - t_start).as_secs_f64(),
                    submit_s,
                    0.0,
                    (now_i - t_submitted).as_secs_f64(),
                    0.0,
                    polls,
                    0,
                    0,
                    adql,
                );
                return Err(anyhow!("ESA TAP/async {}: {}", phase.trim(), snippet));
            }
            _ => {}
        }
    }

    let t_completed = std::time::Instant::now();
    let (queued_s, exec_s) = match t_first_exec {
        Some(te) => ((te - t_submitted).as_secs_f64(), (t_completed - te).as_secs_f64()),
        None if saw_queued => ((t_completed - t_submitted).as_secs_f64(), 0.0),
        None => (0.0, (t_completed - t_submitted).as_secs_f64()),
    };

    let res = with_cookie(dl_client.get(&result_url), &cookie).send()?;
    let dl_status = res.status();
    let body = if dl_status.is_success() {
        res.text()?
    } else {
        let _ = with_cookie(dl_client.delete(&job_url), &cookie).send();
        let now_i = std::time::Instant::now();
        append_tap_query_log(
            label,
            &format!("DL_HTTP_{}", dl_status.as_u16()),
            &auth_tag,
            (now_i - t_start).as_secs_f64(),
            submit_s,
            queued_s,
            exec_s,
            (now_i - t_completed).as_secs_f64(),
            polls,
            0,
            0,
            adql,
        );
        return Err(anyhow!("ESA TAP/async result returned HTTP {}", dl_status));
    };
    let t_downloaded = std::time::Instant::now();
    let _ = with_cookie(dl_client.delete(&job_url), &cookie).send();

    let dl_s = (t_downloaded - t_completed).as_secs_f64();
    let total_s = (t_downloaded - t_start).as_secs_f64();
    let bytes = body.len();
    let rows = body.lines().skip(1).filter(|l| !l.trim().is_empty()).count();

    let head = body.lines().next().unwrap_or("").to_ascii_lowercase();
    if !head.contains("ra") || !head.contains("dec") {
        let snippet: String = body.chars().take(160).collect();
        append_tap_query_log(label, "BAD_CSV", &auth_tag, total_s, submit_s, queued_s, exec_s, dl_s, polls, rows, bytes, adql);
        return Err(anyhow!("Unexpected ESA TAP/async CSV: {}", snippet));
    }

    append_tap_query_log(label, "OK", &auth_tag, total_s, submit_s, queued_s, exec_s, dl_s, polls, rows, bytes, adql);
    Ok(body)
}

/// Unconditional ESA Gaia DR3 `TAP/async` query runner with labeled timing logs and polite retries.
pub(crate) fn run_esa_tap_async_with_label(
    label: &str,
    adql: &str,
    maxrec: usize,
) -> Result<String> {
    let mut last_err = match run_esa_tap_async_labeled(label, adql, maxrec, 240) {
        Ok(csv) => return Ok(csv),
        Err(e) => e,
    };
    for &wait_ms in &[2_500u64, 6_000] {
        std::thread::sleep(Duration::from_millis(wait_ms));
        match run_esa_tap_async_labeled(label, adql, maxrec, 240) {
            Ok(csv) => return Ok(csv),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

/// Unconditional ESA Gaia DR3 `TAP/async` query runner (compatibility wrapper).
pub(crate) fn run_esa_tap_resilient(
    _client: &reqwest::blocking::Client,
    adql: &str,
    maxrec: usize,
) -> Result<String> {
    run_esa_tap_async_with_label("esa_tap", adql, maxrec)
}

/// Map an MK spectral type string (e.g. `"B8Ia"`, `"A0Vvar"`, `"G2V"`, `"K2IIIp"`, `"M1-2Ia-ab"`)
/// to an approximate Gaia `BP - RP` color index for Hipparcos bright-star rendering.
pub fn sptype_to_bp_rp(sptype: &str) -> f32 {
    let s = sptype.trim().trim_matches('"');
    let mut chars = s.chars().peekable();
    // Skip any leading prefix like 'd', 'g', 's', 'w', 'p'
    while let Some(&c) = chars.peek() {
        if matches!(c, 'O' | 'B' | 'A' | 'F' | 'G' | 'K' | 'M' | 'C' | 'S' | 'W') {
            break;
        }
        chars.next();
    }
    let Some(cls) = chars.next() else {
        return 0.65;
    };
    // Parse optional numeric subtype (0..9.5), default 5.0
    let mut num_str = String::new();
    while let Some(&c) = chars.peek() {
        if c.is_ascii_digit() || (c == '.' && !num_str.contains('.')) {
            num_str.push(c);
            chars.next();
        } else {
            break;
        }
    }
    let sub = num_str.parse::<f32>().unwrap_or(4.0).clamp(0.0, 9.5) / 10.0;
    let rest = s.to_ascii_uppercase();
    let is_giant = rest.contains("III") || rest.contains("II") || rest.contains("IA") || rest.contains("IB");

    let base = match cls {
        'O' | 'W' => -0.46 + 0.10 * sub,
        'B' => -0.38 + 0.36 * sub,
        'A' => -0.02 + 0.38 * sub,
        'F' => 0.36 + 0.38 * sub,
        'G' => 0.74 + 0.30 * sub + if is_giant { 0.14 } else { 0.0 },
        'K' => 1.04 + 0.78 * sub + if is_giant { 0.18 } else { 0.0 },
        'M' => 1.85 + 1.65 * sub,
        'C' | 'S' => 2.60,
        _ => 0.65,
    };
    base.clamp(-0.5, 3.6)
}

fn parse_hipparcos_gavo_csv(csv: &str) -> Vec<Star3D> {
    let mut out = Vec::new();
    let mut lines = csv.lines();
    let Some(_header) = lines.next() else {
        return out;
    };
    for line in lines {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut cols = line.split(',');
        let hipno = cols
            .next()
            .and_then(|s| s.trim().trim_matches('"').parse::<u64>().ok())
            .unwrap_or(0);
        let Some(ra) = cols.next().and_then(|s| s.trim().parse::<f64>().ok()) else {
            continue;
        };
        let Some(dec) = cols.next().and_then(|s| s.trim().parse::<f64>().ok()) else {
            continue;
        };
        // GAVO DaCHS `hipparcos.main` stores parallax & e_parallax in DEGREES (1 mas = 1/3,600,000 deg)
        let plx_deg = cols.next().and_then(|s| s.trim().parse::<f64>().ok()).unwrap_or(0.0);
        let e_plx_deg = cols.next().and_then(|s| s.trim().parse::<f64>().ok()).unwrap_or(0.0);
        let Some(vmag) = cols.next().and_then(|s| s.trim().parse::<f32>().ok()) else {
            continue;
        };
        let sptype = cols.next().unwrap_or("");
        if !ra.is_finite() || !dec.is_finite() || !vmag.is_finite() {
            continue;
        }
        let plx_mas = (plx_deg * 3_600_000.0).max(0.25); // keep distant supergiants (e.g. Deneb) cleanly placed
        let e_plx_mas = (e_plx_deg * 3_600_000.0).max(0.0) as f32;
        let dist_pc = (1000.0 / plx_mas).clamp(0.5, 4500.0);
        let bp_rp = sptype_to_bp_rp(sptype);
        out.push(Star3D::from_icrs(
            hipno,
            ra,
            dec,
            dist_pc,
            e_plx_mas,
            vmag,
            bp_rp,
            LAYER_CURATED,
        ));
    }
    out
}

fn parse_hipparcos_esa_csv(csv: &str) -> Vec<Star3D> {
    let mut out = Vec::new();
    let mut lines = csv.lines();
    let Some(_header) = lines.next() else {
        return out;
    };
    for line in lines {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut cols = line.split(',');
        let hipno = cols
            .next()
            .and_then(|s| s.trim().trim_matches('"').parse::<u64>().ok())
            .unwrap_or(0);
        let Some(ra) = cols.next().and_then(|s| s.trim().parse::<f64>().ok()) else {
            continue;
        };
        let Some(dec) = cols.next().and_then(|s| s.trim().parse::<f64>().ok()) else {
            continue;
        };
        let plx_mas = cols.next().and_then(|s| s.trim().parse::<f64>().ok()).unwrap_or(0.25).max(0.25);
        let e_plx_mas = cols.next().and_then(|s| s.trim().parse::<f32>().ok()).unwrap_or(0.0).max(0.0);
        let Some(hpmag) = cols.next().and_then(|s| s.trim().parse::<f32>().ok()) else {
            continue;
        };
        let bv = cols.next().and_then(|s| s.trim().parse::<f32>().ok()).unwrap_or(0.65);
        if !ra.is_finite() || !dec.is_finite() || !hpmag.is_finite() {
            continue;
        }
        let dist_pc = (1000.0 / plx_mas).clamp(0.5, 4500.0);
        let bp_rp = (bv * 1.28).clamp(-0.5, 3.6);
        out.push(Star3D::from_icrs(
            hipno,
            ra,
            dec,
            dist_pc,
            e_plx_mas,
            hpmag,
            bp_rp,
            LAYER_CURATED,
        ));
    }
    out
}

#[derive(Debug, Clone)]
pub enum CatalogJobKind {
    AllSkyBright,
    SolarNeighborhood,
    HipparcosBright,
}

impl CatalogJobKind {
    pub fn cache_filename(&self) -> String {
        match self {
            CatalogJobKind::AllSkyBright => "allsky_g82.bin".to_string(),
            CatalogJobKind::SolarNeighborhood => "local_65pc.bin".to_string(),
            CatalogJobKind::HipparcosBright => "hipparcos_bright.bin".to_string(),
        }
    }

    pub fn display_label(&self) -> String {
        match self {
            CatalogJobKind::AllSkyBright => "All-Sky Gaia DR3 (G < 8.2)".to_string(),
            CatalogJobKind::SolarNeighborhood => "Solar Neighborhood (< 67 pc)".to_string(),
            CatalogJobKind::HipparcosBright => "Hipparcos Bright Stars (V < 5.0)".to_string(),
        }
    }

    pub fn layer_tag(&self) -> u8 {
        match self {
            CatalogJobKind::AllSkyBright => LAYER_ALLSKY,
            CatalogJobKind::SolarNeighborhood => LAYER_LOCAL,
            CatalogJobKind::HipparcosBright => LAYER_CURATED,
        }
    }
}

/// Fetch a Gaia DR3 or Hipparcos dataset synchronously (with binary cache + TAP fallback).
pub fn fetch_or_load_gaia3d_job(cache_dir: &Path, job: &CatalogJobKind) -> Result<Vec<Star3D>> {
    let cache_path = cache_dir.join(job.cache_filename());
    if cache_path.exists() {
        if let Ok(stars) = load_stars_cache(&cache_path) {
            if !stars.is_empty() {
                return Ok(stars);
            }
        }
    }

    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(75))
        .user_agent("RomanStarMapExplorer/0.2")
        .build()?;

    if matches!(job, CatalogJobKind::HipparcosBright) {
        let q_gavo = "SELECT hipno, ra, dec, parallax, e_parallax, vmag, sptype FROM hipparcos.main WHERE vmag < 5.0";
        let q_esa = "SELECT hip, ra, dec, plx, e_plx, hpmag, b_v FROM public.hipparcos_newreduction WHERE hpmag < 5.0";
        let stars = match run_tap_query(&client, GAVO_TAP_URL, q_gavo) {
            Ok(csv) => parse_hipparcos_gavo_csv(&csv),
            Err(_) => {
                let csv = run_tap_query(&client, ESA_TAP_URL, q_esa)?;
                parse_hipparcos_esa_csv(&csv)
            }
        };
        if stars.is_empty() {
            return Err(anyhow!("Hipparcos TAP returned 0 bright stars"));
        }
        let _ = save_stars_cache(&cache_path, &stars);
        return Ok(stars);
    }

    let csv = match job {
        CatalogJobKind::HipparcosBright => unreachable!(),
        CatalogJobKind::AllSkyBright => {
            // IRSA is fastest for global magnitude-limited queries (~8s for ~76k stars)
            let q_irsa = "SELECT source_id, ra, dec, parallax, parallax_error, phot_g_mean_mag, bp_rp FROM gaia_dr3_source WHERE phot_g_mean_mag < 8.2 AND parallax > 0.1 AND parallax_over_error > 5";
            let q_esa = "SELECT TOP 80000 source_id, ra, dec, parallax, parallax_error, phot_g_mean_mag, bp_rp FROM gaiadr3.gaia_source WHERE phot_g_mean_mag < 8.2 AND parallax > 0.1 AND parallax_over_error > 5";
            run_tap_query(&client, IRSA_TAP_URL, q_irsa)
                .or_else(|_| run_tap_query(&client, ESA_TAP_URL, q_esa))?
        }
        CatalogJobKind::SolarNeighborhood => {
            // Strictly disjoint from AllSkyBright (G < 8.2) so zero nearby stars are double-drawn
            let q_irsa = "SELECT source_id, ra, dec, parallax, parallax_error, phot_g_mean_mag, bp_rp FROM gaia_dr3_source WHERE parallax >= 15.0 AND parallax_over_error > 5 AND phot_g_mean_mag >= 8.2 AND phot_g_mean_mag < 12.5";
            let q_esa = "SELECT TOP 35000 source_id, ra, dec, parallax, parallax_error, phot_g_mean_mag, bp_rp FROM gaiadr3.gaia_source WHERE parallax >= 15.0 AND parallax_over_error > 5 AND phot_g_mean_mag >= 8.2 AND phot_g_mean_mag < 12.5";
            run_tap_query(&client, IRSA_TAP_URL, q_irsa)
                .or_else(|_| run_tap_query(&client, ESA_TAP_URL, q_esa))?
        }
    };

    let stars = parse_gaia_csv(&csv, job.layer_tag());
    if stars.is_empty() {
        return Err(anyhow!("TAP returned 0 valid Gaia DR3 stars for {}", job.display_label()));
    }
    let _ = save_stars_cache(&cache_path, &stars);
    Ok(stars)
}

/// CLI helper to pre-download all default 3D Gaia DR3 base catalogs (All-Sky, Solar Neighborhood, Hipparcos).
pub fn download_default_gaia3d_sync(data_root: &Path) -> Result<()> {
    let cache_dir = data_root.join("gaia3d");
    let jobs = vec![
        CatalogJobKind::AllSkyBright,
        CatalogJobKind::SolarNeighborhood,
        CatalogJobKind::HipparcosBright,
    ];
    for job in &jobs {
        println!("==> Fetching 3D Gaia DR3 dataset: {}...", job.display_label());
        let stars = fetch_or_load_gaia3d_job(&cache_dir, job)?;
        println!(
            "    Cached {} real Gaia DR3 stars -> {:?}",
            stars.len(),
            cache_dir.join(job.cache_filename())
        );
    }
    Ok(())
}

// =========================================================================
// 3D ORBIT CAMERA & ANIMATION
// =========================================================================

#[derive(Debug, Clone)]
pub struct Camera3D {
    /// 3D pivot point in Galactic Cartesian parsecs.
    pub target: Vec3,
    /// Orbit distance from pivot in parsecs.
    pub distance: f64,
    /// Azimuth around Galactic +Z (radians). `yaw = 0` places camera on -X looking toward +X (Galactic Center).
    pub yaw: f64,
    /// Elevation above Galactic plane (radians, clamped to -88°..+88°).
    pub pitch: f64,
    /// Vertical field of view (degrees).
    pub fov_deg: f64,
}

impl Default for Camera3D {
    fn default() -> Self {
        // Default directly to the Solar Neighborhood (Data Viz) preset centered on the Solar System!
        Self {
            target: Vec3::new(0.0, 0.0, 0.0),
            distance: 240.0,
            yaw: -0.78,
            pitch: 0.42,
            fov_deg: 50.0,
        }
    }
}

impl Camera3D {
    pub const MIN_DIST_PC: f64 = 0.01;
    pub const MAX_DIST_PC: f64 = 20_000.0;

    pub fn clamp(&mut self) {
        self.distance = self.distance.clamp(Self::MIN_DIST_PC, Self::MAX_DIST_PC);
        let lim = 88.5_f64.to_radians();
        self.pitch = self.pitch.clamp(-lim, lim);
    }

    /// Forward unit vector from camera toward `target`.
    pub fn basis(&self) -> (Vec3, Vec3, Vec3, Vec3) {
        let cp = self.pitch.cos();
        let sp = self.pitch.sin();
        let cy = self.yaw.cos();
        let sy = self.yaw.sin();
        // Offset from target to camera eye
        let eye_dir = Vec3::new(-cp * cy, -cp * sy, sp).normalize();
        let eye = self.target.add(eye_dir.scale(self.distance));
        let forward = eye_dir.scale(-1.0); // points from eye -> target
        let world_up = Vec3::new(0.0, 0.0, 1.0);
        let right = forward.cross(world_up).normalize();
        let up = right.cross(forward).normalize();
        (eye, right, up, forward)
    }

    pub fn build_view(&self, rect: egui::Rect) -> View3D {
        let (eye, right, up, forward) = self.basis();
        let half_h = (rect.height() as f64) * 0.5;
        let focal_px = half_h / (self.fov_deg.to_radians() * 0.5).tan();
        View3D {
            eye,
            right,
            up,
            forward,
            center: rect.center(),
            focal_px,
            rect,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct View3D {
    pub eye: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    pub forward: Vec3,
    pub center: egui::Pos2,
    pub focal_px: f64,
    pub rect: egui::Rect,
}

impl View3D {
    /// Project a Galactic Cartesian 3D point (parsecs) into screen coordinates and camera depth (pc).
    #[inline]
    pub fn project(&self, p: Vec3) -> Option<(egui::Pos2, f64)> {
        let rel = p.sub(self.eye);
        let z = rel.dot(self.forward);
        if z <= 0.05 {
            return None;
        }
        let inv_z = self.focal_px / z;
        let sx = self.center.x as f64 + rel.dot(self.right) * inv_z;
        let sy = self.center.y as f64 - rel.dot(self.up) * inv_z;
        if !sx.is_finite() || !sy.is_finite() {
            return None;
        }
        Some((egui::pos2(sx as f32, sy as f32), z))
    }

    #[inline]
    pub fn project_f32(&self, x: f32, y: f32, z: f32) -> Option<(f32, f32, f32)> {
        let rx = x as f64 - self.eye.x;
        let ry = y as f64 - self.eye.y;
        let rz = z as f64 - self.eye.z;
        let cz = rx * self.forward.x + ry * self.forward.y + rz * self.forward.z;
        if cz <= 0.05 {
            return None;
        }
        let inv_z = self.focal_px / cz;
        let cx = rx * self.right.x + ry * self.right.y + rz * self.right.z;
        let cy = rx * self.up.x + ry * self.up.y + rz * self.up.z;
        let sx = self.center.x + (cx * inv_z) as f32;
        let sy = self.center.y - (cy * inv_z) as f32;
        Some((sx, sy, cz as f32))
    }

    /// Exact 5-plane frustum-vs-AABB intersection test (near, left, right, top, bottom).
    /// Eliminates false positives on large 320–640 pc cubes whose circumsphere extended in front
    /// of the camera even when the entire cube sat behind the camera!
    #[inline]
    pub fn aabb_in_frustum(&self, bounds: ((f64, f64), (f64, f64), (f64, f64))) -> bool {
        let ((x0, x1), (y0, y1), (z0, z1)) = bounds;
        let tan_x = (self.rect.width() as f64 * 0.5) / self.focal_px;
        let tan_y = (self.rect.height() as f64 * 0.5) / self.focal_px;
        let f = self.forward;
        let r = self.right;
        let u = self.up;
        let e = self.eye;

        let planes: [(Vec3, f64); 5] = [
            // Near plane: (p - e) · f >= 0.05
            (f, f.dot(e) + 0.05),
            // Right plane: (p - e) · (f * tan_x - r) >= 0
            (
                Vec3::new(f.x * tan_x - r.x, f.y * tan_x - r.y, f.z * tan_x - r.z),
                0.0,
            ),
            // Left plane: (p - e) · (f * tan_x + r) >= 0
            (
                Vec3::new(f.x * tan_x + r.x, f.y * tan_x + r.y, f.z * tan_x + r.z),
                0.0,
            ),
            // Top plane: (p - e) · (f * tan_y - u) >= 0
            (
                Vec3::new(f.x * tan_y - u.x, f.y * tan_y - u.y, f.z * tan_y - u.z),
                0.0,
            ),
            // Bottom plane: (p - e) · (f * tan_y + u) >= 0
            (
                Vec3::new(f.x * tan_y + u.x, f.y * tan_y + u.y, f.z * tan_y + u.z),
                0.0,
            ),
        ];

        for (i, (n, near_rhs)) in planes.into_iter().enumerate() {
            let rhs = if i == 0 { near_rhs } else { n.dot(e) };
            let px = if n.x >= 0.0 { x1 } else { x0 };
            let py = if n.y >= 0.0 { y1 } else { y0 };
            let pz = if n.z >= 0.0 { z1 } else { z0 };
            if px * n.x + py * n.y + pz * n.z < rhs {
                return false;
            }
        }
        true
    }

    /// Conservative 3D frustum-vs-sphere intersection test for spatial cell visibility culling.
    #[allow(dead_code)]
    #[inline]
    pub fn sphere_in_frustum(&self, center: Vec3, radius: f64) -> bool {
        let rel = center.sub(self.eye);
        let cz = rel.dot(self.forward);
        if cz + radius <= 0.05 {
            return false;
        }
        let tan_x = (self.rect.width() as f64 * 0.5) / self.focal_px;
        let tan_y = (self.rect.height() as f64 * 0.5) / self.focal_px;
        let sec_x = (1.0 + tan_x * tan_x).sqrt();
        let sec_y = (1.0 + tan_y * tan_y).sqrt();
        let cz_pos = cz.max(0.0);
        let cx = rel.dot(self.right).abs();
        let cy = rel.dot(self.up).abs();
        cx <= cz_pos * tan_x + radius * sec_x && cy <= cz_pos * tan_y + radius * sec_y
    }

    /// Project a 3D line segment `(a, b)` with exact camera near-plane clipping AND 2D Liang-Barsky
    /// viewport clipping so lines NEVER vanish when an endpoint star moves behind or far off-screen!
    pub fn project_segment(&self, a: Vec3, b: Vec3) -> Option<(egui::Pos2, egui::Pos2)> {
        const NEAR: f64 = 0.02;
        let ra = a.sub(self.eye);
        let rb = b.sub(self.eye);
        let mut ax = ra.dot(self.right);
        let mut ay = ra.dot(self.up);
        let mut az = ra.dot(self.forward);
        let mut bx = rb.dot(self.right);
        let mut by = rb.dot(self.up);
        let mut bz = rb.dot(self.forward);

        if az <= NEAR && bz <= NEAR {
            return None;
        }
        if az < NEAR {
            let t = (NEAR - az) / (bz - az);
            ax += (bx - ax) * t;
            ay += (by - ay) * t;
            az = NEAR;
        } else if bz < NEAR {
            let t = (NEAR - bz) / (az - bz);
            bx += (ax - bx) * t;
            by += (ay - by) * t;
            bz = NEAR;
        }

        let inv_a = self.focal_px / az;
        let inv_b = self.focal_px / bz;
        let x0 = self.center.x as f64 + ax * inv_a;
        let y0 = self.center.y as f64 - ay * inv_a;
        let x1 = self.center.x as f64 + bx * inv_b;
        let y1 = self.center.y as f64 - by * inv_b;
        clip_segment_f64(x0, y0, x1, y1, self.rect.expand(2.0))
    }
}

/// Exact Liang-Barsky 2D line-segment clipping in f64 (handles extreme off-screen perspective coords cleanly).
pub fn clip_segment_f64(
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    rect: egui::Rect,
) -> Option<(egui::Pos2, egui::Pos2)> {
    if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
        return None;
    }
    let dx = x1 - x0;
    let dy = y1 - y0;
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;

    let checks = [
        (-dx, x0 - rect.min.x as f64),
        (dx, rect.max.x as f64 - x0),
        (-dy, y0 - rect.min.y as f64),
        (dy, rect.max.y as f64 - y0),
    ];
    for (p, q) in checks {
        if p.abs() < 1e-12 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                if r > t0 {
                    t0 = r;
                }
            } else {
                if r < t0 {
                    return None;
                }
                if r < t1 {
                    t1 = r;
                }
            }
        }
    }
    if t0 > t1 {
        return None;
    }
    Some((
        egui::pos2((x0 + t0 * dx) as f32, (y0 + t0 * dy) as f32),
        egui::pos2((x0 + t1 * dx) as f32, (y0 + t1 * dy) as f32),
    ))
}

#[derive(Debug, Clone)]
pub struct Camera3DAnimation {
    pub start_target: Vec3,
    pub end_target: Vec3,
    pub start_log_dist: f64,
    pub end_log_dist: f64,
    pub start_yaw: f64,
    pub delta_yaw: f64,
    pub start_pitch: f64,
    pub end_pitch: f64,
    pub start_time: f64,
    pub duration: f64,
}

impl Camera3DAnimation {
    pub fn new(
        cam: &Camera3D,
        end_target: Vec3,
        end_dist: f64,
        end_yaw: f64,
        end_pitch: f64,
        now: f64,
        duration: f64,
    ) -> Self {
        let mut dy = (end_yaw - cam.yaw) % (2.0 * PI);
        if dy > PI {
            dy -= 2.0 * PI;
        } else if dy < -PI {
            dy += 2.0 * PI;
        }
        Self {
            start_target: cam.target,
            end_target,
            start_log_dist: cam.distance.max(0.1).ln(),
            end_log_dist: end_dist.clamp(Camera3D::MIN_DIST_PC, Camera3D::MAX_DIST_PC).ln(),
            start_yaw: cam.yaw,
            delta_yaw: dy,
            start_pitch: cam.pitch,
            end_pitch,
            start_time: now,
            duration: duration.max(0.1),
        }
    }

    pub fn apply(&self, cam: &mut Camera3D, now: f64) -> bool {
        let t = ((now - self.start_time) / self.duration).clamp(0.0, 1.0);
        // Smooth cubic ease-in-out
        let e = if t < 0.5 {
            4.0 * t * t * t
        } else {
            1.0 - (-2.0 * t + 2.0).powi(3) * 0.5
        };
        cam.target = Vec3::new(
            self.start_target.x + (self.end_target.x - self.start_target.x) * e,
            self.start_target.y + (self.end_target.y - self.start_target.y) * e,
            self.start_target.z + (self.end_target.z - self.start_target.z) * e,
        );
        cam.distance = (self.start_log_dist + (self.end_log_dist - self.start_log_dist) * e).exp();
        cam.yaw = self.start_yaw + self.delta_yaw * e;
        cam.pitch = self.start_pitch + (self.end_pitch - self.start_pitch) * e;
        cam.clamp();
        t < 1.0
    }
}

// =========================================================================
// 3D SETTINGS, STATE & BACKGROUND MANAGER
// =========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorBarMode {
    Off,
    HoverOnly,
    AllVisible,
}

impl ErrorBarMode {
    pub fn label(self) -> &'static str {
        match self {
            ErrorBarMode::Off => "Off",
            ErrorBarMode::HoverOnly => "Hover",
            ErrorBarMode::AllVisible => "All Visible",
        }
    }

    pub fn next(self) -> Self {
        match self {
            ErrorBarMode::HoverOnly => ErrorBarMode::AllVisible,
            ErrorBarMode::AllVisible => ErrorBarMode::Off,
            ErrorBarMode::Off => ErrorBarMode::HoverOnly,
        }
    }
}

/// Visual representation for unloaded visible 40 pc Gaia DR3 voxels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingDataVizMode {
    /// Hide missing-data overlays completely (show only loaded stars).
    Off,
    /// Translucent 3D hatched/tinted cubes showing exact unloaded 40 pc voxel bounds.
    TranslucentCubes,
    /// Fill the entire unloaded cube with magnitude-calibrated `?` glyphs.
    WholeCubeQuestionMarks,
    /// Only fill the sub-regions of each cube where missing stars (`G >= 8.2`) would actually be visible.
    VisiblePartsQuestionMarks,
    /// Soft volumetric amber/cyan "fog of war" nebula clouds (zero text clutter).
    FogOfWar,
}

impl MissingDataVizMode {
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Off => "None",
            Self::TranslucentCubes => "Cubes",
            Self::WholeCubeQuestionMarks => "Whole ?",
            Self::VisiblePartsQuestionMarks => "Visible ?",
            Self::FogOfWar => "Fog",
        }
    }

    pub fn config_key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::TranslucentCubes => "cubes",
            Self::WholeCubeQuestionMarks => "whole_q",
            Self::VisiblePartsQuestionMarks => "visible_q",
            Self::FogOfWar => "fog",
        }
    }

    pub fn from_config_key(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "off" | "none" | "0" | "false" => Some(Self::Off),
            "cubes" | "cube" => Some(Self::TranslucentCubes),
            "whole_q" | "whole" | "1" | "true" => Some(Self::WholeCubeQuestionMarks),
            "visible_q" | "visible" => Some(Self::VisiblePartsQuestionMarks),
            "fog" | "mist" => Some(Self::FogOfWar),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Gaia3DSettings {
    /// Optional heliocentric Sun distance slice (`false` = continuous Full Milky Way with no hard outer wall).
    pub use_dist_cutoff: bool,
    /// Minimum heliocentric distance from Solar System (parsecs) when `use_dist_cutoff` is enabled.
    pub min_dist_pc: f32,
    /// Maximum heliocentric distance from Solar System (parsecs) when `use_dist_cutoff` is enabled.
    pub max_dist_pc: f32,
    /// Optional spherical cutoff around current 3D orbit pivot (isolates a single cluster in 3D!).
    pub use_focus_cutoff: bool,
    pub focus_radius_pc: f32,
    /// Maximum allowed relative parallax error (%, e.g. 20.0 = SNR >= 5, 2.0 = SNR >= 50).
    pub max_plx_rel_err_pct: f32,
    /// How to render radial parallax uncertainty bars along the Solar System -> Star sightline.
    pub error_bar_mode: ErrorBarMode,
    /// Sigma multiplier for radial parallax error bars (1.0 = 1σ, 2.0 = 2σ, 3.0 = 3σ).
    pub error_bar_sigma: f32,
    /// Optional experiment: add independent Gaussian random offsets on the two axes perpendicular
    /// to the Sun->Star line with std = 1σ radial parallax uncertainty (tests if cluster stretchiness is purely parallax error!).
    pub transverse_jitter_experiment: bool,
    /// Multiplier for the transverse jitter experiment (1.0 = exact match to 1σ radial uncertainty).
    pub transverse_jitter_scale: f32,
    /// Deterministic PRNG seed for the transverse jitter realization (click Reseed to redraw).
    pub transverse_jitter_seed: u64,
    /// Show distances in light-years as primary unit instead of parsecs.
    pub use_light_years: bool,
    /// When true, uses physically grounded exponential flux (`10^-0.4m`) with a true limiting magnitude
    /// cutoff (`m_lim = 6.5 + 0.753 * exposure_ev`) and NO artificial floor lifting dim stars.
    pub realistic_photometry: bool,
    /// True photographic exposure in EV stops for Realistic Night-Sky mode (`0.0 EV` ≈ dark-sky naked eye `m_lim = 6.5`).
    pub exposure_ev: f32,
    /// CIE ocular veiling glare scatter multiplier (`1.0` = ~18% dark-adapted eye scatter; `0.0` = no glare veil).
    pub cie_glare_strength: f32,
    pub brightness: f32,
    pub star_size: f32,
    /// Apparent magnitude visibility cutoff from the 3D camera in Data Viz mode (drives both rendering & 3D cell streaming).
    pub viz_mag_limit: f32,
    pub show_landmarks: bool,
    /// When true, only Solar System + M7 (and any explicitly selected landmark) are labeled (zero clutter).
    pub minimal_landmarks: bool,
    pub show_constellations: bool,
    pub always_show_sun: bool,
    pub show_galactic_grid: bool,
    pub show_cutoff_rings: bool,
    pub show_m7_guide: bool,
    /// Lazily stream & permanently cache 40 pc Gaia DR3 3D voxels visible around the camera (up to 4 concurrent TAP workers).
    pub stream_visible_cells: bool,
    /// Visual style for marking unloaded visible 40 pc voxels where faint stars (`G >= 8.2`) are missing.
    pub missing_viz_mode: MissingDataVizMode,
    /// Opacity multiplier for the missing-data visualization overlay (`0.2..=2.0`, default `1.0`).
    pub missing_viz_opacity: f32,
}

impl Default for Gaia3DSettings {
    fn default() -> Self {
        Self {
            use_dist_cutoff: false,
            min_dist_pc: 0.0,
            max_dist_pc: 500.0,
            use_focus_cutoff: false,
            focus_radius_pc: 40.0,
            max_plx_rel_err_pct: 20.0,
            error_bar_mode: ErrorBarMode::HoverOnly,
            error_bar_sigma: 1.0,
            transverse_jitter_experiment: false,
            transverse_jitter_scale: 1.0,
            transverse_jitter_seed: 1,
            use_light_years: false,
            realistic_photometry: false,
            exposure_ev: 0.0,
            cie_glare_strength: 1.0,
            brightness: 1.05,
            star_size: 1.0,
            viz_mag_limit: 11.0,
            show_landmarks: true,
            minimal_landmarks: false,
            show_constellations: false,
            always_show_sun: true,
            show_galactic_grid: true,
            show_cutoff_rings: true,
            show_m7_guide: true,
            stream_visible_cells: true,
            missing_viz_mode: MissingDataVizMode::VisiblePartsQuestionMarks,
            missing_viz_opacity: 1.0,
        }
    }
}

impl Gaia3DSettings {
    #[inline]
    pub fn star_passes_cutoff(&self, star: &Star3D, pivot: Vec3) -> bool {
        if self.use_dist_cutoff && (star.dist_pc < self.min_dist_pc || star.dist_pc > self.max_dist_pc) {
            return false;
        }
        if self.max_plx_rel_err_pct < 19.95 && star.plx_err_mas > 0.0 {
            if star.parallax_rel_err() * 100.0 > self.max_plx_rel_err_pct {
                return false;
            }
        }
        if self.use_focus_cutoff {
            let dx = star.x - pivot.x as f32;
            let dy = star.y - pivot.y as f32;
            let dz = star.z - pivot.z as f32;
            let r2 = self.focus_radius_pc * self.focus_radius_pc;
            if dx * dx + dy * dy + dz * dz > r2 {
                return false;
            }
        }
        true
    }

    /// True naked-eye / camera limiting magnitude in Realistic Night-Sky mode (`+1 EV` = `+0.753 mag`).
    #[inline]
    pub fn limiting_mag(&self) -> f32 {
        6.5 + self.exposure_ev * 0.752575
    }

    pub fn format_dist(&self, pc: f64) -> String {
        if self.use_light_years {
            let ly = pc * PC_TO_LY;
            if ly >= 100.0 {
                format!("{:.0} ly", ly)
            } else {
                format!("{:.1} ly", ly)
            }
        } else if pc >= 100.0 {
            format!("{:.0} pc", pc)
        } else {
            format!("{:.1} pc", pc)
        }
    }
}

struct FetchResult {
    key: String,
    label: String,
    result: Result<Vec<Star3D>, String>,
}

#[derive(Debug, Default)]
pub struct Gaia3DFrameStats {
    pub stars_total: usize,
    pub stars_in_cutoff: usize,
    pub stars_drawn: usize,
    pub landmarks_drawn: usize,
    pub unloaded_blocks_visible: usize,
    pub hovered_star: Option<Star3D>,
    pub clickable_landmarks: Vec<(usize, egui::Rect)>,
}

/// Active 3D Gaia spatial cache backend (live-switchable in the 3D Catalogs panel for A/B comparison).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheBackend3D {
    /// Phase 3: Direct straight-to-HEALPix 3D frustum culling, streaming & rendering from `hpx_tiered/`
    /// (zero Cartesian `.bin` materialization, zero boundary over-fetching).
    DirectHpx,
    /// Option-A scale-invariant M_G tiered Cartesian octree (`T0..T5`: `640..20 pc`, `1.5 mag` steps).
    TieredMg,
    /// Legacy untiered `40 pc` Cartesian cache (`data/gaia3d/cells/c40_*.bin`, `115 pc` bubble).
    Legacy40pc,
}

impl CacheBackend3D {
    pub fn cli_name(self) -> &'static str {
        match self {
            CacheBackend3D::DirectHpx => "hpx",
            CacheBackend3D::TieredMg => "tiered",
            CacheBackend3D::Legacy40pc => "legacy",
        }
    }

    pub fn from_cli_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "hpx" | "direct" | "direct_hpx" | "healpix" => Some(CacheBackend3D::DirectHpx),
            "tiered" | "mg" | "new" | "cart" => Some(CacheBackend3D::TieredMg),
            "legacy" | "old" | "40pc" => Some(CacheBackend3D::Legacy40pc),
            _ => None,
        }
    }
}

pub struct Gaia3DState {
    pub cache_dir: PathBuf,
    pub cache_backend: CacheBackend3D,
    pub camera: Camera3D,
    pub animation: Option<Camera3DAnimation>,
    pub settings: Gaia3DSettings,
    pub landmarks: Vec<Landmark3D>,
    pub constellations: Vec<Constellation>,
    pub selected_landmark: Option<usize>,
    /// Star pinned by clicking in 3D view (for easy inspection & clipboard copy).
    pub selected_star: Option<Star3D>,

    /// Loaded star buckets keyed by dataset ID (`"curated"`, `"allsky"`, `"local"`, `"cell_*"`, ...).
    pub datasets: HashMap<String, Vec<Star3D>>,
    /// Flattened array for blazing-fast inner-loop rendering.
    pub stars: Vec<Star3D>,
    /// Bright Hipparcos stars (V < 5.0) verified missing from Gaia DR3, ready for 2D Gaia sky-map patching.
    pub missing_bright_2d: Vec<BrightStar2D>,
    /// Count of deduplicated Hipparcos bright stars actively patching Gaia DR3 saturation holes.
    pub hipparcos_patched_count: usize,
    pub loading_keys: HashSet<String>,
    pub failed_messages: HashMap<String, String>,
    pub initialized: bool,
    bright_patch_requested: bool,

    // Phase-2 Curved HEALPix L1 -> Bit-Exact M_G Tiered Cartesian Octree streamer (T0..T5: 640..20 pc cubes)
    pub offline_mode: bool,
    last_cam_sig: (f64, f64, f64, f64, f64, f64),
    last_cam_move_time: f64,
    /// Queued single-pass multi-tier HEALPix band jobs waiting to fetch (0% waste, unconditional TAP/async!).
    pub hpx_queue: Vec<HpxBandJob>,
    /// Unloaded visible tiered cubes in the current viewport (`(cell, is_currently_fetching)`), updated every frame!
    pub unloaded_visible_cells: Vec<(TieredCellKey, bool)>,
    pub hpx_jobs_in_flight: HashSet<HpxBandJob>,
    last_cell_launch_time: f64,
    hpx_failed_until: HashMap<HpxBandJob, f64>,
    cached_empty_cells: HashSet<TieredCellKey>,
    /// In-memory index of materialized `data/gaia3d/tiered_cells/t{tier}_{ix}_{iy}_{iz}.bin` files on disk.
    known_disk_cells: HashSet<TieredCellKey>,
    /// In-memory index of curved L1 `data/gaia3d/hpx_tiered/*.bin` and `*.split` files on disk.
    known_hpx_chunks: HashSet<HpxTieredKey>,
    known_hpx_splits: HashSet<HpxTieredKey>,
    /// Warm RAM cache of recently loaded curved HEALPix L1 chunks so materializing 50 neighboring cubes is instant.
    hpx_chunk_ram: HashMap<HpxTieredKey, Vec<Star3D>>,
    pub tiered_loaded_per_tier: [usize; NUM_TIERS as usize],
    pub cells_loaded_count: usize,
    pub cells_materialized_from_hpx: usize,
    pub hpx_chunks_net_fetched: usize,
    pub hpx_rows_downloaded: usize,

    // Phase-3 Direct Straight-to-HEALPix 3D backend (zero Cartesian materialization, shares `hpx_tiered/` L1!)
    pub direct_hpx_unloaded_visible: Vec<(HpxTieredKey, bool)>,
    direct_hpx_cached_empty: HashSet<HpxTieredKey>,
    pub direct_hpx_loaded_per_tier: [usize; NUM_TIERS as usize],
    pub direct_hpx_loaded_count: usize,

    // Legacy 40 pc Cartesian cache backend (kept warm alongside TieredMg for 1-click A/B comparison!)
    pub legacy_cell_queue: Vec<CellKey>,
    pub legacy_unloaded_visible: Vec<(CellKey, bool)>,
    pub legacy_batches_in_flight: HashSet<BatchKey>,
    legacy_failed_until: HashMap<BatchKey, f64>,
    legacy_truncated_batches: HashSet<BatchKey>,
    legacy_cached_empty: HashSet<CellKey>,
    legacy_known_disk_cells: HashSet<CellKey>,
    pub legacy_inner_shell_done: bool,
    pub legacy_mid_shell_done: bool,
    pub legacy_cells_loaded_count: usize,

    pub last_stats: Gaia3DFrameStats,

    star_sprite: Option<egui::TextureHandle>,
    hdr_buf: Vec<f32>,
    hdr_dims: (usize, usize),
    hdr_tex: Option<egui::TextureHandle>,
    tx: Sender<FetchResult>,
    rx: Receiver<FetchResult>,
    hpx_tx: Sender<HpxBandFetchMsg>,
    hpx_rx: Receiver<HpxBandFetchMsg>,
    batch_tx: Sender<BatchFetchMsg>,
    batch_rx: Receiver<BatchFetchMsg>,
    egui_ctx: Option<egui::Context>,
}

impl Gaia3DState {
    pub fn new(data_root: &Path, egui_ctx: Option<egui::Context>) -> Self {
        let (tx, rx) = unbounded();
        let (hpx_tx, hpx_rx) = unbounded();
        let (batch_tx, batch_rx) = unbounded();
        let landmarks = all_3d_landmarks();
        let constellations = all_constellations();
        let sun_idx = landmarks.iter().position(|l| l.id == "solar_system");
        let mut datasets = HashMap::new();
        datasets.insert("curated".to_string(), curated_bright_stars());

        let cache_dir = data_root.join("gaia3d");
        init_esa_auth_from_env_or_disk(&cache_dir);
        init_tap_query_log(&cache_dir);
        let mut known_disk_cells = HashSet::new();
        if let Ok(entries) = fs::read_dir(cache_dir.join("tiered_cells")) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str() {
                    if let Some(ck) = TieredCellKey::from_cache_filename(name) {
                        known_disk_cells.insert(ck);
                    }
                }
            }
        }
        let mut known_hpx_chunks = HashSet::new();
        let mut known_hpx_splits = HashSet::new();
        if let Ok(entries) = fs::read_dir(cache_dir.join("hpx_tiered")) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str() {
                    if let Some((hk, is_split)) = HpxTieredKey::from_filename(name) {
                        if is_split {
                            known_hpx_splits.insert(hk);
                        } else {
                            known_hpx_chunks.insert(hk);
                        }
                    }
                }
            }
        }
        let mut legacy_known_disk_cells = HashSet::new();
        if let Ok(entries) = fs::read_dir(cache_dir.join("cells")) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str() {
                    if let Some(ck) = CellKey::from_cache_filename(name) {
                        legacy_known_disk_cells.insert(ck);
                    }
                }
            }
        }
        let legacy_inner_shell_done = cache_dir.join("cells").join(".inner_shell_220.done").exists();
        let legacy_mid_shell_done = cache_dir.join("cells").join(".mid_shell_295.done").exists();

        let mut s = Self {
            cache_dir,
            cache_backend: CacheBackend3D::TieredMg,
            camera: Camera3D::default(),
            animation: None,
            settings: Gaia3DSettings::default(),
            landmarks,
            constellations,
            selected_landmark: sun_idx,
            selected_star: None,
            datasets,
            stars: Vec::new(),
            missing_bright_2d: Vec::new(),
            hipparcos_patched_count: 0,
            loading_keys: HashSet::new(),
            failed_messages: HashMap::new(),
            initialized: false,
            bright_patch_requested: false,
            offline_mode: false,
            last_cam_sig: (f64::NAN, 0.0, 0.0, 0.0, 0.0, 0.0),
            last_cam_move_time: -10.0,
            hpx_queue: Vec::new(),
            unloaded_visible_cells: Vec::new(),
            hpx_jobs_in_flight: HashSet::new(),
            last_cell_launch_time: -10.0,
            hpx_failed_until: HashMap::new(),
            cached_empty_cells: HashSet::new(),
            known_disk_cells,
            known_hpx_chunks,
            known_hpx_splits,
            hpx_chunk_ram: HashMap::new(),
            tiered_loaded_per_tier: [0; NUM_TIERS as usize],
            cells_loaded_count: 0,
            cells_materialized_from_hpx: 0,
            hpx_chunks_net_fetched: 0,
            hpx_rows_downloaded: 0,
            direct_hpx_unloaded_visible: Vec::new(),
            direct_hpx_cached_empty: HashSet::new(),
            direct_hpx_loaded_per_tier: [0; NUM_TIERS as usize],
            direct_hpx_loaded_count: 0,
            legacy_cell_queue: Vec::new(),
            legacy_unloaded_visible: Vec::new(),
            legacy_batches_in_flight: HashSet::new(),
            legacy_failed_until: HashMap::new(),
            legacy_truncated_batches: HashSet::new(),
            legacy_cached_empty: HashSet::new(),
            legacy_known_disk_cells,
            legacy_inner_shell_done,
            legacy_mid_shell_done,
            legacy_cells_loaded_count: 0,
            last_stats: Gaia3DFrameStats::default(),
            star_sprite: None,
            hdr_buf: Vec::new(),
            hdr_dims: (0, 0),
            hdr_tex: None,
            tx,
            rx,
            hpx_tx,
            hpx_rx,
            batch_tx,
            batch_rx,
            egui_ctx,
        };
        s.rebuild_flat_stars();
        s
    }

    /// Lightweight startup loader for 2D Gaia bright-star patching (`allsky` + `hipparcos`).
    /// Instant (<5 ms) when binary caches already exist on disk!
    pub fn ensure_bright_patch_loaded(&mut self) {
        if self.bright_patch_requested {
            return;
        }
        self.bright_patch_requested = true;
        self.request_job("allsky", CatalogJobKind::AllSkyBright);
        self.request_job("hipparcos", CatalogJobKind::HipparcosBright);
    }

    /// Ensure the default real Gaia DR3 + Hipparcos 3D base datasets are loaded from disk cache or streamed.
    pub fn ensure_default_loaded(&mut self) {
        if self.initialized {
            return;
        }
        self.initialized = true;
        self.bright_patch_requested = true;
        self.request_job("allsky", CatalogJobKind::AllSkyBright);
        self.request_job("hipparcos", CatalogJobKind::HipparcosBright);
        self.request_job("local", CatalogJobKind::SolarNeighborhood);
    }

    pub fn retry_failed(&mut self) {
        self.failed_messages.clear();
        self.hpx_failed_until.clear();
        self.legacy_failed_until.clear();
        self.initialized = false;
        self.ensure_default_loaded();
    }

    pub fn hpx_disk_cached_chunks_count(&self) -> usize {
        self.known_hpx_chunks.len()
    }

    fn is_hpx_chunk_ready(&self, key: HpxTieredKey) -> bool {
        if self.known_hpx_chunks.contains(&key) {
            return true;
        }
        if self.known_hpx_splits.contains(&key) {
            return key.children().into_iter().all(|c| self.is_hpx_chunk_ready(c));
        }
        false
    }

    fn load_hpx_chunk_cached(&mut self, key: HpxTieredKey) -> Option<Vec<Star3D>> {
        if let Some(v) = self.hpx_chunk_ram.get(&key) {
            return Some(v.clone());
        }
        if let Ok(stars) = load_hpx_tiered_chunk_from_disk(&self.cache_dir, key) {
            if self.hpx_chunk_ram.len() >= 64 {
                if let Some(evict) = self.hpx_chunk_ram.keys().next().copied() {
                    self.hpx_chunk_ram.remove(&evict);
                }
            }
            self.hpx_chunk_ram.insert(key, stars.clone());
            return Some(stars);
        }
        None
    }

    /// Instantly switch between the new Tiered M_G octree (`tiered_cells/`) and Legacy 40 pc cache (`cells/`).
    pub fn set_cache_backend(&mut self, backend: CacheBackend3D) {
        if self.cache_backend == backend {
            return;
        }
        self.cache_backend = backend;
        self.last_cam_sig.0 = f64::NAN;
        self.rebuild_flat_stars();
        if let Some(ctx) = &self.egui_ctx {
            ctx.request_repaint();
        }
    }

    /// Active backend's permanently cached cube/brick count on disk.
    pub fn disk_cached_cells_count(&self) -> usize {
        match self.cache_backend {
            CacheBackend3D::DirectHpx => self.known_hpx_chunks.len(),
            CacheBackend3D::TieredMg => self.known_disk_cells.len(),
            CacheBackend3D::Legacy40pc => self.legacy_known_disk_cells.len(),
        }
    }

    pub fn active_ram_loaded_count(&self) -> usize {
        match self.cache_backend {
            CacheBackend3D::DirectHpx => self.direct_hpx_loaded_count,
            CacheBackend3D::TieredMg => self.cells_loaded_count,
            CacheBackend3D::Legacy40pc => self.legacy_cells_loaded_count,
        }
    }

    pub fn active_unloaded_count(&self) -> usize {
        match self.cache_backend {
            CacheBackend3D::DirectHpx => self.direct_hpx_unloaded_visible.len(),
            CacheBackend3D::TieredMg => self.unloaded_visible_cells.len(),
            CacheBackend3D::Legacy40pc => self.legacy_unloaded_visible.len(),
        }
    }

    pub fn active_streaming_unloaded_count(&self) -> usize {
        match self.cache_backend {
            CacheBackend3D::DirectHpx => self
                .direct_hpx_unloaded_visible
                .iter()
                .filter(|(_, inf)| *inf)
                .count(),
            CacheBackend3D::TieredMg => self
                .unloaded_visible_cells
                .iter()
                .filter(|(_, inf)| *inf)
                .count(),
            CacheBackend3D::Legacy40pc => self
                .legacy_unloaded_visible
                .iter()
                .filter(|(_, inf)| *inf)
                .count(),
        }
    }

    pub fn active_queue_len(&self) -> usize {
        match self.cache_backend {
            CacheBackend3D::DirectHpx | CacheBackend3D::TieredMg => self.hpx_queue.len(),
            CacheBackend3D::Legacy40pc => self.legacy_cell_queue.len(),
        }
    }

    /// Active network fetch jobs currently running for the selected backend.
    pub fn active_tiered_jobs_count(&self) -> usize {
        match self.cache_backend {
            CacheBackend3D::DirectHpx | CacheBackend3D::TieredMg => self.hpx_jobs_in_flight.len(),
            CacheBackend3D::Legacy40pc => self.legacy_batches_in_flight.len(),
        }
    }

    /// Total cubes/chunks covered by all in-flight jobs of the selected backend.
    pub fn in_flight_leaf_cells(&self) -> usize {
        match self.cache_backend {
            CacheBackend3D::DirectHpx | CacheBackend3D::TieredMg => self.hpx_jobs_in_flight.len(),
            CacheBackend3D::Legacy40pc => self
                .legacy_batches_in_flight
                .iter()
                .map(|b| b.leaf_count())
                .sum(),
        }
    }

    pub fn set_offline_mode(&mut self, offline: bool) {
        self.offline_mode = offline;
        if offline {
            self.hpx_queue.clear();
            self.legacy_cell_queue.clear();
        }
    }

    /// Legacy 40 pc streaming bubble parameters (`(r_eye, r_pivot, pivot_weight)`), used ONLY when
    /// `cache_backend == CacheBackend3D::Legacy40pc`.
    pub fn legacy_streaming_bubble_radii(&self) -> (f64, f64, f64) {
        let r_eye = 115.0_f64;
        let t_piv = ((360.0 - self.camera.distance) / (360.0 - 260.0)).clamp(0.0, 1.0);
        let pivot_weight = t_piv * t_piv * (3.0 - 2.0 * t_piv);
        let r_pivot = if self.settings.use_focus_cutoff {
            (self.settings.focus_radius_pc as f64 + CELL_HALF_PC).min(125.0)
        } else {
            (self.camera.distance * 0.65).clamp(55.0, 125.0)
        };
        (r_eye, r_pivot, pivot_weight)
    }

    fn choose_legacy_batch_for_cell(&self, cell: CellKey, now: f64) -> Option<BatchKey> {
        if !self.legacy_inner_shell_done && BatchKey::cell_fits_inner_shell(cell) {
            let shell = BatchKey::inner_shell();
            let ok = !self.legacy_truncated_batches.contains(&shell)
                && !self.legacy_failed_until.get(&shell).is_some_and(|&u| now < u)
                && !self.legacy_batches_in_flight.iter().any(|&inf| inf.overlaps(shell));
            if ok {
                let mut uncached = 0usize;
                for c in BatchKey::inner_shell_cells() {
                    if !self.legacy_cached_empty.contains(&c)
                        && !self.datasets.contains_key(&c.dataset_key())
                        && !self.legacy_known_disk_cells.contains(&c)
                    {
                        uncached += 1;
                        if uncached >= 4 {
                            return Some(shell);
                        }
                    }
                }
            }
        }
        if !self.legacy_mid_shell_done && BatchKey::cell_fits_mid_shell(cell) {
            let shell = BatchKey::mid_shell();
            let ok = !self.legacy_truncated_batches.contains(&shell)
                && !self.legacy_failed_until.get(&shell).is_some_and(|&u| now < u)
                && !self.legacy_batches_in_flight.iter().any(|&inf| inf.overlaps(shell));
            if ok {
                let mut uncached = 0usize;
                for c in BatchKey::mid_shell_cells() {
                    if !self.legacy_cached_empty.contains(&c)
                        && !self.datasets.contains_key(&c.dataset_key())
                        && !self.legacy_known_disk_cells.contains(&c)
                    {
                        uncached += 1;
                        if uncached >= 12 {
                            return Some(shell);
                        }
                    }
                }
            }
        }
        for &span in &[8_i32, 4, 2, 1] {
            let b = BatchKey::enclosing(cell, span);
            if b.tap_bounding_query().is_none()
                || self.legacy_truncated_batches.contains(&b)
                || self.legacy_failed_until.get(&b).is_some_and(|&u| now < u)
                || self.legacy_batches_in_flight.iter().any(|&inf| inf.overlaps(b))
            {
                continue;
            }
            if span > 1 {
                let min_uncached = match span {
                    8 => 24,
                    4 => 6,
                    _ => 2,
                };
                let mut uncached = 0usize;
                for child in b.child_cells() {
                    if self.legacy_cached_empty.contains(&child)
                        || self.datasets.contains_key(&child.dataset_key())
                        || self.legacy_known_disk_cells.contains(&child)
                    {
                        continue;
                    }
                    uncached += 1;
                    if uncached >= min_uncached {
                        break;
                    }
                }
                if uncached < min_uncached {
                    continue;
                }
            }
            return Some(b);
        }
        None
    }

    fn launch_legacy_batch(&mut self, batch: BatchKey) {
        if self.offline_mode {
            return;
        }
        self.legacy_batches_in_flight.insert(batch);
        self.failed_messages.remove(&batch.display_label());
        let cache_dir = self.cache_dir.clone();
        let tx = self.batch_tx.clone();
        let ctx = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let res = fetch_spatial_batch(&cache_dir, batch).map_err(|e| e.to_string());
            let _ = tx.send(BatchFetchMsg { batch, result: res });
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
    }

    fn launch_hpx_band_job(&mut self, job: HpxBandJob) {
        if self.offline_mode {
            return;
        }
        self.hpx_jobs_in_flight.insert(job);
        self.failed_messages.remove(&job.display_label());
        let cache_dir = self.cache_dir.clone();
        let tx = self.hpx_tx.clone();
        let ctx = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let res = fetch_hpx_band_for_app(&cache_dir, job).map_err(|e| e.to_string());
            let _ = tx.send(HpxBandFetchMsg { job, result: res });
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
    }

    /// Dispatch per-frame streaming & unloaded-cube tracking to the selected 3D cache backend.
    pub fn update_visible_cell_streaming(&mut self, rect: egui::Rect, now: f64) {
        if !self.initialized {
            self.hpx_queue.clear();
            self.unloaded_visible_cells.clear();
            self.direct_hpx_unloaded_visible.clear();
            self.legacy_cell_queue.clear();
            self.legacy_unloaded_visible.clear();
            return;
        }
        match self.cache_backend {
            CacheBackend3D::DirectHpx => {
                self.unloaded_visible_cells.clear();
                self.legacy_cell_queue.clear();
                self.legacy_unloaded_visible.clear();
                self.update_direct_hpx_streaming(rect, now);
            }
            CacheBackend3D::TieredMg => {
                self.direct_hpx_unloaded_visible.clear();
                self.legacy_cell_queue.clear();
                self.legacy_unloaded_visible.clear();
                self.update_tiered_cell_streaming(rect, now);
            }
            CacheBackend3D::Legacy40pc => {
                self.hpx_queue.clear();
                self.unloaded_visible_cells.clear();
                self.direct_hpx_unloaded_visible.clear();
                self.update_legacy_cell_streaming(rect, now);
            }
        }
    }

    /// Top-down hierarchical HEALPix frustum traversal (`order = 0` -> `target_order` + `.split` subdivisions)
    /// returning all visible, magnitude-relevant curved bricks `(priority_score, HpxTieredKey)` not yet in RAM.
    fn collect_visible_direct_hpx_leaves(
        &self,
        view: &View3D,
        vis_lim: f64,
        pivot: Vec3,
    ) -> Vec<(f64, HpxTieredKey)> {
        let eye = view.eye;
        let r_eye = eye.norm();
        let r_piv = pivot.norm();
        let (min_d, max_d) = if self.settings.use_dist_cutoff {
            (
                self.settings.min_dist_pc as f64,
                self.settings.max_dist_pc as f64,
            )
        } else {
            (0.0, CELL_MAX_CENTER_DIST_PC + 3_000.0)
        };
        let use_focus = self.settings.use_focus_cutoff;
        let focus_r = self.settings.focus_radius_pc as f64;

        let mut ranked: Vec<(f64, HpxTieredKey)> = Vec::new();

        for tier in 0..NUM_TIERS {
            let spec = tier_spec(tier);
            let phys_r = match spec.mg_lo {
                Some(m_lo) => 10.0_f64.powf((vis_lim - m_lo + 5.0) / 5.0),
                None => CELL_MAX_CENTER_DIST_PC + 2_500.0,
            };
            if phys_r < 0.05 {
                continue;
            }

            for shell in 0..NUM_SHELLS {
                let Some((d_near, d_far)) = effective_radial_bounds(tier, shell) else {
                    continue;
                };
                if d_far < min_d || d_near > max_d {
                    continue;
                }
                let radial_gap = (r_eye - r_eye.clamp(d_near, d_far)).abs();
                if radial_gap > phys_r {
                    continue;
                }
                if use_focus && (r_piv - r_piv.clamp(d_near, d_far)).abs() > focus_r {
                    continue;
                }
                // Shell-level exact G >= 8.2 brightness bound (instantly skips every shell at Earth 0.0 EV!)
                let d_shell_min = radial_gap.max(0.05);
                let max_d_sun_shell = d_far.min(d_shell_min + r_eye).max(d_shell_min);
                let shell_m_g82 =
                    (TIERED_MIN_G as f64) + 5.0 * (d_shell_min / max_d_sun_shell).log10();
                if shell_m_g82 >= vis_lim {
                    continue;
                }

                let target_order = default_order_for_tier_shell(tier, shell);

                // Iterative DFS stack starting from the 12 base order=0 HEALPix diamonds
                let mut stack: Vec<HpxTieredKey> = Vec::with_capacity(32);
                for ipix in 0..12u64 {
                    stack.push(HpxTieredKey {
                        tier,
                        shell,
                        order: 0,
                        ipix,
                    });
                }

                while let Some(node_key) = stack.pop() {
                    let Some(frustum) = HpxFrustum3D::from_key(node_key) else {
                        continue;
                    };
                    if !view.aabb_in_frustum(frustum.aabb) {
                        continue;
                    }
                    if use_focus && frustum.min_dist_to_point(pivot) > focus_r {
                        continue;
                    }
                    let d_cam_near = frustum.min_dist_to_point(eye);
                    if d_cam_near > phys_r {
                        continue;
                    }
                    let m_brightest = frustum.brightest_possible_app_mag_from(eye);
                    if m_brightest >= vis_lim {
                        continue;
                    }

                    let must_subdivide = node_key.order < target_order
                        || (self.known_hpx_splits.contains(&node_key)
                            && node_key.order < MAX_HPX_ORDER);
                    if must_subdivide {
                        for child in node_key.children() {
                            stack.push(child);
                        }
                        continue;
                    }

                    // Leaf curved brick!
                    if self.direct_hpx_cached_empty.contains(&node_key)
                        || self.datasets.contains_key(&node_key.dataset_key())
                    {
                        continue;
                    }
                    let center = frustum.center_pc();
                    let rel = center.sub(eye);
                    let d_eye = rel.norm();
                    let fwd_cos = if d_eye > 1e-3 {
                        rel.dot(view.forward) / d_eye
                    } else {
                        1.0
                    };
                    let behind_penalty = if fwd_cos < 0.0 { 4.0 } else { 0.0 };
                    let center_penalty = (1.0 - fwd_cos.clamp(0.0, 1.0)) * 2.5 + behind_penalty;
                    let score = m_brightest + center_penalty;
                    ranked.push((score, node_key));
                }
            }
        }

        ranked.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        ranked
    }

    /// Phase 3: Direct Straight-to-HEALPix streaming — culls, prioritizes, loads, and fetches
    /// curved 3D HEALPix bricks directly from `data/gaia3d/hpx_tiered/` with ZERO Cartesian
    /// `.bin` materialization and ZERO neighbor over-fetching!
    fn update_direct_hpx_streaming(&mut self, rect: egui::Rect, now: f64) {
        let cam_sig = (
            self.camera.target.x,
            self.camera.target.y,
            self.camera.target.z,
            self.camera.distance,
            self.camera.yaw,
            self.camera.pitch,
        );
        let moved = self.last_cam_sig.0.is_nan()
            || (cam_sig.0 - self.last_cam_sig.0).abs() > 0.25
            || (cam_sig.1 - self.last_cam_sig.1).abs() > 0.25
            || (cam_sig.2 - self.last_cam_sig.2).abs() > 0.25
            || (cam_sig.3 - self.last_cam_sig.3).abs() > 0.25
            || (cam_sig.4 - self.last_cam_sig.4).abs() > 0.005
            || (cam_sig.5 - self.last_cam_sig.5).abs() > 0.005;
        if moved || self.animation.is_some() {
            self.last_cam_sig = cam_sig;
            self.last_cam_move_time = now;
            if !self.offline_mode && self.settings.stream_visible_cells {
                if let Some(ctx) = &self.egui_ctx {
                    ctx.request_repaint_after(Duration::from_millis(400));
                }
            }
        }

        let idle_s = now - self.last_cam_move_time;
        let view = self.camera.build_view(rect);
        let pivot = self.camera.target;
        let vis_lim: f64 = if self.settings.realistic_photometry {
            self.settings.limiting_mag() as f64 + 0.50
        } else {
            self.settings.viz_mag_limit as f64 + 0.70
        };

        let ranked = self.collect_visible_direct_hpx_leaves(&view, vis_lim, pivot);

        // 1) Immediately load cached curved HEALPix chunks from RAM/disk into `self.datasets["hpx_*"]`
        //    (works even OFFLINE, zero Cartesian materialization!).
        let mut disk_loaded = 0usize;
        let mut hpx_needed: Vec<HpxBandJob> = Vec::new();
        let mut hpx_needed_set: HashSet<HpxBandJob> = HashSet::new();
        let mut unloaded_vis: Vec<(HpxTieredKey, bool)> = Vec::new();

        for &(_, hk) in &ranked {
            if self.known_hpx_chunks.contains(&hk) {
                if disk_loaded < 48 {
                    let loaded = if let Some(ram_stars) = self.hpx_chunk_ram.get(&hk) {
                        Ok(ram_stars.clone())
                    } else {
                        load_stars_cache(&hk.bin_path(&self.cache_dir))
                    };
                    match loaded {
                        Ok(stars) => {
                            self.direct_hpx_loaded_count += 1;
                            self.direct_hpx_loaded_per_tier[hk.tier as usize] += 1;
                            if stars.is_empty() {
                                self.direct_hpx_cached_empty.insert(hk);
                            } else {
                                self.datasets.insert(hk.dataset_key(), stars);
                            }
                            disk_loaded += 1;
                            continue;
                        }
                        Err(_) => {
                            self.known_hpx_chunks.remove(&hk);
                        }
                    }
                } else {
                    unloaded_vis.push((hk, true));
                    continue;
                }
            }

            let bjob = HpxBandJob::for_chunk(hk);
            let in_flight = self.hpx_jobs_in_flight.contains(&bjob);
            unloaded_vis.push((hk, in_flight));
            if !in_flight && hpx_needed_set.insert(bjob) {
                hpx_needed.push(bjob);
            }
        }

        if disk_loaded > 0 {
            self.rebuild_flat_stars();
            if let Some(ctx) = &self.egui_ctx {
                ctx.request_repaint();
            }
        }

        self.direct_hpx_unloaded_visible = unloaded_vis;

        if self.offline_mode || !self.settings.stream_visible_cells || moved || self.animation.is_some()
        {
            self.hpx_queue.clear();
            return;
        }

        self.hpx_queue = hpx_needed;

        // 2) Unconditional ESA TAP/async single-pass multi-tier band fetch:
        //    5 concurrent jobs when signed in to an ESA Gaia account (4 when anonymous)!
        let max_concurrent_jobs: usize = if esa_signed_in_user().is_some() { 5 } else { 4 };
        if !self.hpx_queue.is_empty() && self.hpx_jobs_in_flight.len() < max_concurrent_jobs {
            if idle_s >= 0.35 && (now - self.last_cell_launch_time) >= 0.30 {
                let chosen = self.hpx_queue.iter().copied().find(|&bjob| {
                    !self.hpx_jobs_in_flight.contains(&bjob)
                        && !self.hpx_failed_until.get(&bjob).is_some_and(|&u| now < u)
                });
                if let Some(bjob) = chosen {
                    self.last_cell_launch_time = now;
                    self.launch_hpx_band_job(bjob);
                    self.hpx_queue.retain(|&q| q != bjob);
                    for (hk, inf) in &mut self.direct_hpx_unloaded_visible {
                        if !*inf && HpxBandJob::for_chunk(*hk) == bjob {
                            *inf = true;
                        }
                    }
                    if !self.hpx_queue.is_empty()
                        && self.hpx_jobs_in_flight.len() < max_concurrent_jobs
                    {
                        if let Some(ctx) = &self.egui_ctx {
                            ctx.request_repaint_after(Duration::from_millis(320));
                        }
                    }
                }
            } else if let Some(ctx) = &self.egui_ctx {
                ctx.request_repaint_after(Duration::from_millis(200));
            }
        }
    }

    fn update_legacy_cell_streaming(&mut self, rect: egui::Rect, now: f64) {
        let cam_sig = (
            self.camera.target.x,
            self.camera.target.y,
            self.camera.target.z,
            self.camera.distance,
            self.camera.yaw,
            self.camera.pitch,
        );
        let moved = self.last_cam_sig.0.is_nan()
            || (cam_sig.0 - self.last_cam_sig.0).abs() > 0.25
            || (cam_sig.1 - self.last_cam_sig.1).abs() > 0.25
            || (cam_sig.2 - self.last_cam_sig.2).abs() > 0.25
            || (cam_sig.3 - self.last_cam_sig.3).abs() > 0.25
            || (cam_sig.4 - self.last_cam_sig.4).abs() > 0.005
            || (cam_sig.5 - self.last_cam_sig.5).abs() > 0.005;
        if moved || self.animation.is_some() {
            self.last_cam_sig = cam_sig;
            self.last_cam_move_time = now;
            if !self.offline_mode && self.settings.stream_visible_cells {
                if let Some(ctx) = &self.egui_ctx {
                    ctx.request_repaint_after(Duration::from_millis(400));
                }
            }
        }

        let idle_s = now - self.last_cam_move_time;
        let view = self.camera.build_view(rect);
        let eye = view.eye;
        let pivot = self.camera.target;
        let vis_lim: f64 = if self.settings.realistic_photometry {
            self.settings.limiting_mag() as f64 + 0.50
        } else {
            self.settings.viz_mag_limit as f64 + 0.70
        };
        let (r_eye, r_pivot, pivot_weight) = self.legacy_streaming_bubble_radii();
        let mut candidates: HashSet<CellKey> = HashSet::new();
        let mut add_box = |center: Vec3, radius_pc: f64| {
            let ix0 = ((center.x - radius_pc) / CELL_SIZE_PC).floor() as i32;
            let ix1 = ((center.x + radius_pc) / CELL_SIZE_PC).floor() as i32;
            let iy0 = ((center.y - radius_pc) / CELL_SIZE_PC).floor() as i32;
            let iy1 = ((center.y + radius_pc) / CELL_SIZE_PC).floor() as i32;
            let iz0 = ((center.z - radius_pc) / CELL_SIZE_PC).floor() as i32;
            let iz1 = ((center.z + radius_pc) / CELL_SIZE_PC).floor() as i32;
            for ix in ix0..=ix1 {
                for iy in iy0..=iy1 {
                    for iz in iz0..=iz1 {
                        candidates.insert(CellKey { ix, iy, iz });
                    }
                }
            }
        };
        add_box(eye, r_eye + CELL_CIRCUMRADIUS_PC);
        if pivot_weight > 0.001 {
            add_box(pivot, r_pivot + CELL_CIRCUMRADIUS_PC);
        }

        let (min_d, max_d) = if self.settings.use_dist_cutoff {
            (
                self.settings.min_dist_pc as f64,
                self.settings.max_dist_pc as f64,
            )
        } else {
            (0.0, CELL_MAX_CENTER_DIST_PC + 500.0)
        };
        let focus_r = self.settings.focus_radius_pc as f64;

        let mut ranked: Vec<(f64, CellKey, bool)> = Vec::new();
        for cell in candidates {
            if self.legacy_cached_empty.contains(&cell) || self.datasets.contains_key(&cell.dataset_key()) {
                continue;
            }
            let Some(q) = cell.tap_bounding_query() else {
                continue;
            };
            if q.d_far_pc < min_d || q.d_near_pc > max_d {
                continue;
            }
            let center = cell.center_pc();
            if self.settings.use_focus_cutoff && center.sub(pivot).norm() > focus_r + CELL_CIRCUMRADIUS_PC {
                continue;
            }
            let d_eye = center.sub(eye).norm();
            let d_pivot = center.sub(pivot).norm();
            if d_eye > r_eye + CELL_CIRCUMRADIUS_PC
                && !(pivot_weight > 0.001 && d_pivot <= r_pivot + CELL_CIRCUMRADIUS_PC)
            {
                continue;
            }
            if !view.aabb_in_frustum(cell.bounds_pc()) {
                continue;
            }
            let d_sun = center.norm().max(1.0);
            let d_cam_min = (d_eye - CELL_CIRCUMRADIUS_PC).max(1.0);
            if 8.2 + 5.0 * (d_cam_min / d_sun).log10() >= vis_lim {
                continue;
            }
            let in_flight = self
                .legacy_batches_in_flight
                .iter()
                .any(|&b| b.contains_cell(cell));
            let rel = center.sub(eye);
            let fwd_cos = if d_eye > 1e-3 {
                rel.dot(view.forward) / d_eye
            } else {
                1.0
            };
            ranked.push((d_pivot.min(d_eye) + (1.0 - fwd_cos.clamp(0.0, 1.0)) * 80.0, cell, in_flight));
        }
        ranked.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

        let mut disk_loaded = 0usize;
        let mut net_needed = Vec::new();
        let mut unloaded_vis = Vec::new();
        for &(_, cell, in_flight) in &ranked {
            if self.legacy_known_disk_cells.contains(&cell) {
                if disk_loaded < 32 {
                    match load_stars_cache(&self.cache_dir.join(cell.cache_rel_path())) {
                        Ok(stars) => {
                            self.legacy_cells_loaded_count += 1;
                            if stars.is_empty() {
                                self.legacy_cached_empty.insert(cell);
                            } else {
                                self.datasets.insert(cell.dataset_key(), stars);
                            }
                            disk_loaded += 1;
                        }
                        Err(_) => {
                            self.legacy_known_disk_cells.remove(&cell);
                            unloaded_vis.push((cell, in_flight));
                            if !in_flight {
                                net_needed.push(cell);
                            }
                        }
                    }
                } else {
                    unloaded_vis.push((cell, true));
                }
            } else {
                unloaded_vis.push((cell, in_flight));
                if !in_flight {
                    net_needed.push(cell);
                }
            }
        }
        if disk_loaded > 0 {
            self.rebuild_flat_stars();
            if let Some(ctx) = &self.egui_ctx {
                ctx.request_repaint();
            }
        }
        self.legacy_unloaded_visible = unloaded_vis;
        if self.offline_mode || !self.settings.stream_visible_cells || moved || self.animation.is_some() {
            self.legacy_cell_queue.clear();
            return;
        }
        self.legacy_cell_queue = net_needed;
        const MAX_CONCURRENT_BATCHES: usize = 4;
        if !self.legacy_cell_queue.is_empty()
            && self.legacy_batches_in_flight.len() < MAX_CONCURRENT_BATCHES
        {
            if idle_s >= 0.35 && (now - self.last_cell_launch_time) >= 0.30 {
                if let Some(batch) = self
                    .legacy_cell_queue
                    .iter()
                    .find_map(|&c| self.choose_legacy_batch_for_cell(c, now))
                {
                    self.last_cell_launch_time = now;
                    self.launch_legacy_batch(batch);
                    self.legacy_cell_queue.retain(|&c| !batch.contains_cell(c));
                    for (c, inf) in &mut self.legacy_unloaded_visible {
                        if batch.contains_cell(*c) {
                            *inf = true;
                        }
                    }
                    if !self.legacy_cell_queue.is_empty()
                        && self.legacy_batches_in_flight.len() < MAX_CONCURRENT_BATCHES
                    {
                        if let Some(ctx) = &self.egui_ctx {
                            ctx.request_repaint_after(Duration::from_millis(320));
                        }
                    }
                }
            } else if let Some(ctx) = &self.egui_ctx {
                ctx.request_repaint_after(Duration::from_millis(200));
            }
        }
    }

    fn update_tiered_cell_streaming(&mut self, rect: egui::Rect, now: f64) {

        let cam_sig = (
            self.camera.target.x,
            self.camera.target.y,
            self.camera.target.z,
            self.camera.distance,
            self.camera.yaw,
            self.camera.pitch,
        );
        let moved = self.last_cam_sig.0.is_nan()
            || (cam_sig.0 - self.last_cam_sig.0).abs() > 0.25
            || (cam_sig.1 - self.last_cam_sig.1).abs() > 0.25
            || (cam_sig.2 - self.last_cam_sig.2).abs() > 0.25
            || (cam_sig.3 - self.last_cam_sig.3).abs() > 0.25
            || (cam_sig.4 - self.last_cam_sig.4).abs() > 0.005
            || (cam_sig.5 - self.last_cam_sig.5).abs() > 0.005;
        if moved || self.animation.is_some() {
            self.last_cam_sig = cam_sig;
            self.last_cam_move_time = now;
            if !self.offline_mode && self.settings.stream_visible_cells {
                if let Some(ctx) = &self.egui_ctx {
                    ctx.request_repaint_after(Duration::from_millis(400));
                }
            }
        }

        let idle_s = now - self.last_cam_move_time;
        let view = self.camera.build_view(rect);
        let eye = view.eye;
        let pivot = self.camera.target;

        // Candidate magnitude gate is strictly MORE generous than per-glyph fade-to-zero (`+0.35` / `+0.60`),
        // guaranteeing every `?` / cube fades strictly to alpha=0 before exiting the candidate set!
        let vis_lim: f64 = if self.settings.realistic_photometry {
            self.settings.limiting_mag() as f64 + 0.50
        } else {
            self.settings.viz_mag_limit as f64 + 0.70
        };

        let (min_d, max_d) = if self.settings.use_dist_cutoff {
            (
                self.settings.min_dist_pc as f64,
                self.settings.max_dist_pc as f64,
            )
        } else {
            (0.0, CELL_MAX_CENTER_DIST_PC + 700.0)
        };
        let use_focus = self.settings.use_focus_cutoff;
        let focus_r = self.settings.focus_radius_pc as f64;

        let mut ranked: Vec<(f64, TieredCellKey, bool)> = Vec::new();

        for tier in 0..NUM_TIERS {
            let spec = tier_spec(tier);
            let size = spec.size_pc;

            // Exact physics visibility radius from camera eye for this tier's brightest star M_lo!
            let phys_r = match spec.mg_lo {
                Some(m_lo) => 10.0_f64.powf((vis_lim - m_lo + 5.0) / 5.0),
                None => CELL_MAX_CENTER_DIST_PC,
            };
            // Scale-invariant per-frame box cap (`12*L`, or `14*L` for Tier 0 = 8,960 pc past Sgr A*)
            // keeps enumeration < 0.4 ms/frame even at extreme exposures (m_lim = 13.5).
            let max_scan_r = if tier == 0 { 14.0 * size } else { 12.0 * size };
            let r_eye_tier = phys_r.min(max_scan_r);
            if r_eye_tier < 0.05 {
                continue;
            }

            // Compute tight axis-aligned index bounds intersecting:
            //   1) camera physics sphere (eye ± (r_eye_tier + size)),
            //   2) tier valid Sun-distance sphere (±spec.max_sun_dist_pc),
            //   3) optional Sun-distance cutoff (±max_d) & optional focus sphere (pivot ± focus_r).
            let mut bx0 = (eye.x - r_eye_tier - size).max(-spec.max_sun_dist_pc);
            let mut bx1 = (eye.x + r_eye_tier + size).min(spec.max_sun_dist_pc);
            let mut by0 = (eye.y - r_eye_tier - size).max(-spec.max_sun_dist_pc);
            let mut by1 = (eye.y + r_eye_tier + size).min(spec.max_sun_dist_pc);
            let mut bz0 = (eye.z - r_eye_tier - size).max(-spec.max_sun_dist_pc);
            let mut bz1 = (eye.z + r_eye_tier + size).min(spec.max_sun_dist_pc);
            if self.settings.use_dist_cutoff {
                bx0 = bx0.max(-max_d);
                bx1 = bx1.min(max_d);
                by0 = by0.max(-max_d);
                by1 = by1.min(max_d);
                bz0 = bz0.max(-max_d);
                bz1 = bz1.min(max_d);
            }
            if use_focus {
                bx0 = bx0.max(pivot.x - focus_r);
                bx1 = bx1.min(pivot.x + focus_r);
                by0 = by0.max(pivot.y - focus_r);
                by1 = by1.min(pivot.y + focus_r);
                bz0 = bz0.max(pivot.z - focus_r);
                bz1 = bz1.min(pivot.z + focus_r);
            }
            if bx0 > bx1 || by0 > by1 || bz0 > bz1 {
                continue;
            }

            let ix0 = (bx0 / size).floor() as i32;
            let ix1 = (bx1 / size).floor() as i32;
            let iy0 = (by0 / size).floor() as i32;
            let iy1 = (by1 / size).floor() as i32;
            let iz0 = (bz0 / size).floor() as i32;
            let iz1 = (bz1 / size).floor() as i32;

            for ix in ix0..=ix1 {
                for iy in iy0..=iy1 {
                    for iz in iz0..=iz1 {
                        let cell = TieredCellKey { tier, ix, iy, iz };
                        if self.cached_empty_cells.contains(&cell) {
                            continue;
                        }
                        if self.datasets.contains_key(&cell.dataset_key()) {
                            continue;
                        }
                        let Some(q) = cell.tap_bounding_query() else {
                            continue;
                        };
                        if q.d_far_pc < min_d || q.d_near_pc > max_d {
                            continue;
                        }
                        if use_focus && cell.min_dist_to_point(pivot) > focus_r {
                            continue;
                        }
                        let d_cam_near = cell.min_dist_to_point(eye);
                        if d_cam_near > r_eye_tier {
                            continue;
                        }
                        let bounds = cell.bounds_pc();
                        if !view.aabb_in_frustum(bounds) {
                            continue;
                        }
                        let center = cell.center_pc();

                        // Exact physics brightness gate combining M_lo(tier) AND G >= 8.2!
                        let m_brightest = cell.brightest_possible_app_mag_from(eye);
                        if m_brightest >= vis_lim {
                            continue;
                        }

                        let rel = center.sub(eye);
                        let d_eye = rel.norm();
                        let fwd_cos = if d_eye > 1e-3 {
                            rel.dot(view.forward) / d_eye
                        } else {
                            1.0
                        };
                        // Perceptual priority: cubes squarely in front of the camera near screen center
                        // load BEFORE giant cubes whose centers sit behind/beside the camera!
                        let behind_penalty = if fwd_cos < 0.0 { 4.0 } else { 0.0 };
                        let center_penalty = (1.0 - fwd_cos.clamp(0.0, 1.0)) * 2.5 + behind_penalty;
                        let score = m_brightest + center_penalty;
                        ranked.push((score, cell, false));
                    }
                }
            }
        }

        ranked.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

        // 1) Immediately load disk-cached Cartesian cubes OR materialize straight from already-cached
        //    curved HEALPix L1 chunks (works even OFFLINE, 0 network calls!).
        let mut disk_loaded = 0usize;
        let mut materialized = 0usize;
        let mut hpx_needed: Vec<HpxBandJob> = Vec::new();
        let mut hpx_needed_set: HashSet<HpxBandJob> = HashSet::new();
        let mut unloaded_vis: Vec<(TieredCellKey, bool)> = Vec::new();

        for &(_, cell, _) in &ranked {
            if self.known_disk_cells.contains(&cell) {
                if disk_loaded < 32 {
                    let cache_path = self.cache_dir.join(cell.cache_rel_path());
                    match load_stars_cache(&cache_path) {
                        Ok(stars) => {
                            self.cells_loaded_count += 1;
                            self.tiered_loaded_per_tier[cell.tier as usize] += 1;
                            if stars.is_empty() {
                                self.cached_empty_cells.insert(cell);
                            } else {
                                self.datasets.insert(cell.dataset_key(), stars);
                            }
                            disk_loaded += 1;
                            continue;
                        }
                        Err(_) => {
                            self.known_disk_cells.remove(&cell);
                        }
                    }
                } else {
                    unloaded_vis.push((cell, true));
                    continue;
                }
            }

            let cover = covering_hpx_tiered_chunks_for_cell(cell);
            let all_ready = !cover.is_empty() && cover.iter().all(|&hk| self.is_hpx_chunk_ready(hk));
            if all_ready {
                if materialized < 48 {
                    let mut pool = Vec::new();
                    let mut ok = true;
                    for &hk in &cover {
                        if let Some(chunk_stars) = self.load_hpx_chunk_cached(hk) {
                            pool.extend(chunk_stars);
                        } else {
                            ok = false;
                            break;
                        }
                    }
                    if ok {
                        let stars = filter_stars_for_tiered_cell(cell, pool);
                        let p = self.cache_dir.join(cell.cache_rel_path());
                        let _ = save_stars_cache(&p, &stars);
                        self.known_disk_cells.insert(cell);
                        self.cells_loaded_count += 1;
                        self.cells_materialized_from_hpx += 1;
                        self.tiered_loaded_per_tier[cell.tier as usize] += 1;
                        if stars.is_empty() {
                            self.cached_empty_cells.insert(cell);
                        } else {
                            self.datasets.insert(cell.dataset_key(), stars);
                        }
                        materialized += 1;
                        continue;
                    }
                } else {
                    unloaded_vis.push((cell, true));
                    continue;
                }
            }

            let in_flight = cover
                .iter()
                .any(|&hk| self.hpx_jobs_in_flight.contains(&HpxBandJob::for_chunk(hk)));
            unloaded_vis.push((cell, in_flight));
            for hk in cover {
                if !self.is_hpx_chunk_ready(hk) {
                    let bjob = HpxBandJob::for_chunk(hk);
                    if !self.hpx_jobs_in_flight.contains(&bjob) && hpx_needed_set.insert(bjob) {
                        hpx_needed.push(bjob);
                    }
                }
            }
        }

        if disk_loaded > 0 || materialized > 0 {
            self.rebuild_flat_stars();
            if let Some(ctx) = &self.egui_ctx {
                ctx.request_repaint();
            }
        }

        self.unloaded_visible_cells = unloaded_vis;

        if self.offline_mode || !self.settings.stream_visible_cells || moved || self.animation.is_some()
        {
            self.hpx_queue.clear();
            return;
        }

        self.hpx_queue = hpx_needed;

        // 2) Unconditional ESA TAP/async single-pass multi-tier band fetch:
        //    5 concurrent jobs when signed in to an ESA Gaia account (4 when anonymous)!
        let max_concurrent_jobs: usize = if esa_signed_in_user().is_some() { 5 } else { 4 };
        if !self.hpx_queue.is_empty() && self.hpx_jobs_in_flight.len() < max_concurrent_jobs {
            if idle_s >= 0.35 && (now - self.last_cell_launch_time) >= 0.30 {
                let chosen = self.hpx_queue.iter().copied().find(|&bjob| {
                    !self.hpx_jobs_in_flight.contains(&bjob)
                        && !self.hpx_failed_until.get(&bjob).is_some_and(|&u| now < u)
                });
                if let Some(bjob) = chosen {
                    self.last_cell_launch_time = now;
                    self.launch_hpx_band_job(bjob);
                    self.hpx_queue.retain(|&q| q != bjob);
                    for (c, inf) in &mut self.unloaded_visible_cells {
                        if !*inf
                            && covering_hpx_tiered_chunks_for_cell(*c)
                                .iter()
                                .any(|&hk| HpxBandJob::for_chunk(hk) == bjob)
                        {
                            *inf = true;
                        }
                    }
                    if !self.hpx_queue.is_empty()
                        && self.hpx_jobs_in_flight.len() < max_concurrent_jobs
                    {
                        if let Some(ctx) = &self.egui_ctx {
                            ctx.request_repaint_after(Duration::from_millis(320));
                        }
                    }
                }
            } else if let Some(ctx) = &self.egui_ctx {
                ctx.request_repaint_after(Duration::from_millis(200));
            }
        }
    }

    fn request_job(&mut self, key: &str, job: CatalogJobKind) {
        if self.datasets.contains_key(key) || self.loading_keys.contains(key) {
            return;
        }
        // Fast synchronous load if binary cache already exists on disk!
        let cache_path = self.cache_dir.join(job.cache_filename());
        if cache_path.exists() {
            if let Ok(stars) = load_stars_cache(&cache_path) {
                if !stars.is_empty() {
                    self.datasets.insert(key.to_string(), stars);
                    self.rebuild_flat_stars();
                    return;
                }
            }
        }
        if self.offline_mode {
            return;
        }

        // Otherwise fetch asynchronously from IRSA/ESA Gaia DR3 TAP
        self.loading_keys.insert(key.to_string());
        self.failed_messages.remove(key);
        let key_s = key.to_string();
        let label = job.display_label();
        let cache_dir = self.cache_dir.clone();
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let res = fetch_or_load_gaia3d_job(&cache_dir, &job).map_err(|e| e.to_string());
            let _ = tx.send(FetchResult {
                key: key_s,
                label,
                result: res,
            });
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
    }

    pub fn poll_background(&mut self, now: f64) -> bool {
        let mut changed = false;
        while let Ok(msg) = self.rx.try_recv() {
            self.loading_keys.remove(&msg.key);
            match msg.result {
                Ok(stars) => {
                    self.failed_messages.remove(&msg.key);
                    self.datasets.insert(msg.key, stars);
                    changed = true;
                }
                Err(e) => {
                    self.failed_messages
                        .insert(msg.key, format!("{}: {}", msg.label, e));
                }
            }
        }
        while let Ok(msg) = self.hpx_rx.try_recv() {
            self.hpx_jobs_in_flight.remove(&msg.job);
            let lbl = msg.job.display_label();
            match msg.result {
                Ok((populated_bins, populated_splits, raw_rows)) => {
                    self.failed_messages.remove(&lbl);
                    self.hpx_chunks_net_fetched += populated_bins.len();
                    self.hpx_rows_downloaded += raw_rows;
                    for sk in populated_splits {
                        self.known_hpx_splits.insert(sk);
                    }
                    for (hk, stars) in populated_bins {
                        self.known_hpx_chunks.insert(hk);
                        if self.hpx_chunk_ram.len() >= 96 {
                            if let Some(evict) = self.hpx_chunk_ram.keys().next().copied() {
                                self.hpx_chunk_ram.remove(&evict);
                            }
                        }
                        self.hpx_chunk_ram.insert(hk, stars);
                    }
                    if let Some(ctx) = &self.egui_ctx {
                        ctx.request_repaint();
                    }
                }
                Err(e) => {
                    self.hpx_failed_until.insert(msg.job, now + 45.0);
                    self.failed_messages.insert(lbl.clone(), format!("{}: {}", lbl, e));
                }
            }
        }
        while let Ok(msg) = self.batch_rx.try_recv() {
            self.legacy_batches_in_flight.remove(&msg.batch);
            let lbl = msg.batch.display_label();
            match msg.result {
                Ok(BatchOutcome::TruncatedNeedsSplit) => {
                    self.legacy_truncated_batches.insert(msg.batch);
                    self.failed_messages.remove(&lbl);
                    if let Some(ctx) = &self.egui_ctx {
                        ctx.request_repaint();
                    }
                }
                Ok(BatchOutcome::PopulatedDiskCells(cells)) => {
                    self.failed_messages.remove(&lbl);
                    if msg.batch.is_inner_shell() {
                        self.legacy_inner_shell_done = true;
                    } else if msg.batch.is_mid_shell() {
                        self.legacy_mid_shell_done = true;
                    }
                    for cell in cells {
                        self.legacy_known_disk_cells.insert(cell);
                    }
                    if let Some(ctx) = &self.egui_ctx {
                        ctx.request_repaint();
                    }
                }
                Err(e) => {
                    self.legacy_failed_until.insert(msg.batch, now + 45.0);
                    self.failed_messages.insert(lbl.clone(), format!("{}: {}", lbl, e));
                }
            }
        }
        if changed {
            self.rebuild_flat_stars();
        }
        changed
    }

    pub fn rebuild_flat_stars(&mut self) {
        let total: usize = self.datasets.values().map(|v| v.len()).sum();
        let has_allsky = self.datasets.contains_key("allsky");
        let mut flat = Vec::with_capacity(total);
        // Safety-net Gaia DR3 source_id set (`allsky`, `local`, and `cell_*` are already disjoint by G/parallax/cube)
        let mut seen_gaia_ids: HashSet<u64> = HashSet::with_capacity(total.min(200_000));

        // 1. All-Sky (G < 8.2) & Solar Neighborhood Shell 0 (< 66.7 pc, 8.2 <= G < 12.5)
        for key in ["allsky", "local"] {
            if let Some(v) = self.datasets.get(key) {
                for &s in v {
                    if s.catalog_id == 0 || seen_gaia_ids.insert(s.catalog_id) {
                        flat.push(s);
                    }
                }
            }
        }

        // 2. Lazily streamed 3D spatial cells for the ACTIVE cache backend (`hpx_*` vs `tcell_*` vs `cell_*`)
        let prefix = match self.cache_backend {
            CacheBackend3D::DirectHpx => "hpx_",
            CacheBackend3D::TieredMg => "tcell_",
            CacheBackend3D::Legacy40pc => "cell_",
        };
        let mut cell_keys: Vec<&String> = self
            .datasets
            .keys()
            .filter(|k| k.starts_with(prefix))
            .collect();
        cell_keys.sort();
        for k in cell_keys {
            let v = &self.datasets[k];
            for &s in v {
                if has_allsky && s.g_mag < 8.2 {
                    continue;
                }
                if s.catalog_id == 0 || seen_gaia_ids.insert(s.catalog_id) {
                    flat.push(s);
                }
            }
        }

        // Deduplicate Hipparcos bright stars (or fallback 28-star curated list while Hipparcos loads)
        // strictly against Gaia DR3 `allsky` so Gaia's superior parallax ALWAYS wins when present,
        // and Hipparcos fills EVERY saturated bright star missing from Gaia DR3 (both 3D & 2D!).
        let bright_source: Option<&[Star3D]> = self
            .datasets
            .get("hipparcos")
            .or_else(|| self.datasets.get("curated"))
            .map(|v| v.as_slice());

        let mut missing_2d = Vec::new();
        let mut patched_count = 0usize;

        if let Some(bright) = bright_source {
            // Bucket bright Gaia DR3 stars (G < 6.8) into 181 Galactic-Z latitude strips for O(1) dedup
            let mut gaia_strips: Vec<Vec<(f32, f32, f32, f32)>> = vec![Vec::new(); 181];
            if let Some(allsky) = self.datasets.get("allsky") {
                for s in allsky {
                    if s.g_mag < 6.8 && s.dist_pc > 0.05 {
                        let inv = 1.0 / s.dist_pc;
                        let ux = s.x * inv;
                        let uy = s.y * inv;
                        let uz = s.z * inv;
                        let bin = (((uz + 1.0) * 90.0).floor() as isize).clamp(0, 180) as usize;
                        gaia_strips[bin].push((ux, uy, uz, s.g_mag));
                    }
                }
            }
            // Match within 90 arcsec (0.025 deg, covers 25yr Hipparcos->Gaia proper motion) & similar mag
            let cos_tol: f32 = (0.025_f64.to_radians().cos()) as f32;

            for &hs in bright {
                if hs.dist_pc <= 0.05 {
                    continue;
                }
                let inv = 1.0 / hs.dist_pc;
                let ux = hs.x * inv;
                let uy = hs.y * inv;
                let uz = hs.z * inv;

                let mut in_gaia = false;
                if has_allsky {
                    let bin = (((uz + 1.0) * 90.0).floor() as isize).clamp(0, 180) as usize;
                    let b0 = bin.saturating_sub(1);
                    let b1 = (bin + 1).min(180);
                    'strip_loop: for b in b0..=b1 {
                        for &(gx, gy, gz, gmag) in &gaia_strips[b] {
                            if gmag < hs.g_mag + 2.0 && (ux * gx + uy * gy + uz * gz) >= cos_tol {
                                in_gaia = true;
                                break 'strip_loop;
                            }
                        }
                    }
                }
                if !in_gaia {
                    flat.push(hs);
                    patched_count += 1;
                    // Store ICRS unit vector for 2D Gaia sky-map patching
                    let icrs_u = galactic_to_icrs(Vec3::new(ux as f64, uy as f64, uz as f64)).normalize();
                    missing_2d.push(BrightStar2D {
                        icrs_unit: icrs_u,
                        v_mag: hs.g_mag,
                        color_rgb: hs.color_rgb,
                    });
                }
            }
        }

        // Draw fainter patched stars first, brightest stars (Sirius, Canopus, etc.) on top in 2D
        missing_2d.sort_by(|a, b| {
            b.v_mag
                .partial_cmp(&a.v_mag)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        self.missing_bright_2d = missing_2d;
        self.hipparcos_patched_count = patched_count;
        self.stars = flat;
    }

    pub fn fly_to_landmark(&mut self, idx: usize, now: f64) {
        if let Some(lm) = self.landmarks.get(idx).cloned() {
            self.selected_landmark = Some(idx);
            let pos = lm.pos_pc();
            let dist = lm.ideal_cam_distance();
            // Choose a graceful angled 3/4 view looking slightly down on the Galactic plane
            let yaw = if lm.id == "solar_system" {
                -0.78
            } else {
                // Position camera slightly sunward & to the side so you see depth + Solar System direction
                pos.y.atan2(pos.x) - 0.55
            };
            let pitch = if lm.id == "m7" { 0.32 } else { 0.38 };
            self.animation = Some(Camera3DAnimation::new(
                &self.camera,
                pos,
                dist,
                yaw,
                pitch,
                now,
                1.05,
            ));
        }
    }

    /// Preset 1: Just M7 (Ptolemy's Cluster) — isolated 3D cluster ball, no constellations,
    /// minimal landmarks (only Solar System + M7 + Sun sightline), Data Viz mode so all cluster members shine.
    pub fn apply_preset_just_m7(&mut self, now: f64) {
        if let Some(idx) = self.landmarks.iter().position(|l| l.id == "m7") {
            self.selected_landmark = Some(idx);
            let pos = self.landmarks[idx].pos_pc();
            // Frame M7 cleanly at ~65 pc with an angled view showing its 3D depth & Sunward sightline
            let yaw = pos.y.atan2(pos.x) - 0.85;
            self.animation = Some(Camera3DAnimation::new(
                &self.camera,
                pos,
                65.0,
                yaw,
                0.28,
                now,
                1.0,
            ));
            self.settings.realistic_photometry = false;
            self.settings.show_constellations = false;
            self.settings.show_galactic_grid = false;
            self.settings.show_cutoff_rings = true;
            self.settings.show_m7_guide = true;
            self.settings.show_landmarks = true;
            self.settings.minimal_landmarks = true;
            self.settings.always_show_sun = true;
            self.settings.use_dist_cutoff = false;
            self.settings.use_focus_cutoff = true;
            self.settings.focus_radius_pc = 38.0;
        }
    }

    /// Preset 2: Solar System & Local Neighborhood — full Data Viz 3D star map centered on the Sun (no hard distance wall).
    pub fn apply_preset_solar_neighborhood(&mut self, now: f64) {
        if let Some(sun_idx) = self.landmarks.iter().position(|l| l.id == "solar_system") {
            self.selected_landmark = Some(sun_idx);
        }
        self.animation = Some(Camera3DAnimation::new(
            &self.camera,
            Vec3::new(0.0, 0.0, 0.0),
            240.0,
            -0.78,
            0.42,
            now,
            1.0,
        ));
        self.settings.realistic_photometry = false;
        self.settings.show_constellations = false;
        self.settings.show_galactic_grid = true;
        self.settings.show_cutoff_rings = true;
        self.settings.show_m7_guide = true;
        self.settings.show_landmarks = true;
        self.settings.minimal_landmarks = false;
        self.settings.always_show_sun = true;
        self.settings.use_dist_cutoff = false;
        self.settings.min_dist_pc = 0.0;
        self.settings.max_dist_pc = 500.0;
        self.settings.use_focus_cutoff = false;
    }

    /// Preset 3: View from Earth — placed at the Solar System (0.02 pc) with Realistic Night-Sky
    /// linear HDR photometry (0.0 EV) and a clean unobstructed sky (toggle constellations with `[K]`).
    pub fn apply_preset_view_from_earth(&mut self, now: f64) {
        self.selected_landmark = None;
        self.animation = Some(Camera3DAnimation::new(
            &self.camera,
            Vec3::new(0.0, 0.0, 0.0),
            0.02,
            -0.07,
            0.08,
            now,
            1.0,
        ));
        self.settings.realistic_photometry = true;
        self.settings.exposure_ev = 0.0;
        self.settings.cie_glare_strength = 1.0;
        self.settings.show_constellations = false;
        self.settings.show_galactic_grid = false;
        self.settings.show_cutoff_rings = false;
        self.settings.show_m7_guide = false;
        self.settings.show_landmarks = false;
        self.settings.minimal_landmarks = false;
        self.settings.use_dist_cutoff = false;
        self.settings.min_dist_pc = 0.0;
        self.settings.max_dist_pc = 5000.0;
        self.settings.use_focus_cutoff = false;
    }

    /// One-click preset: fly straight to M7 (Ptolemy's Cluster) and set a clean distance shell around it.
    pub fn focus_and_isolate_m7(&mut self, now: f64, isolate_sphere: bool) {
        if let Some(idx) = self.landmarks.iter().position(|l| l.id == "m7") {
            self.fly_to_landmark(idx, now);
            self.settings.show_m7_guide = true;
            if isolate_sphere {
                self.settings.use_dist_cutoff = false;
                self.settings.use_focus_cutoff = true;
                self.settings.focus_radius_pc = 36.0;
            } else {
                // Heliocentric shell around M7 (245–315 pc) strips Milky Way bulge & foreground!
                self.settings.use_dist_cutoff = true;
                self.settings.min_dist_pc = 245.0;
                self.settings.max_dist_pc = 315.0;
                self.settings.use_focus_cutoff = false;
            }
        }
    }

    /// Build a crisp procedural 64x64 radial star PSF sprite texture once (shared by 3D & 2D bright patch).
    pub fn ensure_star_sprite(&mut self, ctx: &egui::Context) -> egui::TextureId {
        let tex = self.star_sprite.get_or_insert_with(|| {
            let n = 64usize;
            let mut pixels = vec![egui::Color32::TRANSPARENT; n * n];
            let half = (n as f32 - 1.0) * 0.5;
            for y in 0..n {
                for x in 0..n {
                    let dx = (x as f32 - half) / half;
                    let dy = (y as f32 - half) / half;
                    let r2 = dx * dx + dy * dy;
                    if r2 >= 1.0 {
                        continue;
                    }
                    // Hot Airy-like core + soft Gaussian halo
                    let core = (-r2 * 16.0).exp();
                    let halo = (-r2 * 3.8).exp() * 0.42;
                    let falloff = (1.0 - r2).powi(2);
                    let intensity = ((core + halo) * falloff).clamp(0.0, 1.0);
                    let a = (intensity * 255.0).round() as u8;
                    // White tintable sprite with smooth alpha
                    let v = (intensity.powf(0.55) * 255.0).round() as u8;
                    pixels[y * n + x] = egui::Color32::from_rgba_unmultiplied(v, v, v, a);
                }
            }
            let img = egui::ColorImage {
                size: [n, n],
                pixels,
            };
            ctx.load_texture("gaia3d_star_psf", img, egui::TextureOptions::LINEAR)
        });
        tex.id()
    }
}

// =========================================================================
// 3D GAIA STAR MAP RENDERER (60 FPS BATCHED QUAD MESH + CLEAN LANDMARKS)
// =========================================================================

/// Fast deterministic SplitMix64 hash -> two independent standard normal N(0, 1) draws via Box-Muller.
#[inline]
fn deterministic_gaussian_pair(index: u64, seed: u64) -> (f32, f32) {
    #[inline]
    fn splitmix64(mut x: u64) -> u64 {
        x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^ (x >> 31)
    }
    let h1 = splitmix64(index.wrapping_mul(0xD1B5_4A32_D192_ED03) ^ seed);
    let h2 = splitmix64(h1 ^ seed.wrapping_mul(0x94D0_49BB_1331_11EB));
    // Map to (0, 1) strictly away from 0 to avoid ln(0)
    let u1 = (((h1 >> 11) as f64 + 0.5) / ((1u64 << 53) as f64)).clamp(1e-12, 1.0 - 1e-12);
    let u2 = ((h2 >> 11) as f64) / ((1u64 << 53) as f64);
    let r = (-2.0 * u1.ln()).sqrt();
    let theta = 2.0 * PI * u2;
    ((r * theta.cos()) as f32, (r * theta.sin()) as f32)
}

/// Compute a 3D transverse displacement perpendicular to the Solar System -> Star radial vector,
/// using two independent Gaussian draws scaled by the star's 1σ radial parallax uncertainty.
#[inline]
pub fn transverse_jitter_offset(star: &Star3D, star_idx: usize, seed: u64, scale: f32) -> (f32, f32, f32) {
    if scale <= 0.0 || star.plx_err_mas <= 1e-6 || star.dist_pc <= 0.05 {
        return (0.0, 0.0, 0.0);
    }
    let (d_near, d_far) = star.dist_bounds_sigma(1.0);
    let sigma_r = 0.5 * (d_far - d_near) * scale;
    if sigma_r <= 1e-6 {
        return (0.0, 0.0, 0.0);
    }
    let inv_d = 1.0 / star.dist_pc;
    let rx = star.x * inv_d;
    let ry = star.y * inv_d;
    let rz = star.z * inv_d;

    // Orthonormal tangent basis (t1, t2) strictly perpendicular to radial unit vector r
    let (t1x, t1y, t1z) = if rz.abs() < 0.9 {
        // r x (0, 0, 1) = (ry, -rx, 0)
        let n = (ry * ry + rx * rx).sqrt().max(1e-6);
        (ry / n, -rx / n, 0.0)
    } else {
        // r x (1, 0, 0) = (0, rz, -ry)
        let n = (rz * rz + ry * ry).sqrt().max(1e-6);
        (0.0, rz / n, -ry / n)
    };
    // t2 = r x t1 (already unit length)
    let t2x = ry * t1z - rz * t1y;
    let t2y = rz * t1x - rx * t1z;
    let t2z = rx * t1y - ry * t1x;

    let (g1, g2) = deterministic_gaussian_pair(star_idx as u64, seed);
    let a = g1 * sigma_r;
    let b = g2 * sigma_r;
    (
        t1x * a + t2x * b,
        t1y * a + t2y * b,
        t1z * a + t2z * b,
    )
}

/// Exact IEC 61966-2-1 linear RGB -> sRGB electro-optical transfer function.
#[inline]
fn linear_to_srgb_iec(c: f32) -> u8 {
    let v = c.clamp(0.0, 1.0);
    let s = if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Convert an sRGB `[u8; 3]` star color to luminance-normalized linear RGB (`0.2126 R + 0.7152 G + 0.0722 B = 1.0`)
/// so a star's visual magnitude flux strictly controls its total photopic energy regardless of hue.
#[inline]
fn srgb_u8_to_unit_lum_linear(rgb: [u8; 3]) -> [f32; 3] {
    #[inline]
    fn to_lin(u: u8) -> f32 {
        let s = u as f32 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    let lr = to_lin(rgb[0]);
    let lg = to_lin(rgb[1]);
    let lb = to_lin(rgb[2]);
    let lum = (0.2126 * lr + 0.7152 * lg + 0.0722 * lb).max(1e-5);
    [lr / lum, lg / lum, lb / lum]
}

/// Physically-based linear-light `f32` HDR renderer for `Realistic Night-Sky` mode:
/// - True exponential flux `F = 10^(-0.4 * (m_app - m0)) * 2^EV`
/// - Universal energy-normalized 2-component CIE ocular PSF (sub-pixel Gaussian core + CIE `r^-2.5` veiling glare)
/// - Exact additive linear photon accumulation (no alpha-occlusion between overlapping cluster stars!)
/// - Purkinje scotopic rod-to-cone transition + Naka-Rushton retinal compression + exact IEC sRGB output
#[allow(clippy::too_many_arguments)]
fn render_realistic_hdr_stars(
    ctx: &egui::Context,
    painter: &egui::Painter,
    rect: egui::Rect,
    view: &View3D,
    state: &mut Gaia3DState,
    pivot: Vec3,
    hover_pos: Option<egui::Pos2>,
    stats: &mut Gaia3DFrameStats,
) -> Option<(f32, Star3D, (f32, f32, f32))> {
    // Render at logical viewport resolution (clamped to max 1920x1200 for locked 60+ FPS on 4K displays)
    let mut w = (rect.width().round() as usize).clamp(64, 1920);
    let mut h = (rect.height().round() as usize).clamp(64, 1200);
    if rect.width() > 1920.0 || rect.height() > 1200.0 {
        let s = (1920.0 / rect.width()).min(1200.0 / rect.height());
        w = ((rect.width() * s).round() as usize).clamp(64, 1920);
        h = ((rect.height() * s).round() as usize).clamp(64, 1200);
    }
    let scale_x = w as f32 / rect.width().max(1.0);
    let scale_y = h as f32 / rect.height().max(1.0);
    let px_scale = 0.5 * (scale_x + scale_y);

    let needed = w * h * 3;
    if state.hdr_dims != (w, h) || state.hdr_buf.len() != needed {
        state.hdr_buf = vec![0.0_f32; needed];
        state.hdr_dims = (w, h);
    } else {
        state.hdr_buf.fill(0.0);
    }

    // Universal CIE / Moffat human-eye optical PSF parameters (identical for EVERY star!)
    // - Core: fixed sub-pixel anti-aliasing Gaussian (sigma_c = 0.65 logical px) to prevent pixel-grid shimmer
    // - Veiling Glare: CIE power-law Moffat (beta = 1.25 -> r^-2.5 tail, exact analytic norm 0.25 / (pi * r_g^2))
    let psf_scale = px_scale;
    let sigma_c = 0.65_f32 * psf_scale;
    let inv_2sig2 = 1.0 / (2.0 * sigma_c * sigma_c);
    let r_g = 2.2_f32 * psf_scale;
    let inv_rg2 = 1.0 / (r_g * r_g);
    let f_glare = (0.18_f32 * state.settings.cie_glare_strength.clamp(0.0, 2.5)).clamp(0.0, 0.55);
    let core_norm = (1.0 - f_glare) / (2.0 * std::f32::consts::PI * sigma_c * sigma_c);
    let glare_norm = f_glare * 0.25 / (std::f32::consts::PI * r_g * r_g); // (beta - 1) = 0.25 for beta = 1.25

    // Linear flux reference: at EV = 0.0, m_0 = 2.5 gives Sirius (~24 px visible CIE glare veil) and
    // dark-sky naked-eye mag 6.5 stars cleanly around ~12–16/255 sRGB, smoothly fading to 0/255 with zero pop!
    let ev_mult = 2.0_f32.powf(state.settings.exposure_ev);
    const M0: f32 = 2.5;
    // Truncate PSF splat strictly below 0.0004 linear (~1/255 sRGB — mathematically invisible!)
    const EPS_LIN: f32 = 0.0004;
    const MAX_SPLAT_R: f32 = 96.0;

    let use_jitter =
        state.settings.transverse_jitter_experiment && state.settings.transverse_jitter_scale > 0.0;
    let jitter_scale = state.settings.transverse_jitter_scale;
    let jitter_seed = state.settings.transverse_jitter_seed;

    let buf = &mut state.hdr_buf;
    let mut best_hover: Option<(f32, Star3D, (f32, f32, f32))> = None;

    for (star_idx, star) in state.stars.iter().enumerate() {
        if !state.settings.star_passes_cutoff(star, pivot) {
            continue;
        }
        stats.stars_in_cutoff += 1;

        let (ox, oy, oz) = if use_jitter {
            transverse_jitter_offset(star, star_idx, jitter_seed, jitter_scale)
        } else {
            (0.0, 0.0, 0.0)
        };
        let px = star.x + ox;
        let py = star.y + oy;
        let pz = star.z + oz;

        let Some((sx, sy, cz)) = view.project_f32(px, py, pz) else {
            continue;
        };

        // Exact physical inverse-square apparent magnitude from live 3D camera eye
        let app_mag = star.abs_mag + 5.0 * cz.max(0.05).log10() - 5.0;
        let flux = 10.0_f32.powf(-0.4 * (app_mag - M0)) * ev_mult;

        // Early reject only when peak PSF radiance at r=0 is below display quantization (< 1/255 sRGB)
        let peak_core = flux * core_norm;
        let peak_glare = flux * glare_norm;
        if peak_core + peak_glare < EPS_LIN {
            continue;
        }

        // Exact analytical splat radius where core & CIE glare wings fall below EPS_LIN
        let r_core = if peak_core > EPS_LIN {
            sigma_c * (2.0 * (peak_core / EPS_LIN).ln()).sqrt()
        } else {
            0.0
        };
        let r_glare = if peak_glare > EPS_LIN {
            // Solve peak_glare * (1 + r^2/r_g^2)^(-1.25) = EPS_LIN  ->  (peak/eps)^0.8 - 1
            let ratio = peak_glare / EPS_LIN;
            r_g * (ratio.powf(0.8) - 1.0).max(0.0).sqrt()
        } else {
            0.0
        };
        let splat_r = r_core.max(r_glare).min(MAX_SPLAT_R);

        // Buffer coordinates (sub-pixel accurate!)
        let bx = (sx - rect.left()) * scale_x;
        let by = (sy - rect.top()) * scale_y;
        if bx + splat_r < 0.0 || bx - splat_r >= w as f32 || by + splat_r < 0.0 || by - splat_r >= h as f32 {
            continue;
        }

        let [lr, lg, lb] = srgb_u8_to_unit_lum_linear(star.color_rgb);
        let x0 = ((bx - splat_r).floor() as isize).max(0) as usize;
        let x1 = ((bx + splat_r).ceil() as isize).min((w - 1) as isize) as usize;
        let y0 = ((by - splat_r).floor() as isize).max(0) as usize;
        let y1 = ((by + splat_r).ceil() as isize).min((h - 1) as isize) as usize;
        let r2_max = splat_r * splat_r;
        let has_glare = peak_glare > EPS_LIN * 0.25;
        let r_core2_max = (r_core + 0.5) * (r_core + 0.5);

        for iy in y0..=y1 {
            let dy = (iy as f32 + 0.5) - by;
            let dy2 = dy * dy;
            let row_off = iy * w * 3;
            for ix in x0..=x1 {
                let dx = (ix as f32 + 0.5) - bx;
                let r2 = dx * dx + dy2;
                if r2 > r2_max {
                    continue;
                }
                let mut w_psf = if r2 <= r_core2_max {
                    peak_core * (-r2 * inv_2sig2).exp()
                } else {
                    0.0
                };
                if has_glare {
                    // Exact (1 + r^2/r_g^2)^(-1.25) = t * sqrt(sqrt(t)) with ZERO powf!
                    let t = 1.0 / (1.0 + r2 * inv_rg2);
                    w_psf += peak_glare * t * t.sqrt().sqrt();
                }
                let idx = row_off + ix * 3;
                buf[idx] += lr * w_psf;
                buf[idx + 1] += lg * w_psf;
                buf[idx + 2] += lb * w_psf;
            }
        }
        stats.stars_drawn += 1;

        if let Some(hp) = hover_pos {
            let d2 = (sx - hp.x) * (sx - hp.x) + (sy - hp.y) * (sy - hp.y);
            let pick_r = (splat_r / px_scale).clamp(7.0, 16.0);
            if d2 <= pick_r * pick_r {
                let score = d2 - (10.0 - app_mag).max(0.0) * 2.0;
                if best_hover.map_or(true, |(bs, _, _)| score < bs) {
                    best_hover = Some((score, *star, (ox, oy, oz)));
                }
            }
        }
    }

    // Parallel physiological photoreceptor tone-mapping (Purkinje scotopic + Naka-Rushton + exact IEC sRGB)
    let mut pixels = vec![egui::Color32::BLACK; w * h];
    let bg_r = 0.00055_f32;
    let bg_g = 0.00085_f32;
    let bg_b = 0.00210_f32;

    pixels
        .par_chunks_mut(w)
        .enumerate()
        .for_each(|(y, out_row)| {
            let row_off = y * w * 3;
            for x in 0..w {
                let idx = row_off + x * 3;
                let mut r = state.hdr_buf[idx];
                let mut g = state.hdr_buf[idx + 1];
                let mut b = state.hdr_buf[idx + 2];

                // Purkinje / Scotopic rod-to-cone color transition (Ferwerda 1996):
                // Below cone threshold (L < ~0.045), rod vision renders dim stars silvery-achromatic;
                // brighter stars & glare halos engage cones for rich natural hue!
                let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                if lum > 1e-6 && lum < 0.12 {
                    let cone_weight = ((lum / 0.045).clamp(0.0, 1.0)).powf(0.65) * 0.75 + 0.25;
                    r = lum + (r - lum) * cone_weight;
                    g = lum + (g - lum) * cone_weight;
                    b = lum + (b - lum) * cone_weight;
                }

                // Add subtle linear night-sky floor
                r += bg_r;
                g += bg_g;
                b += bg_b;

                // Per-channel Naka-Rushton / Michaelis-Menten retinal compression: c' = c / (1 + c)
                // Preserves true hue in glare wings (c << 1) and naturally saturates super-bright cores to white (c >> 1)!
                let tr = r / (1.0 + r);
                let tg = g / (1.0 + g);
                let tb = b / (1.0 + b);

                out_row[x] = egui::Color32::from_rgb(
                    linear_to_srgb_iec(tr),
                    linear_to_srgb_iec(tg),
                    linear_to_srgb_iec(tb),
                );
            }
        });

    let color_img = egui::ColorImage {
        size: [w, h],
        pixels,
    };
    let tex = match &mut state.hdr_tex {
        Some(handle) => {
            handle.set(color_img, egui::TextureOptions::LINEAR);
            handle.id()
        }
        None => {
            let handle = ctx.load_texture("gaia3d_hdr_sky", color_img, egui::TextureOptions::LINEAR);
            let id = handle.id();
            state.hdr_tex = Some(handle);
            id
        }
    };
    painter.image(
        tex,
        rect,
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        egui::Color32::WHITE,
    );

    best_hover
}

pub fn render_gaia_3d_viewport(
    ctx: &egui::Context,
    painter: &egui::Painter,
    rect: egui::Rect,
    state: &mut Gaia3DState,
    hover_pos: Option<egui::Pos2>,
) -> Gaia3DFrameStats {
    let mut stats = Gaia3DFrameStats {
        stars_total: state.stars.len(),
        ..Default::default()
    };

    let cp = painter.with_clip_rect(rect);
    let view = state.camera.build_view(rect);
    let pivot = state.camera.target;

    let realistic = state.settings.realistic_photometry;
    let draw_all_err_bars = state.settings.error_bar_mode == ErrorBarMode::AllVisible;
    let err_sigma = state.settings.error_bar_sigma;

    // In Realistic Night-Sky mode, render the exact linear f32 HDR starfield FIRST as the base sky,
    // then layer crisp HiDPI vectors (grid, constellations, error bars, landmarks, HUD) cleanly on top!
    let mut best_hover: Option<(f32, Star3D, (f32, f32, f32))> = if realistic {
        render_realistic_hdr_stars(ctx, &cp, rect, &view, state, pivot, hover_pos, &mut stats)
    } else {
        painter.rect_filled(rect, 0.0, egui::Color32::from_rgb(5, 7, 13));
        None
    };

    // 1. Subtle Galactic Plane (Z=0) reference rings & distance cutoff shell
    if state.settings.show_galactic_grid {
        draw_galactic_grid(&cp, &view, &state.settings);
    }
    if state.settings.show_cutoff_rings {
        draw_cutoff_shell_rings(&cp, &view, &state.settings, pivot);
    }
    // 1b. Optional 3D Constellation Stick Figures (respects distance cutoff; stretches into true 3D depth!)
    if state.settings.show_constellations && !state.settings.use_focus_cutoff {
        draw_3d_constellations(&cp, &view, &state.constellations, &state.settings);
    }

    // 2. Subtle Sun -> M7 guide sightline & M7 3D cluster halo
    if state.settings.show_m7_guide {
        if let Some(m7) = state.landmarks.iter().find(|l| l.id == "m7") {
            draw_m7_guide(&cp, &view, m7);
        }
    }

    // 3. Render stars (Data-Viz batched PSF sprites) OR radial error bars (both modes when AllVisible)
    let brightness = state.settings.brightness;
    let size_mult = state.settings.star_size;
    let use_jitter =
        state.settings.transverse_jitter_experiment && state.settings.transverse_jitter_scale > 0.0;
    let jitter_scale = state.settings.transverse_jitter_scale;
    let jitter_seed = state.settings.transverse_jitter_seed;
    let mut err_bars_drawn = 0usize;
    const MAX_ALL_ERROR_BARS: usize = 9_000;

    if !realistic {
        let sprite_id = state.ensure_star_sprite(ctx);
        let pad = 28.0_f32;
        let min_x = rect.left() - pad;
        let max_x = rect.right() + pad;
        let min_y = rect.top() - pad;
        let max_y = rect.bottom() + pad;

        // Split into 2 quick draw passes (dimmer/smaller stars first, bright stars on top) to keep star cores crisp
        const MAX_QUADS_PER_MESH: usize = 12_000;
        let mut dim_mesh = egui::Mesh::with_texture(sprite_id);
        let mut bright_mesh = egui::Mesh::with_texture(sprite_id);
        let mut flush_meshes: Vec<egui::Mesh> = Vec::new();

        for (star_idx, star) in state.stars.iter().enumerate() {
            if !state.settings.star_passes_cutoff(star, pivot) {
                continue;
            }
            stats.stars_in_cutoff += 1;

            let (ox, oy, oz) = if use_jitter {
                transverse_jitter_offset(star, star_idx, jitter_seed, jitter_scale)
            } else {
                (0.0, 0.0, 0.0)
            };
            let px = star.x + ox;
            let py = star.y + oy;
            let pz = star.z + oz;

            let Some((sx, sy, cz)) = view.project_f32(px, py, pz) else {
                continue;
            };
            if sx < min_x || sx > max_x || sy < min_y || sy > max_y {
                continue;
            }

            // Physical apparent magnitude as seen from the 3D camera's current eye position!
            let app_mag = star.abs_mag + 5.0 * cz.max(0.05).log10() - 5.0;
            let viz_lim = state.settings.viz_mag_limit;
            // Smoothly fade faint stars past `viz_mag_limit` (streamed voxels fade gently so loaded
            // 40 pc cubes never show hard borders; Realistic HDR handles this physically).
            let vis_fade = if star.layer == LAYER_CELL {
                ((viz_lim + 0.6 - app_mag) / 2.2).clamp(0.0, 1.0)
            } else if app_mag > viz_lim + 0.2 {
                (viz_lim + 1.2 - app_mag).clamp(0.0, 1.0)
            } else {
                1.0
            };
            if vis_fade <= 0.015 {
                continue;
            }
            let [r0, g0, b0] = star.color_rgb;
            let lum = ((viz_lim + 0.5) - app_mag).clamp(0.2, 13.5);
            let radius = ((0.65 + 0.125 * lum * lum) * size_mult).clamp(1.2, 15.0);
            let alpha_f = ((0.18 + 0.085 * lum) * brightness).clamp(0.08, 1.0) * vis_fade;
            let alpha = (alpha_f * 255.0).round() as u8;

            let core_lift = ((lum - 6.0) / 8.0).clamp(0.0, 0.55);
            let r = (r0 as f32 + (255.0 - r0 as f32) * core_lift).round() as u8;
            let g = (g0 as f32 + (255.0 - g0 as f32) * core_lift).round() as u8;
            let b = (b0 as f32 + (255.0 - b0 as f32) * core_lift).round() as u8;
            let col = egui::Color32::from_rgba_unmultiplied(r, g, b, alpha);

            // Optional radial parallax error bar along the Solar System -> Star sightline (drawn behind stars!)
            if draw_all_err_bars && err_bars_drawn < MAX_ALL_ERROR_BARS && star.plx_err_mas > 1e-6 && star.dist_pc > 0.05 {
                let (d_near, d_far) = star.dist_bounds_sigma(err_sigma);
                let s_near = d_near / star.dist_pc;
                let s_far = d_far / star.dist_pc;
                if let (Some((nx, ny, _)), Some((fx, fy, _))) = (
                    view.project_f32(star.x * s_near + ox, star.y * s_near + oy, star.z * s_near + oz),
                    view.project_f32(star.x * s_far + ox, star.y * s_far + oy, star.z * s_far + oz),
                ) {
                    let dx = fx - nx;
                    let dy = fy - ny;
                    let len2 = dx * dx + dy * dy;
                    if len2 >= 2.5 && len2 <= 1800.0 * 1800.0 {
                        let bar_a = ((0.22 + 0.045 * lum) * brightness * 255.0).clamp(32.0, 150.0) as u8;
                        cp.line_segment(
                            [egui::pos2(nx, ny), egui::pos2(fx, fy)],
                            egui::Stroke::new(
                                0.9_f32,
                                egui::Color32::from_rgba_unmultiplied(r0, g0, b0, bar_a),
                            ),
                        );
                        err_bars_drawn += 1;
                    }
                }
            }

            let target_mesh = if lum >= 5.2 {
                if bright_mesh.vertices.len() >= MAX_QUADS_PER_MESH * 4 {
                    flush_meshes.push(std::mem::replace(
                        &mut bright_mesh,
                        egui::Mesh::with_texture(sprite_id),
                    ));
                }
                &mut bright_mesh
            } else {
                if dim_mesh.vertices.len() >= MAX_QUADS_PER_MESH * 4 {
                    flush_meshes.push(std::mem::replace(
                        &mut dim_mesh,
                        egui::Mesh::with_texture(sprite_id),
                    ));
                }
                &mut dim_mesh
            };

            let base = target_mesh.vertices.len() as u32;
            target_mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(sx - radius, sy - radius),
                uv: egui::pos2(0.0, 0.0),
                color: col,
            });
            target_mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(sx + radius, sy - radius),
                uv: egui::pos2(1.0, 0.0),
                color: col,
            });
            target_mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(sx + radius, sy + radius),
                uv: egui::pos2(1.0, 1.0),
                color: col,
            });
            target_mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(sx - radius, sy + radius),
                uv: egui::pos2(0.0, 1.0),
                color: col,
            });
            target_mesh.indices.extend_from_slice(&[
                base,
                base + 1,
                base + 2,
                base,
                base + 2,
                base + 3,
            ]);
            stats.stars_drawn += 1;

            if let Some(hp) = hover_pos {
                let d2 = (sx - hp.x) * (sx - hp.x) + (sy - hp.y) * (sy - hp.y);
                let pick_r = (radius + 5.0).max(8.0);
                if d2 <= pick_r * pick_r {
                    let score = d2 - lum * 2.0;
                    if best_hover.map_or(true, |(bs, _, _)| score < bs) {
                        best_hover = Some((score, *star, (ox, oy, oz)));
                    }
                }
            }
        }

        for m in flush_meshes {
            if !m.indices.is_empty() {
                cp.add(egui::Shape::mesh(m));
            }
        }
        if !dim_mesh.indices.is_empty() {
            cp.add(egui::Shape::mesh(dim_mesh));
        }
        if !bright_mesh.indices.is_empty() {
            cp.add(egui::Shape::mesh(bright_mesh));
        }
    } else if draw_all_err_bars {
        // Draw radial parallax error bars for visible stars in Realistic Night-Sky mode too!
        let m_lim = state.settings.limiting_mag();
        for (star_idx, star) in state.stars.iter().enumerate() {
            if err_bars_drawn >= MAX_ALL_ERROR_BARS {
                break;
            }
            if !state.settings.star_passes_cutoff(star, pivot)
                || star.plx_err_mas <= 1e-6
                || star.dist_pc <= 0.05
            {
                continue;
            }
            let (ox, oy, oz) = if use_jitter {
                transverse_jitter_offset(star, star_idx, jitter_seed, jitter_scale)
            } else {
                (0.0, 0.0, 0.0)
            };
            let Some((_, _, cz)) = view.project_f32(star.x + ox, star.y + oy, star.z + oz) else {
                continue;
            };
            let app_mag = star.abs_mag + 5.0 * cz.max(0.05).log10() - 5.0;
            if app_mag > m_lim + 1.0 {
                continue;
            }
            let (d_near, d_far) = star.dist_bounds_sigma(err_sigma);
            let s_near = d_near / star.dist_pc;
            let s_far = d_far / star.dist_pc;
            if let Some((p0, p1)) = view.project_segment(
                Vec3::new(
                    (star.x * s_near + ox) as f64,
                    (star.y * s_near + oy) as f64,
                    (star.z * s_near + oz) as f64,
                ),
                Vec3::new(
                    (star.x * s_far + ox) as f64,
                    (star.y * s_far + oy) as f64,
                    (star.z * s_far + oz) as f64,
                ),
            ) {
                if (p1 - p0).length_sq() >= 2.5 {
                    let [r0, g0, b0] = star.color_rgb;
                    cp.line_segment(
                        [p0, p1],
                        egui::Stroke::new(
                            0.9_f32,
                            egui::Color32::from_rgba_unmultiplied(r0, g0, b0, 85),
                        ),
                    );
                    err_bars_drawn += 1;
                }
            }
        }
    }

    // 3b. Honest missing-data visualization inside unloaded visible cubes
    // (None / Translucent Hatched Cubes / Whole Cube '?' / Visible Parts '?' / Soft Fog of War).
    stats.unloaded_blocks_visible = state.active_unloaded_count();
    if state.settings.missing_viz_mode != MissingDataVizMode::Off
        && stats.unloaded_blocks_visible > 0
    {
        draw_unloaded_block_placeholders(ctx, &cp, &view, state, pivot);
    }

    // 4. Clean, non-noisy 3D landmarks (Solar System, M7, major nearby clusters)
    if state.settings.show_landmarks {
        draw_3d_landmarks(
            &cp,
            &view,
            &state.landmarks,
            &state.settings,
            pivot,
            state.selected_landmark,
            hover_pos,
            &mut stats,
        );
    }

    // 5. Highlight pinned star (gold reticle) & hovered star (cyan reticle + radial error bar)
    if let Some(sel) = state.selected_star {
        if let Some((sx, sy, _)) = view.project_f32(sel.x, sel.y, sel.z) {
            let gold = egui::Color32::from_rgba_unmultiplied(255, 214, 96, 225);
            cp.circle_stroke(egui::pos2(sx, sy), 9.5, egui::Stroke::new(1.3_f32, gold));
        }
    }
    if let Some((_, st, (ox, oy, oz))) = best_hover {
        stats.hovered_star = Some(st);
        if state.settings.error_bar_mode != ErrorBarMode::Off && st.plx_err_mas > 1e-6 && st.dist_pc > 0.05 {
            let (d_near, d_far) = st.dist_bounds_sigma(err_sigma);
            let s_near = d_near / st.dist_pc;
            let s_far = d_far / st.dist_pc;
            if let (Some((nx, ny, _)), Some((fx, fy, _))) = (
                view.project_f32(st.x * s_near + ox, st.y * s_near + oy, st.z * s_near + oz),
                view.project_f32(st.x * s_far + ox, st.y * s_far + oy, st.z * s_far + oz),
            ) {
                let p_near = egui::pos2(nx, ny);
                let p_far = egui::pos2(fx, fy);
                let bar_col = egui::Color32::from_rgba_unmultiplied(125, 232, 255, 225);
                cp.line_segment([p_near, p_far], egui::Stroke::new(1.6_f32, bar_col));
                let dir = p_far - p_near;
                let len = dir.length();
                if len > 2.0 {
                    let perp = egui::vec2(-dir.y / len, dir.x / len) * 4.0;
                    cp.line_segment([p_near - perp, p_near + perp], egui::Stroke::new(1.3_f32, bar_col));
                    cp.line_segment([p_far - perp, p_far + perp], egui::Stroke::new(1.3_f32, bar_col));
                }
            }
        }
        if let Some((sx, sy, _)) = view.project_f32(st.x + ox, st.y + oy, st.z + oz) {
            cp.circle_stroke(
                egui::pos2(sx, sy),
                7.5,
                egui::Stroke::new(1.1_f32, egui::Color32::from_rgba_unmultiplied(180, 230, 255, 190)),
            );
        }
    }

    // 6. Subtle top-left HUD badge (Active cutoff summary + 3D controls hint)
    draw_3d_hud(&cp, rect, state, &stats);

    stats
}

fn draw_3d_ring(
    painter: &egui::Painter,
    view: &View3D,
    center: Vec3,
    radius: f64,
    segments: usize,
    stroke: egui::Stroke,
    plane_xz: bool,
) {
    let mut prev: Option<Vec3> = None;
    for i in 0..=segments {
        let a = (i as f64 / segments as f64) * 2.0 * PI;
        let p = if plane_xz {
            Vec3::new(
                center.x + radius * a.cos(),
                center.y,
                center.z + radius * a.sin(),
            )
        } else {
            Vec3::new(
                center.x + radius * a.cos(),
                center.y + radius * a.sin(),
                center.z,
            )
        };
        if let Some(p0) = prev {
            if let Some((s0, s1)) = view.project_segment(p0, p) {
                painter.line_segment([s0, s1], stroke);
            }
        }
        prev = Some(p);
    }
}

fn draw_3d_constellations(
    painter: &egui::Painter,
    view: &View3D,
    constellations: &[Constellation],
    settings: &Gaia3DSettings,
) {
    let line_stroke = egui::Stroke::new(
        0.95_f32,
        egui::Color32::from_rgba_unmultiplied(115, 168, 240, 62),
    );
    let label_col = egui::Color32::from_rgba_unmultiplied(135, 182, 242, 125);
    let mut placed_labels: Vec<egui::Rect> = Vec::new();
    let use_cutoff = settings.use_dist_cutoff;
    let min_d = settings.min_dist_pc as f64;
    let max_d = settings.max_dist_pc as f64;

    for c in constellations {
        let mut edges_drawn = 0usize;
        for &(a, b) in c.edges {
            let sa = c.stars[a];
            let sb = c.stars[b];
            // Only draw segments whose anchor stars pass the active heliocentric distance slice (when enabled)
            if use_cutoff
                && (sa.dist_pc < min_d || sa.dist_pc > max_d || sb.dist_pc < min_d || sb.dist_pc > max_d)
            {
                continue;
            }
            if let Some((pa, pb)) = view.project_segment(sa.galactic_pos_pc(), sb.galactic_pos_pc()) {
                painter.line_segment([pa, pb], line_stroke);
                edges_drawn += 1;
            }
        }
        if edges_drawn > 0 && placed_labels.len() < 12 {
            if let Some((pt, _)) = view.project(c.galactic_centroid_pc()) {
                if view.rect.shrink(18.0).contains(pt) {
                    let galley = painter.layout_no_wrap(
                        c.name.to_uppercase(),
                        egui::FontId::proportional(9.5),
                        label_col,
                    );
                    let r = egui::Rect::from_center_size(pt, galley.size());
                    let pad = r.expand2(egui::vec2(14.0, 10.0));
                    if !placed_labels.iter().any(|p| p.intersects(pad)) {
                        painter.galley(r.min, galley, label_col);
                        placed_labels.push(r);
                    }
                }
            }
        }
    }
}

fn draw_galactic_grid(painter: &egui::Painter, view: &View3D, settings: &Gaia3DSettings) {
    let origin = Vec3::new(0.0, 0.0, 0.0);
    // When distance slicing is off, dynamically scale Galactic rings to match camera zoom out to Galactic Center!
    let max_r = if settings.use_dist_cutoff {
        (settings.max_dist_pc as f64).max(100.0)
    } else {
        (view.eye.norm() * 2.2).clamp(400.0, 10_000.0)
    };
    let candidates: &[f64] = &[25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0, 8178.0];
    let ring_stroke = egui::Stroke::new(0.85_f32, egui::Color32::from_rgba_unmultiplied(68, 94, 138, 48));
    for &r in candidates {
        if r > max_r * 1.05 || r < max_r * 0.06 {
            continue;
        }
        draw_3d_ring(painter, view, origin, r, 96, ring_stroke, false);
        // Subtle distance tick label on the +Y side of the ring
        if let Some((pt, _)) = view.project(Vec3::new(0.0, r, 0.0)) {
            if view.rect.contains(pt) {
                painter.text(
                    pt + egui::vec2(4.0, -2.0),
                    egui::Align2::LEFT_BOTTOM,
                    settings.format_dist(r),
                    egui::FontId::monospace(9.5),
                    egui::Color32::from_rgba_unmultiplied(110, 140, 185, 115),
                );
            }
        }
    }

    // Subtle Galactic +X (toward Galactic Center) & +Y (rotation) axes through the Solar System
    let axis_len = max_r.min(1200.0).max(120.0);
    if let (Some((p0, _)), Some((px, _))) = (
        view.project(Vec3::new(-axis_len * 0.35, 0.0, 0.0)),
        view.project(Vec3::new(axis_len, 0.0, 0.0)),
    ) {
        painter.line_segment(
            [p0, px],
            egui::Stroke::new(0.9_f32, egui::Color32::from_rgba_unmultiplied(255, 150, 115, 55)),
        );
        if view.rect.shrink(16.0).contains(px) {
            painter.text(
                px + egui::vec2(5.0, 0.0),
                egui::Align2::LEFT_CENTER,
                "→ Galactic Center (+X)",
                egui::FontId::proportional(10.0),
                egui::Color32::from_rgba_unmultiplied(255, 165, 135, 130),
            );
        }
    }
    if let (Some((p0, _)), Some((py, _))) = (
        view.project(Vec3::new(0.0, -axis_len * 0.35, 0.0)),
        view.project(Vec3::new(0.0, axis_len * 0.75, 0.0)),
    ) {
        painter.line_segment(
            [p0, py],
            egui::Stroke::new(0.85_f32, egui::Color32::from_rgba_unmultiplied(95, 155, 225, 48)),
        );
    }
}

#[inline]
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e3779b97f4a7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}

#[inline]
fn hash_unit_f64(seed: u64) -> f64 {
    ((splitmix64(seed) >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
}

#[allow(dead_code)]
#[inline]
fn smoothstep_desc(outer: f64, inner: f64, x: f64) -> f64 {
    let t = ((outer - x) / (outer - inner).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Unified cube descriptor shared by all missing-data visualizers for BOTH `TieredMg` and `Legacy40pc`.
#[derive(Clone, Copy)]
struct UnloadedBox {
    bounds: ((f64, f64), (f64, f64), (f64, f64)),
    center: Vec3,
    size_pc: f64,
    seed: u64,
    tier: Option<u8>,
    brightest_app_mag: f64,
    in_flight: bool,
}

fn collect_unloaded_boxes(state: &Gaia3DState, eye: Vec3) -> Vec<UnloadedBox> {
    match state.cache_backend {
        CacheBackend3D::DirectHpx => Vec::new(),
        CacheBackend3D::TieredMg => state
            .unloaded_visible_cells
            .iter()
            .map(|&(cell, in_flight)| UnloadedBox {
                bounds: cell.bounds_pc(),
                center: cell.center_pc(),
                size_pc: cell.size_pc(),
                seed: splitmix64(
                    splitmix64(
                        splitmix64(
                            splitmix64(cell.tier as u64)
                                ^ (cell.ix as i64 as u64).wrapping_mul(0x517cc1b727220a95),
                        ) ^ (cell.iy as i64 as u64).wrapping_mul(0x9e3779b97f4a7c15),
                    ) ^ (cell.iz as i64 as u64).wrapping_mul(0xbf58476d1ce4e5b9),
                ),
                tier: Some(cell.tier),
                brightest_app_mag: cell.brightest_possible_app_mag_from(eye),
                in_flight,
            })
            .collect(),
        CacheBackend3D::Legacy40pc => state
            .legacy_unloaded_visible
            .iter()
            .map(|&(cell, in_flight)| {
                let center = cell.center_pc();
                let d_eye = center.sub(eye).norm().max(1.0);
                let d_sun = center.norm().max(1.0);
                UnloadedBox {
                    bounds: cell.bounds_pc(),
                    center,
                    size_pc: CELL_SIZE_PC,
                    seed: splitmix64(
                        splitmix64(
                            splitmix64(cell.ix as i64 as u64)
                                ^ (cell.iy as i64 as u64).wrapping_mul(0x9e3779b97f4a7c15),
                        ) ^ (cell.iz as i64 as u64).wrapping_mul(0xbf58476d1ce4e5b9),
                    ),
                    tier: None,
                    brightest_app_mag: 8.2 + 5.0 * (d_eye / d_sun).log10(),
                    in_flight,
                }
            })
            .collect(),
    }
}

/// Dispatch unloaded-block missing-data visualization according to `settings.missing_viz_mode`
/// and active `cache_backend` (curved spherical frustums for `DirectHpx`, cubes for Cartesian backends).
fn draw_unloaded_block_placeholders(
    ctx: &egui::Context,
    painter: &egui::Painter,
    view: &View3D,
    state: &mut Gaia3DState,
    pivot: Vec3,
) {
    if state.cache_backend == CacheBackend3D::DirectHpx {
        match state.settings.missing_viz_mode {
            MissingDataVizMode::Off => {}
            MissingDataVizMode::TranslucentCubes => {
                draw_missing_curved_hpx_frustums(painter, view, state);
            }
            MissingDataVizMode::WholeCubeQuestionMarks => {
                draw_missing_curved_hpx_question_marks(painter, view, state, pivot, false);
            }
            MissingDataVizMode::VisiblePartsQuestionMarks => {
                draw_missing_curved_hpx_question_marks(painter, view, state, pivot, true);
            }
            MissingDataVizMode::FogOfWar => {
                draw_missing_curved_hpx_fog_of_war(ctx, painter, view, state, pivot);
            }
        }
        return;
    }
    match state.settings.missing_viz_mode {
        MissingDataVizMode::Off => {}
        MissingDataVizMode::TranslucentCubes => {
            draw_missing_translucent_cubes(painter, view, state, pivot);
        }
        MissingDataVizMode::WholeCubeQuestionMarks => {
            draw_missing_question_marks(painter, view, state, pivot, false);
        }
        MissingDataVizMode::VisiblePartsQuestionMarks => {
            draw_missing_question_marks(painter, view, state, pivot, true);
        }
        MissingDataVizMode::FogOfWar => {
            draw_missing_fog_of_war(ctx, painter, view, state, pivot);
        }
    }
}

#[inline]
fn hpx_key_seed(key: HpxTieredKey) -> u64 {
    splitmix64(
        splitmix64(
            splitmix64(
                splitmix64(key.tier as u64)
                    ^ (key.shell as u64).wrapping_mul(0x517cc1b727220a95),
            ) ^ (key.order as u64).wrapping_mul(0x9e3779b97f4a7c15),
        ) ^ key.ipix.wrapping_mul(0xbf58476d1ce4e5b9),
    )
}

/// Phase 3 Mode 1 (`DirectHpx`): Translucent curved 3D spherical HEALPix frustums with curved
/// subdivided diamond caps, 4 radial edges, interior-wall flip, and guaranteed blue in-flight priority.
fn draw_missing_curved_hpx_frustums(
    painter: &egui::Painter,
    view: &View3D,
    state: &Gaia3DState,
) {
    const MAX_FRUSTUMS: usize = 160;
    let settings = &state.settings;
    let opacity_mult = settings.missing_viz_opacity.clamp(0.1, 2.5);
    let eye = view.eye;
    let realistic = settings.realistic_photometry;
    let vis_lim = if realistic {
        settings.limiting_mag() as f64 + 0.35
    } else {
        settings.viz_mag_limit as f64 + 0.60
    };

    // Guarantee every actively downloading (blue) frustum is kept inside MAX_FRUSTUMS!
    let mut items: Vec<(HpxFrustum3D, bool)> = state
        .direct_hpx_unloaded_visible
        .iter()
        .filter_map(|&(hk, inf)| HpxFrustum3D::from_key(hk).map(|f| (f, inf)))
        .collect();
    items.sort_by_key(|(_, inf)| !*inf);
    let mut ordered: Vec<(f64, HpxFrustum3D, bool)> = items
        .into_iter()
        .take(MAX_FRUSTUMS)
        .map(|(f, inf)| (f.center_pc().sub(eye).norm(), f, inf))
        .collect();
    ordered.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

    for (_, f, is_in_flight) in ordered {
        let m_bright = f.brightest_possible_app_mag_from(eye);
        let mag_fade = ((vis_lim - m_bright) / 2.2).clamp(0.0, 1.0) as f32;
        let strength = (mag_fade * opacity_mult).clamp(0.0, 1.4);
        if strength <= 0.015 {
            continue;
        }
        let (r, g, b) = if is_in_flight {
            (96u8, 212u8, 255u8)
        } else {
            (255u8, 194u8, 96u8)
        };

        let sub: usize = if f.key.order <= 1 { 4 } else { 2 };
        let stride = sub + 1;
        let inv_sub = 1.0 / sub as f64;
        let mut grid_u = Vec::with_capacity(stride * stride);
        for ix in 0..=sub {
            let dx = ix as f64 * inv_sub;
            for iy in 0..=sub {
                let dy = iy as f64 * inv_sub;
                grid_u.push(hpx_dxdy_to_galactic(f.key.order, f.key.ipix, dx, dy));
            }
        }
        let at_u = |ix: usize, iy: usize| grid_u[ix * stride + iy];

        let eye_inside = f.contains_point(eye);
        let fill_a = (strength * 19.0).round().clamp(0.0, 48.0) as u8;
        let hatch_a = (strength * 34.0).round().clamp(0.0, 76.0) as u8;
        if fill_a > 0 {
            let fill_col = egui::Color32::from_rgba_unmultiplied(r, g, b, fill_a);
            let hatch_stroke = egui::Stroke::new(
                0.75_f32,
                egui::Color32::from_rgba_unmultiplied(r, g, b, hatch_a),
            );
            let draw_quad = |v0: Vec3, v1: Vec3, v2: Vec3, v3: Vec3, n_out: Vec3| {
                let fc = v0.add(v1).add(v2).add(v3).scale(0.25);
                let dot = fc.sub(eye).dot(n_out);
                if (!eye_inside && dot >= 0.0) || (eye_inside && dot <= 0.0) {
                    return;
                }
                if let (Some((p0, _)), Some((p1, _)), Some((p2, _)), Some((p3, _))) = (
                    view.project(v0),
                    view.project(v1),
                    view.project(v2),
                    view.project(v3),
                ) {
                    painter.add(egui::Shape::convex_polygon(
                        vec![p0, p1, p2, p3],
                        fill_col,
                        egui::Stroke::NONE,
                    ));
                    if hatch_a >= 8 && (p0 - p2).length_sq() > 260.0 {
                        painter.line_segment([p1, p3], hatch_stroke);
                    }
                }
            };

            // Inner & outer curved spherical diamond caps
            for ix in 0..sub {
                for iy in 0..sub {
                    let u00 = at_u(ix, iy);
                    let u10 = at_u(ix + 1, iy);
                    let u11 = at_u(ix + 1, iy + 1);
                    let u01 = at_u(ix, iy + 1);
                    let u_mid = u00.add(u10).add(u11).add(u01).normalize();
                    draw_quad(
                        u00.scale(f.d_near),
                        u10.scale(f.d_near),
                        u11.scale(f.d_near),
                        u01.scale(f.d_near),
                        u_mid.scale(-1.0),
                    );
                    draw_quad(
                        u00.scale(f.d_far),
                        u10.scale(f.d_far),
                        u11.scale(f.d_far),
                        u01.scale(f.d_far),
                        u_mid,
                    );
                }
            }

            // 4 ruled side walls subdivided along the curved diamond edges
            let draw_wall_strip = |u0: Vec3, u1: Vec3| {
                let mut n = u0.cross(u1);
                let u_mid = u0.add(u1).scale(0.5);
                if n.dot(u_mid.sub(f.u_center)) < 0.0 {
                    n = n.scale(-1.0);
                }
                draw_quad(
                    u0.scale(f.d_near),
                    u1.scale(f.d_near),
                    u1.scale(f.d_far),
                    u0.scale(f.d_far),
                    n,
                );
            };
            for i in 0..sub {
                draw_wall_strip(at_u(i, 0), at_u(i + 1, 0));
                draw_wall_strip(at_u(sub, i), at_u(sub, i + 1));
                draw_wall_strip(at_u(sub - i, sub), at_u(sub - i - 1, sub));
                draw_wall_strip(at_u(0, sub - i), at_u(0, sub - i - 1));
            }
        }

        // Crisp 3D curved wireframe edges (near-plane clipped!)
        let edge_a = (strength * 78.0).round().clamp(0.0, 155.0) as u8;
        if edge_a > 0 {
            let edge_stroke = egui::Stroke::new(
                0.85_f32,
                egui::Color32::from_rgba_unmultiplied(r, g, b, edge_a),
            );
            // 4 radial edges (d_near -> d_far)
            for &cu in &f.corners_u {
                if let Some((pa, pb)) =
                    view.project_segment(cu.scale(f.d_near), cu.scale(f.d_far))
                {
                    painter.line_segment([pa, pb], edge_stroke);
                }
            }
            // Subdivided curved perimeter arcs on both inner & outer spherical caps
            for &rad in &[f.d_near, f.d_far] {
                for i in 0..sub {
                    let segs = [
                        (at_u(i, 0), at_u(i + 1, 0)),
                        (at_u(sub, i), at_u(sub, i + 1)),
                        (at_u(sub - i, sub), at_u(sub - i - 1, sub)),
                        (at_u(0, sub - i), at_u(0, sub - i - 1)),
                    ];
                    for (u0, u1) in segs {
                        if let Some((pa, pb)) =
                            view.project_segment(u0.scale(rad), u1.scale(rad))
                        {
                            painter.line_segment([pa, pb], edge_stroke);
                        }
                    }
                }
            }
        }
    }
}

/// Phase 3 Modes 2 & 3 (`DirectHpx`): Volume-uniform deterministic `?` glyphs sampled inside each
/// curved HEALPix brick `(dx, dy) ∈ [0, 1)²`, `d = (d_near³ + u_r (d_far³ - d_near³))^(1/3)`.
fn draw_missing_curved_hpx_question_marks(
    painter: &egui::Painter,
    view: &View3D,
    state: &Gaia3DState,
    pivot: Vec3,
    only_visible_parts: bool,
) {
    const MAX_GLYPHS: usize = 1800;

    let settings = &state.settings;
    let realistic = settings.realistic_photometry;
    let m_lim = settings.limiting_mag();
    let brightness = settings.brightness;
    let size_mult = settings.star_size;
    let opacity_mult = settings.missing_viz_opacity.clamp(0.1, 2.5);
    let min_d = settings.min_dist_pc;
    let max_d = settings.max_dist_pc;
    let use_focus = settings.use_focus_cutoff;
    let focus_r2 = settings.focus_radius_pc * settings.focus_radius_pc;
    let rect = view.rect.expand(12.0);

    let mut drawn = 0usize;
    for &(hk, is_in_flight) in &state.direct_hpx_unloaded_visible {
        if drawn >= MAX_GLYPHS {
            break;
        }
        let Some((d_near, d_far)) = effective_radial_bounds(hk.tier, hk.shell) else {
            continue;
        };
        let d_near3 = d_near * d_near * d_near;
        let d_span3 = d_far * d_far * d_far - d_near3;
        let seed_base = hpx_key_seed(hk);
        let spec = tier_spec(hk.tier);
        let sample_count = match (only_visible_parts, hk.order) {
            (true, 0) => 24usize,
            (true, 1) => 18usize,
            (true, _) => 14usize,
            (false, 0) => 10usize,
            (false, 1) => 8usize,
            (false, _) => 6usize,
        };

        for k in 0..sample_count {
            if drawn >= MAX_GLYPHS {
                break;
            }
            let s = splitmix64(seed_base ^ (k as u64).wrapping_mul(0x517cc1b727220a95));
            let dx = hash_unit_f64(s.wrapping_add(0x9e3779b97f4a7c15));
            let dy = hash_unit_f64(s.wrapping_add(0xbf58476d1ce4e5b9));
            let ur = hash_unit_f64(s.wrapping_add(0x94d049bb133111eb));

            let d_sun64 = (d_near3 + ur * d_span3).cbrt();
            let d_sun = d_sun64 as f32;
            if settings.use_dist_cutoff && (d_sun < min_d || d_sun > max_d) {
                continue;
            }
            let u = hpx_dxdy_to_galactic(hk.order, hk.ipix, dx, dy);
            let px = (u.x * d_sun64) as f32;
            let py = (u.y * d_sun64) as f32;
            let pz = (u.z * d_sun64) as f32;

            if use_focus {
                let fx = px - pivot.x as f32;
                let fy = py - pivot.y as f32;
                let fz = pz - pivot.z as f32;
                if fx * fx + fy * fy + fz * fz > focus_r2 {
                    continue;
                }
            }

            let Some((sx, sy, cz)) = view.project_f32(px, py, pz) else {
                continue;
            };
            let pos = egui::pos2(sx, sy);
            if !rect.contains(pos) {
                continue;
            }

            let u_m = hash_unit_f64(s.wrapping_add(0x2545f4914f6cdd1d)) as f32;
            let dm_sun = 5.0 * d_sun.max(0.1).log10() - 5.0;
            let m_lo_from_g82 = TIERED_MIN_G - dm_sun;
            let m_hi_from_g152 = TIERED_MAX_G - dm_sun;
            let m_lo_eff = spec
                .mg_lo
                .map_or(m_lo_from_g82.max(-5.5), |lo| (lo as f32).max(m_lo_from_g82));
            let m_hi_eff = (spec.mg_hi as f32).min(m_hi_from_g152);
            if m_hi_eff <= m_lo_eff + 0.01 {
                continue;
            }
            let sample_mg = m_lo_eff + (m_hi_eff - m_lo_eff) * u_m * u_m;
            let app_mag = sample_mg + 5.0 * cz.max(0.05).log10() - 5.0;

            let (font_px, alpha_u8) = if only_visible_parts {
                let cutoff = if realistic { m_lim } else { settings.viz_mag_limit };
                let excess = cutoff - app_mag;
                if excess <= 0.0 {
                    continue;
                }
                let vis_ramp = (excess / 1.8).clamp(0.0, 1.0);
                let a = ((1.0 - (-0.55 * excess).exp()) * vis_ramp * opacity_mult * 195.0)
                    .round()
                    .clamp(0.0, 225.0) as u8;
                let px_sz = (6.8 + 1.15 * excess * size_mult.sqrt()).clamp(6.8, 15.0);
                (px_sz, a)
            } else if realistic {
                let excess = (m_lim + 0.35) - app_mag;
                if excess <= 0.0 {
                    continue;
                }
                let a = ((1.0 - (-0.42 * excess).exp()) * opacity_mult * 215.0)
                    .round()
                    .clamp(0.0, 225.0) as u8;
                let px_sz = (7.5 + 1.35 * excess).clamp(7.5, 16.0);
                (px_sz, a)
            } else {
                let viz_lim = settings.viz_mag_limit;
                let vis_fade = ((viz_lim + 0.6 - app_mag) / 2.2).clamp(0.0, 1.0);
                if vis_fade <= 0.004 {
                    continue;
                }
                let lum = ((viz_lim + 0.5) - app_mag).clamp(0.2, 13.5);
                let a = (((0.18 + 0.085 * lum) * brightness).clamp(0.08, 0.85)
                    * vis_fade
                    * opacity_mult
                    * 255.0)
                    .round()
                    .clamp(0.0, 225.0) as u8;
                let px_sz = (7.2 + 0.72 * lum * size_mult).clamp(7.2, 15.5);
                (px_sz, a)
            };
            if alpha_u8 == 0 {
                continue;
            }

            let col = if is_in_flight {
                egui::Color32::from_rgba_unmultiplied(110, 215, 255, alpha_u8)
            } else {
                egui::Color32::from_rgba_unmultiplied(255, 198, 108, alpha_u8)
            };
            painter.text(
                pos,
                egui::Align2::CENTER_CENTER,
                "?",
                egui::FontId::monospace(font_px),
                col,
            );
            drawn += 1;
        }
    }
}

/// Phase 3 Mode 4 (`DirectHpx`): Soft volumetric "Fog of War" mist puffs sampled volume-uniformly
/// inside each curved HEALPix brick, with puff radius scaled to the brick's local linear width.
fn draw_missing_curved_hpx_fog_of_war(
    ctx: &egui::Context,
    painter: &egui::Painter,
    view: &View3D,
    state: &mut Gaia3DState,
    pivot: Vec3,
) {
    const MAX_BRICKS: usize = 220;

    let sprite_id = state.ensure_star_sprite(ctx);
    let settings = &state.settings;
    let realistic = settings.realistic_photometry;
    let cutoff = if realistic {
        settings.limiting_mag() as f64 + 0.35
    } else {
        settings.viz_mag_limit as f64 + 0.60
    };
    let opacity_mult = settings.missing_viz_opacity.clamp(0.1, 2.5);
    let min_d = settings.min_dist_pc;
    let max_d = settings.max_dist_pc;
    let use_focus = settings.use_focus_cutoff;
    let focus_r2 = settings.focus_radius_pc * settings.focus_radius_pc;
    let eye = view.eye;
    let focal = view.focal_px as f32;
    let rect = view.rect.expand(160.0);

    let mut mesh = egui::Mesh::with_texture(sprite_id);
    for &(hk, is_in_flight) in state.direct_hpx_unloaded_visible.iter().take(MAX_BRICKS) {
        let Some(f) = HpxFrustum3D::from_key(hk) else {
            continue;
        };
        let mag_fade = ((cutoff - f.brightest_possible_app_mag_from(eye)) / 2.4)
            .clamp(0.0, 1.0) as f32;
        if mag_fade <= 0.01 {
            continue;
        }
        let d_near3 = f.d_near * f.d_near * f.d_near;
        let d_span3 = f.d_far * f.d_far * f.d_far - d_near3;
        let ang_w = f.angular_width_rad();
        let radial_w = f.d_far - f.d_near;
        let seed_base = hpx_key_seed(hk);
        let puffs = match hk.order {
            0 => 6usize,
            1 => 5usize,
            _ => 4usize,
        };

        for k in 0..puffs {
            let s = splitmix64(seed_base ^ (k as u64).wrapping_mul(0x94d049bb133111eb));
            let dx = 0.12 + 0.76 * hash_unit_f64(s.wrapping_add(0x9e3779b97f4a7c15));
            let dy = 0.12 + 0.76 * hash_unit_f64(s.wrapping_add(0xbf58476d1ce4e5b9));
            let ur = 0.10 + 0.80 * hash_unit_f64(s.wrapping_add(0x94d049bb133111eb));

            let d_sun64 = (d_near3 + ur * d_span3).cbrt();
            let d_sun = d_sun64 as f32;
            if settings.use_dist_cutoff && (d_sun < min_d || d_sun > max_d) {
                continue;
            }
            let u = hpx_dxdy_to_galactic(hk.order, hk.ipix, dx, dy);
            let px = (u.x * d_sun64) as f32;
            let py = (u.y * d_sun64) as f32;
            let pz = (u.z * d_sun64) as f32;

            if use_focus {
                let fx = px - pivot.x as f32;
                let fy = py - pivot.y as f32;
                let fz = pz - pivot.z as f32;
                if fx * fx + fy * fy + fz * fz > focus_r2 {
                    continue;
                }
            }

            let Some((sx, sy, cz)) = view.project_f32(px, py, pz) else {
                continue;
            };
            if !rect.contains(egui::pos2(sx, sy)) {
                continue;
            }

            let local_w = radial_w.min(d_sun64 * ang_w);
            let rad = ((0.55 * local_w as f32) * focal / cz.max(5.0)).clamp(10.0, 150.0);
            let alpha = (mag_fade * opacity_mult * 34.0)
                .round()
                .clamp(0.0, 88.0) as u8;
            if alpha == 0 {
                continue;
            }
            let col = if is_in_flight {
                egui::Color32::from_rgba_unmultiplied(88, 205, 255, alpha)
            } else {
                egui::Color32::from_rgba_unmultiplied(255, 178, 82, alpha)
            };

            let base = mesh.vertices.len() as u32;
            mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(sx - rad, sy - rad),
                uv: egui::pos2(0.0, 0.0),
                color: col,
            });
            mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(sx + rad, sy - rad),
                uv: egui::pos2(1.0, 0.0),
                color: col,
            });
            mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(sx + rad, sy + rad),
                uv: egui::pos2(1.0, 1.0),
                color: col,
            });
            mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(sx - rad, sy + rad),
                uv: egui::pos2(0.0, 1.0),
                color: col,
            });
            mesh.indices
                .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
    if !mesh.indices.is_empty() {
        painter.add(egui::Shape::mesh(mesh));
    }
}

/// Mode 1: Translucent 3D hatched/tinted cubes showing exact unloaded cube bounds.
fn draw_missing_translucent_cubes(
    painter: &egui::Painter,
    view: &View3D,
    state: &Gaia3DState,
    pivot: Vec3,
) {
    const MAX_CUBES: usize = 160;
    let settings = &state.settings;
    let opacity_mult = settings.missing_viz_opacity.clamp(0.1, 2.5);
    let eye = view.eye;
    let realistic = settings.realistic_photometry;
    let vis_lim = if realistic {
        settings.limiting_mag() as f64 + 0.35
    } else {
        settings.viz_mag_limit as f64 + 0.60
    };
    let (r_eye, r_pivot, pivot_weight) = state.legacy_streaming_bubble_radii();

    let mut boxes = collect_unloaded_boxes(state, eye);
    // Guarantee every actively downloading (blue) cube is kept inside MAX_CUBES!
    boxes.sort_by_key(|b| !b.in_flight);
    let mut ordered: Vec<(f64, UnloadedBox)> = boxes
        .into_iter()
        .take(MAX_CUBES)
        .map(|b| (b.center.sub(eye).norm(), b))
        .collect();
    ordered.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

    // 12 edges connecting the 8 corners indexed by (dx | dy<<1 | dz<<2)
    const EDGES: [(usize, usize); 12] = [
        (0, 1), (2, 3), (4, 5), (6, 7),
        (0, 2), (1, 3), (4, 6), (5, 7),
        (0, 4), (1, 5), (2, 6), (3, 7),
    ];
    // 6 faces (4 corner indices in CCW order + outward normal)
    const FACES: [([usize; 4], [f64; 3]); 6] = [
        ([0, 2, 3, 1], [0.0, 0.0, -1.0]), // -Z
        ([4, 5, 7, 6], [0.0, 0.0, 1.0]),  // +Z
        ([0, 1, 5, 4], [0.0, -1.0, 0.0]), // -Y
        ([2, 6, 7, 3], [0.0, 1.0, 0.0]),  // +Y
        ([0, 4, 6, 2], [-1.0, 0.0, 0.0]), // -X
        ([1, 3, 7, 5], [1.0, 0.0, 0.0]),  // +X
    ];

    for (d_eye, bx) in ordered {
        let bubble_fade = if bx.tier.is_some() {
            1.0_f32
        } else {
            let w_eye = smoothstep_desc(r_eye, r_eye * 0.58, d_eye);
            let w_piv = if pivot_weight > 0.001 {
                pivot_weight * smoothstep_desc(r_pivot, r_pivot * 0.58, bx.center.sub(pivot).norm())
            } else {
                0.0
            };
            w_eye.max(w_piv) as f32
        };
        let mag_fade = ((vis_lim - bx.brightest_app_mag) / 2.2).clamp(0.0, 1.0) as f32;
        let strength = (bubble_fade * mag_fade * opacity_mult).clamp(0.0, 1.4);
        if strength <= 0.015 {
            continue;
        }
        let is_in_flight = bx.in_flight;
        let ((x0, x1), (y0, y1), (z0, z1)) = bx.bounds;
        let corners_3d = [
            Vec3::new(x0, y0, z0),
            Vec3::new(x1, y0, z0),
            Vec3::new(x0, y1, z0),
            Vec3::new(x1, y1, z0),
            Vec3::new(x0, y0, z1),
            Vec3::new(x1, y0, z1),
            Vec3::new(x0, y1, z1),
            Vec3::new(x1, y1, z1),
        ];

        let (r, g, b) = if is_in_flight {
            (96u8, 212u8, 255u8)
        } else {
            (255u8, 194u8, 96u8)
        };

        let eye_inside = eye.x > x0
            && eye.x < x1
            && eye.y > y0
            && eye.y < y1
            && eye.z > z0
            && eye.z < z1;

        // Project all 8 corners for translucent faces + subtle diagonal hatch texture
        let proj_corners: [Option<egui::Pos2>; 8] = std::array::from_fn(|i| {
            view.project(corners_3d[i]).map(|(p, _)| p)
        });
        let fill_a = (strength * 19.0).round().clamp(0.0, 48.0) as u8;
        let hatch_a = (strength * 34.0).round().clamp(0.0, 76.0) as u8;
        if fill_a > 0 {
            let fill_col = egui::Color32::from_rgba_unmultiplied(r, g, b, fill_a);
            let hatch_stroke = egui::Stroke::new(
                0.75_f32,
                egui::Color32::from_rgba_unmultiplied(r, g, b, hatch_a),
            );
            for &(f_idx, n) in &FACES {
                let fc = Vec3::new(
                    0.25 * (corners_3d[f_idx[0]].x + corners_3d[f_idx[1]].x + corners_3d[f_idx[2]].x + corners_3d[f_idx[3]].x),
                    0.25 * (corners_3d[f_idx[0]].y + corners_3d[f_idx[1]].y + corners_3d[f_idx[2]].y + corners_3d[f_idx[3]].y),
                    0.25 * (corners_3d[f_idx[0]].z + corners_3d[f_idx[1]].z + corners_3d[f_idx[2]].z + corners_3d[f_idx[3]].z),
                );
                let to_face = fc.sub(eye);
                let dot = to_face.x * n[0] + to_face.y * n[1] + to_face.z * n[2];
                // Outside cube: draw front-facing faces (dot < 0). Inside cube: draw interior walls (dot > 0)!
                if (!eye_inside && dot >= 0.0) || (eye_inside && dot <= 0.0) {
                    continue;
                }
                if let (Some(p0), Some(p1), Some(p2), Some(p3)) = (
                    proj_corners[f_idx[0]],
                    proj_corners[f_idx[1]],
                    proj_corners[f_idx[2]],
                    proj_corners[f_idx[3]],
                ) {
                    painter.add(egui::Shape::convex_polygon(
                        vec![p0, p1, p2, p3],
                        fill_col,
                        egui::Stroke::NONE,
                    ));
                    // Subtle diagonal hatching texture across front faces
                    if hatch_a >= 8 && (p0 - p2).length_sq() > 220.0 {
                        let lerp = |a: egui::Pos2, b: egui::Pos2, t: f32| {
                            egui::pos2(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
                        };
                        painter.line_segment([lerp(p0, p1, 0.5), lerp(p0, p3, 0.5)], hatch_stroke);
                        painter.line_segment([p1, p3], hatch_stroke);
                        painter.line_segment([lerp(p1, p2, 0.5), lerp(p3, p2, 0.5)], hatch_stroke);
                    }
                }
            }
        }

        // Crisp 3D wireframe edges (clipped smoothly against camera near-plane!)
        let edge_a = (strength * 78.0).round().clamp(0.0, 155.0) as u8;
        if edge_a > 0 {
            let edge_stroke = egui::Stroke::new(
                0.85_f32,
                egui::Color32::from_rgba_unmultiplied(r, g, b, edge_a),
            );
            for &(a, b) in &EDGES {
                if let Some((pa, pb)) = view.project_segment(corners_3d[a], corners_3d[b]) {
                    painter.line_segment([pa, pb], edge_stroke);
                }
            }
        }
    }
}

/// Modes 2 & 3: Deterministic 3D `?` glyphs sampled inside each unloaded cube (works for BOTH
/// `TieredMg` using the tier's true `[M_lo, M_hi)` band AND `Legacy40pc` using `G >= 8.2`!).
fn draw_missing_question_marks(
    painter: &egui::Painter,
    view: &View3D,
    state: &Gaia3DState,
    pivot: Vec3,
    only_visible_parts: bool,
) {
    const MAX_GLYPHS: usize = 1800;

    let settings = &state.settings;
    let realistic = settings.realistic_photometry;
    let m_lim = settings.limiting_mag();
    let brightness = settings.brightness;
    let size_mult = settings.star_size;
    let opacity_mult = settings.missing_viz_opacity.clamp(0.1, 2.5);
    let min_d = settings.min_dist_pc;
    let max_d = settings.max_dist_pc;
    let use_focus = settings.use_focus_cutoff;
    let focus_r2 = settings.focus_radius_pc * settings.focus_radius_pc;
    let (r_eye, r_pivot, pivot_weight) = state.legacy_streaming_bubble_radii();
    let eye = view.eye;
    let rect = view.rect.expand(12.0);
    let boxes = collect_unloaded_boxes(state, eye);

    let mut drawn = 0usize;
    for bx in boxes {
        if drawn >= MAX_GLYPHS {
            break;
        }
        let is_in_flight = bx.in_flight;
        let size = bx.size_pc;
        let ((x0, _), (y0, _), (z0, _)) = bx.bounds;
        let (min_sun_d, max_sun_d) = match bx.tier {
            Some(t) => {
                let sp = tier_spec(t);
                (sp.min_sun_dist_pc as f32, sp.max_sun_dist_pc as f32)
            }
            None => (66.7_f32, 12_500.0_f32),
        };

        let sample_count = if only_visible_parts { 14usize } else { 6usize };
        for k in 0..sample_count {
            if drawn >= MAX_GLYPHS {
                break;
            }
            let s = splitmix64(bx.seed ^ (k as u64).wrapping_mul(0x517cc1b727220a95));
            let ux = hash_unit_f64(s.wrapping_add(0x9e3779b97f4a7c15));
            let uy = hash_unit_f64(s.wrapping_add(0xbf58476d1ce4e5b9));
            let uz = hash_unit_f64(s.wrapping_add(0x94d049bb133111eb));
            let px64 = x0 + ux * size;
            let py64 = y0 + uy * size;
            let pz64 = z0 + uz * size;
            let px = px64 as f32;
            let py = py64 as f32;
            let pz = pz64 as f32;

            let d_sun = (px * px + py * py + pz * pz).sqrt();
            if d_sun < min_sun_d
                || d_sun > max_sun_d
                || (settings.use_dist_cutoff && (d_sun < min_d || d_sun > max_d))
            {
                continue;
            }
            if use_focus {
                let dx = px - pivot.x as f32;
                let dy = py - pivot.y as f32;
                let dz = pz - pivot.z as f32;
                if dx * dx + dy * dy + dz * dz > focus_r2 {
                    continue;
                }
            }

            let bubble_fade = if bx.tier.is_some() {
                1.0_f32
            } else {
                let pv = Vec3::new(px64, py64, pz64);
                let w_eye = smoothstep_desc(r_eye, r_eye * 0.62, pv.sub(eye).norm());
                let w_piv = if pivot_weight > 0.001 {
                    pivot_weight * smoothstep_desc(r_pivot, r_pivot * 0.62, pv.sub(pivot).norm())
                } else {
                    0.0
                };
                w_eye.max(w_piv) as f32
            };
            if bubble_fade <= 0.004 {
                continue;
            }

            let Some((sx, sy, cz)) = view.project_f32(px, py, pz) else {
                continue;
            };
            let pos = egui::pos2(sx, sy);
            if !rect.contains(pos) {
                continue;
            }

            let u = hash_unit_f64(s.wrapping_add(0x2545f4914f6cdd1d)) as f32;
            let app_mag = if let Some(t) = bx.tier {
                let spec = tier_spec(t);
                let dm_sun = 5.0 * d_sun.max(0.1).log10() - 5.0;
                let m_lo_from_g82 = TIERED_MIN_G - dm_sun;
                let m_hi_from_g152 = TIERED_MAX_G - dm_sun;
                let m_lo_eff = spec
                    .mg_lo
                    .map_or(m_lo_from_g82.max(-5.5), |lo| (lo as f32).max(m_lo_from_g82));
                let m_hi_eff = (spec.mg_hi as f32).min(m_hi_from_g152);
                if m_hi_eff <= m_lo_eff + 0.01 {
                    continue;
                }
                let sample_mg = m_lo_eff + (m_hi_eff - m_lo_eff) * u * u;
                sample_mg + 5.0 * cz.max(0.05).log10() - 5.0
            } else {
                (8.2 + 2.2 * u * u) + 5.0 * (cz.max(0.05) / d_sun).log10()
            };

            let (font_px, alpha_u8) = if only_visible_parts {
                let cutoff = if realistic { m_lim } else { settings.viz_mag_limit };
                let excess = cutoff - app_mag;
                if excess <= 0.0 {
                    continue;
                }
                let vis_ramp = (excess / 1.8).clamp(0.0, 1.0);
                let a = ((1.0 - (-0.55 * excess).exp()) * vis_ramp * bubble_fade * opacity_mult * 195.0)
                    .round()
                    .clamp(0.0, 225.0) as u8;
                let px_sz = (6.8 + 1.15 * excess * size_mult.sqrt()).clamp(6.8, 15.0);
                (px_sz, a)
            } else if realistic {
                let excess = (m_lim + 0.35) - app_mag;
                if excess <= 0.0 {
                    continue;
                }
                let a = ((1.0 - (-0.42 * excess).exp()) * bubble_fade * opacity_mult * 215.0)
                    .round()
                    .clamp(0.0, 225.0) as u8;
                let px_sz = (7.5 + 1.35 * excess).clamp(7.5, 16.0);
                (px_sz, a)
            } else {
                let viz_lim = settings.viz_mag_limit;
                let vis_fade = ((viz_lim + 0.6 - app_mag) / 2.2).clamp(0.0, 1.0);
                if vis_fade <= 0.004 {
                    continue;
                }
                let lum = ((viz_lim + 0.5) - app_mag).clamp(0.2, 13.5);
                let a = (((0.18 + 0.085 * lum) * brightness).clamp(0.08, 0.85)
                    * vis_fade
                    * bubble_fade
                    * opacity_mult
                    * 255.0)
                    .round()
                    .clamp(0.0, 225.0) as u8;
                let px_sz = (7.2 + 0.72 * lum * size_mult).clamp(7.2, 15.5);
                (px_sz, a)
            };
            if alpha_u8 == 0 {
                continue;
            }

            let col = if is_in_flight {
                egui::Color32::from_rgba_unmultiplied(110, 215, 255, alpha_u8)
            } else {
                egui::Color32::from_rgba_unmultiplied(255, 198, 108, alpha_u8)
            };
            painter.text(
                pos,
                egui::Align2::CENTER_CENTER,
                "?",
                egui::FontId::monospace(font_px),
                col,
            );
            drawn += 1;
        }
    }
}

/// Mode 4: Soft volumetric "Fog of War" mist clouds scaled to each unloaded cube's size.
fn draw_missing_fog_of_war(
    ctx: &egui::Context,
    painter: &egui::Painter,
    view: &View3D,
    state: &mut Gaia3DState,
    pivot: Vec3,
) {
    const PUFFS_PER_CELL: usize = 4;
    const MAX_CELLS: usize = 220;

    let sprite_id = state.ensure_star_sprite(ctx);
    let settings = &state.settings;
    let realistic = settings.realistic_photometry;
    let cutoff = if realistic {
        settings.limiting_mag() as f64 + 0.35
    } else {
        settings.viz_mag_limit as f64 + 0.60
    };
    let opacity_mult = settings.missing_viz_opacity.clamp(0.1, 2.5);
    let min_d = settings.min_dist_pc;
    let max_d = settings.max_dist_pc;
    let use_focus = settings.use_focus_cutoff;
    let focus_r2 = settings.focus_radius_pc * settings.focus_radius_pc;
    let (r_eye, r_pivot, pivot_weight) = state.legacy_streaming_bubble_radii();
    let eye = view.eye;
    let focal = view.focal_px as f32;
    let rect = view.rect.expand(160.0);
    let boxes = collect_unloaded_boxes(state, eye);

    let mut mesh = egui::Mesh::with_texture(sprite_id);
    for bx in boxes.into_iter().take(MAX_CELLS) {
        let is_in_flight = bx.in_flight;
        let size = bx.size_pc;
        let mag_fade = ((cutoff - bx.brightest_app_mag) / 2.4).clamp(0.0, 1.0) as f32;
        if mag_fade <= 0.01 {
            continue;
        }
        let ((x0, _), (y0, _), (z0, _)) = bx.bounds;
        let (min_sun_d, max_sun_d) = match bx.tier {
            Some(t) => {
                let sp = tier_spec(t);
                (sp.min_sun_dist_pc as f32, sp.max_sun_dist_pc as f32)
            }
            None => (66.7_f32, 12_500.0_f32),
        };

        for k in 0..PUFFS_PER_CELL {
            let s = splitmix64(bx.seed ^ (k as u64).wrapping_mul(0x94d049bb133111eb));
            let ux = 0.12 + 0.76 * hash_unit_f64(s.wrapping_add(0x9e3779b97f4a7c15));
            let uy = 0.12 + 0.76 * hash_unit_f64(s.wrapping_add(0xbf58476d1ce4e5b9));
            let uz = 0.12 + 0.76 * hash_unit_f64(s.wrapping_add(0x94d049bb133111eb));
            let px64 = x0 + ux * size;
            let py64 = y0 + uy * size;
            let pz64 = z0 + uz * size;
            let px = px64 as f32;
            let py = py64 as f32;
            let pz = pz64 as f32;

            let d_sun = (px * px + py * py + pz * pz).sqrt();
            if d_sun < min_sun_d
                || d_sun > max_sun_d
                || (settings.use_dist_cutoff && (d_sun < min_d || d_sun > max_d))
            {
                continue;
            }
            if use_focus {
                let dx = px - pivot.x as f32;
                let dy = py - pivot.y as f32;
                let dz = pz - pivot.z as f32;
                if dx * dx + dy * dy + dz * dz > focus_r2 {
                    continue;
                }
            }

            let bubble_fade = if bx.tier.is_some() {
                1.0_f32
            } else {
                let pv = Vec3::new(px64, py64, pz64);
                let w_eye = smoothstep_desc(r_eye, r_eye * 0.58, pv.sub(eye).norm());
                let w_piv = if pivot_weight > 0.001 {
                    pivot_weight * smoothstep_desc(r_pivot, r_pivot * 0.58, pv.sub(pivot).norm())
                } else {
                    0.0
                };
                w_eye.max(w_piv) as f32
            };
            if bubble_fade <= 0.005 {
                continue;
            }

            let Some((sx, sy, cz)) = view.project_f32(px, py, pz) else {
                continue;
            };
            if !rect.contains(egui::pos2(sx, sy)) {
                continue;
            }

            let rad = ((0.65 * size as f32) * focal / cz.max(5.0)).clamp(10.0, 150.0);
            let alpha = (bubble_fade * mag_fade * opacity_mult * 34.0)
                .round()
                .clamp(0.0, 88.0) as u8;
            if alpha == 0 {
                continue;
            }
            let col = if is_in_flight {
                egui::Color32::from_rgba_unmultiplied(88, 205, 255, alpha)
            } else {
                egui::Color32::from_rgba_unmultiplied(255, 178, 82, alpha)
            };

            let base = mesh.vertices.len() as u32;
            mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(sx - rad, sy - rad),
                uv: egui::pos2(0.0, 0.0),
                color: col,
            });
            mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(sx + rad, sy - rad),
                uv: egui::pos2(1.0, 0.0),
                color: col,
            });
            mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(sx + rad, sy + rad),
                uv: egui::pos2(1.0, 1.0),
                color: col,
            });
            mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(sx - rad, sy + rad),
                uv: egui::pos2(0.0, 1.0),
                color: col,
            });
            mesh.indices
                .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
    if !mesh.indices.is_empty() {
        painter.add(egui::Shape::mesh(mesh));
    }
}

fn draw_cutoff_shell_rings(
    painter: &egui::Painter,
    view: &View3D,
    settings: &Gaia3DSettings,
    pivot: Vec3,
) {
    let origin = Vec3::new(0.0, 0.0, 0.0);
    // Heliocentric slice boundary rings (only drawn when Sun distance slice is enabled!)
    if settings.use_dist_cutoff {
        if settings.max_dist_pc < 11_900.0 {
            draw_3d_ring(
                painter,
                view,
                origin,
                settings.max_dist_pc as f64,
                112,
                egui::Stroke::new(1.1_f32, egui::Color32::from_rgba_unmultiplied(95, 205, 255, 95)),
                false,
            );
        }
        if settings.min_dist_pc > 1.0 {
            draw_3d_ring(
                painter,
                view,
                origin,
                settings.min_dist_pc as f64,
                96,
                egui::Stroke::new(1.0_f32, egui::Color32::from_rgba_unmultiplied(255, 198, 92, 90)),
                false,
            );
        }
    }
    // Optional focus sphere rings around current pivot
    if settings.use_focus_cutoff {
        let r = settings.focus_radius_pc as f64;
        let stroke = egui::Stroke::new(1.15_f32, egui::Color32::from_rgba_unmultiplied(110, 245, 195, 115));
        draw_3d_ring(painter, view, pivot, r, 80, stroke, false);
        draw_3d_ring(
            painter,
            view,
            pivot,
            r,
            80,
            egui::Stroke::new(0.85_f32, egui::Color32::from_rgba_unmultiplied(110, 245, 195, 65)),
            true,
        );
    }
}

fn draw_m7_guide(painter: &egui::Painter, view: &View3D, m7: &Landmark3D) {
    let sun = Vec3::new(0.0, 0.0, 0.0);
    let pos = m7.pos_pc();
    let plane_foot = Vec3::new(pos.x, pos.y, 0.0);

    // Subtle dashed sightline from Solar System -> M7 (near-plane clipped so it stays visible even when Sun is off-screen!)
    let steps = 36;
    let line_col = egui::Color32::from_rgba_unmultiplied(105, 224, 255, 85);
    for i in (0..steps).step_by(2) {
        let t0 = i as f64 / steps as f64;
        let t1 = (i + 1) as f64 / steps as f64;
        let p0 = sun.add(pos.sub(sun).scale(t0));
        let p1 = sun.add(pos.sub(sun).scale(t1));
        if let Some((s0, s1)) = view.project_segment(p0, p1) {
            painter.line_segment([s0, s1], egui::Stroke::new(1.0_f32, line_col));
        }
    }

    // Vertical drop-line from M7 down/up to the Galactic plane Z=0 (M7 sits ~22 pc south of the plane!)
    if let (Some((pm, _)), Some((pf, _))) = (view.project(pos), view.project(plane_foot)) {
        painter.line_segment(
            [pm, pf],
            egui::Stroke::new(1.0_f32, egui::Color32::from_rgba_unmultiplied(105, 224, 255, 110)),
        );
        painter.circle_filled(
            pf,
            2.4,
            egui::Color32::from_rgba_unmultiplied(105, 224, 255, 120),
        );
    }

    // Delicate 3D wireframe halo (~12 pc tidal core) around M7
    draw_3d_ring(
        painter,
        view,
        pos,
        m7.radius_pc,
        48,
        egui::Stroke::new(1.15_f32, egui::Color32::from_rgba_unmultiplied(105, 228, 255, 145)),
        false,
    );
    draw_3d_ring(
        painter,
        view,
        pos,
        m7.radius_pc,
        48,
        egui::Stroke::new(0.9_f32, egui::Color32::from_rgba_unmultiplied(105, 228, 255, 90)),
        true,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_3d_landmarks(
    painter: &egui::Painter,
    view: &View3D,
    landmarks: &[Landmark3D],
    settings: &Gaia3DSettings,
    pivot: Vec3,
    selected_landmark: Option<usize>,
    hover_pos: Option<egui::Pos2>,
    stats: &mut Gaia3DFrameStats,
) {
    // Filter landmarks cleanly by active distance cutoff & priority to keep view serene & uncluttered!
    const MAX_LABELS_ON_SCREEN: usize = 9;
    let mut candidates: Vec<(usize, &Landmark3D, egui::Pos2, f64, bool)> = Vec::new();

    for (idx, lm) in landmarks.iter().enumerate() {
        let is_sun = lm.id == "solar_system";
        let is_m7 = lm.id == "m7";
        let is_selected = selected_landmark == Some(idx);

        if settings.minimal_landmarks && !is_sun && !is_m7 && !is_selected {
            continue;
        }

        // Respect distance slice when enabled (Solar System, M7 guide, and selected landmark always shown)
        let in_heliocentric = !settings.use_dist_cutoff
            || (lm.dist_pc as f32 >= settings.min_dist_pc
                && lm.dist_pc as f32 <= settings.max_dist_pc)
            || (is_sun && settings.always_show_sun)
            || (is_m7 && settings.show_m7_guide)
            || is_selected;

        if !in_heliocentric {
            // Allow Galactic Center directional marker only when max_dist >= 400 pc
            if !(lm.kind == Landmark3DKind::GalacticCenter && settings.max_dist_pc >= 400.0) {
                continue;
            }
        }

        let pos = lm.pos_pc();
        let in_focus = if settings.use_focus_cutoff && !is_sun && !is_m7 && !is_selected {
            pos.sub(pivot).norm() <= settings.focus_radius_pc as f64 * 1.25
        } else {
            true
        };
        if !in_focus {
            continue;
        }

        // Clamp Galactic Center marker direction only when sliced closer than 4,000 pc
        let draw_pos = if lm.kind == Landmark3DKind::GalacticCenter
            && settings.use_dist_cutoff
            && settings.max_dist_pc < 4000.0
        {
            pos.normalize().scale((settings.max_dist_pc as f64 * 1.05).max(320.0))
        } else {
            pos
        };

        let Some((pt, depth)) = view.project(draw_pos) else {
            continue;
        };
        if !view.rect.shrink(6.0).contains(pt) {
            continue;
        }
        candidates.push((idx, lm, pt, depth, is_selected));
    }

    // Sort by priority (highest first), then closer to camera
    candidates.sort_by(|a, b| {
        b.4.cmp(&a.4)
            .then_with(|| b.1.priority.cmp(&a.1.priority))
            .then_with(|| a.3.partial_cmp(&b.3).unwrap_or(std::cmp::Ordering::Equal))
    });

    let mut placed_rects: Vec<egui::Rect> = Vec::new();
    let mut drawn = 0usize;

    for (idx, lm, pt, _depth, is_selected) in candidates {
        let is_sun = lm.id == "solar_system";
        let is_m7 = lm.id == "m7";
        let col = lm.kind.color();

        // Always draw subtle marker dot/crosshair for Solar System & M7; cap full text labels to avoid clutter
        if is_sun {
            painter.circle_filled(pt, 3.6, col);
            painter.circle_stroke(
                pt,
                8.5,
                egui::Stroke::new(1.2_f32, col.gamma_multiply(0.8)),
            );
            // Delicate cardinal rays
            let r1 = 10.5;
            let r2 = 14.0;
            for &(dx, dy) in &[(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                painter.line_segment(
                    [
                        pt + egui::vec2(dx * r1, dy * r1),
                        pt + egui::vec2(dx * r2, dy * r2),
                    ],
                    egui::Stroke::new(1.0_f32, col.gamma_multiply(0.65)),
                );
            }
        } else if is_m7 {
            painter.circle_stroke(pt, 6.5, egui::Stroke::new(1.5_f32, col));
            painter.circle_filled(pt, 2.3, col);
        } else {
            painter.circle_stroke(pt, 3.8, egui::Stroke::new(1.0_f32, col.gamma_multiply(0.8)));
        }

        if drawn >= MAX_LABELS_ON_SCREEN && !is_sun && !is_m7 && !is_selected {
            continue;
        }

        let label = if is_sun {
            "☀ Solar System".to_string()
        } else {
            format!(
                "{} {}  {}",
                lm.kind.glyph(),
                lm.short_name,
                settings.format_dist(lm.dist_pc)
            )
        };
        let font = if is_sun || is_m7 || is_selected {
            egui::FontId::proportional(11.5)
        } else {
            egui::FontId::proportional(10.5)
        };
        let galley = painter.layout_no_wrap(label, font, col);
        let pad_x = 5.0;
        let pad_y = 2.0;
        let offset = if is_sun {
            egui::vec2(14.0, -10.0)
        } else {
            egui::vec2(9.0, -8.0)
        };
        let pill_min = pt + offset;
        let pill_rect = egui::Rect::from_min_size(
            pill_min,
            galley.size() + egui::vec2(pad_x * 2.0, pad_y * 2.0),
        );

        // Collision check against already placed labels (+14px breathing room!)
        let padded = pill_rect.expand2(egui::vec2(10.0, 8.0));
        if !is_sun && !is_m7 && placed_rects.iter().any(|r| r.intersects(padded)) {
            continue;
        }

        let hovered = hover_pos.map_or(false, |hp| pill_rect.expand(4.0).contains(hp));
        let bg_alpha = if hovered || is_m7 || is_sun { 205 } else { 150 };
        painter.rect_filled(
            pill_rect,
            4.0,
            egui::Color32::from_rgba_unmultiplied(9, 13, 22, bg_alpha),
        );
        if is_sun || is_m7 || is_selected || hovered {
            painter.rect_stroke(
                pill_rect,
                4.0,
                egui::Stroke::new(
                    if is_m7 || hovered { 1.1_f32 } else { 0.85_f32 },
                    col.gamma_multiply(if hovered { 0.95 } else { 0.65 }),
                ),
                egui::StrokeKind::Inside,
            );
        }
        painter.galley(pill_min + egui::vec2(pad_x, pad_y), galley, col);
        placed_rects.push(pill_rect);
        stats.clickable_landmarks.push((idx, pill_rect.expand(4.0)));
        drawn += 1;
    }
    stats.landmarks_drawn = drawn;
}

fn draw_3d_hud(
    painter: &egui::Painter,
    rect: egui::Rect,
    state: &Gaia3DState,
    stats: &Gaia3DFrameStats,
) {
    let mut lines = Vec::new();
    let cutoff_str = if state.settings.use_focus_cutoff && state.settings.use_dist_cutoff {
        format!(
            "3D GAIA DR3  •  Slice {}–{}  •  Focus ≤ {}  •  {} stars",
            state.settings.format_dist(state.settings.min_dist_pc as f64),
            state.settings.format_dist(state.settings.max_dist_pc as f64),
            state.settings.format_dist(state.settings.focus_radius_pc as f64),
            stats.stars_in_cutoff,
        )
    } else if state.settings.use_focus_cutoff {
        format!(
            "3D GAIA DR3  •  Focus ≤ {}  •  {} stars",
            state.settings.format_dist(state.settings.focus_radius_pc as f64),
            stats.stars_in_cutoff,
        )
    } else if state.settings.use_dist_cutoff {
        format!(
            "3D GAIA DR3  •  Slice {}–{}  •  {} stars",
            state.settings.format_dist(state.settings.min_dist_pc as f64),
            state.settings.format_dist(state.settings.max_dist_pc as f64),
            stats.stars_in_cutoff,
        )
    } else {
        format!("3D GAIA DR3  •  Full Milky Way  •  {} stars", stats.stars_in_cutoff)
    };
    lines.push((cutoff_str, egui::Color32::from_rgb(135, 220, 255)));

    if !state.loading_keys.is_empty() {
        lines.push((
            format!("Streaming {} Gaia DR3 catalog(s)...", state.loading_keys.len()),
            egui::Color32::from_rgb(255, 206, 115),
        ));
    }

    if state.settings.realistic_photometry {
        lines.push((
            format!(
                "LINEAR HDR NIGHT-SKY: {:+.1} EV  •  CIE Glare {:.1}×  •  m_lim ≈ {:.1} [N]",
                state.settings.exposure_ev,
                state.settings.cie_glare_strength,
                state.settings.limiting_mag(),
            ),
            egui::Color32::from_rgb(155, 232, 190),
        ));
    }

    if state.settings.transverse_jitter_experiment {
        lines.push((
            format!(
                "EXPERIMENT ON: +{:.2}× σ_r random transverse jitter (seed #{}) [J]",
                state.settings.transverse_jitter_scale,
                state.settings.transverse_jitter_seed,
            ),
            egui::Color32::from_rgb(255, 196, 98),
        ));
    }

    let active_star = stats
        .hovered_star
        .map(|s| (s, false))
        .or_else(|| state.selected_star.map(|s| (s, true)));
    if let Some((st, is_pinned)) = active_star {
        let (ident, _) = st.identity_and_copy_text();
        let sigma = state.settings.error_bar_sigma;
        let (d_near, d_far) = st.dist_bounds_sigma(sigma);
        let unit_scale = if state.settings.use_light_years {
            PC_TO_LY as f32
        } else {
            1.0
        };
        let unit_lbl = if state.settings.use_light_years { "ly" } else { "pc" };
        let err_txt = if st.plx_err_mas > 1e-6 {
            let plus = (d_far - st.dist_pc) * unit_scale;
            let minus = (st.dist_pc - d_near) * unit_scale;
            format!(
                " (+{:.1} / -{:.1} {}, {:.0}σ | ϖ={:.2}±{:.2} mas, {:.1}%)",
                plus,
                minus,
                unit_lbl,
                sigma,
                st.parallax_mas(),
                st.plx_err_mas,
                st.parallax_rel_err() * 100.0,
            )
        } else {
            String::new()
        };
        let prefix = if is_pinned { "📌" } else { "★" };
        lines.push((
            format!(
                "{} {}  |  {}{}  |  G={:.2}  M_G={:.2}  BP-RP={:+.2}  [C: Copy]",
                prefix,
                ident,
                state.settings.format_dist(st.dist_pc as f64),
                err_txt,
                st.g_mag,
                st.abs_mag,
                st.bp_rp,
            ),
            if is_pinned {
                egui::Color32::from_rgb(255, 224, 130)
            } else {
                egui::Color32::from_rgb(220, 236, 255)
            },
        ));
    }

    let font = egui::FontId::monospace(11.0);
    let mut y = rect.top() + 10.0;
    let x = rect.left() + 12.0;
    for (text, col) in lines {
        let galley = painter.layout_no_wrap(text, font.clone(), col);
        let box_rect = egui::Rect::from_min_size(
            egui::pos2(x, y),
            galley.size() + egui::vec2(12.0, 6.0),
        );
        painter.rect_filled(
            box_rect,
            5.0,
            egui::Color32::from_rgba_unmultiplied(8, 12, 22, 185),
        );
        painter.rect_stroke(
            box_rect,
            5.0,
            egui::Stroke::new(0.8_f32, egui::Color32::from_rgba_unmultiplied(65, 95, 140, 120)),
            egui::StrokeKind::Inside,
        );
        painter.galley(egui::pos2(x + 6.0, y + 3.0), galley, col);
        y += box_rect.height() + 4.0;
    }

    // Bottom-right subtle control hint
    let hint = "Left-Drag: Orbit  •  Right/Shift-Drag: Pan  •  Scroll: Zoom  •  Click Star: Pin  •  [C]: Copy Star  •  [N]: Night-Sky  •  [V]: 2D";
    let g_hint = painter.layout_no_wrap(
        hint.to_string(),
        egui::FontId::proportional(10.5),
        egui::Color32::from_rgba_unmultiplied(150, 168, 196, 175),
    );
    let h_pos = egui::pos2(
        rect.right() - g_hint.size().x - 14.0,
        rect.bottom() - g_hint.size().y - 10.0,
    );
    let h_rect = egui::Rect::from_min_size(h_pos - egui::vec2(6.0, 3.0), g_hint.size() + egui::vec2(12.0, 6.0));
    painter.rect_filled(
        h_rect,
        4.0,
        egui::Color32::from_rgba_unmultiplied(7, 10, 18, 155),
    );
    painter.galley(h_pos, g_hint, egui::Color32::from_rgb(165, 182, 208));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_m7_galactic_coordinates_and_cutoff() {
        let landmarks = all_3d_landmarks();
        let m7 = landmarks.iter().find(|l| l.id == "m7").expect("M7 exists");
        let pos = m7.pos_pc();
        // M7 sits at l ≈ 355.9°, b ≈ -4.5°, d ≈ 280 pc -> X ≈ +278, Y ≈ -20, Z ≈ -22 pc
        assert!((pos.norm() - 280.0).abs() < 0.1);
        assert!(pos.x > 270.0 && pos.x < 281.0, "M7 X should be ~278 pc, got {}", pos.x);
        assert!(pos.y > -30.0 && pos.y < -10.0, "M7 Y should be ~-20 pc, got {}", pos.y);
        assert!(pos.z > -30.0 && pos.z < -15.0, "M7 Z should be ~-22 pc, got {}", pos.z);

        let m7_star = Star3D::from_icrs(4039978718000001, m7.ra_deg, m7.dec_deg, 280.0, 0.04, 6.0, 0.05, LAYER_CELL);
        let bg_bulge = Star3D::from_icrs(4039978718000002, m7.ra_deg, m7.dec_deg, 1800.0, 0.06, 9.0, 1.4, LAYER_ALLSKY);
        let fg_star = Star3D::from_icrs(4039978718000003, m7.ra_deg, m7.dec_deg, 80.0, 0.02, 7.0, 0.8, LAYER_ALLSKY);

        // Verify asymmetric 1σ radial parallax bounds on M7 star (ϖ ≈ 3.571 ± 0.04 mas -> ~±3.1 pc)
        let (dn, df) = m7_star.dist_bounds_sigma(1.0);
        assert!(dn < 278.0 && dn > 275.0, "d_near expected ~276.9 pc, got {}", dn);
        assert!(df > 282.0 && df < 285.0, "d_far expected ~283.2 pc, got {}", df);
        assert!(df - 280.0 > 280.0 - dn, "1/(ϖ-σ) far tail should be slightly wider than near tail");

        let mut cfg = Gaia3DSettings::default();
        assert!(cfg.star_passes_cutoff(&bg_bulge, pos), "With use_dist_cutoff=false, full Milky Way passes");
        cfg.use_dist_cutoff = true;
        cfg.min_dist_pc = 245.0;
        cfg.max_dist_pc = 315.0;
        assert!(cfg.star_passes_cutoff(&m7_star, pos));
        assert!(!cfg.star_passes_cutoff(&bg_bulge, pos));
        assert!(!cfg.star_passes_cutoff(&fg_star, pos));

        // Focus sphere cutoff around M7 rejects a star at 280 pc on the opposite side of the sky
        let opposite_280pc = Star3D::from_icrs(999, 88.0, 34.0, 280.0, 0.04, 6.5, 0.4, LAYER_ALLSKY);
        cfg.use_focus_cutoff = true;
        cfg.focus_radius_pc = 35.0;
        assert!(cfg.star_passes_cutoff(&m7_star, pos));
        assert!(!cfg.star_passes_cutoff(&opposite_280pc, pos));
    }

    #[test]
    fn test_bp_rp_color_temperature_and_cache_roundtrip() {
        let blue = bp_rp_to_rgb(-0.3);
        let red = bp_rp_to_rgb(2.8);
        assert!(blue[2] > blue[0], "Hot O/B star should be blue-dominant: {:?}", blue);
        assert!(red[0] > red[2], "Cool M star should be red-dominant: {:?}", red);

        let sample = vec![
            Star3D::from_icrs(4039978718123456, 268.463, -34.793, 280.0, 0.042, 6.2, 0.05, LAYER_CELL),
            Star3D::from_icrs(32349, 101.287, -16.716, 2.64, 1.34, -1.46, 0.0, LAYER_CURATED),
        ];
        let tmp_path = std::env::temp_dir().join("gaia3d_unit_test_cache.bin");
        save_stars_cache(&tmp_path, &sample).expect("save cache");
        let loaded = load_stars_cache(&tmp_path).expect("load cache");
        let _ = fs::remove_file(&tmp_path);

        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].catalog_id, 4039978718123456);
        assert_eq!(loaded[1].catalog_id, 32349);
        assert!((loaded[0].dist_pc - 280.0).abs() < 1e-3);
        assert!((loaded[0].plx_err_mas - 0.042).abs() < 1e-5);
        assert_eq!(loaded[0].layer, LAYER_CELL);
        assert!((loaded[1].g_mag - (-1.46)).abs() < 1e-4);

        let (disp_gaia, copy_gaia) = loaded[0].identity_and_copy_text();
        assert_eq!(disp_gaia, "Gaia DR3 4039978718123456");
        assert_eq!(copy_gaia, "Gaia DR3 4039978718123456");

        let (disp_sirius, copy_sirius) = loaded[1].identity_and_copy_text();
        assert!(disp_sirius.contains("Sirius") && disp_sirius.contains("HIP 32349"), "got {}", disp_sirius);
        assert_eq!(copy_sirius, "Sirius (HIP 32349)");
    }

    #[test]
    fn test_transverse_jitter_orthogonal_and_matches_sigma_r() {
        let star = Star3D::from_icrs(123456789, 268.463, -34.793, 280.0, 0.05, 11.0, 0.7, LAYER_CELL);
        let (dn, df) = star.dist_bounds_sigma(1.0);
        let sigma_r = 0.5 * (df - dn);
        let n = 4000usize;
        let mut sum_sq = 0.0_f64;
        for i in 0..n {
            let (ox, oy, oz) = transverse_jitter_offset(&star, i, 42, 1.0);
            // Must be strictly perpendicular to the radial Sun->Star vector
            let dot = (ox * star.x + oy * star.y + oz * star.z) / star.dist_pc;
            assert!(dot.abs() < 1e-3, "Jitter offset should be orthogonal to radial axis, dot={}", dot);
            sum_sq += (ox * ox + oy * oy + oz * oz) as f64;
        }
        // E[|offset|^2] = E[g1^2 + g2^2] * sigma_r^2 = 2 * sigma_r^2
        let rms_per_axis = (sum_sq / (2.0 * n as f64)).sqrt();
        let rel_diff = (rms_per_axis - sigma_r as f64).abs() / sigma_r as f64;
        assert!(
            rel_diff < 0.05,
            "Transverse per-axis RMS ({:.3} pc) should match radial sigma_r ({:.3} pc)",
            rms_per_axis,
            sigma_r
        );
    }

    #[test]
    fn test_sptype_to_bp_rp_and_hipparcos_dedup() {
        assert!(sptype_to_bp_rp("B2V") < 0.0);
        assert!(sptype_to_bp_rp("A0Vvar").abs() < 0.1);
        assert!(sptype_to_bp_rp("G2V") > 0.7 && sptype_to_bp_rp("G2V") < 0.95);
        assert!(sptype_to_bp_rp("M2Ia") > 2.0);

        // Verify deduplication removes stars present in Gaia DR3 and keeps Gaia-missing Sirius
        let mut st = Gaia3DState::new(Path::new("data"), None);
        st.datasets.insert(
            "allsky".to_string(),
            vec![Star3D::from_icrs(5550001, 10.0, 20.0, 50.0, 0.05, 3.8, 0.5, LAYER_ALLSKY)],
        );
        st.datasets.insert(
            "hipparcos".to_string(),
            vec![
                // Same star as Gaia DR3 (shifted 10 arcsec by proper motion) -> should be deduplicated
                Star3D::from_icrs(1001, 10.002, 20.001, 50.2, 0.4, 3.85, 0.5, LAYER_CURATED),
                // Sirius (not in Gaia DR3) -> must be kept in BOTH 3D and 2D patch!
                Star3D::from_icrs(32349, 101.287, -16.716, 2.64, 1.34, -1.44, 0.0, LAYER_CURATED),
            ],
        );
        st.rebuild_flat_stars();
        assert_eq!(st.hipparcos_patched_count, 1);
        assert_eq!(st.missing_bright_2d.len(), 1);
        assert!((st.missing_bright_2d[0].v_mag - (-1.44)).abs() < 1e-4);
    }

    #[test]
    fn test_project_segment_clips_endpoint_behind_camera() {
        let cam = Camera3D {
            target: Vec3::new(10.0, 0.0, 0.0),
            distance: 10.0, // eye at (0,0,0) looking toward +X
            yaw: 0.0,
            pitch: 0.0,
            fov_deg: 60.0,
        };
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 800.0));
        let view = cam.build_view(rect);
        // Star A in front at (+100, 0, 0); Star B behind camera at (-50, +80, 0)
        let seg = view.project_segment(Vec3::new(100.0, 0.0, 0.0), Vec3::new(-50.0, 80.0, 0.0));
        assert!(seg.is_some(), "Segment crossing near-plane must clip into viewport, not vanish!");
        let (p0, p1) = seg.unwrap();
        assert!(rect.expand(4.0).contains(p0));
        assert!(rect.expand(4.0).contains(p1));
        assert!((p0 - p1).length() > 100.0, "Clipped line should span visibly across viewport");

        // Exact 5-plane AABB frustum test must reject a giant 640 pc cube strictly behind the camera
        // (even though its 554 pc circumsphere would falsely protrude in front of the near plane!)
        let behind_640 = ((-650.0, -10.0), (-320.0, 320.0), (-320.0, 320.0));
        assert!(
            !view.aabb_in_frustum(behind_640),
            "640 pc cube strictly behind camera (x <= -10) must be rejected by exact AABB frustum test"
        );
        let in_front_640 = ((10.0, 650.0), (-320.0, 320.0), (-320.0, 320.0));
        assert!(
            view.aabb_in_frustum(in_front_640),
            "640 pc cube directly in front of camera must pass AABB frustum test"
        );
    }

    #[test]
    fn test_spatial_cell_bounding_cone_encloses_entire_cube() {
        // Test cells near 100 pc, M7 (~280 pc), M6 (~487 pc), and 1000 pc
        let test_positions = [
            Vec3::new(95.0, 25.0, -15.0),
            Vec3::new(278.4, -20.2, -21.9), // M7
            Vec3::new(480.0, -35.0, -10.0), // near M6
            Vec3::new(0.0, 1000.0, 120.0),
        ];
        for p in test_positions {
            let cell = CellKey::from_pos(p);
            assert_eq!(CellKey::from_dataset_key(&cell.dataset_key()), Some(cell));
            let q = cell
                .tap_bounding_query()
                .expect("Cell in [68, 1500] pc must yield valid TAP bounding query");
            let cone_dir = radec_deg_to_vec(q.ra_deg, q.dec_deg);
            let cos_rad = q.radius_deg.to_radians().cos();
            let ((x0, x1), (y0, y1), (z0, z1)) = cell.bounds_pc();
            // Sample 3x3x3 grid across entire cube (all 8 corners, 12 edges, 6 face centers, center)
            for ix in 0..=2 {
                for iy in 0..=2 {
                    for iz in 0..=2 {
                        let x = x0 + (x1 - x0) * (ix as f64 * 0.5);
                        let y = y0 + (y1 - y0) * (iy as f64 * 0.5);
                        let z = z0 + (z1 - z0) * (iz as f64 * 0.5);
                        let v = Vec3::new(x, y, z);
                        let d = v.norm();
                        if d <= 66.7 {
                            continue;
                        }
                        let icrs_u = galactic_to_icrs(v.normalize()).normalize();
                        let dot = icrs_u.dot(cone_dir);
                        assert!(
                            dot >= cos_rad,
                            "Cube point {:?} outside bounding cone (dot={} < cos={})",
                            v,
                            dot,
                            cos_rad
                        );
                        let plx = 1000.0 / d;
                        assert!(
                            plx >= q.min_plx && plx <= q.max_plx,
                            "Cube point {:?} plx={:.4} outside [{:.4}, {:.4}]",
                            v,
                            plx,
                            q.min_plx,
                            q.max_plx
                        );
                    }
                }
            }
        }
        // Cell right at Solar System origin must be skipped (covered by local_65pc)
        assert!(CellKey::from_pos(Vec3::new(5.0, 5.0, 5.0))
            .tap_bounding_query()
            .is_none());
    }

    #[test]
    fn test_empty_cell_cache_and_source_id_dedup() {
        let tmp = std::env::temp_dir().join("roman_star_map_empty_cell_test.bin");
        save_stars_cache(&tmp, &[]).unwrap();
        let loaded = load_stars_cache(&tmp).unwrap();
        let _ = fs::remove_file(&tmp);
        assert!(loaded.is_empty(), "Empty 0-star G3D3 cache must round-trip cleanly");

        let mut st = Gaia3DState::new(Path::new("data"), None);
        st.cache_backend = CacheBackend3D::Legacy40pc;
        let m7_star = Star3D::from_icrs(900001, 268.463, -34.793, 280.0, 0.03, 10.5, 0.2, LAYER_CELL);
        let dup_star = Star3D::from_icrs(900001, 268.463, -34.793, 280.0, 0.03, 10.5, 0.2, LAYER_LOCAL);
        let cell_key = CellKey::from_pos(m7_star.pos()).dataset_key();

        st.datasets.insert("local".to_string(), vec![dup_star]);
        st.datasets.insert(cell_key, vec![m7_star]);
        st.rebuild_flat_stars();

        let count_m7 = st.stars.iter().filter(|s| s.catalog_id == 900001).count();
        assert_eq!(count_m7, 1, "Shared Gaia source_id across layers must not double-draw");
    }

    #[test]
    fn test_octree_batch_bounding_cone_partition_and_split() {
        // 1. Verify 2x2x2 (80 pc) around M7 (~280 pc) and 4x4x4 (160 pc) around M6 (~487 pc)
        let m7_cell = CellKey::from_pos(Vec3::new(278.4, -20.2, -21.9));
        let b2 = BatchKey::enclosing(m7_cell, 2);
        assert!(b2.contains_cell(m7_cell));
        assert_eq!(b2.child_cells().len(), 8);

        let m6_cell = CellKey::from_pos(Vec3::new(480.0, -35.0, -10.0));
        let b4 = BatchKey::enclosing(m6_cell, 4);
        assert!(b4.contains_cell(m6_cell));
        assert_eq!(b4.child_cells().len(), 64);
        assert!(b4.overlaps(BatchKey::enclosing(m6_cell, 2)));

        for batch in [b2, b4] {
            let q = batch
                .tap_bounding_query()
                .expect("Outer octree super-block must yield a valid bounding TAP query");
            let cone_dir = radec_deg_to_vec(q.ra_deg, q.dec_deg);
            let cos_rad = q.radius_deg.to_radians().cos();
            let ((x0, x1), (y0, y1), (z0, z1)) = batch.bounds_pc();
            for ix in 0..=2 {
                for iy in 0..=2 {
                    for iz in 0..=2 {
                        let v = Vec3::new(
                            x0 + (x1 - x0) * (ix as f64 * 0.5),
                            y0 + (y1 - y0) * (iy as f64 * 0.5),
                            z0 + (z1 - z0) * (iz as f64 * 0.5),
                        );
                        let d = v.norm();
                        let icrs_u = galactic_to_icrs(v.normalize()).normalize();
                        assert!(
                            icrs_u.dot(cone_dir) >= cos_rad,
                            "Batch {:?} point {:?} fell outside bounding cone",
                            batch,
                            v
                        );
                        let plx = 1000.0 / d;
                        assert!(
                            plx >= q.min_plx && plx <= q.max_plx,
                            "Batch {:?} plx={:.4} outside [{:.4}, {:.4}]",
                            batch,
                            plx,
                            q.min_plx,
                            q.max_plx
                        );
                    }
                }
            }
        }

        // 2. Partitioning puts every interior star in its unique child leaf and drops outside-box stars
        let mut fake_stars = Vec::new();
        for (idx, child) in b2.child_cells().into_iter().enumerate() {
            let c = child.center_pc();
            let d = c.norm();
            let (ra, dec) = vec_to_radec_deg(galactic_to_icrs(c.normalize()));
            fake_stars.push(Star3D::from_icrs(
                1000 + idx as u64,
                ra,
                dec,
                d,
                0.02,
                11.0,
                0.7,
                LAYER_CELL,
            ));
        }
        // Add an outside-box star that fell inside the bounding cone
        let outside = Star3D::from_icrs(9999, 10.0, 20.0, 900.0, 0.05, 12.0, 0.8, LAYER_CELL);
        fake_stars.push(outside);
        let partitioned = b2.partition_stars(fake_stars);
        assert_eq!(partitioned.len(), 8);
        let kept_total: usize = partitioned.iter().map(|(_, v)| v.len()).sum();
        assert_eq!(kept_total, 8, "Each of the 8 child leaves should receive its exact 1 star; outside star discarded");

        // 3. Verify 8x8x8 (512 cells) at d ~ 700 pc + truncation fallback 8 -> 4 -> 2 -> 1
        let far_cell = CellKey::from_pos(Vec3::new(720.0, 120.0, -40.0));
        let b8 = BatchKey::enclosing(far_cell, 8);
        assert_eq!(b8.leaf_count(), 512);
        let q8 = b8
            .tap_bounding_query()
            .expect("8x8x8 super-block at ~730 pc must produce valid bounding query");
        let cone8 = radec_deg_to_vec(q8.ra_deg, q8.dec_deg);
        let cos8 = q8.radius_deg.to_radians().cos();
        let ((x0, x1), (y0, y1), (z0, z1)) = b8.bounds_pc();
        for &x in &[x0, x1] {
            for &y in &[y0, y1] {
                for &z in &[z0, z1] {
                    let v = Vec3::new(x, y, z);
                    let u = galactic_to_icrs(v.normalize()).normalize();
                    assert!(u.dot(cone8) >= cos8);
                    let plx = 1000.0 / v.norm();
                    assert!(plx >= q8.min_plx && plx <= q8.max_plx);
                }
            }
        }

        // 4. Verify <220 pc all-sky spherical parallax shell & Shell 2 geometry invariants (legacy)
        let inner_cells = BatchKey::inner_shell_cells();
        assert!(
            inner_cells.len() > 250 && inner_cells.len() < 550,
            "Inner 67–220 pc shell should cover ~300–450 leaf cubes, got {}",
            inner_cells.len()
        );
        let near_cell = CellKey::from_pos(Vec3::new(115.0, 20.0, -10.0));
        assert!(BatchKey::cell_fits_inner_shell(near_cell));

        // 5. Exhaustive mathematical proof for Shell 2 (220 < d_far <= 295 pc):
        //    - Strictly disjoint from Shell 1 (zero duplicate cubes)
        //    - Every single corner of EVERY cube in Shell 2 lies strictly inside [MID_SHELL_MIN_PLX, MID_SHELL_MAX_PLX]
        //      and every M_G <= 6.5 star at every corner has G < MID_SHELL_MAX_G!
        let inner_set: HashSet<CellKey> = inner_cells.into_iter().collect();
        let mid_cells = BatchKey::mid_shell_cells();
        assert!(
            mid_cells.len() > 500 && mid_cells.len() < 1200,
            "Mid 220–295 pc shell should cover ~600–900 leaf cubes, got {}",
            mid_cells.len()
        );
        for c in &mid_cells {
            assert!(
                !inner_set.contains(c),
                "Shell 2 cube {:?} must be strictly disjoint from Shell 1!",
                c
            );
            let ((x0, x1), (y0, y1), (z0, z1)) = c.bounds_pc();
            for &x in &[x0, x1] {
                for &y in &[y0, y1] {
                    for &z in &[z0, z1] {
                        let d = Vec3::new(x, y, z).norm();
                        let plx = 1000.0 / d;
                        assert!(
                            plx >= MID_SHELL_MIN_PLX && plx <= MID_SHELL_MAX_PLX,
                            "Shell 2 cube {:?} corner ({},{},{}) d={:.2}pc plx={:.4} outside [{:.4}, {:.4}]!",
                            c, x, y, z, d, plx, MID_SHELL_MIN_PLX, MID_SHELL_MAX_PLX
                        );
                        let g_at_mg65 = (6.5 + 5.0 * d.log10() - 5.0) as f32;
                        assert!(
                            g_at_mg65 < MID_SHELL_MAX_G,
                            "Shell 2 cube {:?} corner G(M_G=6.5)={:.3} >= {:.2}!",
                            c, g_at_mg65, MID_SHELL_MAX_G
                        );
                    }
                }
            }
        }
        let m7_home = CellKey::from_pos(Vec3::new(260.0, -10.0, -10.0));
        assert!(BatchKey::cell_fits_mid_shell(m7_home));
    }

    #[test]
    fn test_offline_mode_tracks_unloaded_blocks_without_network_fetches() {
        assert_eq!(
            CellKey::from_cache_filename("c40_-10_7_1.bin"),
            Some(CellKey {
                ix: -10,
                iy: 7,
                iz: 1
            })
        );
        assert_eq!(CellKey::from_cache_filename("other.bin"), None);

        let mut st = Gaia3DState::new(Path::new("__nonexistent_offline_test__"), None);
        st.initialized = true;
        st.set_offline_mode(true);
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1280.0, 720.0));

        // 1. Flying near M7 (~280 pc) while offline: must flag unloaded tiered cubes & launch ZERO jobs
        st.camera.target = Vec3::new(278.4, -20.2, -21.9);
        st.camera.distance = 65.0;
        st.update_visible_cell_streaming(rect, 1.0);
        st.update_visible_cell_streaming(rect, 2.0);
        assert!(
            !st.unloaded_visible_cells.is_empty(),
            "Unloaded tiered M_G cubes around M7 must be flagged while offline"
        );
        assert!(
            st.hpx_jobs_in_flight.is_empty(),
            "Offline mode must never launch network TAP jobs"
        );
        // Should include nearby fine dwarf tiers (T4/T5) AND coarser giant tiers (T1/T2)
        assert!(st.unloaded_visible_cells.iter().any(|(c, _)| c.tier >= 4));
        assert!(st.unloaded_visible_cells.iter().any(|(c, _)| c.tier <= 2));

        // 2. View from Earth at 0.0 EV (naked eye): allsky G < 8.2 already covers every visible star -> ZERO '?' blocks!
        st.apply_preset_view_from_earth(2.0);
        st.animation = None;
        st.camera.target = Vec3::new(0.0, 0.0, 0.0);
        st.camera.distance = 0.02;
        st.update_visible_cell_streaming(rect, 3.0);
        assert!(
            st.unloaded_visible_cells.is_empty(),
            "View from Earth at 0.0 EV needs no unloaded tiered cubes (allsky G<8.2 covers m_lim=6.5)"
        );

        // 3. Zoomed out 3,000 pc above the Galactic plane at m_lim=11.0:
        //    must flag Tier 0 (640 pc) supergiant cubes and ZERO Tier 5 (20 pc) dwarf cubes!
        st.settings.realistic_photometry = false;
        st.settings.viz_mag_limit = 11.0;
        st.camera.target = Vec3::new(0.0, 0.0, 0.0);
        st.camera.distance = 3000.0;
        st.camera.pitch = 1.2;
        st.update_visible_cell_streaming(rect, 4.0);
        assert!(
            st.unloaded_visible_cells.iter().any(|(c, _)| c.tier == 0),
            "Wide 3,000 pc view must surface Tier 0 (640 pc) bright supergiant cubes"
        );
        assert!(
            !st.unloaded_visible_cells.iter().any(|(c, _)| c.tier == 5),
            "Wide 3,000 pc view must NOT request Tier 5 (20 pc) faint dwarf cubes!"
        );
    }

    #[test]
    fn test_direct_hpx_offline_and_split_traversal() {
        assert_eq!(
            CacheBackend3D::from_cli_name("hpx"),
            Some(CacheBackend3D::DirectHpx)
        );
        assert_eq!(CacheBackend3D::DirectHpx.cli_name(), "hpx");

        let mut st = Gaia3DState::new(Path::new("__nonexistent_direct_hpx_test__"), None);
        st.initialized = true;
        st.set_cache_backend(CacheBackend3D::DirectHpx);
        st.set_offline_mode(true);
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1280.0, 720.0));

        // 1. Flying near M7 (~280 pc) while offline: flags curved bricks across dwarf & giant tiers, 0 net jobs
        st.camera.target = Vec3::new(278.4, -20.2, -21.9);
        st.camera.distance = 65.0;
        st.update_visible_cell_streaming(rect, 1.0);
        assert!(
            !st.direct_hpx_unloaded_visible.is_empty(),
            "DirectHpx near M7 must flag unloaded curved HEALPix bricks"
        );
        assert!(st.hpx_jobs_in_flight.is_empty());
        assert!(st.direct_hpx_unloaded_visible.iter().any(|(hk, _)| hk.tier >= 4));
        assert!(st.direct_hpx_unloaded_visible.iter().any(|(hk, _)| hk.tier <= 2));

        // 1b. `.split` subdivision: marking a visible brick as split causes traversal to emit its order+1 children!
        let split_target = st.direct_hpx_unloaded_visible[0].0;
        st.known_hpx_splits.insert(split_target);
        st.update_visible_cell_streaming(rect, 1.5);
        assert!(
            !st.direct_hpx_unloaded_visible.iter().any(|(hk, _)| *hk == split_target),
            "Split parent {:?} must not be emitted as a leaf",
            split_target
        );
        let kids = split_target.children();
        assert!(
            st.direct_hpx_unloaded_visible
                .iter()
                .any(|(hk, _)| kids.contains(hk)),
            "At least one child of split parent {:?} must appear in visible leaves",
            split_target
        );

        // 2. View from Earth at 0.0 EV (naked eye): ZERO unloaded bricks!
        st.apply_preset_view_from_earth(2.0);
        st.animation = None;
        st.camera.target = Vec3::new(0.0, 0.0, 0.0);
        st.camera.distance = 0.02;
        st.update_visible_cell_streaming(rect, 3.0);
        assert!(
            st.direct_hpx_unloaded_visible.is_empty(),
            "DirectHpx from Earth at 0.0 EV needs zero bricks (allsky G<8.2 covers m_lim=6.5)"
        );

        // 3. Zoomed out 3,000 pc above the Galactic plane at m_lim=11.0:
        //    must surface T0 supergiant bricks and ZERO T5 dwarf bricks!
        st.settings.realistic_photometry = false;
        st.settings.viz_mag_limit = 11.0;
        st.camera.target = Vec3::new(0.0, 0.0, 0.0);
        st.camera.distance = 3000.0;
        st.camera.pitch = 1.2;
        st.update_visible_cell_streaming(rect, 4.0);
        assert!(
            st.direct_hpx_unloaded_visible.iter().any(|(hk, _)| hk.tier == 0),
            "Wide 3,000 pc DirectHpx view must surface Tier 0 bricks"
        );
        assert!(
            !st.direct_hpx_unloaded_visible.iter().any(|(hk, _)| hk.tier == 5),
            "Wide 3,000 pc DirectHpx view must NOT request Tier 5 bricks"
        );
    }

    #[test]
    fn test_direct_hpx_vs_tiered_cartesian_star_equivalence() {
        use crate::gaia_hpx::{shell_plx_bounds, source_id_to_hpx_ipix};
        use crate::gaia_hpx_tiered::classify_star_tier;

        // Build a synthetic catalog of 600 stars spanning all 6 tiers (T0..T5) around M7, M6, Lagoon & Solar neighborhood
        let mut pool: Vec<Star3D> = Vec::new();
        let anchors = [
            (278.4, -20.2, -21.9, 60.0),   // M7
            (480.0, -35.0, -10.0, 120.0),  // M6
            (1240.0, 120.0, -25.0, 260.0), // Lagoon
            (120.0, 40.0, 15.0, 90.0),     // Local shell
        ];
        let mut seq = 1u64;
        for &(ax, ay, az, spread) in &anchors {
            for k in 0..150u64 {
                let s = splitmix64(seq.wrapping_mul(0x9e3779b97f4a7c15) ^ k);
                let dx = (hash_unit_f64(s) - 0.5) * 2.0 * spread;
                let dy = (hash_unit_f64(s.wrapping_add(1)) - 0.5) * 2.0 * spread;
                let dz = (hash_unit_f64(s.wrapping_add(2)) - 0.5) * 2.0 * spread;
                let p = Vec3::new(ax + dx, ay + dy, az + dz);
                let d = p.norm();
                let plx = 1000.0 / d.max(1.0);
                if !(0.085..14.95).contains(&plx) {
                    seq += 1;
                    continue;
                }
                let (ra_deg, dec_deg) = vec_to_radec_deg(galactic_to_icrs(p.normalize()));
                // Exact Gaia DR3 source_id encoding: order-12 NESTED ipix in bits [35..59]
                let ipix12 = cdshealpix::nested::get(12).hash(
                    ra_deg.rem_euclid(360.0).to_radians(),
                    dec_deg.to_radians(),
                );
                let source_id = (ipix12 << 35) | (seq & ((1u64 << 35) - 1));
                let g_mag = (8.25 + 6.90 * hash_unit_f64(s.wrapping_add(3))) as f32;
                let star = Star3D::from_icrs(source_id, ra_deg, dec_deg, d, 0.02, g_mag, 0.65, LAYER_CELL);
                if classify_star_tier(&star).is_some() {
                    pool.push(star);
                }
                seq += 1;
            }
        }
        assert!(pool.len() > 250, "Expected rich synthetic star pool, got {}", pool.len());

        // Partition the exact same star pool into curved HPX bricks AND Cartesian TieredCellKey cubes
        let mut hpx_map: HashMap<HpxTieredKey, Vec<Star3D>> = HashMap::new();
        let mut cart_map: HashMap<TieredCellKey, Vec<Star3D>> = HashMap::new();
        for &s in &pool {
            let tier = classify_star_tier(&s).unwrap();
            let plx = 1000.0 / (s.dist_pc as f64);
            let shell = (0..NUM_SHELLS)
                .find(|&sh| {
                    let (lo, hi) = shell_plx_bounds(sh);
                    plx >= lo && plx < hi
                })
                .unwrap();
            let order = default_order_for_tier_shell(tier, shell);
            let ipix = source_id_to_hpx_ipix(s.catalog_id, order);
            hpx_map
                .entry(HpxTieredKey { tier, shell, order, ipix })
                .or_default()
                .push(s);
            cart_map
                .entry(TieredCellKey::from_pos(tier, s.pos()))
                .or_default()
                .push(s);
        }

        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1280.0, 720.0));
        let poses = [
            ("M7 close-up", Vec3::new(278.4, -20.2, -21.9), 65.0, -0.8, 0.25, 11.0_f32),
            ("M6 mid-range", Vec3::new(480.0, -35.0, -10.0), 140.0, -0.4, 0.35, 11.5_f32),
            ("Solar wide", Vec3::new(0.0, 0.0, 0.0), 260.0, -0.2, 0.30, 10.5_f32),
        ];

        for (label, target, dist, yaw, pitch, m_lim) in poses {
            let mut st_hpx = Gaia3DState::new(Path::new("__nonexistent_eq_hpx__"), None);
            st_hpx.datasets.clear();
            st_hpx.initialized = true;
            st_hpx.set_offline_mode(true);
            st_hpx.set_cache_backend(CacheBackend3D::DirectHpx);
            st_hpx.camera.target = target;
            st_hpx.camera.distance = dist;
            st_hpx.camera.yaw = yaw;
            st_hpx.camera.pitch = pitch;
            st_hpx.settings.viz_mag_limit = m_lim;

            let mut st_cart = Gaia3DState::new(Path::new("__nonexistent_eq_cart__"), None);
            st_cart.datasets.clear();
            st_cart.initialized = true;
            st_cart.set_offline_mode(true);
            st_cart.set_cache_backend(CacheBackend3D::TieredMg);
            st_cart.camera = st_hpx.camera.clone();
            st_cart.settings.viz_mag_limit = m_lim;

            // Load EVERY visible curved brick into st_hpx and EVERY visible Cartesian cube into st_cart
            st_hpx.update_visible_cell_streaming(rect, 1.0);
            let hpx_vis_keys: Vec<HpxTieredKey> =
                st_hpx.direct_hpx_unloaded_visible.iter().map(|&(k, _)| k).collect();
            for hk in &hpx_vis_keys {
                if let Some(v) = hpx_map.get(hk) {
                    st_hpx.datasets.insert(hk.dataset_key(), v.clone());
                }
            }
            st_hpx.rebuild_flat_stars();

            st_cart.update_visible_cell_streaming(rect, 1.0);
            let cart_vis_keys: Vec<TieredCellKey> =
                st_cart.unloaded_visible_cells.iter().map(|&(k, _)| k).collect();
            for ck in &cart_vis_keys {
                if let Some(v) = cart_map.get(ck) {
                    st_cart.datasets.insert(ck.dataset_key(), v.clone());
                }
            }
            st_cart.rebuild_flat_stars();

            // Compare the EXACT set of stars inside the camera frustum with app_mag <= m_lim!
            let view = st_hpx.camera.build_view(rect);
            let visible_ids = |st: &Gaia3DState| -> HashSet<u64> {
                st.stars
                    .iter()
                    .filter_map(|s| {
                        let (sx, sy, cz) = view.project_f32(s.x, s.y, s.z)?;
                        if !rect.contains(egui::pos2(sx, sy)) {
                            return None;
                        }
                        let app_mag = s.abs_mag + 5.0 * cz.max(0.05).log10() - 5.0;
                        (app_mag <= m_lim).then_some(s.catalog_id)
                    })
                    .collect()
            };

            let ids_hpx = visible_ids(&st_hpx);
            let ids_cart = visible_ids(&st_cart);
            assert!(
                !ids_hpx.is_empty(),
                "Pose '{}' should have visible stars in frustum",
                label
            );
            assert_eq!(
                ids_hpx, ids_cart,
                "Pose '{}': DirectHpx ({} stars) vs TieredMg ({} stars) mismatch! only_hpx={:?} only_cart={:?}",
                label,
                ids_hpx.len(),
                ids_cart.len(),
                ids_hpx.difference(&ids_cart).take(5).collect::<Vec<_>>(),
                ids_cart.difference(&ids_hpx).take(5).collect::<Vec<_>>()
            );

            // Also verify DirectHpx requests <= HpxBandJobs than TieredMg (zero Cartesian seam over-fetch!)
            let hpx_jobs: HashSet<HpxBandJob> =
                hpx_vis_keys.iter().map(|&hk| HpxBandJob::for_chunk(hk)).collect();
            let cart_jobs: HashSet<HpxBandJob> = cart_vis_keys
                .iter()
                .flat_map(|&ck| covering_hpx_tiered_chunks_for_cell(ck))
                .map(HpxBandJob::for_chunk)
                .collect();
            assert!(
                hpx_jobs.len() <= cart_jobs.len(),
                "Pose '{}': DirectHpx requested {} band jobs vs TieredMg {} band jobs (expected <=)",
                label,
                hpx_jobs.len(),
                cart_jobs.len()
            );
        }
    }
}
