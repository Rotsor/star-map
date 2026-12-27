//! Patches of sky in the HEALPix grid (nested, ICRS), which Gaia's star IDs start with, and the pieces of
//! space between two distances that they bound.

use crate::catalog::SurveyFrame;
use crate::gaia_boxes::{box_tier, BoxKey, BASE_CATALOG_G};
use crate::hips::healpix_cell_dxdy_to_icrs;
use crate::wcs::{galactic_to_icrs, icrs_to_galactic, vec_to_radec_rad, Vec3};
use std::f64::consts::PI;

pub const MAX_HPX_ORDER: u8 = 8;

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

/// Exact 3D curved spherical-frustum geometry & conservative physics bounds for one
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
    /// Combines two independent physical constraints:
    /// 1. `M_G >= mg_lo` -> `m_cam >= mg_lo + 5*log10(d_cam_near) - 5`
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
        let m_from_g82 = (BASE_CATALOG_G as f64) + 5.0 * (d_cam_near / max_d_sun).log10();

        m_from_tier.max(m_from_g82)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let (p_lo, p_hi) = hpx_source_id_range(2, 42);
        let kids = [0, 1, 2, 3].map(|i| (3, 42 * 4 + i));
        let (c0_lo, _) = hpx_source_id_range(kids[0].0, kids[0].1);
        let (_, c3_hi) = hpx_source_id_range(kids[3].0, kids[3].1);
        assert_eq!(p_lo, c0_lo);
        assert_eq!(p_hi, c3_hi);
        for w in kids.windows(2) {
            let (_, a_hi) = hpx_source_id_range(w[0].0, w[0].1);
            let (b_lo, _) = hpx_source_id_range(w[1].0, w[1].1);
            assert_eq!(a_hi + 1, b_lo);
        }
    }
}
