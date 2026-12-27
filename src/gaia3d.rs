use crate::constellations::{all_constellations, Constellation};
use crate::esa_tap::{execution_slots, run_async_query, TapFormat};
use crate::dr4_server::Downloads;
use crate::dr4_source::{Dr4Source, OpenDr4};
use crate::dr4_store::{distance_range, Dr4Cube, Dr4Distances, NUM_DR4_TIERS};
use crate::gaia_box_jobs::{fetch_boxes, plan_box_jobs, BoxJob, BoxResult, Patch};
use crate::gaia_boxes::{
    box_tier, BoxIndex, BoxKey, BoxMap, NEARBY_SHELLS, NUM_BOX_SHELLS, NUM_BOX_TIERS,
};
use crate::gaia_hpx_columns::{
    fetch_column, plan_column_jobs, HpxChunkIndex, HpxColumnJob, HpxColumnResult,
};
use crate::gaia_hpx_tiered::{
    covering_hpx_tiered_chunks_for_cell, hpx_dxdy_to_galactic, HpxFrustum3D, HpxTieredKey,
};
use crate::gaia_tiered::{
    tier_spec, TieredCellKey, NUM_TIERS, TIERED_MAX_G, TIERED_MIN_G,
};
use crate::night_sky::StarGlow;
use crate::star_render::SPRITE_PAD;
use crate::star_bricks::{
    BaseStars, BrickKey, BrickLoader, BrickSource, BrickStore, LoadError, LoadRequest, StarBrick,
    MAX_STARS_IN_RAM,
};
use crate::star_gpu::GpuStars;
use crate::star_render::{
    draw_realistic_error_bars, render_night_sky, render_star_sprites, StarCounter, StarHit,
};
use crate::star_vram::StarVram;
use crate::wcs::{galactic_to_icrs, icrs_to_galactic, radec_deg_to_vec, vec_to_radec_deg, Vec3};
use anyhow::{anyhow, Result};
use crossbeam_channel::{unbounded, Receiver, Sender};
use std::collections::{HashMap, HashSet};
use std::f64::consts::PI;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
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
/// Stars from Gaia DR4, and those of them within 67 pc.
pub const LAYER_DR4: u8 = 5;
pub const LAYER_DR4_NEARBY: u8 = 6;
/// Stand in for the parallax error of stars whose distance is not from a parallax.
pub const DISTANCE_FROM_SPECTRUM: f32 = -1.0;
pub const DISTANCE_GUESSED: f32 = -2.0;
/// How much longer stars that [`Star3D::fades_late`] stay visible in Data Viz mode, in magnitudes.
pub const NEARBY_EXTRA_MAG: f32 = 0.6;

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
    /// Gaia parallax 1-sigma uncertainty in milliarcseconds (mas), or [`DISTANCE_FROM_SPECTRUM`] or
    /// [`DISTANCE_GUESSED`] if the distance is not from a parallax.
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
                format!("Gaia {} Star", self.release())
            }
        } else if self.layer == LAYER_CURATED {
            format!("HIP {}", self.catalog_id)
        } else {
            format!("Gaia {} {}", self.release(), self.catalog_id)
        }
    }

    /// The data release that a Gaia star is from. The same ID can mean another star in each.
    fn release(&self) -> &'static str {
        if matches!(self.layer, LAYER_DR4 | LAYER_DR4_NEARBY) {
            "DR4"
        } else {
            "DR3"
        }
    }

    /// In Data Viz mode, stars of the base catalogs and within 67 pc stay visible [`NEARBY_EXTRA_MAG`]
    /// longer than others.
    #[inline]
    pub fn fades_late(&self) -> bool {
        !matches!(self.layer, LAYER_CELL | LAYER_DR4)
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
        if self.plx_err_mas < 0.0 {
            // Its parallax is too uncertain to use, so any limit on the error excludes the star.
            return 1.0;
        }
        if self.plx_err_mas == 0.0 {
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
    static NEXT_TMP: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_extension(format!(
        "{}-{}.tmp",
        std::process::id(),
        NEXT_TMP.fetch_add(1, Ordering::Relaxed)
    ));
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

pub(crate) fn get_esa_session_cookie(force_relogin: bool) -> Option<String> {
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

/// Per-phase timings of one ESA `TAP/async` job, as written to `tap_query.log`.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct TapTimings {
    pub total_s: f64,
    pub submit_s: f64,
    /// Waiting for one of our execution slots.
    pub slot_s: f64,
    pub queued_s: f64,
    pub exec_s: f64,
    pub dl_s: f64,
    pub polls: usize,
    pub rows: usize,
    pub bytes: usize,
}

pub(crate) fn append_tap_query_log(
    label: &str,
    status: &str,
    auth: &str,
    t: &TapTimings,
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
            "{:02}:{:02}:{:02}Z (t={}) | label=\"{}\" | status={} | auth={} | total={:.2}s (submit={:.2}s slot={:.2}s queued={:.2}s exec={:.2}s dl={:.2}s polls={}) | rows={} | bytes={} | sql=\"{}\"",
            hh,
            mm,
            ss,
            epoch,
            label,
            clean_status,
            auth,
            t.total_s,
            t.submit_s,
            t.slot_s,
            t.queued_s,
            t.exec_s,
            t.dl_s,
            t.polls,
            t.rows,
            t.bytes,
            clean_sql
        );
    }
}

/// Run an ESA Gaia DR3 query via `TAP/async` with polite retries, returning the validated body and row count.
pub(crate) fn run_esa_tap_async_with_retries(
    label: &str,
    adql: &str,
    maxrec: usize,
    format: TapFormat,
) -> Result<(Vec<u8>, usize)> {
    run_esa_tap_async_with_retries_unless(label, adql, maxrec, format, |_| false)
}

/// The same, but errors for which `is_final` holds are returned at once.
pub(crate) fn run_esa_tap_async_with_retries_unless(
    label: &str,
    adql: &str,
    maxrec: usize,
    format: TapFormat,
    is_final: fn(&anyhow::Error) -> bool,
) -> Result<(Vec<u8>, usize)> {
    let run = || run_async_query(label, adql, maxrec, format, Duration::from_secs(240));
    let mut last = run();
    for wait_ms in [2_500u64, 6_000] {
        if last.as_ref().map_or_else(is_final, |_| true) {
            break;
        }
        std::thread::sleep(Duration::from_millis(wait_ms));
        last = run();
    }
    last
}

