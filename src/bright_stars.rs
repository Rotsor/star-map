//! The stars of `science::bright`, which the map shows instead of what the star files have for them. They are the same with every
//! version of the files, and whether or not unreliable stars are shown. So none of them moves when that changes.
//!
//! The files still have most of these stars. Those are marked as replaced where they are loaded. For the haze they stay what they
//! were: it has the light of all stars, less that of the stars that are bright enough for a dot. A replaced one is just never drawn
//! as one. If it is too faint for a dot, its light stays in the haze at the old place, where nobody could tell.

use crate::dr4_store::{distance_range, Aabb, NEARBY_PC};
use crate::gaia3d::{bp_rp_to_rgb, Star3D, LAYER_CURATED, LAYER_DR4, LAYER_DR4_NEARBY};
use crate::wcs::Vec3;
use science::bright::{self, BrightStar};
use std::collections::HashMap;
use std::sync::OnceLock;

fn to_star(s: &BrightStar, without_dust: bool) -> Star3D {
    let (distance, [x, y, z]) = (s.distance_pc(), s.position().map(|v| v as f32));
    let (ag, reddening) = if without_dust { (s.ag, s.ebpminrp) } else { (0.0, 0.0) };
    let bp_rp = s.bp_rp - reddening;
    let layer = match s.gaia_id {
        None => LAYER_CURATED,
        Some(_) if distance <= NEARBY_PC => LAYER_DR4_NEARBY,
        Some(_) => LAYER_DR4,
    };
    Star3D {
        catalog_id: s.gaia_id.unwrap_or(s.hip as u64),
        x,
        y,
        z,
        dist_pc: distance as f32,
        plx_err_mas: s.parallax.error as f32,
        abs_mag: s.mag - ag - 5.0 * (distance as f32).log10() + 5.0,
        g_mag: s.mag,
        bp_rp,
        color_rgb: bp_rp_to_rgb(bp_rp),
        layer,
    }
}

/// All of them, as they look or without the dust in front of them.
pub fn stars(without_dust: bool) -> &'static [Star3D] {
    static STARS: [OnceLock<Vec<Star3D>>; 2] = [OnceLock::new(), OnceLock::new()];
    STARS[without_dust as usize].get_or_init(|| bright::stars().iter().map(|s| to_star(s, without_dust)).collect())
}

/// The one with this ID of Gaia, or number of Hipparcos if Gaia lacks it.
pub fn find(catalog_id: u64, without_dust: bool) -> Option<&'static Star3D> {
    static NUMBERS: OnceLock<HashMap<u64, usize>> = OnceLock::new();
    let numbers = NUMBERS.get_or_init(|| stars(false).iter().enumerate().map(|(i, s)| (s.catalog_id, i)).collect());
    numbers.get(&catalog_id).map(|&i| &stars(without_dust)[i])
}

/// Whether another star is shown instead of the one with this ID of Gaia.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub fn replaces(gaia_id: u64) -> bool {
    find(gaia_id, false).is_some_and(|s| s.layer != LAYER_CURATED)
}

/// Which of these places in star files can be in a box. It can be a few too many.
pub fn within(replaced: &[Vec3], bounds: Aabb) -> Vec<Vec3> {
    replaced.iter().copied().filter(|&p| distance_range(bounds, p).0 <= 0.01 + 1e-4 * p.norm()).collect()
}

/// Whether a star in the files is at one of these places. `step` is that of the numbers for its position.
pub fn is_at(replaced: &[Vec3], p: Vec3, step: f64) -> bool {
    replaced.iter().any(|r| r.sub(p).norm() <= step + 1e-6 * p.norm())
}
