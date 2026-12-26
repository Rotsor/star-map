//! The boxes of the 3D star cache that are complete: all stars of one range of absolute magnitude in one
//! piece of space, however faint they look from Earth. `CACHE_3D.md` has the overview.
//!
//! [`BoxKey`] names a box in either of two directories:
//! - `hpx_tiered/`, shared with older versions of the app and with the `TieredMg` backend. Its files have
//!   a limit of `G < 15.2`, so only those tiers and shells are used where even the faintest stars pass it
//!   ([`in_old_cache`]). [`crate::gaia_hpx_columns`] writes them.
//! - `hpx_deep/` for everything else, without that limit. Boxes are halved in all three directions where
//!   there are many stars.
//!
//! The other files in `hpx_tiered/` still help while a deep box is not downloaded: see
//! [`BoxKey::contains`].

use crate::esa_tap::GaiaRow;
use crate::gaia3d::{Star3D, LAYER_CELL};
use crate::gaia_hpx::{shell_plx_bounds, source_id_to_hpx_ipix, MAX_HPX_ORDER, NUM_SHELLS};
use crate::gaia_hpx_columns::chunk_order;
use crate::gaia_hpx_tiered::{effective_radial_bounds, HpxTieredKey};
use crate::gaia_tiered::{tier_spec, NUM_TIERS, TIERED_MIN_G};
use crate::star_bricks::sort_brightest_first;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const NUM_BOX_TIERS: u8 = 9;
/// The shells of the old cache and one more behind them.
pub const NUM_BOX_SHELLS: u8 = NUM_SHELLS + 1;
const DEEP_DIR: &str = "hpx_deep";
/// The least parallax (mas) of a star with `parallax_over_error > 5` in Gaia DR3 is 0.0428.
const LEAST_PARALLAX: f64 = 0.04;
/// Boxes with more stars than this are halved, unless they are small already.
const MAX_STARS_PER_BOX: usize = 4_000;
/// Number of leading shells per old tier where stars at the far edge pass `G < 15.2`.
const OLD_COMPLETE_SHELLS: [u8; NUM_TIERS as usize] = [14, 12, 11, 9, 7, 5];

pub struct BoxTier {
    pub mg_lo: Option<f64>,
    pub mg_hi: Option<f64>,
    /// Range of `parallax * 10^(0.2 G)`, which is `10^(0.2 (M + 10))`.
    pub k_lo: f64,
    pub k_hi: f64,
    /// Distance from the Sun (pc) up to which stars of this tier can have `parallax_over_error > 5`.
    /// It follows from the least parallax errors in Gaia DR3 for each brightness, divided by 2 to be
    /// on the safe side, and from its faintest stars at `G` 21.3.
    pub reach_pc: f64,
    /// Boxes smaller than this gain nothing: about half the distance at which the stars can be seen.
    size_pc: f64,
}

pub fn box_tier(tier: u8) -> &'static BoxTier {
    static TIERS: OnceLock<[BoxTier; NUM_BOX_TIERS as usize]> = OnceLock::new();
    const DWARF_MG: [f64; 3] = [7.0, 8.5, 10.0];
    const DWARF_K: [f64; 3] = [2_511.886_432, 5_011.872_336, 10_000.0];
    const REACH_PC: [f64; NUM_BOX_TIERS as usize] =
        [25_000.0, 12_400.0, 12_400.0, 10_000.0, 6_400.0, 6_400.0, 6_400.0, 4_400.0, 2_200.0];
    const SIZE_PC: [f64; NUM_BOX_TIERS as usize] =
        [5_000.0, 1_400.0, 700.0, 350.0, 175.0, 90.0, 80.0, 50.0, 50.0];
    &TIERS.get_or_init(|| {
        std::array::from_fn(|t| {
            let (reach_pc, size_pc) = (REACH_PC[t], SIZE_PC[t]);
            if t < NUM_TIERS as usize {
                let spec = tier_spec(t as u8);
                let k = |sql: &str| sql.parse().unwrap();
                BoxTier {
                    mg_lo: spec.mg_lo,
                    mg_hi: Some(spec.mg_hi),
                    k_lo: spec.k_lo_sql.map_or(0.0, k),
                    k_hi: k(spec.k_hi_sql),
                    reach_pc,
                    size_pc,
                }
            } else {
                let i = t - NUM_TIERS as usize;
                BoxTier {
                    mg_lo: Some(DWARF_MG[i]),
                    mg_hi: DWARF_MG.get(i + 1).copied(),
                    k_lo: DWARF_K[i],
                    k_hi: DWARF_K.get(i + 1).copied().unwrap_or(f64::INFINITY),
                    reach_pc,
                    size_pc,
                }
            }
        })
    })[tier as usize]
}