/// Unconditional ESA Gaia DR3 `TAP/async` query runner (compatibility wrapper).
pub(crate) fn run_esa_tap_resilient(
    _client: &reqwest::blocking::Client,
    adql: &str,
    maxrec: usize,
) -> Result<String> {
    let (body, _) = run_esa_tap_async_with_retries("esa_tap", adql, maxrec, TapFormat::Csv)?;
    Ok(String::from_utf8(body)?)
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
    /// Only for the older cache backends. The default one has boxes there as well.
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

/// CLI helper to pre-download all default 3D Gaia DR3 base catalogs (All-Sky, Hipparcos).
pub fn download_default_gaia3d_sync(data_root: &Path) -> Result<()> {
    let cache_dir = data_root.join("gaia3d");
    let jobs = vec![
        CatalogJobKind::AllSkyBright,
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

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View3D {
    pub eye: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    pub forward: Vec3,
    pub center: egui::Pos2,
    pub focal_px: f64,
    pub rect: egui::Rect,
}

/// The near, left, right, top and bottom planes of a view, as normals that point inwards and their offsets.
pub struct ViewFrustum {
    planes: [(Vec3, f64); 5],
}

impl ViewFrustum {
    /// False only if the box lies entirely behind one of the planes.
    #[inline]
    pub fn touches(&self, bounds: ((f64, f64), (f64, f64), (f64, f64))) -> bool {
        let ((x0, x1), (y0, y1), (z0, z1)) = bounds;
        self.planes.iter().all(|(n, offset)| {
            let px = if n.x >= 0.0 { x1 } else { x0 };
            let py = if n.y >= 0.0 { y1 } else { y0 };
            let pz = if n.z >= 0.0 { z1 } else { z0 };
            px * n.x + py * n.y + pz * n.z >= *offset
        })
    }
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

    /// Apparent magnitude from the camera of a star at this position. It takes the true distance: the
    /// depth that [`Self::project_f32`] returns is smaller away from the center of the view.
    #[inline]
    pub fn app_mag(&self, abs_mag: f32, x: f32, y: f32, z: f32) -> f32 {
        let rx = x as f64 - self.eye.x;
        let ry = y as f64 - self.eye.y;
        let rz = z as f64 - self.eye.z;
        let dist = (rx * rx + ry * ry + rz * rz).sqrt() as f32;
        abs_mag + 5.0 * dist.max(0.05).log10() - 5.0
    }

    /// Exact 5-plane frustum-vs-AABB intersection test (near, left, right, top, bottom).
    /// Eliminates false positives on large 320–640 pc cubes whose circumsphere extended in front
    /// of the camera even when the entire cube sat behind the camera!
    #[inline]
    pub fn aabb_in_frustum(&self, bounds: ((f64, f64), (f64, f64), (f64, f64))) -> bool {
        self.frustum_of(self.rect).touches(bounds)
    }

    /// The part of space that `area` on screen shows.
    pub fn frustum_of(&self, area: egui::Rect) -> ViewFrustum {
        let slope = |px: f32| px as f64 / self.focal_px;
        let (left, right) = (slope(area.left() - self.center.x), slope(area.right() - self.center.x));
        let (bottom, top) = (slope(self.center.y - area.bottom()), slope(self.center.y - area.top()));
        let (f, r, u) = (self.forward, self.right, self.up);
        let through_eye = |n: Vec3| (n, n.dot(self.eye));
        ViewFrustum {
            planes: [
                // Near plane: (p - eye) · f >= 0.05
                (f, f.dot(self.eye) + 0.05),
                through_eye(f.scale(right).sub(r)),
                through_eye(r.sub(f.scale(left))),
                through_eye(f.scale(top).sub(u)),
                through_eye(u.sub(f.scale(bottom))),
            ],
        }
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

/// Range of [`Gaia3DSettings::night_mag_limit`]. Beyond the upper end, a view of the whole sky would need
/// more stars than fit into memory.
pub const NIGHT_MAG_LIMITS: (f32, f32) = (4.0, 14.7);

#[derive(Debug, Clone, PartialEq)]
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
    /// Mark where Gaia's data ends with a faint `×`, see [`crate::data_end`].
    pub show_data_end: bool,
    pub transverse_jitter_experiment: bool,
    /// Multiplier for the transverse jitter experiment (1.0 = exact match to 1σ radial uncertainty).
    pub transverse_jitter_scale: f32,
    /// Deterministic PRNG seed for the transverse jitter realization (click Reseed to redraw).
    pub transverse_jitter_seed: u64,
    /// Show distances in light-years as primary unit instead of parsecs.
    pub use_light_years: bool,
    /// When true, uses physically grounded exponential flux (`10^-0.4m`) with a true limiting magnitude
    /// cutoff ([`Self::limiting_mag`]) and NO artificial floor lifting dim stars.
    pub realistic_photometry: bool,
    /// True photographic exposure in EV stops for Realistic Night-Sky mode (`0.0 EV` ≈ dark-sky naked eye `m_lim = 6.5`).
    pub exposure_ev: f32,
    /// Limiting magnitude of Realistic Night-Sky mode, or `None` to follow the exposure. Stars well
    /// beyond the latter are too faint to be seen one by one, but add up to the haze of the Milky Way.
    pub night_mag_limit: Option<f32>,
    /// What very bright stars show around them in Realistic Night-Sky mode.
    pub night_glow: StarGlow,
    /// Multiplier for the light in that glow (`0.0` = bare dots).
    pub night_glow_strength: f32,
    /// Night-Sky image pixels per screen pixel in each direction. Below 1 is faster but blurred.
    pub night_resolution: f32,
    pub brightness: f32,
    pub star_size: f32,
    /// Keep the stars in video memory and project them in a shader. `false` is the slower but
    /// more conservative CPU path, in case a graphics driver has trouble with it.
    pub project_stars_on_gpu: bool,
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
            show_data_end: true,
            transverse_jitter_experiment: false,
            transverse_jitter_scale: 1.0,
            transverse_jitter_seed: 1,
            use_light_years: false,
            realistic_photometry: false,
            exposure_ev: 0.0,
            night_mag_limit: None,
            night_glow: StarGlow::Eye,
            night_glow_strength: 1.0,
            night_resolution: 1.0,
            brightness: 1.05,
            star_size: 1.0,
            project_stars_on_gpu: true,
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
    /// Limit on the relative parallax error. The top end of the slider means no limit.
    #[inline]
    pub fn plx_err_limit_pct(&self) -> Option<f32> {
        (self.max_plx_rel_err_pct < 19.95).then_some(self.max_plx_rel_err_pct)
    }

    #[inline]
    pub fn star_passes_cutoff(&self, star: &Star3D, pivot: Vec3) -> bool {
        if self.use_dist_cutoff && (star.dist_pc < self.min_dist_pc || star.dist_pc > self.max_dist_pc) {
            return false;
        }
        if let Some(limit) = self.plx_err_limit_pct() {
            if star.parallax_rel_err() * 100.0 > limit {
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

    /// Limiting magnitude in Realistic Night-Sky mode. By default that of the naked eye or camera at
    /// the current exposure (`+1 EV` = `+0.753 mag`).
    #[inline]
    pub fn limiting_mag(&self) -> f32 {
        self.night_mag_limit.unwrap_or(6.5 + self.exposure_ev * 0.752575)
    }

    /// Where stars have faded out completely in Realistic Night-Sky mode.
    #[inline]
    pub fn faintest_night_mag(&self) -> f32 {
        self.limiting_mag() + 0.5
    }

    /// Faintest apparent magnitude streamed for the current mode. Deliberately more generous than the
    /// fade-out of stars and `?` glyphs, so both reach zero opacity before leaving the visible set.
    pub fn streaming_mag_limit(&self) -> f64 {
        if self.realistic_photometry {
            self.faintest_night_mag() as f64
        } else {
            self.viz_mag_limit as f64 + 0.70
        }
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
    /// Marks where Gaia's data ends.
    pub data_end_marks: usize,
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
    /// Phase 3: Direct straight-to-HEALPix 3D frustum culling, streaming & rendering from `hpx_deep/`.
    /// The default, and the only one with all stars.
    DirectHpx,
    /// Option-A scale-invariant M_G tiered Cartesian octree (`T0..T5`: `640..20 pc`, `1.5 mag` steps).
    TieredMg,
    /// Legacy untiered `40 pc` Cartesian cache (`data/gaia3d/cells/c40_*.bin`, `115 pc` bubble).
    Legacy40pc,
    /// Gaia DR4 from the files that `prototypes/dr4-store` makes, in a folder or on a server.
    Dr4Store,
}

impl CacheBackend3D {
    pub fn cli_name(self) -> &'static str {
        match self {
            CacheBackend3D::DirectHpx => "hpx",
            CacheBackend3D::TieredMg => "tiered",
            CacheBackend3D::Legacy40pc => "legacy",
            CacheBackend3D::Dr4Store => "dr4",
        }
    }

    pub fn from_cli_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "hpx" | "direct" | "direct_hpx" | "healpix" => Some(CacheBackend3D::DirectHpx),
            "tiered" | "mg" | "new" | "cart" => Some(CacheBackend3D::TieredMg),
            "legacy" | "old" | "40pc" => Some(CacheBackend3D::Legacy40pc),
            "dr4" => Some(CacheBackend3D::Dr4Store),
            _ => None,
        }
    }
}

/// Seconds until the next attempt to open the DR4 files on a server that does not answer.
const DR4_RETRY_S: f64 = 10.0;
/// Most disk loads handed to the background loader at once. More follow as these finish.
const MAX_LOAD_REQUESTS: usize = 256;

/// Load-order handicap (in magnitudes) for chunks away from the view center or behind the camera.
fn view_penalty(view: &View3D, center: Vec3) -> f64 {
    let rel = center.sub(view.eye);
    let d_eye = rel.norm();
    let fwd_cos = if d_eye > 1e-3 { rel.dot(view.forward) / d_eye } else { 1.0 };
    let behind = if fwd_cos < 0.0 { 4.0 } else { 0.0 };
    (1.0 - fwd_cos.clamp(0.0, 1.0)) * 2.5 + behind
}

/// A download from ESA that fills the cache of one of the backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FetchJob {
    /// Boxes in `hpx_deep/`, for the default backend.
    Boxes(BoxJob),
    /// Chunks in `hpx_tiered/`, for the `TieredMg` backend.
    Column(HpxColumnJob),
}

impl FetchJob {
    fn patch(self) -> Patch {
        match self {
            FetchJob::Boxes(job) => job.patch,
            FetchJob::Column(job) => Patch::Pixel(job.order, job.ipix),
        }
    }

    fn display_label(self) -> String {
        match self {
            FetchJob::Boxes(job) => job.display_label(),
            FetchJob::Column(job) => job.display_label(),
        }
    }

    fn run(self, cache_dir: &Path) -> FetchOutcome {
        match self {
            FetchJob::Boxes(job) => FetchOutcome::Boxes(fetch_boxes(cache_dir, job)),
            FetchJob::Column(job) => FetchOutcome::Column(fetch_column(cache_dir, job)),
        }
    }
}

enum FetchOutcome {
    Boxes(BoxResult),
    Column(HpxColumnResult),
}

/// Everything the set of visible bricks depends on. While it is unchanged, nothing is recomputed.
#[derive(Clone, Copy, PartialEq)]
struct StreamSignature {
    epoch: u64,
    backend: CacheBackend3D,
    online: bool,
    camera: [f64; 7],
    viewport: egui::Vec2,
    night: bool,
    mag_limit: f64,
    dist_cutoff: Option<(f32, f32)>,
    focus_radius: Option<f32>,
}

/// Inputs of the cached [`Gaia3DState::count_stars_in_cutoff`] result.
#[derive(Clone, Copy, PartialEq)]
struct CutoffSignature {
    epoch: u64,
    backend: CacheBackend3D,
    max_plx_rel_err_pct: f32,
    dist_cutoff: Option<(f32, f32)>,
    focus: Option<(f32, [f64; 3])>,
}

/// Gaia DR4 and what is known about it.
pub struct Dr4State {
    pub source: Dr4Source,
    pub open: Option<Arc<OpenDr4>>,
    pub distances: Dr4Distances,
    pub error: Option<String>,
    /// Stars looked at so far, while the index is read or made.
    pub opening: Option<Arc<AtomicU64>>,
    /// Only what the last call of `open_dr4` finds counts.
    attempt: u64,
    /// When to try again to reach a server.
    retry_at: f64,
    /// Whether anything may be requested from a server.
    online: Arc<AtomicBool>,
    /// Visible cubes that are not downloaded yet, and whether they are on their way.
    unloaded_visible: Vec<(Dr4Cube, bool)>,
    tx: Sender<(u64, Result<OpenDr4, String>)>,
    rx: Receiver<(u64, Result<OpenDr4, String>)>,
}

impl Dr4State {
    fn new(source: Dr4Source) -> Self {
        let (tx, rx) = unbounded();
        // Rough guesses add hardly any stars to most views, but take long to load and can mislead.
        let distances = Dr4Distances::Spectrum;
        Self {
            source,
            open: None,
            distances,
            error: None,
            opening: None,
            attempt: 0,
            retry_at: 0.0,
            online: Arc::default(),
            unloaded_visible: Vec::new(),
            tx,
            rx,
        }
    }

    fn downloads(&self) -> Option<&Downloads> {
        self.open.as_ref()?.reader.downloads()
    }

    /// What is wrong with the source, if anything.
    pub fn problem(&self) -> Option<String> {
        self.error.clone().or_else(|| self.downloads()?.error())
    }
}

pub struct Gaia3DState {
    pub cache_dir: PathBuf,
    pub dr4: Dr4State,
    pub cache_backend: CacheBackend3D,
    pub camera: Camera3D,
    pub animation: Option<Camera3DAnimation>,
    pub settings: Gaia3DSettings,
    pub landmarks: Vec<Landmark3D>,
    pub constellations: Vec<Constellation>,
    pub selected_landmark: Option<usize>,
    /// Star pinned by clicking in 3D view (for easy inspection & clipboard copy).
    pub selected_star: Option<Star3D>,

    /// Base catalogs keyed by dataset ID (`"curated"`, `"hipparcos"`, `"allsky"`, `"local"`).
    pub datasets: HashMap<String, Vec<Star3D>>,
    /// Deduplicated base catalog stars, drawn in every view. Spatial chunks live in `bricks`.
    pub stars: Arc<StarBrick>,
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
    /// Sky-column queries still needed for the current view, most important first.
    pub hpx_queue: Vec<FetchJob>,
    /// Visible tiered cubes whose data is not on disk yet (`(cell, is_currently_fetching)`).
    pub unloaded_visible_cells: Vec<(TieredCellKey, bool)>,
    /// Column queries being fetched, including those waiting for an execution slot.
    pub hpx_jobs_in_flight: HashSet<FetchJob>,
    last_cell_launch_time: f64,
    hpx_failed_until: HashMap<Patch, f64>,
    /// In-memory index of materialized `data/gaia3d/tiered_cells/t{tier}_{ix}_{iy}_{iz}.bin` files on disk.
    known_disk_cells: HashSet<TieredCellKey>,
    /// In-memory index of curved L1 `data/gaia3d/hpx_tiered/*.bin` and `*.split` files on disk.
    pub hpx_index: HpxChunkIndex,
    /// The same for `data/gaia3d/hpx_deep/*.bin`.
    pub box_index: BoxIndex,
    /// Visible boxes whose data is not on disk yet (`(box, is_currently_fetching)`).
    pub direct_hpx_unloaded_visible: Vec<(BoxKey, bool)>,

    /// Spatial chunks held in memory, for all backends.
    pub bricks: BrickStore,
    loader: BrickLoader,
    /// Visible chunks that are on disk and still being read.
    pub disk_loads_pending: usize,
    /// Bumped whenever cached files, loaded bricks or running jobs change.
    stream_epoch: u64,
    stream_sig: Option<StreamSignature>,
    /// Chunk geometry is a pure function of its key and costly to derive.
    frustums: BoxMap<Option<HpxFrustum3D>>,
    cube_covers: HashMap<TieredCellKey, Arc<[HpxTieredKey]>>,
    cutoff_count: Option<(CutoffSignature, usize)>,

    // Legacy 40 pc Cartesian cache backend (kept warm alongside TieredMg for 1-click A/B comparison!)
    pub legacy_cell_queue: Vec<CellKey>,
    pub legacy_unloaded_visible: Vec<(CellKey, bool)>,
    pub legacy_batches_in_flight: HashSet<BatchKey>,
    legacy_failed_until: HashMap<BatchKey, f64>,
    legacy_truncated_batches: HashSet<BatchKey>,
    legacy_known_disk_cells: HashSet<CellKey>,
    pub legacy_inner_shell_done: bool,
    pub legacy_mid_shell_done: bool,

    pub last_stats: Gaia3DFrameStats,

    star_sprite: Option<egui::TextureHandle>,
    /// Fast star drawing, when the window's OpenGL context supports it.
    pub gpu_stars: Option<GpuStars>,
    /// Even faster: stars that stay in video memory. `None` whenever `gpu_stars` is.
    pub star_vram: Option<StarVram>,
    pub star_counter: StarCounter,
    pub(crate) night_texture: Option<egui::TextureHandle>,
    tx: Sender<FetchResult>,
    rx: Receiver<FetchResult>,
    hpx_tx: Sender<(FetchJob, FetchOutcome)>,
    hpx_rx: Receiver<(FetchJob, FetchOutcome)>,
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
        let hpx_index = HpxChunkIndex::scan(&cache_dir);
        let box_index = BoxIndex::scan(&cache_dir);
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
            dr4: Dr4State::new(Dr4Source::chosen(data_root)),
            cache_backend: CacheBackend3D::DirectHpx,
            camera: Camera3D::default(),
            animation: None,
            settings: Gaia3DSettings::default(),
            landmarks,
            constellations,
            selected_landmark: sun_idx,
            selected_star: None,
            datasets,
            stars: Arc::new(StarBrick::new(Vec::new())),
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
            known_disk_cells,
            hpx_index,
            box_index,
            direct_hpx_unloaded_visible: Vec::new(),
            bricks: BrickStore::default(),
            loader: BrickLoader::new(egui_ctx.clone()),
            disk_loads_pending: 0,
            stream_epoch: 0,
            stream_sig: None,
            frustums: BoxMap::default(),
            cube_covers: HashMap::new(),
            cutoff_count: None,
            legacy_cell_queue: Vec::new(),
            legacy_unloaded_visible: Vec::new(),
            legacy_batches_in_flight: HashSet::new(),
            legacy_failed_until: HashMap::new(),
            legacy_truncated_batches: HashSet::new(),
            legacy_known_disk_cells,
            legacy_inner_shell_done,
            legacy_mid_shell_done,
            last_stats: Gaia3DFrameStats::default(),
            star_sprite: None,
            gpu_stars: None,
            star_vram: None,
            star_counter: StarCounter::default(),
            night_texture: None,
            tx,
            rx,
            hpx_tx,
            hpx_rx,
            batch_tx,
            batch_rx,
            egui_ctx,
        };
        s.rebuild_base_stars();
        s
    }

    /// Draw stars with [`GpuStars`] if this window's OpenGL context supports it.
    pub fn enable_gpu_stars(&mut self, cc: &eframe::CreationContext<'_>) {
        let Some(gl) = &cc.gl else {
            return;
        };
        match GpuStars::new(gl, &star_sprite_image()) {
            Ok(gpu) => {
                self.gpu_stars = Some(gpu);
                self.star_vram = Some(StarVram::new(gpu.sprite_texture()));
            }
            Err(e) => eprintln!("Drawing stars without the fast GPU path: {}", e),
        }
    }

    /// Why stars are projected on the CPU in the current mode, or `None` if the GPU does it.
    pub fn cpu_projection_reason(&self) -> Option<String> {
        if !self.settings.project_stars_on_gpu {
            return Some("turned off".to_string());
        }
        let Some(vram) = &self.star_vram else {
            return Some("this OpenGL version is too old".to_string());
        };
        vram.failure(self.settings.realistic_photometry)
    }

    /// Choose where stars are projected. Choosing the GPU again retries after a failure.
    pub fn set_project_stars_on_gpu(&mut self, on_gpu: bool) {
        self.settings.project_stars_on_gpu = on_gpu;
        if let Some(vram) = self.star_vram.as_ref().filter(|_| on_gpu) {
            vram.retry();
        }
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
        self.prepare_backend();
    }

    /// Open what only the current backend needs.
    fn prepare_backend(&mut self) {
        match self.cache_backend {
            CacheBackend3D::DirectHpx => {}
            // They have no stars of their own within 67 pc.
            CacheBackend3D::TieredMg | CacheBackend3D::Legacy40pc => {
                self.request_job("local", CatalogJobKind::SolarNeighborhood);
            }
            CacheBackend3D::Dr4Store => {
                if self.dr4.opening.is_none() {
                    self.open_dr4();
                }
            }
        }
    }

    /// Open the DR4 stars in the background. If they have no index yet, it is made first, which takes a few
    /// seconds for each billion stars.
    fn open_dr4(&mut self) {
        let progress = Arc::new(AtomicU64::new(0));
        self.dr4.opening = Some(progress.clone());
        self.dr4.error = None;
        self.dr4.attempt += 1;
        self.dr4.online.store(self.is_online(), Ordering::SeqCst);
        let online = self.dr4.online.clone();
        let (source, attempt) = (self.dr4.source.clone(), self.dr4.attempt);
        let (cache_dir, tx) = (self.cache_dir.clone(), self.dr4.tx.clone());
        let ctx = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let open = OpenDr4::open(&source, &cache_dir, &progress, online, ctx.clone());
            let open = open.map_err(|e| format!("{e:#}"));
            let _ = tx.send((attempt, open));
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
    }

    /// For benchmarks and checks: wait until the index of the DR4 stars is read.
    pub fn wait_for_dr4(&mut self) {
        while self.dr4.opening.is_some() {
            std::thread::sleep(Duration::from_millis(5));
            self.poll_background(0.0);
        }
    }

    /// Read DR4 from somewhere else, or open the same place again.
    pub fn set_dr4_source(&mut self, source: Dr4Source) {
        self.dr4.source = source;
        self.dr4.open = None;
        self.rebuild_base_stars();
        self.open_dr4();
    }

    pub fn set_dr4_distances(&mut self, distances: Dr4Distances) {
        if self.dr4.distances != distances {
            self.dr4.distances = distances;
            self.rebuild_base_stars();
        }
    }

    pub fn retry_failed(&mut self) {
        self.failed_messages.clear();
        self.hpx_failed_until.clear();
        self.legacy_failed_until.clear();
        self.initialized = false;
        self.ensure_default_loaded();
    }

    /// Files on disk for the current backend's downloads.
    pub fn hpx_disk_cached_chunks_count(&self) -> usize {
        match self.cache_backend {
            CacheBackend3D::DirectHpx => self.box_index.len(),
            _ => self.hpx_index.len(),
        }
    }

    /// Instantly switch between the new Tiered M_G octree (`tiered_cells/`) and Legacy 40 pc cache (`cells/`).
    pub fn set_cache_backend(&mut self, backend: CacheBackend3D) {
        if self.cache_backend == backend {
            return;
        }
        self.cache_backend = backend;
        self.last_cam_sig.0 = f64::NAN;
        if self.initialized {
            self.prepare_backend();
        }
        self.rebuild_base_stars();
        if let Some(ctx) = &self.egui_ctx {
            ctx.request_repaint();
        }
    }

    /// Active backend's permanently cached cube/brick count on disk.
    pub fn disk_cached_cells_count(&self) -> usize {
        match self.cache_backend {
            CacheBackend3D::DirectHpx => self.hpx_disk_cached_chunks_count(),
            CacheBackend3D::TieredMg => self.known_disk_cells.len(),
            CacheBackend3D::Legacy40pc => self.legacy_known_disk_cells.len(),
            CacheBackend3D::Dr4Store => match self.dr4.downloads() {
                Some(downloads) => downloads.num_downloaded(),
                None => self.dr4.open.as_ref().map_or(0, |o| o.index.num_leaves()),
            },
        }
    }

    pub fn active_ram_loaded_count(&self) -> usize {
        self.bricks.brick_count(self.cache_backend)
    }

    pub fn ram_loaded_per_tier(&self) -> [usize; NUM_DR4_TIERS as usize] {
        self.bricks.bricks_per_tier(self.cache_backend)
    }

    /// Every star in memory that belongs to the current view mode: base catalogs plus loaded chunks.
    #[cfg(test)]
    pub fn loaded_stars(&self) -> impl Iterator<Item = &Star3D> {
        self.stars
            .stars
            .iter()
            .chain(self.bricks.bricks(self.cache_backend).flat_map(|b| b.stars.iter()))
    }

    pub fn loaded_star_count(&self) -> usize {
        self.stars.stars.len() + self.bricks.star_count(self.cache_backend)
    }

    /// Loaded stars that pass the user's cutoff settings, recounted only when either changes.
    fn count_stars_in_cutoff(&mut self) -> usize {
        let settings = &self.settings;
        let pivot = self.camera.target;
        let sig = CutoffSignature {
            epoch: self.stream_epoch,
            backend: self.cache_backend,
            max_plx_rel_err_pct: settings.max_plx_rel_err_pct,
            dist_cutoff: settings
                .use_dist_cutoff
                .then_some((settings.min_dist_pc, settings.max_dist_pc)),
            focus: settings
                .use_focus_cutoff
                .then_some((settings.focus_radius_pc, [pivot.x, pivot.y, pivot.z])),
        };
        if let Some((_, count)) = self.cutoff_count.filter(|(s, _)| *s == sig) {
            return count;
        }
        let unrestricted = sig.dist_cutoff.is_none()
            && sig.focus.is_none()
            && settings.plx_err_limit_pct().is_none();
        let count = if unrestricted {
            self.loaded_star_count()
        } else {
            use rayon::prelude::*;
            let count_in = |stars: &[Star3D]| {
                stars.iter().filter(|s| settings.star_passes_cutoff(s, pivot)).count()
            };
            let bricks: Vec<_> = self
                .bricks
                .bricks(self.cache_backend)
                .filter(|b| b.may_pass_cutoff(settings, pivot))
                .collect();
            count_in(&self.stars.stars) + bricks.par_iter().map(|b| count_in(&b.stars)).sum::<usize>()
        };
        self.cutoff_count = Some((sig, count));
        count
    }

    pub fn active_unloaded_count(&self) -> usize {
        match self.cache_backend {
            CacheBackend3D::DirectHpx => self.direct_hpx_unloaded_visible.len(),
            CacheBackend3D::TieredMg => self.unloaded_visible_cells.len(),
            CacheBackend3D::Legacy40pc => self.legacy_unloaded_visible.len(),
            CacheBackend3D::Dr4Store => self.dr4.unloaded_visible.len(),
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
            CacheBackend3D::Dr4Store => {
                self.dr4.unloaded_visible.iter().filter(|(_, inf)| *inf).count()
            }
        }
    }

    pub fn active_queue_len(&self) -> usize {
        match self.cache_backend {
            CacheBackend3D::DirectHpx | CacheBackend3D::TieredMg => self.hpx_queue.len(),
            CacheBackend3D::Legacy40pc => self.legacy_cell_queue.len(),
            CacheBackend3D::Dr4Store if !self.is_online() => 0,
            CacheBackend3D::Dr4Store => self.dr4.downloads().map_or(0, |d| d.counts().1),
        }
    }

    /// Active network fetch jobs currently running for the selected backend.
    pub fn active_tiered_jobs_count(&self) -> usize {
        match self.cache_backend {
            CacheBackend3D::DirectHpx | CacheBackend3D::TieredMg => self.hpx_jobs_in_flight.len(),
            CacheBackend3D::Legacy40pc => self.legacy_batches_in_flight.len(),
            CacheBackend3D::Dr4Store => self.dr4.downloads().map_or(0, |d| d.counts().0),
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
            CacheBackend3D::Dr4Store => self.active_streaming_unloaded_count(),
        }
    }

    /// Whether the current settings allow to download stars.
    fn is_online(&self) -> bool {
        !self.offline_mode && self.settings.stream_visible_cells
    }

    pub fn set_offline_mode(&mut self, offline: bool) {
        self.offline_mode = offline;
        self.dr4.online.store(self.is_online(), Ordering::SeqCst);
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
                    if !self.bricks.is_settled(&BrickKey::Legacy(c))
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
                    if !self.bricks.is_settled(&BrickKey::Legacy(c))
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
                    if self.bricks.is_settled(&BrickKey::Legacy(child))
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

    fn launch_fetch(&mut self, job: FetchJob) {
        if self.offline_mode {
            return;
        }
        self.hpx_jobs_in_flight.insert(job);
        self.failed_messages.remove(&job.display_label());
        let cache_dir = self.cache_dir.clone();
        let tx = self.hpx_tx.clone();
        let ctx = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send((job, job.run(&cache_dir)));
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
    }

    fn repaint_after(&self, seconds: f64) {
        if let Some(ctx) = &self.egui_ctx {
            ctx.request_repaint_after(Duration::from_secs_f64(seconds.max(0.0)));
        }
    }

    /// Track camera motion. Returns true while the camera is moving, when no new queries start.
    fn note_camera_motion(&mut self, now: f64) -> bool {
        let c = &self.camera;
        let sig = (c.target.x, c.target.y, c.target.z, c.distance, c.yaw, c.pitch);
        let last = self.last_cam_sig;
        let moved = last.0.is_nan()
            || (sig.0 - last.0).abs() > 0.25
            || (sig.1 - last.1).abs() > 0.25
            || (sig.2 - last.2).abs() > 0.25
            || (sig.3 - last.3).abs() > 0.25
            || (sig.4 - last.4).abs() > 0.005
            || (sig.5 - last.5).abs() > 0.005;
        if moved || self.animation.is_some() {
            self.last_cam_sig = sig;
            self.last_cam_move_time = now;
        }
        moved || self.animation.is_some()
    }

    /// Per-frame streaming for the selected cache backend: find the visible chunks that are not in
    /// memory, load the ones on disk in the background, and fetch the rest from ESA.
    pub fn update_visible_cell_streaming(&mut self, rect: egui::Rect, now: f64) {
        self.bricks.begin_frame();
        if !self.initialized {
            self.clear_visible_state();
            return;
        }
        let moving = self.note_camera_motion(now);
        let online = self.is_online();
        self.dr4.online.store(online, Ordering::SeqCst);
        if self.cache_backend == CacheBackend3D::Dr4Store && online {
            self.reopen_dr4_if_needed(now);
        }
        let c = &self.camera;
        let s = &self.settings;
        let sig = StreamSignature {
            epoch: self.stream_epoch,
            backend: self.cache_backend,
            online,
            camera: [c.target.x, c.target.y, c.target.z, c.distance, c.yaw, c.pitch, c.fov_deg],
            viewport: rect.size(),
            night: s.realistic_photometry,
            mag_limit: s.streaming_mag_limit(),
            dist_cutoff: s.use_dist_cutoff.then_some((s.min_dist_pc, s.max_dist_pc)),
            focus_radius: s.use_focus_cutoff.then_some(s.focus_radius_pc),
        };
        if self.stream_sig != Some(sig) {
            self.stream_sig = Some(sig);
            self.clear_visible_state();
            let view = self.camera.build_view(rect);
            match self.cache_backend {
                CacheBackend3D::DirectHpx => self.refresh_direct_hpx(&view, sig.mag_limit),
                CacheBackend3D::TieredMg => self.refresh_tiered_cubes(&view, sig.mag_limit),
                CacheBackend3D::Legacy40pc => self.refresh_legacy_cells(&view, sig.mag_limit),
                CacheBackend3D::Dr4Store => self.refresh_dr4(&view, sig.mag_limit),
            }
            self.bricks.evict_beyond(MAX_STARS_IN_RAM);
        }
        if !online {
            self.hpx_queue.clear();
            self.legacy_cell_queue.clear();
            return;
        }
        if self.hpx_queue.is_empty() && self.legacy_cell_queue.is_empty() {
            return;
        }
        // Wait until the camera rests, so flying past something does not queue queries for it.
        const SETTLE_S: f64 = 0.35;
        let idle_s = now - self.last_cam_move_time;
        if moving || idle_s < SETTLE_S {
            self.repaint_after(SETTLE_S - idle_s + 0.01);
            return;
        }
        match self.cache_backend {
            CacheBackend3D::Legacy40pc => self.launch_queued_legacy_batches(now),
            _ => self.launch_queued_fetches(now),
        }
    }

    fn clear_visible_state(&mut self) {
        self.hpx_queue.clear();
        self.unloaded_visible_cells.clear();
        self.direct_hpx_unloaded_visible.clear();
        self.legacy_cell_queue.clear();
        self.legacy_unloaded_visible.clear();
        self.dr4.unloaded_visible.clear();
        self.disk_loads_pending = 0;
    }

    fn launch_queued_fetches(&mut self, now: f64) {
        // Besides the executing queries, some download and some stand by for the next free slot.
        let max_jobs = 2 * execution_slots();
        let mut next_retry = f64::INFINITY;
        let mut launched = false;
        for job in self.hpx_queue.clone() {
            if self.hpx_jobs_in_flight.len() >= max_jobs {
                break;
            }
            if self.hpx_jobs_in_flight.iter().any(|j| j.patch() == job.patch()) {
                continue;
            }
            if let Some(&until) = self.hpx_failed_until.get(&job.patch()).filter(|&&u| now < u) {
                next_retry = next_retry.min(until);
                continue;
            }
            self.hpx_queue.retain(|&q| q != job);
            self.launch_fetch(job);
            launched = true;
        }
        if launched {
            // Re-list next frame, to show the new jobs' chunks as downloading.
            self.stream_epoch += 1;
            self.repaint_after(0.0);
        } else if next_retry.is_finite() {
            self.repaint_after(next_retry - now + 0.01);
        }
    }

    fn launch_queued_legacy_batches(&mut self, now: f64) {
        const MAX_CONCURRENT_BATCHES: usize = 4;
        const SPACING_S: f64 = 0.30;
        if self.legacy_batches_in_flight.len() >= MAX_CONCURRENT_BATCHES {
            return;
        }
        let since_last = now - self.last_cell_launch_time;
        if since_last < SPACING_S {
            self.repaint_after(SPACING_S - since_last);
            return;
        }
        let batch = self
            .legacy_cell_queue
            .iter()
            .find_map(|&c| self.choose_legacy_batch_for_cell(c, now));
        if let Some(batch) = batch {
            self.last_cell_launch_time = now;
            self.launch_legacy_batch(batch);
            self.stream_epoch += 1;
            self.repaint_after(SPACING_S);
        } else if let Some(until) =
            self.legacy_failed_until.values().copied().filter(|&u| u > now).reduce(f64::min)
        {
            self.repaint_after(until - now + 0.01);
        }
    }

    /// Hand the visible on-disk chunks to the background loader, most important first.
    fn request_loads(&mut self, loads: Vec<LoadRequest>, total: usize) {
        self.disk_loads_pending = total;
        self.loader.set_wanted(loads);
    }

    fn is_hpx_in_flight(&self, key: HpxTieredKey) -> bool {
        self.hpx_jobs_in_flight
            .iter()
            .any(|job| matches!(job, FetchJob::Column(job) if job.covers(key)))
    }

    /// Queue the column queries that provide `missing` (most important first) and are not running.
    fn plan_hpx_queue(&mut self, missing: impl IntoIterator<Item = HpxTieredKey>) {
        let mut seen = HashSet::new();
        let wanted: Vec<HpxTieredKey> = missing
            .into_iter()
            .filter(|&k| seen.insert(k) && !self.is_hpx_in_flight(k))
            .collect();
        let jobs = plan_column_jobs(&wanted, |k| self.hpx_index.is_split(k));
        self.hpx_queue = jobs.into_iter().map(FetchJob::Column).collect();
    }

    /// Cubes of the DR4 stars to load for a view, most important first. The first number says how important.
    pub fn dr4_cubes_in_view(&self, view: &View3D, vis_lim: f64) -> Vec<(f64, Dr4Cube)> {
        let Some(open) = &self.dr4.open else {
            return Vec::new();
        };
        let (settings, pivot) = (&self.settings, self.camera.target);
        let extra = if settings.realistic_photometry { 0.0 } else { NEARBY_EXTRA_MAG as f64 };
        let shown = view.frustum_of(view.rect.expand(SPRITE_PAD));
        let keep = |aabb| {
            let (near, far) = distance_range(aabb, Vec3::new(0.0, 0.0, 0.0));
            (!settings.use_dist_cutoff
                || (far >= settings.min_dist_pc as f64 && near <= settings.max_dist_pc as f64))
                && (!settings.use_focus_cutoff
                    || distance_range(aabb, pivot).0 <= settings.focus_radius_pc as f64)
        };
        let mut ranked = Vec::new();
        let limits = (vis_lim, vis_lim + extra);
        open.index.visible(view.eye, &shown, self.dr4.distances, limits, keep, |app_mag, cube| {
            let ((x0, x1), (y0, y1), (z0, z1)) = cube.aabb();
            let center = Vec3::new(x0 + x1, y0 + y1, z0 + z1).scale(0.5);
            ranked.push((app_mag + view_penalty(view, center), cube));
        });
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        ranked
    }

    /// A server may have been out of reach, or may have other files now.
    fn reopen_dr4_if_needed(&mut self, now: f64) {
        if self.dr4.opening.is_some() || !matches!(self.dr4.source, Dr4Source::Server(_)) {
            return;
        }
        if self.dr4.downloads().is_some_and(Downloads::has_other_version) {
            self.dr4.open = None;
            self.rebuild_base_stars();
        }
        if self.dr4.open.is_none() {
            if now >= self.dr4.retry_at {
                self.open_dr4();
            } else {
                self.repaint_after(self.dr4.retry_at - now + 0.01);
            }
        }
    }

    fn refresh_dr4(&mut self, view: &View3D, vis_lim: f64) {
        let Some(open) = self.dr4.open.clone() else {
            return;
        };
        let mut ranked = self.dr4_cubes_in_view(view, vis_lim);
        ranked.retain(|(_, cube)| !self.bricks.touch(&BrickKey::Dr4(*cube)));
        if let Some(downloads) = open.reader.downloads() {
            let mut missing = Vec::new();
            ranked.retain(|&(_, cube)| {
                let has = downloads.has(cube);
                if !has {
                    missing.push(cube);
                }
                has
            });
            let in_flight = downloads.set_wanted(&missing);
            self.dr4.unloaded_visible = missing.into_iter().zip(in_flight).collect();
        }
        let pending = ranked.len();
        let loads = ranked.into_iter().take(MAX_LOAD_REQUESTS).map(|(_, cube)| LoadRequest {
            key: BrickKey::Dr4(cube),
            source: BrickSource::Dr4 { dr4: open.clone(), distances: self.dr4.distances },
        });
        let loads = loads.collect();
        self.request_loads(loads, pending);
    }

    fn is_box_in_flight(&self, key: BoxKey) -> bool {
        self.hpx_jobs_in_flight
            .iter()
            .any(|job| matches!(job, FetchJob::Boxes(job) if job.covers(key)))
    }

    fn refresh_direct_hpx(&mut self, view: &View3D, vis_lim: f64) {
        let mut loads = Vec::new();
        let mut pending = 0;
        let mut missing = Vec::new();
        for (_, key) in self.rank_visible_boxes(view, vis_lim) {
            if !self.box_index.contains(key) {
                missing.push((key, self.is_box_in_flight(key)));
                continue;
            }
            pending += 1;
            if loads.len() < MAX_LOAD_REQUESTS {
                loads.push(LoadRequest {
                    key: BrickKey::Box(key),
                    source: BrickSource::File(key.path(&self.cache_dir)),
                });
            }
        }
        self.request_loads(loads, pending);
        let wanted: Vec<BoxKey> =
            missing.iter().filter(|(_, in_flight)| !in_flight).map(|(key, _)| *key).collect();
        self.hpx_queue = plan_box_jobs(&wanted).into_iter().map(FetchJob::Boxes).collect();
        self.direct_hpx_unloaded_visible = missing;
    }

    /// Top-down hierarchical HEALPix frustum traversal returning every visible, magnitude-relevant
    /// box that is not in memory yet, most important first. Boxes already in memory are marked as seen.
    fn rank_visible_boxes(&mut self, view: &View3D, vis_lim: f64) -> Vec<(f64, BoxKey)> {
        let eye = view.eye;
        let pivot = self.camera.target;
        let r_eye = eye.norm();
        let r_piv = pivot.norm();
        let (min_d, max_d) = if self.settings.use_dist_cutoff {
            (self.settings.min_dist_pc as f64, self.settings.max_dist_pc as f64)
        } else {
            (0.0, f64::INFINITY)
        };
        let use_focus = self.settings.use_focus_cutoff;
        let focus_r = self.settings.focus_radius_pc as f64;

        // Sprites of stars just outside the picture reach into it.
        let shown = view.frustum_of(view.rect.expand(SPRITE_PAD));
        let nearby_lim = if self.settings.realistic_photometry {
            vis_lim
        } else {
            vis_lim + NEARBY_EXTRA_MAG as f64
        };

        let mut ranked: Vec<(f64, BoxKey)> = Vec::new();
        let mut stack: Vec<BoxKey> = Vec::with_capacity(64);
        for tier in 0..NUM_BOX_TIERS {
            for shell in 0..NUM_BOX_SHELLS {
                let vis_lim = if shell < NEARBY_SHELLS { nearby_lim } else { vis_lim };
                let phys_r = match box_tier(tier).mg_lo {
                    Some(m_lo) => 10.0_f64.powf((vis_lim - m_lo + 5.0) / 5.0),
                    None => f64::INFINITY,
                };
                if phys_r < 0.05 {
                    continue;
                }
                let root = BoxKey { tier, shell, order: 0, ipix: 0, part: 0 };
                let Some((d_near, d_far)) = root.radial_bounds() else {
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

                let patches = if root.covers_whole_sky() { 1 } else { 12 };
                stack.extend((0..patches).map(|ipix| BoxKey { ipix, ..root }));
                while let Some(node) = stack.pop() {
                    let frustum = self
                        .frustums
                        .entry(node)
                        .or_insert_with(|| HpxFrustum3D::from_box(node));
                    let Some(frustum) = frustum else {
                        continue;
                    };
                    if !shown.touches(frustum.aabb)
                        || (use_focus && frustum.min_dist_to_point(pivot) > focus_r)
                    {
                        continue;
                    }
                    let m_brightest = frustum.brightest_possible_app_mag_from(eye);
                    if m_brightest >= vis_lim {
                        continue;
                    }
                    let rank = m_brightest + view_penalty(view, frustum.center_pc());
                    if !self.box_index.contains(node) && self.box_index.must_descend(node) {
                        stack.extend(node.children());
                    } else if !self.bricks.touch(&BrickKey::Box(node)) {
                        ranked.push((rank, node));
                    }
                }
            }
        }
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        ranked
    }

    fn refresh_tiered_cubes(&mut self, view: &View3D, vis_lim: f64) {
        let mut loads = Vec::new();
        let mut pending = 0;
        let mut unloaded = Vec::new();
        let mut needed = Vec::new();
        for (_, cell) in self.rank_visible_tiered_cubes(view, vis_lim) {
            let cube_path = self.cache_dir.join(cell.cache_rel_path());
            let source = if self.known_disk_cells.contains(&cell) {
                BrickSource::File(cube_path)
            } else {
                let cover = self
                    .cube_covers
                    .entry(cell)
                    .or_insert_with(|| covering_hpx_tiered_chunks_for_cell(cell).into());
                let (mut found, mut missing) = (Vec::new(), Vec::new());
                for &hk in cover.iter() {
                    self.hpx_index.resolve(hk, &mut found, &mut missing);
                }
                if !missing.is_empty() {
                    unloaded.push((cell, missing.iter().any(|&hk| self.is_hpx_in_flight(hk))));
                    needed.extend(missing);
                    continue;
                }
                found.sort_unstable();
                found.dedup();
                BrickSource::CubeFromChunks {
                    chunk_paths: found.iter().map(|hk| hk.bin_path(&self.cache_dir)).collect(),
                    cube_path,
                }
            };
            pending += 1;
            if loads.len() < MAX_LOAD_REQUESTS {
                loads.push(LoadRequest { key: BrickKey::Cube(cell), source });
            }
        }
        self.request_loads(loads, pending);
        self.unloaded_visible_cells = unloaded;
        self.plan_hpx_queue(needed);
    }

    /// Every visible, magnitude-relevant tiered cube that is not in memory yet, most important first.
    /// Cubes already in memory are marked as seen.
    fn rank_visible_tiered_cubes(
        &mut self,
        view: &View3D,
        vis_lim: f64,
    ) -> Vec<(f64, TieredCellKey)> {
        let eye = view.eye;
        let pivot = self.camera.target;
        let (min_d, max_d) = if self.settings.use_dist_cutoff {
            (self.settings.min_dist_pc as f64, self.settings.max_dist_pc as f64)
        } else {
            (0.0, CELL_MAX_CENTER_DIST_PC + 700.0)
        };
        let use_focus = self.settings.use_focus_cutoff;
        let focus_r = self.settings.focus_radius_pc as f64;

        let mut ranked: Vec<(f64, TieredCellKey)> = Vec::new();
        for tier in 0..NUM_TIERS {
            let spec = tier_spec(tier);
            let size = spec.size_pc;

            // Exact physics visibility radius from camera eye for this tier's brightest star M_lo!
            let phys_r = match spec.mg_lo {
                Some(m_lo) => 10.0_f64.powf((vis_lim - m_lo + 5.0) / 5.0),
                None => CELL_MAX_CENTER_DIST_PC,
            };
            // Scale-invariant per-frame box cap (`12*L`, or `14*L` for Tier 0 = 8,960 pc past Sgr A*)
            // bounds the enumeration even at extreme exposures (m_lim = 13.5).
            let max_scan_r = if tier == 0 { 14.0 * size } else { 12.0 * size };
            let r_eye_tier = phys_r.min(max_scan_r);
            if r_eye_tier < 0.05 {
                continue;
            }

            // Tight index bounds intersecting the camera physics sphere, the tier's valid Sun-distance
            // sphere, the optional Sun-distance cutoff and the optional focus sphere.
            let sun_r = if self.settings.use_dist_cutoff {
                spec.max_sun_dist_pc.min(max_d)
            } else {
                spec.max_sun_dist_pc
            };
            let index_range = |eye_v: f64, pivot_v: f64| {
                let mut lo = (eye_v - r_eye_tier - size).max(-sun_r);
                let mut hi = (eye_v + r_eye_tier + size).min(sun_r);
                if use_focus {
                    lo = lo.max(pivot_v - focus_r);
                    hi = hi.min(pivot_v + focus_r);
                }
                if lo > hi {
                    1..=0
                } else {
                    (lo / size).floor() as i32..=(hi / size).floor() as i32
                }
            };
            let (xs, ys, zs) = (
                index_range(eye.x, pivot.x),
                index_range(eye.y, pivot.y),
                index_range(eye.z, pivot.z),
            );
            for ix in xs {
                for iy in ys.clone() {
                    for iz in zs.clone() {
                        let cell = TieredCellKey { tier, ix, iy, iz };
                        // Cheapest rejections first: this loop visits tens of thousands of cubes.
                        if cell.min_dist_to_point(eye) > r_eye_tier
                            || !view.aabb_in_frustum(cell.bounds_pc())
                            || (use_focus && cell.min_dist_to_point(pivot) > focus_r)
                        {
                            continue;
                        }
                        // Exact physics brightness gate combining M_lo(tier) AND G >= 8.2!
                        let m_brightest = cell.brightest_possible_app_mag_from(eye);
                        if m_brightest >= vis_lim || self.bricks.touch(&BrickKey::Cube(cell)) {
                            continue;
                        }
                        let Some(q) = cell.tap_bounding_query() else {
                            continue;
                        };
                        if q.d_far_pc < min_d || q.d_near_pc > max_d {
                            continue;
                        }
                        ranked.push((m_brightest + view_penalty(view, cell.center_pc()), cell));
                    }
                }
            }
        }
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        ranked
    }

    fn refresh_legacy_cells(&mut self, view: &View3D, vis_lim: f64) {
        let eye = view.eye;
        let pivot = self.camera.target;
        let (r_eye, r_pivot, pivot_weight) = self.legacy_streaming_bubble_radii();
        let mut candidates: HashSet<CellKey> = HashSet::new();
        let mut add_box = |center: Vec3, radius_pc: f64| {
            let range = |v: f64| {
                ((v - radius_pc) / CELL_SIZE_PC).floor() as i32
                    ..=((v + radius_pc) / CELL_SIZE_PC).floor() as i32
            };
            for ix in range(center.x) {
                for iy in range(center.y) {
                    for iz in range(center.z) {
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
            (self.settings.min_dist_pc as f64, self.settings.max_dist_pc as f64)
        } else {
            (0.0, CELL_MAX_CENTER_DIST_PC + 500.0)
        };
        let focus_r = self.settings.focus_radius_pc as f64;

        let mut ranked: Vec<(f64, CellKey)> = Vec::new();
        for cell in candidates {
            let center = cell.center_pc();
            let d_eye = center.sub(eye).norm();
            let d_pivot = center.sub(pivot).norm();
            if self.settings.use_focus_cutoff && d_pivot > focus_r + CELL_CIRCUMRADIUS_PC {
                continue;
            }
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
            if 8.2 + 5.0 * (d_cam_min / d_sun).log10() >= vis_lim
                || self.bricks.touch(&BrickKey::Legacy(cell))
            {
                continue;
            }
            let Some(q) = cell.tap_bounding_query() else {
                continue;
            };
            if q.d_far_pc < min_d || q.d_near_pc > max_d {
                continue;
            }
            let fwd_cos = if d_eye > 1e-3 {
                center.sub(eye).dot(view.forward) / d_eye
            } else {
                1.0
            };
            ranked.push((d_pivot.min(d_eye) + (1.0 - fwd_cos.clamp(0.0, 1.0)) * 80.0, cell));
        }
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));

        let mut loads = Vec::new();
        let mut pending = 0;
        for (_, cell) in ranked {
            if self.legacy_known_disk_cells.contains(&cell) {
                pending += 1;
                if loads.len() < MAX_LOAD_REQUESTS {
                    loads.push(LoadRequest {
                        key: BrickKey::Legacy(cell),
                        source: BrickSource::File(self.cache_dir.join(cell.cache_rel_path())),
                    });
                }
                continue;
            }
            let in_flight = self.legacy_batches_in_flight.iter().any(|b| b.contains_cell(cell));
            self.legacy_unloaded_visible.push((cell, in_flight));
            if !in_flight {
                self.legacy_cell_queue.push(cell);
            }
        }
        self.request_loads(loads, pending);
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
                    self.rebuild_base_stars();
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
        while let Ok((job, outcome)) = self.hpx_rx.try_recv() {
            self.hpx_jobs_in_flight.remove(&job);
            self.stream_epoch += 1;
            let error = match outcome {
                FetchOutcome::Boxes(result) => {
                    for key in result.boxes {
                        self.box_index.insert(key);
                    }
                    result.error
                }
                FetchOutcome::Column(result) => {
                    for key in result.split {
                        self.hpx_index.insert_split(key);
                    }
                    for key in result.chunks {
                        self.hpx_index.insert(key);
                    }
                    result.error
                }
            };
            let lbl = job.display_label();
            match error {
                None => {
                    self.failed_messages.remove(&lbl);
                }
                Some(e) => {
                    self.hpx_failed_until.insert(job.patch(), now + 45.0);
                    self.failed_messages.insert(lbl.clone(), format!("{}: {}", lbl, e));
                }
            }
        }
        while let Ok((attempt, open)) = self.dr4.rx.try_recv() {
            if attempt != self.dr4.attempt {
                continue;
            }
            self.dr4.opening = None;
            match open {
                Ok(open) => self.dr4.open = Some(Arc::new(open)),
                Err(e) => {
                    self.dr4.error = Some(e);
                    // While paused, the reason is known. Then try as soon as downloads go on.
                    self.dr4.retry_at = if self.is_online() { now + DR4_RETRY_S } else { now };
                }
            }
            changed = true;
        }
        if self.dr4.downloads().is_some_and(Downloads::take_changed) {
            self.stream_epoch += 1;
        }
        for loaded in self.loader.finished() {
            self.stream_epoch += 1;
            match loaded.bricks {
                Ok(bricks) => {
                    match loaded.key {
                        // A coarser chunk fetched in the meantime already contains these stars.
                        // A larger box fetched in the meantime already contains these stars.
                        BrickKey::Box(k) if !self.box_index.is_largest(k) => continue,
                        BrickKey::Box(k) => self.bricks.remove_boxes_within(k),
                        BrickKey::Cube(c) => {
                            self.known_disk_cells.insert(c);
                        }
                        BrickKey::Legacy(_) | BrickKey::Dr4(_) => {}
                    }
                    self.bricks.insert(loaded.key, bricks);
                }
                // Asking again and again would not help.
                // They are downloaded again.
                Err(LoadError::Dr4(_)) if self.dr4.downloads().is_some() => {}
                Err(LoadError::Dr4(e)) => {
                    self.dr4.open = None;
                    self.dr4.error = Some(e);
                }
                Err(LoadError::File(unreadable)) => self.forget_cache_file(&unreadable),
            }
        }
        while let Ok(msg) = self.batch_rx.try_recv() {
            self.legacy_batches_in_flight.remove(&msg.batch);
            self.stream_epoch += 1;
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
            self.rebuild_base_stars();
        }
        changed
    }

    /// Drop an unreadable cache file from the index, so its data is fetched or rebuilt again.
    fn forget_cache_file(&mut self, path: &Path) {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return;
        };
        if let Some((key, false)) = HpxTieredKey::from_filename(name) {
            self.hpx_index.remove(key);
        } else if let Some(key) = BoxKey::from_filename(name) {
            self.box_index.remove(key);
        } else if let Some(cell) = TieredCellKey::from_cache_filename(name) {
            self.known_disk_cells.remove(&cell);
        } else if let Some(cell) = CellKey::from_cache_filename(name) {
            self.legacy_known_disk_cells.remove(&cell);
        }
    }

    /// Rebuild the deduplicated base star list from `datasets`. Spatial chunks reload afterwards,
    /// because the stars they must leave out have changed.
    pub fn rebuild_base_stars(&mut self) {
        let has_allsky = self.datasets.contains_key("allsky");
        let mut flat = Vec::new();
        let mut seen_gaia_ids: HashSet<u64> = HashSet::new();

        // All-Sky (G < 8.2) & Solar Neighborhood Shell 0 (< 66.7 pc, 8.2 <= G < 12.5). The default
        // backend has boxes with all of the latter, and DR4 comes with all stars.
        let catalogs: &[&str] = match self.cache_backend {
            CacheBackend3D::DirectHpx => &["allsky"],
            CacheBackend3D::TieredMg | CacheBackend3D::Legacy40pc => &["allsky", "local"],
            CacheBackend3D::Dr4Store => &[],
        };
        for &key in catalogs {
            if let Some(v) = self.datasets.get(key) {
                for &s in v {
                    if s.catalog_id == 0 || seen_gaia_ids.insert(s.catalog_id) {
                        flat.push(s);
                    }
                }
            }
        }
        self.loader.reset(BaseStars {
            gaia_ids: seen_gaia_ids,
            has_all_brighter_than: (has_allsky && !catalogs.is_empty()).then_some(8.2),
        });
        self.bricks.clear();
        self.stream_epoch += 1;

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
            // Bucket bright Gaia stars (G < 6.8) into 181 Galactic-Z latitude strips for O(1) dedup
            type Strips = Vec<Vec<(f32, f32, f32, f32)>>;
            let strips = |stars: &mut dyn Iterator<Item = (f32, f32, f32, f32)>| {
                let mut strips: Strips = vec![Vec::new(); 181];
                for (x, y, z, g) in stars {
                    let dist = (x * x + y * y + z * z).sqrt();
                    if g < 6.8 && dist > 0.05 {
                        let (ux, uy, uz) = (x / dist, y / dist, z / dist);
                        let bin = (((uz + 1.0) * 90.0).floor() as isize).clamp(0, 180) as usize;
                        strips[bin].push((ux, uy, uz, g));
                    }
                }
                strips
            };
            let allsky = self.datasets.get("allsky").into_iter().flatten();
            let in_dr3 = strips(&mut allsky.map(|s| (s.x, s.y, s.z, s.g_mag)));
            // The 2D map shows DR3 with every backend.
            let in_dr4 = match (&self.dr4.open, self.cache_backend) {
                (Some(open), CacheBackend3D::Dr4Store) => {
                    Some(strips(&mut open.index.bright.iter().map(|s| (s.x, s.y, s.z, s.g))))
                }
                _ => None,
            };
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

                let found_in = |strips: &Strips| {
                    let bin = (((uz + 1.0) * 90.0).floor() as isize).clamp(0, 180) as usize;
                    strips[bin.saturating_sub(1)..=(bin + 1).min(180)].iter().flatten().any(
                        |&(gx, gy, gz, gmag)| {
                            gmag < hs.g_mag + 2.0 && (ux * gx + uy * gy + uz * gz) >= cos_tol
                        },
                    )
                };
                let in_dr3 = found_in(&in_dr3);
                if !in_dr4.as_ref().map_or(in_dr3, found_in) {
                    flat.push(hs);
                    patched_count += 1;
                }
                if !in_dr3 {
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
        self.stars = Arc::new(StarBrick::new(flat));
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
        self.settings.night_glow_strength = 1.0;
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
            ctx.load_texture("gaia3d_star_psf", star_sprite_image(), egui::TextureOptions::LINEAR)
        });
        tex.id()
    }
}

/// Crisp procedural 64x64 radial star PSF: white and tintable, with smooth alpha.
pub fn star_sprite_image() -> egui::ColorImage {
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
    egui::ColorImage { size: [n, n], pixels }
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

pub fn render_gaia_3d_viewport(
    ctx: &egui::Context,
    painter: &egui::Painter,
    rect: egui::Rect,
    state: &mut Gaia3DState,
    hover_pos: Option<egui::Pos2>,
) -> Gaia3DFrameStats {
    let mut stats = Gaia3DFrameStats {
        stars_total: state.loaded_star_count(),
        stars_in_cutoff: state.count_stars_in_cutoff(),
        ..Default::default()
    };

    let cp = painter.with_clip_rect(rect);
    let view = state.camera.build_view(rect);
    let pivot = state.camera.target;

    let realistic = state.settings.realistic_photometry;
    let err_sigma = state.settings.error_bar_sigma;

    // In Realistic Night-Sky mode, render the exact linear f32 HDR starfield FIRST as the base sky,
    // then layer crisp HiDPI vectors (grid, constellations, error bars, landmarks, HUD) cleanly on top!
    let mut best_hover: Option<StarHit> = if realistic {
        render_night_sky(ctx, &cp, &view, state, hover_pos, &mut stats)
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

    // 3. Data-Viz star sprites, or radial error bars on top of the realistic sky.
    if realistic {
        draw_realistic_error_bars(&cp, &view, state);
    } else {
        best_hover = render_star_sprites(ctx, &cp, &view, state, hover_pos, &mut stats);
    }

    // 3b. Honest missing-data visualization inside unloaded visible cubes
    // (None / Translucent Hatched Cubes / Whole Cube '?' / Visible Parts '?' / Soft Fog of War).
    stats.unloaded_blocks_visible = state.active_unloaded_count();
    if state.settings.missing_viz_mode != MissingDataVizMode::Off
        && stats.unloaded_blocks_visible > 0
    {
        draw_unloaded_block_placeholders(ctx, &cp, &view, state, pivot);
    }
    stats.data_end_marks = crate::data_end::draw(&cp, &view, state);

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
    if let Some(StarHit { star: st, offset: (ox, oy, oz), .. }) = best_hover {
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

/// Nearly all DR4 stars are brighter.
const DR4_FAINTEST_G: f32 = 21.0;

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

/// Draws many `?` glyphs from a handful of pre-laid-out ones.
///
/// egui never frees the glyph atlas entries of a font size once it has been used, so drawing with
/// continuously varying sizes makes text slower and uses more memory for as long as the app runs.
/// Half-pixel steps look the same and need about 20 sizes in total.
#[derive(Default)]
struct QuestionMarkStamp {
    by_half_px: HashMap<u32, Arc<egui::Galley>>,
}

impl QuestionMarkStamp {
    fn draw(&mut self, painter: &egui::Painter, pos: egui::Pos2, font_px: f32, col: egui::Color32) {
        let half_px = (font_px * 2.0).round() as u32;
        let galley = self.by_half_px.entry(half_px).or_insert_with(|| {
            let font = egui::FontId::monospace(half_px as f32 * 0.5);
            painter.layout_no_wrap("?".to_string(), font, egui::Color32::PLACEHOLDER)
        });
        let rect = egui::Align2::CENTER_CENTER.anchor_size(pos, galley.size());
        painter.galley_with_override_text_color(rect.min, galley.clone(), col);
    }
}

/// Unified cube descriptor shared by all missing-data visualizers for BOTH `TieredMg` and `Legacy40pc`.
#[derive(Clone, Copy)]
struct UnloadedBox {
    bounds: ((f64, f64), (f64, f64), (f64, f64)),
    center: Vec3,
    size_pc: f64,
    seed: u64,
    /// `None` for `Legacy40pc`.
    range: Option<MissingStars>,
    brightest_app_mag: f64,
    in_flight: bool,
}

/// Which stars a box that is not loaded can have.
#[derive(Clone, Copy)]
struct MissingStars {
    /// Distances from the Sun in pc, absolute magnitudes, and magnitudes seen from the Sun.
    sun_dist: (f32, f32),
    abs_mag: (f32, f32),
    g: (f32, f32),
}

impl MissingStars {
    fn of_tier(tier: u8) -> Self {
        let spec = tier_spec(tier);
        Self {
            sun_dist: (spec.min_sun_dist_pc as f32, spec.max_sun_dist_pc as f32),
            abs_mag: (spec.mg_lo.map_or(-5.5, |lo| lo as f32), spec.mg_hi as f32),
            g: (TIERED_MIN_G, TIERED_MAX_G),
        }
    }
}

fn collect_unloaded_boxes(state: &Gaia3DState, eye: Vec3) -> Vec<UnloadedBox> {
    match state.cache_backend {
        CacheBackend3D::DirectHpx => Vec::new(),
        CacheBackend3D::Dr4Store => {
            let Some(open) = &state.dr4.open else {
                return Vec::new();
            };
            let unloaded = state.dr4.unloaded_visible.iter();
            let boxes = unloaded.filter_map(|&(cube, in_flight)| {
                let brightest = open.index.brightest(cube, state.dr4.distances)?;
                let (origin, size_pc) = cube.origin_and_size();
                let bounds = cube.aabb();
                Some(UnloadedBox {
                    bounds,
                    center: origin.add(Vec3::new(size_pc, size_pc, size_pc).scale(0.5)),
                    size_pc,
                    seed: splitmix64(splitmix64(cube.first) ^ cube.level as u64),
                    range: Some(MissingStars {
                        sun_dist: (0.0, f32::INFINITY),
                        abs_mag: (brightest as f32, cube.faintest_abs_mag() as f32),
                        g: (f32::NEG_INFINITY, DR4_FAINTEST_G),
                    }),
                    brightest_app_mag: brightest
                        + 5.0 * distance_range(bounds, eye).0.max(0.05).log10()
                        - 5.0,
                    in_flight,
                })
            });
            boxes.collect()
        }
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
                range: Some(MissingStars::of_tier(cell.tier)),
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
                    range: None,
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
fn box_seed(key: BoxKey) -> u64 {
    splitmix64(
        splitmix64(
            splitmix64(
                splitmix64(key.tier as u64)
                    ^ (key.shell as u64).wrapping_mul(0x517cc1b727220a95),
            ) ^ ((key.part as u64) << 8 | key.order as u64).wrapping_mul(0x9e3779b97f4a7c15),
        ) ^ key.ipix.wrapping_mul(0xbf58476d1ce4e5b9),
    )
}

/// The sky patch in which to put one of the marks in a box that is not downloaded.
fn patch_for_mark(key: BoxKey, random: u64) -> (u8, u64) {
    if key.covers_whole_sky() {
        (0, random % 12)
    } else {
        (key.order, key.ipix)
    }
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
        .filter_map(|&(key, inf)| HpxFrustum3D::from_box(key).map(|f| (f, inf)))
        .flat_map(|(f, inf)| {
            let patches = if f.whole_sky { 0..12 } else { f.ipix..f.ipix + 1 };
            patches.map(move |ipix| (HpxFrustum3D { ipix, ..f }, inf))
        })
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

        let sub: usize = if f.order <= 1 { 4 } else { 2 };
        let stride = sub + 1;
        let inv_sub = 1.0 / sub as f64;
        let mut grid_u = Vec::with_capacity(stride * stride);
        for ix in 0..=sub {
            let dx = ix as f64 * inv_sub;
            for iy in 0..=sub {
                let dy = iy as f64 * inv_sub;
                grid_u.push(hpx_dxdy_to_galactic(f.order, f.ipix, dx, dy));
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

    let mut glyphs = QuestionMarkStamp::default();
    let mut drawn = 0usize;
    for &(hk, is_in_flight) in &state.direct_hpx_unloaded_visible {
        if drawn >= MAX_GLYPHS {
            break;
        }
        let Some((d_near, d_far)) = hk.radial_bounds() else {
            continue;
        };
        let d_near3 = d_near * d_near * d_near;
        let d_span3 = d_far * d_far * d_far - d_near3;
        let seed_base = box_seed(hk);
        let tier = box_tier(hk.tier);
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
            let (order, ipix) = patch_for_mark(hk, s);
            let u = hpx_dxdy_to_galactic(order, ipix, dx, dy);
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

            let Some((sx, sy, _)) = view.project_f32(px, py, pz) else {
                continue;
            };
            let pos = egui::pos2(sx, sy);
            if !rect.contains(pos) {
                continue;
            }

            let u_m = hash_unit_f64(s.wrapping_add(0x2545f4914f6cdd1d)) as f32;
            let dm_sun = 5.0 * d_sun.max(0.1).log10() - 5.0;
            let m_lo_from_g82 = TIERED_MIN_G - dm_sun;
            let m_lo_eff = tier
                .mg_lo
                .map_or(m_lo_from_g82.max(-5.5), |lo| (lo as f32).max(m_lo_from_g82));
            let m_hi_eff = tier.mg_hi.unwrap_or(13.0) as f32;
            if m_hi_eff <= m_lo_eff + 0.01 {
                continue;
            }
            let sample_mg = m_lo_eff + (m_hi_eff - m_lo_eff) * u_m * u_m;
            let app_mag = view.app_mag(sample_mg, px, py, pz);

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
            glyphs.draw(painter, pos, font_px, col);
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
        let Some(f) = HpxFrustum3D::from_box(hk) else {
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
        let seed_base = box_seed(hk);
        let puffs = match f.order {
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
            let (order, ipix) = patch_for_mark(hk, s);
            let u = hpx_dxdy_to_galactic(order, ipix, dx, dy);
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
        let bubble_fade = if bx.range.is_some() {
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

    let mut glyphs = QuestionMarkStamp::default();
    let mut drawn = 0usize;
    for bx in boxes {
        if drawn >= MAX_GLYPHS {
            break;
        }
        let is_in_flight = bx.in_flight;
        let size = bx.size_pc;
        let ((x0, _), (y0, _), (z0, _)) = bx.bounds;
        let (min_sun_d, max_sun_d) = bx.range.map_or((66.7_f32, 12_500.0_f32), |r| r.sun_dist);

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

            let bubble_fade = if bx.range.is_some() {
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

            let Some((sx, sy, _)) = view.project_f32(px, py, pz) else {
                continue;
            };
            let pos = egui::pos2(sx, sy);
            if !rect.contains(pos) {
                continue;
            }

            let u = hash_unit_f64(s.wrapping_add(0x2545f4914f6cdd1d)) as f32;
            let app_mag = if let Some(r) = bx.range {
                let dm_sun = 5.0 * d_sun.max(0.1).log10() - 5.0;
                let m_lo_eff = r.abs_mag.0.max(r.g.0 - dm_sun);
                let m_hi_eff = r.abs_mag.1.min(r.g.1 - dm_sun);
                if m_hi_eff <= m_lo_eff + 0.01 {
                    continue;
                }
                let sample_mg = m_lo_eff + (m_hi_eff - m_lo_eff) * u * u;
                view.app_mag(sample_mg, px, py, pz)
            } else {
                let sample_mg = 8.2 + 2.2 * u * u - 5.0 * d_sun.log10() + 5.0;
                view.app_mag(sample_mg, px, py, pz)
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
            glyphs.draw(painter, pos, font_px, col);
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
        let (min_sun_d, max_sun_d) = bx.range.map_or((66.7_f32, 12_500.0_f32), |r| r.sun_dist);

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

            let bubble_fade = if bx.range.is_some() {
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
    let release = if state.cache_backend == CacheBackend3D::Dr4Store { "DR4" } else { "DR3" };
    let cutoff_str = if state.settings.use_focus_cutoff && state.settings.use_dist_cutoff {
        format!(
            "3D GAIA {release}  •  Slice {}–{}  •  Focus ≤ {}  •  {} stars",
            state.settings.format_dist(state.settings.min_dist_pc as f64),
            state.settings.format_dist(state.settings.max_dist_pc as f64),
            state.settings.format_dist(state.settings.focus_radius_pc as f64),
            stats.stars_in_cutoff,
        )
    } else if state.settings.use_focus_cutoff {
        format!(
            "3D GAIA {release}  •  Focus ≤ {}  •  {} stars",
            state.settings.format_dist(state.settings.focus_radius_pc as f64),
            stats.stars_in_cutoff,
        )
    } else if state.settings.use_dist_cutoff {
        format!(
            "3D GAIA {release}  •  Slice {}–{}  •  {} stars",
            state.settings.format_dist(state.settings.min_dist_pc as f64),
            state.settings.format_dist(state.settings.max_dist_pc as f64),
            stats.stars_in_cutoff,
        )
    } else {
        format!("3D GAIA {release}  •  Full Milky Way  •  {} stars", stats.stars_in_cutoff)
    };
    lines.push((cutoff_str, egui::Color32::from_rgb(135, 220, 255)));

    if state.cache_backend == CacheBackend3D::Dr4Store {
        let warn = egui::Color32::from_rgb(255, 206, 115);
        if let Some(stars) = &state.dr4.opening {
            let millions = stars.load(Ordering::Relaxed) / 1_000_000;
            lines.push((format!("Opening Gaia DR4: looked at {millions} million stars..."), warn));
        }
        if let Some(e) = state.dr4.problem() {
            lines.push((format!("Gaia DR4: {e}"), warn));
        }
    }
    if !state.loading_keys.is_empty() {
        lines.push((
            format!("Streaming {} Gaia DR3 catalog(s)...", state.loading_keys.len()),
            egui::Color32::from_rgb(255, 206, 115),
        ));
    }

    if state.settings.realistic_photometry {
        lines.push((
            format!(
                "LINEAR HDR NIGHT-SKY: {:+.1} EV  •  {} Glow {:.1}×  •  m_lim ≈ {:.1} [N]",
                state.settings.exposure_ev,
                state.settings.night_glow.label(),
                state.settings.night_glow_strength,
                state.settings.limiting_mag(),
            ),
            egui::Color32::from_rgb(155, 232, 190),
        ));
    }

    if stats.data_end_marks > 0 {
        lines.push((
            "×  Gaia cannot measure the distances of faint stars here".to_string(),
            egui::Color32::from_rgb(165, 178, 205),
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
        } else if st.plx_err_mas == DISTANCE_FROM_SPECTRUM {
            " (estimated from its spectrum)".to_string()
        } else if st.plx_err_mas == DISTANCE_GUESSED {
            " (rough guess!)".to_string()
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
    use crate::dr4_server::test_server::{Behavior, TestServer};
    use crate::star_render::count_without_culling;
    use crate::esa_tap::GaiaRow;
    use crate::gaia_box_jobs::store_boxes;
    use crate::gaia_boxes::{star_from_row, tier_and_shell};
    use crate::gaia_hpx::{hpx_source_id_range, source_id_to_hpx_ipix};
    use crate::gaia_hpx_columns::store_column;

    /// Tier and shell of the chunk with this star in the cache of the `TieredMg` backend.
    fn tier_and_old_shell(r: &GaiaRow) -> Option<(u8, u8)> {
        let (tier, shell) = tier_and_shell(r)?;
        // The shells from 67 pc on are the same.
        (tier < NUM_TIERS && (3..17).contains(&shell)).then(|| (tier, shell - 3))
    }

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
        st.rebuild_base_stars();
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

        // A star of the base catalogs must not be drawn again from a spatial cell.
        let dir = std::env::temp_dir().join(format!("gaia3d_dedup_test_{}", std::process::id()));
        let cell_star =
            |id| Star3D::from_icrs(id, 268.463, -34.793, 280.0, 0.03, 10.5, 0.2, LAYER_CELL);
        let cell = CellKey::from_pos(cell_star(900001).pos());
        let cell_path = dir.join("gaia3d").join(cell.cache_rel_path());
        save_stars_cache(&cell_path, &[cell_star(900001), cell_star(900002)]).unwrap();

        let mut st = Gaia3DState::new(&dir, None);
        st.initialized = true;
        st.set_offline_mode(true);
        st.set_cache_backend(CacheBackend3D::Legacy40pc);
        st.datasets.insert("local".to_string(), vec![cell_star(900001)]);
        st.rebuild_base_stars();
        st.camera.target = cell_star(900001).pos();
        st.camera.distance = 60.0;
        load_everything_on_disk(&mut st, test_viewport());
        fs::remove_dir_all(&dir).unwrap();

        let count = |id| st.loaded_stars().filter(|s| s.catalog_id == id).count();
        assert_eq!(count(900001), 1, "Shared Gaia source_id across layers must not double-draw");
        assert_eq!(count(900002), 1);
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
        st.set_offline_mode(true);
        st.initialized = true;
        st.set_cache_backend(CacheBackend3D::TieredMg);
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
        assert_eq!(st.cache_backend, CacheBackend3D::DirectHpx, "Direct HPX is the default");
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
        assert!(st.direct_hpx_unloaded_visible.iter().any(|(key, _)| key.tier >= 4));
        assert!(st.direct_hpx_unloaded_visible.iter().any(|(key, _)| key.tier <= 2));

        // 1b. Where a smaller box is on disk, the rest of the larger one is missing piece by piece.
        let key = st.direct_hpx_unloaded_visible[0].0;
        for child in key.children().skip(1) {
            st.box_index.insert(child);
        }
        st.stream_epoch += 1;
        st.update_visible_cell_streaming(rect, 1.5);
        let missing: Vec<BoxKey> = st.direct_hpx_unloaded_visible.iter().map(|m| m.0).collect();
        assert!(!missing.contains(&key));
        assert!(missing.iter().all(|k| !k.is_within(key) || *k == key.children().next().unwrap()));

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
            st.direct_hpx_unloaded_visible.iter().any(|(key, _)| key.tier == 0),
            "Wide 3,000 pc DirectHpx view must surface Tier 0 bricks"
        );
        // Dwarfs only right around the camera, however far that is from the Sun.
        let eye = st.camera.build_view(rect).eye;
        for (key, _) in st.direct_hpx_unloaded_visible.iter().filter(|(key, _)| key.tier >= 5) {
            let distance = HpxFrustum3D::from_box(*key).unwrap().min_dist_to_point(eye);
            assert!(distance < 175.0, "{:?} is {:.0} pc away", key, distance);
        }
    }

    #[test]
    fn test_direct_hpx_vs_tiered_star_equivalence_m7() {
        check_backend_equivalence("M7 close-up", Vec3::new(278.4, -20.2, -21.9), 65.0, -0.8, 0.25, 11.0);
    }

    #[test]
    fn test_direct_hpx_vs_tiered_star_equivalence_m6() {
        check_backend_equivalence("M6 mid-range", Vec3::new(480.0, -35.0, -10.0), 140.0, -0.4, 0.35, 11.5);
    }

    #[test]
    fn test_direct_hpx_vs_tiered_star_equivalence_solar_wide() {
        check_backend_equivalence("Solar wide", Vec3::new(0.0, 0.0, 0.0), 260.0, -0.2, 0.30, 10.5);
    }

    /// Rows of a made-up archive: 750 stars around M7, M6, Lagoon & the Sun.
    fn made_up_archive(faintest_g: f64) -> Vec<GaiaRow> {
        let anchors = [
            (278.4, -20.2, -21.9, 60.0),   // M7
            (480.0, -35.0, -10.0, 120.0),  // M6
            (1240.0, 120.0, -25.0, 260.0), // Lagoon
            (120.0, 40.0, 15.0, 90.0),     // Local shell
            (0.0, 0.0, 0.0, 25.0),         // Right around the Sun
        ];
        let mut rows = Vec::new();
        for (seq, k) in (1u64..).zip((0..750u64).map(|i| i % 150)) {
            let (ax, ay, az, spread) = anchors[(seq as usize - 1) / 150];
            let s = splitmix64(seq.wrapping_mul(0x9e3779b97f4a7c15) ^ k);
            let offset = |i: u64| (hash_unit_f64(s.wrapping_add(i)) - 0.5) * 2.0 * spread;
            let p = Vec3::new(ax + offset(0), ay + offset(1), az + offset(2));
            let parallax = 1000.0 / p.norm();
            let (ra, dec) = vec_to_radec_deg(galactic_to_icrs(p.normalize()));
            let ra = ra.rem_euclid(360.0);
            // Exact Gaia DR3 source_id encoding: order-12 NESTED ipix in bits [35..59]
            let ipix12 = cdshealpix::nested::get(12).hash(ra.to_radians(), dec.to_radians());
            rows.push(GaiaRow {
                source_id: (ipix12 << 35) | seq,
                ra,
                dec,
                parallax,
                parallax_error: 0.02,
                g_mag: (8.25 + (faintest_g - 8.25) * hash_unit_f64(s.wrapping_add(3))) as f32,
                bp_rp: 0.65,
            });
        }
        assert!(rows.len() == 750, "Expected many made-up stars, got {}", rows.len());
        rows
    }

    /// Download from the made-up archive what the view is missing. Returns the number of queries.
    fn download_missing(st: &mut Gaia3DState, archive: &[GaiaRow]) -> usize {
        let within = |order: u8, ipix: u64| -> Vec<GaiaRow> {
            let (first, last) = hpx_source_id_range(order, ipix);
            let inside = |r: &&GaiaRow| (first..=last).contains(&r.source_id);
            archive.iter().filter(inside).copied().collect()
        };
        let jobs: Vec<FetchJob> = if st.cache_backend == CacheBackend3D::DirectHpx {
            let missing: Vec<BoxKey> = st.direct_hpx_unloaded_visible.iter().map(|m| m.0).collect();
            plan_box_jobs(&missing).into_iter().map(FetchJob::Boxes).collect()
        } else {
            let (mut found, mut gaps) = (Vec::new(), Vec::new());
            for &(cell, _) in &st.unloaded_visible_cells {
                for key in covering_hpx_tiered_chunks_for_cell(cell) {
                    st.hpx_index.resolve(key, &mut found, &mut gaps);
                }
            }
            plan_column_jobs(&gaps, |_| false).into_iter().map(FetchJob::Column).collect()
        };
        use rayon::prelude::*;
        let (cache_dir, tx) = (st.cache_dir.clone(), st.hpx_tx.clone());
        jobs.par_iter().for_each(|&job| {
            let outcome = match job {
                FetchJob::Boxes(job) => {
                    let result = store_boxes(&cache_dir, job, &|job: BoxJob, _: &mut usize| {
                        Ok(Some(match job.patch {
                            Patch::AllSky => archive.to_vec(),
                            Patch::Pixel(order, ipix) => within(order, ipix),
                        }))
                    });
                    assert_eq!(result.error, None);
                    FetchOutcome::Boxes(result)
                }
                FetchJob::Column(job) => {
                    let result = store_column(&cache_dir, job, &|q: HpxColumnJob, _: &mut usize| {
                        Ok(Some(within(q.order, q.ipix)))
                    });
                    assert_eq!(result.error, None);
                    FetchOutcome::Column(result)
                }
            };
            tx.send((job, outcome)).unwrap();
        });
        st.poll_background(1.0);
        jobs.len()
    }

    /// Write chunks of the archive as earlier versions of the app may have cached them.
    fn write_old_files(st: &mut Gaia3DState, archive: &[GaiaRow], keys: Vec<HpxTieredKey>) {
        use rayon::prelude::*;
        keys.par_iter().for_each(|key| {
            let stars: Vec<Star3D> = archive
                .iter()
                .filter(|r| tier_and_old_shell(r) == Some((key.tier, key.shell)))
                .filter(|r| source_id_to_hpx_ipix(r.source_id, key.order) == key.ipix)
                .map(star_from_row)
                .collect();
            save_stars_cache(&key.bin_path(&st.cache_dir), &stars).unwrap();
        });
        for key in keys {
            st.hpx_index.insert(key);
        }
        st.stream_epoch += 1;
    }

    fn empty_state(name: &str, backend: CacheBackend3D) -> Gaia3DState {
        let dir = std::env::temp_dir().join(format!(
            "gaia3d_{}_{}_{}",
            name.replace(' ', "_"),
            backend.cli_name(),
            std::process::id()
        ));
        // An earlier run may have left files, and process IDs are used again.
        let _ = fs::remove_dir_all(&dir);
        let mut st = Gaia3DState::new(&dir, None);
        st.datasets.clear();
        st.rebuild_base_stars();
        st.initialized = true;
        st.set_offline_mode(true);
        st.set_cache_backend(backend);
        st
    }

    /// IDs of the stars on screen that are brighter than the limit, in order. A star that is loaded twice
    /// is listed twice.
    fn ids_on_screen<'a>(
        view: &View3D,
        mag_limit: f32,
        stars: impl Iterator<Item = &'a Star3D>,
    ) -> Vec<u64> {
        let mut ids: Vec<u64> = stars
            .filter_map(|s| {
                let (sx, sy, _) = view.project_f32(s.x, s.y, s.z)?;
                let on_screen = view.rect.contains(egui::pos2(sx, sy));
                let app_mag = view.app_mag(s.abs_mag, s.x, s.y, s.z);
                (on_screen && app_mag <= mag_limit).then_some(s.catalog_id)
            })
            .collect();
        ids.sort_unstable();
        ids
    }

    /// Fill the view of an empty cache one query at a time.
    fn check_filling(target: Vec3, distance: f64, mag_limit: f32) -> Gaia3DState {
        let rect = test_viewport();
        let archive = made_up_archive(20.0);
        let all: Vec<Star3D> = archive.iter().map(star_from_row).collect();
        let name = format!("filling {:.0}", target.norm());
        let mut st = empty_state(&name, CacheBackend3D::DirectHpx);
        st.camera.target = target;
        st.camera.distance = distance;
        st.settings.viz_mag_limit = mag_limit;
        let view = st.camera.build_view(rect);
        let expected = ids_on_screen(&view, mag_limit, all.iter());
        assert!(expected.len() > 20);

        st.update_visible_cell_streaming(rect, 1.0);
        let missing: Vec<BoxKey> = st.direct_hpx_unloaded_visible.iter().map(|m| m.0).collect();
        // Every visible star that is not loaded is in a box that is marked.
        for star in all.iter().filter(|s| expected.binary_search(&s.catalog_id).is_ok()) {
            let row = archive.iter().find(|r| r.source_id == star.catalog_id).unwrap();
            let (tier, shell) = tier_and_shell(row).unwrap();
            let marked = missing.iter().filter(|k| (k.tier, k.shell) == (tier, shell));
            assert_eq!(marked.filter(|k| k.contains(star)).count(), 1, "{:?}", star);
        }

        let mut previous = 0;
        for job in plan_box_jobs(&missing) {
            st.direct_hpx_unloaded_visible.retain(|(key, _)| job.covers(*key));
            download_missing(&mut st, &archive);
            load_everything_on_disk(&mut st, rect);
            let ids = ids_on_screen(&view, mag_limit, st.loaded_stars());
            assert!(ids.windows(2).all(|w| w[0] < w[1]), "a star is there twice");
            assert!(ids.len() >= previous);
            previous = ids.len();
        }
        assert!(st.direct_hpx_unloaded_visible.is_empty(), "nothing is marked in the end");
        assert_eq!(ids_on_screen(&view, mag_limit, st.loaded_stars()), expected);
        let _ = fs::remove_dir_all(&st.cache_dir);
        st
    }

    #[test]
    fn test_distant_view_gets_stars_too_faint_for_the_old_limit() {
        let st = check_filling(Vec3::new(1240.0, 120.0, -25.0), 200.0, 13.0);
        assert!(st.loaded_stars().any(|s| s.g_mag > 15.2));
    }

    #[test]
    fn test_boxes_around_the_sun_hold_the_nearest_stars() {
        // The camera is inside the ball, then outside.
        for distance in [8.0, 90.0] {
            let st = check_filling(Vec3::new(0.0, 0.0, 0.0), distance, 11.0);
            assert!(st.loaded_stars().any(|s| s.dist_pc < 20.0));
            assert!(!st.datasets.contains_key("local"));
        }
    }

    #[test]
    fn test_dr4_view_shows_exactly_the_visible_stars_of_the_store() {
        check_dr4_views("dr4 store", |dir| {
            let store = dir.join("stars.db");
            (crate::dr4_store::write_test_store(&store), Dr4Source::Sqlite(store))
        });
    }

    #[test]
    fn test_dr4_view_shows_exactly_the_visible_stars_of_the_packed_files() {
        check_dr4_views("dr4 folder", |dir| {
            let files = dir.join("packed");
            (crate::dr4_packed::write_test_files(&files), Dr4Source::Folder(files))
        });
    }

    #[test]
    fn test_dr4_view_shows_exactly_the_visible_stars_of_a_server() {
        check_dr4_views("dr4 server", |dir| {
            let files = dir.join("packed");
            let all = crate::dr4_packed::write_test_files(&files);
            crate::dr4_packed::write_octree(&files, &dir.join("made")).unwrap();
            let failing = Behavior { fail_every: 4, ..Default::default() };
            (all, Dr4Source::Server(TestServer::start(&files, failing).url))
        });
    }

    /// Compare what several views show with all stars of a source.
    fn check_dr4_views(name: &str, make_source: impl FnOnce(&Path) -> (Vec<Star3D>, Dr4Source)) {
        let mut st = empty_state(name, CacheBackend3D::DirectHpx);
        let (all, source) = make_source(&st.cache_dir);
        st.dr4.source = source;
        st.set_offline_mode(false);
        // One bright star is in both catalogs, and the other is missing in Gaia.
        let (x, y, z) = (all[0].x, all[0].y, all[0].z);
        let hip = |id, x, y, z| Star3D { catalog_id: id, x, y, z, layer: LAYER_CURATED, ..all[0] };
        st.datasets.insert("hipparcos".to_string(), vec![hip(1, x, y, z), hip(2, -x, y, z)]);
        // The bright DR3 stars must not be drawn on top.
        let dr3 = Star3D { catalog_id: 3, layer: LAYER_ALLSKY, ..all[0] };
        st.datasets.insert("allsky".to_string(), vec![dr3]);
        st.set_cache_backend(CacheBackend3D::Dr4Store);
        st.wait_for_dr4();
        let mut clock = 0.0;
        while st.dr4.open.is_none() && clock < 100.0 {
            // A server can fail right at the start.
            clock += DR4_RETRY_S + 1.0;
            st.update_visible_cell_streaming(test_viewport(), clock);
            st.wait_for_dr4();
        }
        assert_eq!(st.dr4.error, None);
        let base: Vec<u64> = st.stars.stars.iter().map(|s| s.catalog_id).collect();
        assert_eq!(base, [2]);
        assert_eq!(st.missing_bright_2d.len(), 1, "the 2D map goes by DR3");

        let rect = test_viewport();
        for (target, distance, limit) in [
            (Vec3::new(0.0, 0.0, 0.0), 30.0, 12.0),
            (Vec3::new(0.0, 0.0, 0.0), 400.0, 11.0),
            (Vec3::new(1300.0, -400.0, 50.0), 150.0, 12.5),
        ] {
            let mut seen = 0;
            for distances in Dr4Distances::CHOICES {
                st.set_dr4_distances(distances);
                st.camera.target = target;
                st.camera.distance = distance;
                st.settings.viz_mag_limit = limit;
                load_everything_on_disk(&mut st, rect);
                let view = st.camera.build_view(rect);
                let wanted = all.iter().filter(|s| s.catalog_id % 3 <= distances as u64);
                let expected = ids_on_screen(&view, limit, wanted);
                let stars = st.loaded_stars().filter(|s| s.layer != LAYER_CURATED);
                assert_eq!(ids_on_screen(&view, limit, stars), expected);
                assert!(expected.len() > seen, "only {} stars", expected.len());
                seen = expected.len();
            }
        }
        assert!(st.loaded_stars().any(|s| s.catalog_designation().starts_with("Gaia DR4 ")));
        // Only the first kind of stars has a parallax to show, and to limit the error of.
        st.settings.max_plx_rel_err_pct = 19.0;
        for s in st.loaded_stars().filter(|s| s.layer != LAYER_CURATED && s.catalog_id % 3 > 0) {
            assert_eq!(s.dist_bounds_sigma(1.0), (s.dist_pc, s.dist_pc));
            assert!(!st.settings.star_passes_cutoff(s, st.camera.target));
        }
        let _ = fs::remove_dir_all(&st.cache_dir);
    }

    #[test]
    fn test_dr4_marks_what_is_not_downloaded_and_pauses() {
        let mut st = empty_state("dr4 marks", CacheBackend3D::DirectHpx);
        let files = st.cache_dir.join("packed");
        crate::dr4_packed::write_test_files(&files);
        crate::dr4_packed::write_octree(&files, &st.cache_dir.join("made")).unwrap();
        let server = TestServer::start(&files, Behavior::default());
        let rect = test_viewport();
        st.dr4.source = Dr4Source::Server(server.url.clone());
        st.camera.distance = 300.0;
        assert!(st.offline_mode);
        st.set_cache_backend(CacheBackend3D::Dr4Store);
        st.wait_for_dr4();
        st.update_visible_cell_streaming(rect, 1.0);
        assert!(st.dr4.problem().unwrap().contains("paused") && st.dr4.opening.is_none());
        assert_eq!(server.requests(), 0);

        // It opens by itself when downloads go on. Then they are paused again, before the first block.
        st.set_offline_mode(false);
        st.update_visible_cell_streaming(rect, 1.0);
        st.wait_for_dr4();
        assert_eq!((st.dr4.problem(), server.requests()), (None, 3));
        st.set_offline_mode(true);
        for _ in 0..5 {
            st.poll_background(1.0);
            st.update_visible_cell_streaming(rect, 1.0);
            std::thread::sleep(Duration::from_millis(150));
        }
        let missing = st.active_unloaded_count();
        assert!(missing > 10 && st.active_streaming_unloaded_count() == 0);
        assert_eq!((server.requests(), st.active_queue_len(), st.disk_loads_pending), (3, 0, 0));
        let view = st.camera.build_view(rect);
        let boxes = collect_unloaded_boxes(&st, view.eye);
        assert_eq!(boxes.len(), missing, "every missing cube is marked");
        let limit = st.settings.streaming_mag_limit() + NEARBY_EXTRA_MAG as f64;
        assert!(boxes.iter().all(|b| b.brightest_app_mag < limit));

        // The switch for live streaming pauses as well.
        st.set_offline_mode(false);
        st.settings.stream_visible_cells = false;
        st.update_visible_cell_streaming(rect, 1.0);
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(server.requests(), 3);
        st.settings.stream_visible_cells = true;
        load_everything_on_disk(&mut st, rect);
        assert!(server.requests() > 3 && st.active_unloaded_count() == 0);
        assert!(st.loaded_stars().count() > 1_000);
        let _ = fs::remove_dir_all(&st.cache_dir);
    }

    #[test]
    fn test_missing_dr4_store_is_reported_and_not_created() {
        let mut st = empty_state("no dr4", CacheBackend3D::DirectHpx);
        let store = st.cache_dir.join("stars.db");
        st.dr4.source = Dr4Source::Sqlite(store.clone());
        st.set_cache_backend(CacheBackend3D::Dr4Store);
        st.wait_for_dr4();
        assert!(st.dr4.error.as_ref().unwrap().contains("does not exist"));
        st.update_visible_cell_streaming(test_viewport(), 1.0);
        assert!(!store.exists() && st.active_queue_len() == 0);
    }

    #[test]
    fn test_only_the_older_backends_use_the_local_catalog() {
        let mut st = empty_state("local catalog", CacheBackend3D::DirectHpx);
        let star = Star3D::from_icrs(77, 10.0, 20.0, 50.0, 0.05, 9.0, 0.5, LAYER_LOCAL);
        st.datasets.insert("local".to_string(), vec![star]);
        st.rebuild_base_stars();
        assert_eq!(st.stars.stars.len(), 0);
        st.set_cache_backend(CacheBackend3D::TieredMg);
        assert_eq!(st.stars.stars.len(), 1);
        st.set_cache_backend(CacheBackend3D::DirectHpx);
        assert_eq!(st.stars.stars.len(), 0);
    }

    fn check_backend_equivalence(
        label: &str,
        target: Vec3,
        dist: f64,
        yaw: f64,
        pitch: f64,
        m_lim: f32,
    ) {
        // All of them pass the `TieredMg` backend's limit.
        let archive = made_up_archive(15.15);
        let pool: Vec<Star3D> = archive
            .iter()
            .filter(|r| tier_and_old_shell(r).is_some())
            .map(star_from_row)
            .collect();
        let rect = test_viewport();
        {
            let load_view = |backend: CacheBackend3D| -> Gaia3DState {
                let mut st = empty_state(label, backend);
                st.camera.target = target;
                st.camera.distance = dist;
                st.camera.yaw = yaw;
                st.camera.pitch = pitch;
                st.settings.viz_mag_limit = m_lim;
                // Part of the sky is already cached one order finer, as by earlier app versions.
                let finer = (0..6u8).flat_map(|tier| {
                    (4..=5u8).flat_map(move |shell| {
                        (0..192u64)
                            .filter(|ipix| ipix / 16 % 2 == 0)
                            .map(move |ipix| HpxTieredKey { tier, shell, order: 2, ipix })
                    })
                });
                if backend == CacheBackend3D::TieredMg {
                    write_old_files(&mut st, &archive, finer.collect());
                }
                st.update_visible_cell_streaming(rect, 1.0);
                download_missing(&mut st, &archive);
                load_everything_on_disk(&mut st, rect);
                assert_eq!(st.active_unloaded_count(), 0, "'{}': all data was provided", label);
                let _ = fs::remove_dir_all(&st.cache_dir);
                st
            };
            let mut st_hpx = load_view(CacheBackend3D::DirectHpx);
            let mut st_cart = load_view(CacheBackend3D::TieredMg);

            // Compare the EXACT set of stars inside the camera frustum with app_mag <= m_lim!
            let view = st_hpx.camera.build_view(rect);
            // Lists, not sets: a star loaded twice must not go unnoticed.
            let expected = ids_on_screen(&view, m_lim, pool.iter());
            assert!(!expected.is_empty(), "Pose '{}' should have visible stars", label);
            for st in [&st_hpx, &st_cart] {
                // The cubes have no stars fainter than the old tiers or nearer than 67 pc.
                let old_tiers =
                    st.loaded_stars().filter(|s| pool.iter().any(|p| p.catalog_id == s.catalog_id));
                let ids = ids_on_screen(&view, m_lim, old_tiers);
                assert_eq!(ids, expected, "'{}': {}", label, st.cache_backend.cli_name());
            }

            // Culling whole bricks and faint brick tails must not lose a single drawn star.
            for realistic in [false, true] {
                for st in [&mut st_hpx, &mut st_cart] {
                    st.settings.realistic_photometry = realistic;
                    st.settings.exposure_ev = 3.0;
                    for jitter_scale in [0.0, 1.0, 20.0] {
                        st.settings.transverse_jitter_experiment = jitter_scale > 0.0;
                        st.settings.transverse_jitter_scale = jitter_scale;
                        let ctx = egui::Context::default();
                        let mut drawn = 0;
                        let _ = ctx.run(egui::RawInput::default(), |ctx| {
                            let painter = ctx.layer_painter(egui::LayerId::background());
                            drawn =
                                render_gaia_3d_viewport(ctx, &painter, rect, st, None).stars_drawn;
                        });
                        let all = count_without_culling(st, &st.camera.build_view(rect));
                        assert!(drawn > 0);
                        assert_eq!(drawn, all, "'{label}' {realistic} {jitter_scale}");
                    }
                    st.settings.transverse_jitter_experiment = false;
                }
            }
        }
    }

    #[test]
    fn test_question_marks_use_few_font_sizes() {
        let ctx = egui::Context::default();
        let mut stamp = QuestionMarkStamp::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            for i in 0..2_000 {
                let size = 6.8 + 9.2 * i as f32 / 2_000.0;
                stamp.draw(&painter, egui::pos2(50.0, 50.0), size, egui::Color32::WHITE);
            }
        });
        assert!(stamp.by_half_px.len() <= 20, "{} sizes", stamp.by_half_px.len());
    }

    fn test_viewport() -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1280.0, 720.0))
    }

    /// Run frames until the background loader has delivered every visible chunk that is on disk.
    fn load_everything_on_disk(st: &mut Gaia3DState, rect: egui::Rect) {
        let start = std::time::Instant::now();
        loop {
            st.update_visible_cell_streaming(rect, 1.0);
            // The DR4 server of a test is as good as a disk.
            let downloads = if st.offline_mode { 0 } else { st.dr4.unloaded_visible.len() };
            if st.disk_loads_pending + downloads == 0 {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(60), "background loads never finished");
            std::thread::sleep(Duration::from_millis(1));
            st.poll_background(1.0);
        }
    }
}