/// Parallax range `[lo, hi)` in mas.
pub fn box_shell_plx(shell: u8) -> (f64, f64) {
    if shell < NUM_SHELLS {
        shell_plx_bounds(shell)
    } else {
        (LEAST_PARALLAX, shell_plx_bounds(NUM_SHELLS - 1).0)
    }
}

/// Whether the files in `hpx_tiered/` hold every star of this tier and shell.
#[inline]
pub const fn in_old_cache(tier: u8, shell: u8) -> bool {
    tier < NUM_TIERS && shell < OLD_COMPLETE_SHELLS[tier as usize]
}

/// Whether deep boxes for this tier and shell exist and can hold stars.
pub fn is_deep(tier: u8, shell: u8) -> bool {
    !in_old_cache(tier, shell) && 1000.0 / box_shell_plx(shell).1 < box_tier(tier).reach_pc
}

/// HEALPix order of the sky patches in which deep boxes of a shell are downloaded.
pub const fn query_order(shell: u8) -> u8 {
    match shell {
        // The camera sees the dwarfs here all around it. Also the same patches as the sky columns.
        0..=2 => 1,
        3..=5 => 2,
        6..=13 => 3,
        // Few stars.
        _ => 1,
    }
}

/// Order at which boxes that are not downloaded are requested and marked. Downloaded boxes are never
/// finer, except where a query had too many rows.
pub fn box_order(tier: u8, shell: u8) -> u8 {
    static ORDERS: OnceLock<[[u8; NUM_BOX_SHELLS as usize]; NUM_BOX_TIERS as usize]> =
        OnceLock::new();
    ORDERS.get_or_init(|| {
        std::array::from_fn(|t| {
            std::array::from_fn(|s| {
                let (t, s) = (t as u8, s as u8);
                if in_old_cache(t, s) {
                    return chunk_order(t, s);
                }
                let (p_lo, p_hi) = box_shell_plx(s);
                let middle = 500.0 / p_lo + 500.0 / p_hi;
                let width = |order: u8| middle * std::f64::consts::FRAC_PI_3 / (1u32 << order) as f64;
                (query_order(s)..MAX_HPX_ORDER)
                    .find(|&order| width(order) <= 1.25 * box_tier(t).size_pc)
                    .unwrap_or(MAX_HPX_ORDER)
            })
        })
    })[tier as usize][shell as usize]
}

/// How often a shell's depth is halved at this order. Boxes stay about as deep as they are wide.
const fn halvings(tier: u8, shell: u8, order: u8) -> u32 {
    if in_old_cache(tier, shell) {
        0
    } else {
        order.saturating_sub(1) as u32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BoxKey {
    pub tier: u8,
    pub shell: u8,
    pub order: u8,
    pub ipix: u64,
    /// Which part of the shell's depth, from the Sun outwards. Always 0 in the old cache.
    pub part: u32,
}

impl From<HpxTieredKey> for BoxKey {
    fn from(k: HpxTieredKey) -> Self {
        Self { tier: k.tier, shell: k.shell, order: k.order, ipix: k.ipix, part: 0 }
    }
}

impl BoxKey {
    /// The key of the file in the old cache that is this box.
    pub fn old_key(self) -> Option<HpxTieredKey> {
        in_old_cache(self.tier, self.shell).then_some(self.old_patch())
    }

    /// The old cache's name for this tier, shell and patch of sky, whether it is complete or not.
    fn old_patch(self) -> HpxTieredKey {
        HpxTieredKey { tier: self.tier, shell: self.shell, order: self.order, ipix: self.ipix }
    }

    /// Where the old cache may have some of a deep box's stars.
    pub fn old_placeholder(self) -> Option<HpxTieredKey> {
        (self.tier < NUM_TIERS && self.shell < NUM_SHELLS).then_some(self.old_patch())
    }

    pub fn path(self, cache_dir: &Path) -> PathBuf {
        match self.old_key() {
            Some(old) => old.bin_path(cache_dir),
            None => cache_dir.join(DEEP_DIR).join(format!(
                "t{}_s{:02}_o{}_p{}_r{}.bin",
                self.tier, self.shell, self.order, self.ipix, self.part
            )),
        }
    }

    /// Parse the name of a file in `hpx_deep/`.
    pub fn from_deep_filename(name: &str) -> Option<Self> {
        let mut parts = name.strip_suffix(".bin")?.split('_');
        let mut number = |prefix: char| parts.next()?.strip_prefix(prefix)?.parse::<u64>().ok();
        let (tier, shell, order) = (number('t')?, number('s')?, number('o')?);
        let (ipix, part) = (number('p')?, number('r')?);
        if parts.next().is_some()
            || tier >= NUM_BOX_TIERS as u64
            || shell >= NUM_BOX_SHELLS as u64
            || order > MAX_HPX_ORDER as u64
        {
            return None;
        }
        let (tier, shell, order) = (tier as u8, shell as u8, order as u8);
        let valid = !in_old_cache(tier, shell)
            && ipix < 12 << (2 * order)
            && part < 1 << halvings(tier, shell, order);
        valid.then_some(Self { tier, shell, order, ipix, part: part as u32 })
    }

    /// The enclosing box at a coarser (or equal) order.
    #[inline]
    pub fn at_order(self, order: u8) -> Self {
        debug_assert!(order <= self.order);
        let halved = halvings(self.tier, self.shell, self.order)
            - halvings(self.tier, self.shell, order);
        Self {
            order,
            ipix: self.ipix >> (2 * (self.order - order) as u32),
            part: self.part >> halved,
            ..self
        }
    }

    pub fn is_within(self, other: Self) -> bool {
        (self.tier, self.shell) == (other.tier, other.shell)
            && self.order >= other.order
            && self.at_order(other.order) == other
    }

    pub fn overlaps(self, other: Self) -> bool {
        self.is_within(other) || other.is_within(self)
    }

    /// The 8 boxes of half the size that fill this one, or 4 where its depth is not halved.
    pub fn children(self) -> impl Iterator<Item = Self> {
        let order = self.order + 1;
        let halved =
            halvings(self.tier, self.shell, order) - halvings(self.tier, self.shell, self.order);
        (0..4u64).flat_map(move |i| {
            (0..1u32 << halved).map(move |j| Self {
                order,
                ipix: (self.ipix << 2) + i,
                part: (self.part << halved) + j,
                ..self
            })
        })
    }

    /// Distances from the Sun between which this box can hold stars, or `None` if it cannot hold any.
    pub fn radial_bounds(self) -> Option<(f64, f64)> {
        if in_old_cache(self.tier, self.shell) {
            return effective_radial_bounds(self.tier, self.shell);
        }
        let (p_lo, p_hi) = box_shell_plx(self.shell);
        let (near, far) = (1000.0 / p_hi, 1000.0 / p_lo);
        let parts = (1u32 << halvings(self.tier, self.shell, self.order)) as f64;
        let edge = |part: u32| near + (far - near) * (part as f64 / parts);
        let tier = box_tier(self.tier);
        // Stars this close are brighter than the base catalog's limit.
        let least = tier.mg_hi.map_or(0.0, |m| 10f64.powf((TIERED_MIN_G as f64 - m + 5.0) / 5.0));
        // Positions are stored in single precision.
        const SLACK: f64 = 1e-6;
        let near = (edge(self.part) * (1.0 - SLACK)).max(least - 0.01);
        let far = edge(self.part + 1) * (1.0 + SLACK);
        (near < far && near < tier.reach_pc).then_some((near, far))
    }

    /// Whether a star of this box's tier and shell is in this box. This only depends on what is stored
    /// for a star, so files of the old and the new cache are cut in exactly the same way.
    pub fn contains(self, star: &Star3D) -> bool {
        source_id_to_hpx_ipix(star.catalog_id, self.order) == self.ipix
            && part_of(star, self.shell, halvings(self.tier, self.shell, self.order)) == self.part
    }
}

fn part_of(star: &Star3D, shell: u8, halvings: u32) -> u32 {
    let (p_lo, p_hi) = box_shell_plx(shell);
    let (near, far) = (1000.0 / p_hi, 1000.0 / p_lo);
    let parts = 1u32 << halvings;
    // Exact doubling for each halving, so that the parts of all orders are nested.
    let part = (star.dist_pc as f64 - near) / (far - near) * parts as f64;
    (part.max(0.0) as u32).min(parts - 1)
}

/// Tier and shell of a downloaded star. Older versions of the app cut their files with the same test.
pub fn tier_and_shell(r: &GaiaRow) -> Option<(u8, u8)> {
    let k = r.parallax * 10.0_f64.powf(0.2 * r.g_mag as f64);
    let tier = (0..NUM_BOX_TIERS).find(|&t| k < box_tier(t).k_hi)?;
    let shell = (0..NUM_BOX_SHELLS).find(|&s| {
        let (lo, hi) = box_shell_plx(s);
        r.parallax >= lo && r.parallax < hi
    })?;
    Some((tier, shell))
}

pub fn star_from_row(r: &GaiaRow) -> Star3D {
    let distance = 1000.0 / r.parallax;
    Star3D::from_icrs(
        r.source_id, r.ra, r.dec, distance, r.parallax_error, r.g_mag, r.bp_rp, LAYER_CELL,
    )
}

/// The boxes of one tier and shell in a patch of sky, coarsest first cut. Every star is in exactly one.
/// A part without stars is a box too, so that it is known to be empty.
pub fn cut_into_boxes(
    (tier, shell): (u8, u8),
    (order, ipix): (u8, u64),
    stars: Vec<Star3D>,
) -> Vec<(BoxKey, Vec<Star3D>)> {
    let root = BoxKey { tier, shell, order, ipix, part: 0 };
    let parts = 0..1u32 << halvings(tier, shell, order);
    let mut boxes = Vec::new();
    distribute(parts.map(|part| BoxKey { part, ..root }), stars, &mut boxes);
    boxes
}

fn distribute(
    keys: impl Iterator<Item = BoxKey>,
    stars: Vec<Star3D>,
    out: &mut Vec<(BoxKey, Vec<Star3D>)>,
) {
    let mut boxes: Vec<(BoxKey, Vec<Star3D>)> = keys.map(|k| (k, Vec::new())).collect();
    let (tier, shell, order) = (boxes[0].0.tier, boxes[0].0.shell, boxes[0].0.order);
    let halvings = halvings(tier, shell, order);
    for star in stars {
        let ipix = source_id_to_hpx_ipix(star.catalog_id, order);
        let part = part_of(&star, shell, halvings);
        if let Some((_, inside)) =
            boxes.iter_mut().find(|(k, _)| (k.ipix, k.part) == (ipix, part))
        {
            inside.push(star);
        }
    }
    for (key, mut stars) in boxes {
        if stars.len() > MAX_STARS_PER_BOX && order < box_order(tier, shell) {
            distribute(key.children(), stars, out);
        } else if !stars.is_empty() || key.radial_bounds().is_some() {
            sort_brightest_first(&mut stars);
            out.push((key, stars));
        }
    }
}

/// In-memory index of the files in `hpx_deep/`, which are boxes of different sizes.
#[derive(Default)]
pub struct DeepIndex {
    boxes: HashSet<BoxKey>,
    /// Every box that contains a smaller one of `boxes`.
    above: HashSet<BoxKey>,
}

impl DeepIndex {
    pub fn scan(cache_dir: &Path) -> Self {
        let mut index = Self::default();
        if let Ok(entries) = fs::read_dir(cache_dir.join(DEEP_DIR)) {
            for entry in entries.flatten() {
                if let Some(key) = entry.file_name().to_str().and_then(BoxKey::from_deep_filename) {
                    index.insert(key);
                }
            }
        }
        index
    }

    pub fn len(&self) -> usize {
        self.boxes.len()
    }

    pub fn insert(&mut self, key: BoxKey) {
        self.boxes.insert(key);
        for order in (0..key.order).rev() {
            if !self.above.insert(key.at_order(order)) {
                break;
            }
        }
    }

    pub fn remove(&mut self, key: BoxKey) {
        self.boxes.remove(&key);
    }

    #[inline]
    pub fn contains(&self, key: BoxKey) -> bool {
        self.boxes.contains(&key)
    }

    /// Whether some part of `key` is only in smaller boxes.
    #[inline]
    pub fn has_smaller(&self, key: BoxKey) -> bool {
        self.above.contains(&key)
    }

    /// The largest box on disk that `key` is in, or `key` itself.
    pub fn enclosing(&self, key: BoxKey) -> Option<BoxKey> {
        (0..=key.order).map(|o| key.at_order(o)).find(|&k| self.contains(k))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gaia_hpx_tiered::{hpx_dxdy_to_galactic, HpxFrustum3D};
    use crate::gaia_tiered::TIERED_MAX_G;
    use crate::wcs::Vec3;

    fn all_tier_shells() -> impl Iterator<Item = (u8, u8)> {
        (0..NUM_BOX_TIERS).flat_map(|t| (0..NUM_BOX_SHELLS).map(move |s| (t, s)))
    }

    /// Boxes of all tiers, shells and orders, spread over the sky.
    fn sample_boxes() -> Vec<BoxKey> {
        let mut keys = Vec::new();
        for (tier, shell) in all_tier_shells().filter(|&(t, s)| is_deep(t, s)) {
            for order in 0..=MAX_HPX_ORDER.min(box_order(tier, shell) + 1) {
                let patches = 12u64 << (2 * order);
                let parts = 1u32 << halvings(tier, shell, order);
                for i in 0..5u64 {
                    let seed = i * 7_919 + tier as u64 * 131 + shell as u64 * 17;
                    let part = seed as u32 % parts;
                    keys.push(BoxKey { tier, shell, order, ipix: seed % patches, part });
                }
            }
        }
        keys
    }

    #[test]
    fn test_old_files_are_used_exactly_where_they_are_complete() {
        for (tier, shell) in all_tier_shells() {
            let complete = tier < NUM_TIERS && shell < NUM_SHELLS && {
                let far = 1000.0 / shell_plx_bounds(shell).0;
                let faintest = tier_spec(tier).mg_hi + 5.0 * far.log10() - 5.0;
                faintest < TIERED_MAX_G as f64
            };
            assert_eq!(in_old_cache(tier, shell), complete, "tier {} shell {}", tier, shell);
        }
    }

    #[test]
    fn test_reach_follows_from_least_parallax_errors() {
        // Smallest errors (mas) of stars from each `G` on, among 28 million in 8 patches of sky.
        const LEAST_ERRORS: [(f64, f64); 10] = [
            (0.0, 0.0079),
            (14.0, 0.0114),
            (14.5, 0.0136),
            (15.0, 0.0164),
            (15.5, 0.0211),
            (16.0, 0.0267),
            (16.5, 0.0327),
            (17.0, 0.0398),
            (17.5, 0.0529),
            (18.0, 0.0633),
        ];
        const FAINTEST_G: f64 = 21.3;
        for tier in 3..NUM_BOX_TIERS {
            let t = box_tier(tier);
            let g = t.mg_lo.unwrap() + 5.0 * t.reach_pc.log10() - 5.0;
            let error = LEAST_ERRORS.iter().rev().find(|(from, _)| g >= *from).unwrap().1;
            let too_uncertain = 0.5 * error > 1000.0 / t.reach_pc / 5.0;
            assert!(too_uncertain || g > FAINTEST_G, "tier {} at {:.0} pc", tier, t.reach_pc);
        }
    }

    #[test]
    fn test_boxes_have_the_size_to_aim_for_and_stay_compact() {
        for (tier, shell) in all_tier_shells().filter(|&(t, s)| is_deep(t, s)) {
            let order = box_order(tier, shell);
            let key = BoxKey { tier, shell, order, ipix: 0, part: 0 };
            let Some((near, far)) = key.radial_bounds() else {
                continue;
            };
            let width = 0.5 * (near + far) * std::f64::consts::FRAC_PI_3 / (1u32 << order) as f64;
            let shape = (far - near) / width;
            assert!((0.4..1.6).contains(&shape), "{:?} has shape {:.2}", key, shape);
            assert!(order == MAX_HPX_ORDER || width < 1.5 * box_tier(tier).size_pc, "{:?}", key);
        }
    }

    #[test]
    fn test_children_fill_their_parent() {
        for key in sample_boxes().into_iter().filter(|k| k.order < MAX_HPX_ORDER) {
            let children: Vec<BoxKey> = key.children().collect();
            assert_eq!(children.len(), if key.order == 0 { 4 } else { 8 });
            assert!(children.iter().all(|c| c.at_order(key.order) == key && c.is_within(key)));
            assert!(children.iter().all(|c| c.overlaps(key) && key.overlaps(*c)));
            assert!(!children[0].overlaps(children[1]));
            let bounds: Vec<(f64, f64)> =
                children.iter().filter_map(|c| c.radial_bounds()).collect();
            if let Some((near, far)) = key.radial_bounds() {
                let least = bounds.iter().map(|b| b.0).fold(f64::INFINITY, f64::min);
                let most = bounds.iter().map(|b| b.1).fold(0.0, f64::max);
                assert!(least <= near && (most - far).abs() < 1e-6 * far || bounds.len() < 8);
            }
        }
    }

    #[test]
    fn test_filenames_survive_a_round_trip() {
        let dir = Path::new("x");
        for key in sample_boxes() {
            let path = key.path(dir);
            assert!(path.starts_with(dir.join(DEEP_DIR)));
            let name = path.file_name().unwrap().to_str().unwrap();
            assert_eq!(BoxKey::from_deep_filename(name), Some(key));
        }
        let old = BoxKey { tier: 4, shell: 2, order: 1, ipix: 7, part: 0 };
        assert_eq!(old.path(dir), dir.join("hpx_tiered").join("t4_s02_o1_p7.bin"));
        for bad in ["t4_s02_o1_p7_r0.bin", "t6_s02_o1_p48_r0.bin", "t6_s02_o1_p7_r1.bin", "t6_s02"] {
            assert_eq!(BoxKey::from_deep_filename(bad), None, "{}", bad);
        }
    }

    #[test]
    fn test_box_frustum_encloses_all_interior_points() {
        for key in sample_boxes() {
            let Some(f) = HpxFrustum3D::from_box(key) else {
                continue;
            };
            let ((x0, x1), (y0, y1), (z0, z1)) = f.aabb;
            for i in 0..81 {
                let (dx, dy) = ((i % 9) as f64 / 8.0, (i / 9) as f64 / 8.0);
                let u = hpx_dxdy_to_galactic(key.order, key.ipix, dx, dy);
                assert!(u.dot(f.u_center).clamp(-1.0, 1.0).acos() <= f.theta_max, "{:?}", key);
                for r in [f.d_near, 0.5 * (f.d_near + f.d_far), f.d_far] {
                    let p = u.scale(r);
                    let inside = (x0..=x1).contains(&p.x)
                        && (y0..=y1).contains(&p.y)
                        && (z0..=z1).contains(&p.z);
                    assert!(inside, "{:?} in {:?} is outside {:?}", p, key, f.aabb);
                }
            }
        }
    }

    #[test]
    fn test_box_brightness_is_a_strict_bound_from_everywhere() {
        let eyes = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(278.4, -20.2, -21.9),
            Vec3::new(1800.0, 700.0, -80.0),
            Vec3::new(-400.0, 300.0, 5200.0),
        ];
        for key in sample_boxes() {
            let Some(f) = HpxFrustum3D::from_box(key) else {
                continue;
            };
            for eye in eyes.into_iter().chain([f.center_pc()]) {
                for g_min in [TIERED_MIN_G, TIERED_MAX_G] {
                    let bound = f.brightest_app_mag_with_g_from(eye, g_min);
                    for i in 0..75 {
                        let (dx, dy) = ((i % 5) as f64 / 4.0, (i / 5 % 5) as f64 / 4.0);
                        let r = f.d_near + (f.d_far - f.d_near) * (i / 25) as f64 / 2.0;
                        let p = hpx_dxdy_to_galactic(key.order, key.ipix, dx, dy).scale(r);
                        let distance = p.sub(eye).norm();
                        assert!(f.min_dist_to_point(eye) <= distance + 1e-6, "{:?}", key);
                        // The brightest star that may be at this point.
                        let from_g = g_min as f64 - 5.0 * r.log10() + 5.0;
                        let mg = box_tier(key.tier).mg_lo.map_or(from_g, |lo| lo.max(from_g));
                        let app_mag = mg + 5.0 * distance.max(0.05).log10() - 5.0;
                        assert!(bound <= app_mag + 1e-6, "{:?} from {:?}", key, eye);
                    }
                }
            }
        }
    }

    #[test]
    fn test_every_star_is_cut_into_exactly_one_box() {
        let (tier, shell, order, ipix) = (5, 9, 3, 300u64);
        let (p_lo, p_hi) = box_shell_plx(shell);
        let rows: Vec<GaiaRow> = (0..60_000u64)
            .map(|i| {
                let spread = |n: u64| (i.wrapping_mul(n) % 60_013) as f64 / 60_013.0;
                // Nine of ten stars are in one corner of the patch. The first one is right on the edge.
                let corner = if i % 10 == 0 { 0 } else { 6 };
                let position = (spread(48_271) * (1u64 << (53 - corner)) as f64) as u64;
                let parallax = p_lo + (p_hi - p_lo) * if i == 0 { 0.0 } else { spread(16_807) };
                let distance = 1000.0 / parallax;
                GaiaRow {
                    source_id: (ipix << 53) + position,
                    ra: 10.0,
                    dec: 5.0,
                    parallax,
                    parallax_error: 0.01,
                    g_mag: (6.2 + 5.0 * distance.log10() - 5.0) as f32,
                    bp_rp: 1.0,
                }
            })
            .collect();
        assert!(rows.iter().all(|r| tier_and_shell(r) == Some((tier, shell))));
        let stars: Vec<Star3D> = rows.iter().map(star_from_row).collect();
        let boxes = cut_into_boxes((tier, shell), (order, ipix), stars.clone());
        assert_eq!(boxes.iter().map(|(_, s)| s.len()).sum::<usize>(), stars.len());
        assert!(boxes.iter().any(|(k, _)| k.order == box_order(tier, shell)));
        assert!(boxes.iter().any(|(k, _)| k.order < box_order(tier, shell)), "sparse parts stay whole");
        for (i, (key, inside)) in boxes.iter().enumerate() {
            assert!(inside.iter().all(|s| key.contains(s)));
            assert!(inside.len() <= MAX_STARS_PER_BOX || key.order == box_order(tier, shell));
            assert!(boxes[..i].iter().all(|(other, _)| !other.overlaps(*key)));
            let f = HpxFrustum3D::from_box(*key).unwrap();
            for s in inside {
                let r = s.dist_pc as f64;
                assert!(r >= f.d_near && r <= f.d_far);
            }
        }
        // The boxes fill the whole patch, so that every place is known.
        let volume: f64 = boxes.iter().map(|(k, _)| 0.125f64.powi((k.order - order) as i32)).sum();
        assert!((volume - 4.0).abs() < 1e-9);

        let mut index = DeepIndex::default();
        for (key, _) in &boxes {
            index.insert(*key);
        }
        let root = BoxKey { tier, shell, order, ipix, part: 0 };
        assert!(index.has_smaller(root.at_order(1)));
        assert_eq!(index.enclosing(boxes[0].0.children().next().unwrap()), Some(boxes[0].0));
        assert_eq!(index.enclosing(BoxKey { ipix: 1, ..root }), None);
    }

    #[test]
    fn test_empty_regions_are_single_boxes() {
        let boxes = cut_into_boxes((7, 9), (3, 11), Vec::new());
        assert_eq!(boxes.len(), 4, "one for each part of the shell at order 3");
        assert!(cut_into_boxes((8, 10), (3, 11), Vec::new()).is_empty(), "nothing can be there");
    }
}
