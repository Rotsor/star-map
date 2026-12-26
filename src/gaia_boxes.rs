//! The boxes of the 3D star cache (`data/gaia3d/hpx_deep/`): all stars of one range of absolute magnitude
//! in one piece of space, however faint they look from Earth. `CACHE_3D.md` has the overview.
//!
//! A box is a patch of sky between two distances from the Sun. Boxes are halved in all three directions
//! where there are many stars. [`crate::gaia_box_jobs`] downloads them.

use crate::esa_tap::GaiaRow;
use crate::gaia3d::{Star3D, LAYER_CELL, LAYER_LOCAL};
use crate::gaia_hpx::{source_id_to_hpx_ipix, MAX_HPX_ORDER};
use crate::gaia_tiered::{tier_spec, NUM_TIERS, TIERED_MIN_G};
use crate::star_bricks::sort_brightest_first;
use crate::wcs::{galactic_to_icrs, vec_to_radec_rad, Vec3};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::{BuildHasherDefault, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const NUM_BOX_TIERS: u8 = 9;
pub const NUM_BOX_SHELLS: u8 = (SHELL_EDGES.len() - 1) as u8;
const BOX_DIR: &str = "hpx_deep";
/// Parallax (mas) at the edges between shells, from the Sun outwards.
const SHELL_EDGES: [f64; 19] = [
    f64::INFINITY,
    50.0,  // 20 pc. The shell before is a ball around the Sun and a single box per tier.
    28.5,  // 35 pc
    15.0,  // 67 pc
    10.0,  // 100 pc
    6.67,  // 150 pc
    4.54,  // 220 pc
    3.385, // 295 pc
    2.40,  // 417 pc
    1.70,  // 588 pc
    1.20,  // 833 pc
    0.85,  // 1,176 pc
    0.60,  // 1,667 pc
    0.42,  // 2,381 pc
    0.30,  // 3,333 pc
    0.20,  // 5,000 pc
    0.13,  // 7,692 pc
    0.08,  // 12,500 pc
    0.04,  // 25,000 pc. The least parallax with `parallax_over_error > 5` in Gaia DR3 is 0.0428.
];
/// The shells up to 67 pc hold few stars and are downloaded all at once. In Data Viz mode their stars stay
/// visible a little beyond the magnitude limit, like those of the base catalogs.
pub const NEARBY_SHELLS: u8 = 3;
/// Boxes with more stars than this are halved, unless they are small already.
const MAX_STARS_PER_BOX: usize = 16_000;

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
        [2_800.0, 1_400.0, 690.0, 350.0, 175.0, 90.0, 80.0, 50.0, 50.0];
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
#[inline]
pub fn box_shell_plx(shell: u8) -> (f64, f64) {
    (SHELL_EDGES[shell as usize + 1], SHELL_EDGES[shell as usize])
}

/// Whether any box of this tier and shell can hold stars.
pub fn can_hold_stars(tier: u8, shell: u8) -> bool {
    BoxKey { tier, shell, order: 0, ipix: 0, part: 0 }.radial_bounds().is_some()
}

/// HEALPix order of the sky patches in which boxes are downloaded. A patch of order 1 is 29 degrees wide,
/// and each further order halves that.
///
/// ESA reads all sources in a patch, wanted or not. So patches are as wide as the part of the sky where
/// the camera can see such stars: wide for luminous ones and near the Sun, small for distant dwarfs.
pub const fn query_order(tier: u8, shell: u8) -> u8 {
    let wide = match shell {
        0..=5 => true,
        6..=8 => tier <= 5,
        9 => tier <= 4,
        10..=11 => tier <= 3,
        12..=16 => tier <= 2,
        _ => true,
    };
    if shell < NEARBY_SHELLS {
        0
    } else if wide {
        1
    } else if shell <= 8 {
        2
    } else {
        3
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
                if s == 0 {
                    return 0;
                }
                let (p_lo, p_hi) = box_shell_plx(s as u8);
                let middle = 500.0 / p_lo + 500.0 / p_hi;
                let width = |order: u8| middle * std::f64::consts::FRAC_PI_3 / (1u32 << order) as f64;
                (query_order(t as u8, s as u8)..MAX_HPX_ORDER)
                    .find(|&order| width(order) <= 1.25 * box_tier(t as u8).size_pc)
                    .unwrap_or(MAX_HPX_ORDER)
            })
        })
    })[tier as usize][shell as usize]
}

/// How often a shell's depth is halved at this order. Boxes stay about as deep as they are wide.
const fn halvings(order: u8) -> u32 {
    order.saturating_sub(1) as u32
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct BoxKey {
    pub tier: u8,
    pub shell: u8,
    pub order: u8,
    /// HEALPix patch of sky (nested, ICRS). Shell 0 has only one box, which covers the whole sky.
    pub ipix: u64,
    /// Which part of the shell's depth, from the Sun outwards.
    pub part: u32,
}

impl Hash for BoxKey {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        let small = [self.tier, self.shell, self.order].map(u64::from);
        // Less than 2^20 patches and 2^8 parts at `MAX_HPX_ORDER`.
        state.write_u64(
            small[0] << 40 | small[1] << 34 | small[2] << 28 | self.ipix << 8 | self.part as u64,
        );
    }
}

/// Hashes a [`BoxKey`] much faster than the standard hasher. Every frame looks up thousands of them.
#[derive(Default)]
pub struct BoxHasher(u64);

impl Hasher for BoxHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(byte as u64);
        }
    }

    #[inline]
    fn write_u64(&mut self, value: u64) {
        let mixed = (self.0 ^ value).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 = mixed ^ (mixed >> 32);
    }
}

type BoxSet = HashSet<BoxKey, BuildHasherDefault<BoxHasher>>;
pub type BoxMap<V> = HashMap<BoxKey, V, BuildHasherDefault<BoxHasher>>;

impl BoxKey {
    /// The box with stars of this tier at a place, given by its direction from the Sun (Galactic) and
    /// distance, in the size in which boxes are requested.
    pub fn at(tier: u8, direction: Vec3, distance: f64) -> Option<Self> {
        let parallax = 1000.0 / distance;
        let shell = (0..NUM_BOX_SHELLS).find(|&s| parallax >= box_shell_plx(s).0)?;
        let (order, ipix, part) = if shell == 0 {
            (0, 0, 0)
        } else {
            let order = box_order(tier, shell);
            let (ra, dec) = vec_to_radec_rad(galactic_to_icrs(direction));
            let ipix = cdshealpix::nested::get(order).hash(ra, dec);
            (order, ipix, part_at(distance, shell, halvings(order)))
        };
        let key = Self { tier, shell, order, ipix, part };
        key.radial_bounds().map(|_| key)
    }

    pub fn covers_whole_sky(self) -> bool {
        self.shell == 0
    }

    pub fn path(self, cache_dir: &Path) -> PathBuf {
        cache_dir.join(BOX_DIR).join(format!(
            "t{}_s{:02}_o{}_p{}_r{}.bin",
            self.tier, self.shell, self.order, self.ipix, self.part
        ))
    }

    pub fn from_filename(name: &str) -> Option<Self> {
        let mut parts = name.strip_suffix(".bin")?.split('_');
        let mut number = |prefix: char| parts.next()?.strip_prefix(prefix)?.parse::<u64>().ok();
        let (tier, shell, order) = (number('t')?, number('s')?, number('o')?);
        let (ipix, part) = (number('p')?, number('r')?);
        let known = parts.next().is_none()
            && tier < NUM_BOX_TIERS as u64
            && shell < NUM_BOX_SHELLS as u64
            && order <= MAX_HPX_ORDER as u64
            && ipix < 12 << (2 * order)
            && part < 1 << halvings(order as u8)
            && (shell > 0 || (order, ipix) == (0, 0));
        known.then_some(Self {
            tier: tier as u8,
            shell: shell as u8,
            order: order as u8,
            ipix,
            part: part as u32,
        })
    }

    /// The enclosing box at a coarser (or equal) order.
    #[inline]
    pub fn at_order(self, order: u8) -> Self {
        debug_assert!(order <= self.order);
        Self {
            order,
            ipix: self.ipix >> (2 * (self.order - order) as u32),
            part: self.part >> (halvings(self.order) - halvings(order)),
            ..self
        }
    }

    pub fn is_within(self, other: Self) -> bool {
        (self.tier, self.shell) == (other.tier, other.shell)
            && self.order >= other.order
            && self.at_order(other.order) == other
    }

    /// The 8 boxes of half the size that fill this one, or 4 where its depth is not halved.
    pub fn children(self) -> impl Iterator<Item = Self> {
        let order = self.order + 1;
        let halved = halvings(order) - halvings(self.order);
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
        let (p_lo, p_hi) = box_shell_plx(self.shell);
        let (near, far) = (1000.0 / p_hi, 1000.0 / p_lo);
        let parts = (1u32 << halvings(self.order)) as f64;
        let edge = |part: u32| near + (far - near) * (part as f64 / parts);
        let tier = box_tier(self.tier);
        // Stars this close are brighter than the base catalog's limit.
        let least = tier.mg_hi.map_or(0.0, |m| 10f64.powf((TIERED_MIN_G as f64 - m + 5.0) / 5.0));
        // Positions are stored in single precision.
        const SLACK: f64 = 1e-6;
        let near = (edge(self.part) * (1.0 - SLACK)).max(least * 0.9999);
        let far = edge(self.part + 1) * (1.0 + SLACK);
        (near < far && near < tier.reach_pc).then_some((near, far))
    }

    /// Whether a star of this box's tier and shell is in this box.
    #[cfg(test)]
    pub fn contains(self, star: &Star3D) -> bool {
        (self.covers_whole_sky()
            || source_id_to_hpx_ipix(star.catalog_id, self.order) == self.ipix)
            && part_of(star, self.shell, halvings(self.order)) == self.part
    }
}

fn part_of(star: &Star3D, shell: u8, halvings: u32) -> u32 {
    part_at(star.dist_pc as f64, shell, halvings)
}

fn part_at(distance: f64, shell: u8, halvings: u32) -> u32 {
    let (p_lo, p_hi) = box_shell_plx(shell);
    let (near, far) = (1000.0 / p_hi, 1000.0 / p_lo);
    let parts = 1u32 << halvings;
    // Exact doubling for each halving, so that the parts of all orders are nested.
    let part = (distance - near) / (far - near) * parts as f64;
    (part.max(0.0) as u32).min(parts - 1)
}

/// Tier and shell of a downloaded star, or `None` if it does not belong into any box.
pub fn tier_and_shell(r: &GaiaRow) -> Option<(u8, u8)> {
    if !(r.parallax > 0.0 && r.ra.is_finite() && r.dec.is_finite() && r.g_mag.is_finite()) {
        return None;
    }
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
    let nearby = r.parallax >= box_shell_plx(NEARBY_SHELLS - 1).0;
    let layer = if nearby { LAYER_LOCAL } else { LAYER_CELL };
    Star3D::from_icrs(
        r.source_id, r.ra, r.dec, distance, r.parallax_error, r.g_mag, r.bp_rp, layer,
    )
}

/// The boxes of one tier and shell in some patches of sky of the same order. Every star is in exactly one.
/// A part without stars is a box too, so that it is known to be empty.
pub fn cut_into_boxes(
    (tier, shell): (u8, u8),
    order: u8,
    patches: std::ops::Range<u64>,
    mut stars: Vec<Star3D>,
) -> Vec<(BoxKey, Vec<Star3D>)> {
    if shell == 0 {
        sort_brightest_first(&mut stars);
        return vec![(BoxKey { tier, shell, order: 0, ipix: 0, part: 0 }, stars)];
    }
    let keys = patches.flat_map(|ipix| {
        (0..1u32 << halvings(order)).map(move |part| BoxKey { tier, shell, order, ipix, part })
    });
    let mut boxes = Vec::new();
    distribute(keys, stars, &mut boxes);
    boxes
}

fn distribute(
    keys: impl Iterator<Item = BoxKey>,
    stars: Vec<Star3D>,
    out: &mut Vec<(BoxKey, Vec<Star3D>)>,
) {
    let mut boxes: Vec<(BoxKey, Vec<Star3D>)> = keys.map(|k| (k, Vec::new())).collect();
    let Some(&(BoxKey { tier, shell, order, .. }, _)) = boxes.first() else {
        return;
    };
    for star in stars {
        let ipix = source_id_to_hpx_ipix(star.catalog_id, order);
        let part = part_of(&star, shell, halvings(order));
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

/// In-memory index of the boxes on disk, which have different sizes.
#[derive(Default)]
pub struct BoxIndex {
    boxes: BoxSet,
    /// Every box that contains a smaller one of `boxes`.
    above: BoxSet,
}

impl BoxIndex {
    pub fn scan(cache_dir: &Path) -> Self {
        let mut index = Self::default();
        if let Ok(entries) = fs::read_dir(cache_dir.join(BOX_DIR)) {
            for entry in entries.flatten() {
                if let Some(key) = entry.file_name().to_str().and_then(BoxKey::from_filename) {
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

    /// Whether to look for smaller boxes instead of one that is not on disk.
    #[inline]
    pub fn must_descend(&self, key: BoxKey) -> bool {
        key.order < box_order(key.tier, key.shell) || self.above.contains(&key)
    }

    /// Whether a box is on disk, but no larger one that contains it.
    pub fn is_largest(&self, key: BoxKey) -> bool {
        (0..=key.order).map(|o| key.at_order(o)).find(|&k| self.contains(k)) == Some(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gaia_hpx_tiered::{hpx_dxdy_to_galactic, HpxFrustum3D};

    fn all_tier_shells() -> impl Iterator<Item = (u8, u8)> {
        (0..NUM_BOX_TIERS).flat_map(|t| (0..NUM_BOX_SHELLS).map(move |s| (t, s)))
    }

    /// Boxes of all tiers, shells and orders, spread over the sky.
    fn sample_boxes() -> Vec<BoxKey> {
        let mut keys = Vec::new();
        for (tier, shell) in all_tier_shells().filter(|&(t, s)| can_hold_stars(t, s)) {
            let finest = if shell == 0 { 0 } else { MAX_HPX_ORDER.min(box_order(tier, shell) + 1) };
            for order in 0..=finest {
                let patches = if shell == 0 { 1 } else { 12u64 << (2 * order) };
                let parts = 1u32 << halvings(order);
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
        for (tier, shell) in all_tier_shells().filter(|&(t, s)| s > 0 && can_hold_stars(t, s)) {
            let order = box_order(tier, shell);
            let (near, far) = (1000.0 / box_shell_plx(shell).1, 1000.0 / box_shell_plx(shell).0);
            let size = box_tier(tier).size_pc;
            let width = 0.5 * (near + far) * std::f64::consts::FRAC_PI_3 / (1u32 << order) as f64;
            let shape = (far - near) / (1u32 << halvings(order)) as f64 / width;
            assert!((0.4..1.9).contains(&shape), "tier {tier} shell {shell} has shape {shape:.2}");
            assert!(width <= 1.25 * size, "tier {tier} shell {shell} is {width:.0} pc wide");
            // Smaller ones only where the patch that is downloaded is not wider.
            assert!(width > 0.6 * size || order == query_order(tier, shell), "{tier} {shell}");
        }
        // Luminous stars get patches that are wide enough, also far from the Sun.
        for (tier, shell, least) in [(1, 14, 1_000.0), (2, 11, 500.0), (2, 14, 500.0), (3, 11, 300.0)] {
            let (p_lo, p_hi) = box_shell_plx(shell);
            let middle = 500.0 / p_lo + 500.0 / p_hi;
            let width = middle * std::f64::consts::FRAC_PI_3 / (1u32 << box_order(tier, shell)) as f64;
            assert!(width > least, "tier {tier} shell {shell} is only {width:.0} pc wide");
        }
    }

    #[test]
    fn test_children_fill_their_parent() {
        for key in sample_boxes().into_iter().filter(|k| k.shell > 0 && k.order < MAX_HPX_ORDER) {
            let children: Vec<BoxKey> = key.children().collect();
            assert_eq!(children.len(), if key.order == 0 { 4 } else { 8 });
            assert!(children.iter().all(|c| c.at_order(key.order) == key && c.is_within(key)));
            assert!(!children[0].is_within(children[1]) && !key.is_within(children[0]));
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
            let name = path.file_name().unwrap().to_str().unwrap();
            assert_eq!(BoxKey::from_filename(name), Some(key));
        }
        let bad = [
            "t9_s05_o1_p7_r0.bin",
            "t6_s18_o1_p7_r0.bin",
            "t6_s05_o1_p48_r0.bin",
            "t6_s05_o1_p7_r1.bin",
            "t6_s00_o1_p7_r0.bin",
            "t4_s02_o1_p7.bin",
            "t6_s05",
        ];
        for name in bad {
            assert_eq!(BoxKey::from_filename(name), None, "{}", name);
        }
    }

    #[test]
    fn test_box_frustum_encloses_all_interior_points() {
        for key in sample_boxes() {
            let Some(f) = HpxFrustum3D::from_box(key) else {
                continue;
            };
            let ((x0, x1), (y0, y1), (z0, z1)) = f.aabb;
            for i in 0..81 * if f.whole_sky { 12 } else { 1 } {
                let (dx, dy) = ((i % 9) as f64 / 8.0, (i / 9 % 9) as f64 / 8.0);
                let u = hpx_dxdy_to_galactic(key.order, key.ipix + i / 81, dx, dy);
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
            // Inside the ball around the Sun, and just outside.
            Vec3::new(3.0, -9.0, 4.0),
            Vec3::new(0.0, 14.0, -16.0),
            Vec3::new(278.4, -20.2, -21.9),
            Vec3::new(1800.0, 700.0, -80.0),
            Vec3::new(-400.0, 300.0, 5200.0),
        ];
        for key in sample_boxes() {
            let Some(f) = HpxFrustum3D::from_box(key) else {
                continue;
            };
            for eye in eyes.into_iter().chain([f.center_pc()]) {
                let bound = f.brightest_possible_app_mag_from(eye);
                for i in 0..75 * if f.whole_sky { 12 } else { 1 } {
                    let (dx, dy) = ((i % 5) as f64 / 4.0, (i / 5 % 5) as f64 / 4.0);
                    let r = f.d_near + (f.d_far - f.d_near) * (i / 25 % 3) as f64 / 2.0;
                    let u = hpx_dxdy_to_galactic(key.order, key.ipix + i / 75, dx, dy);
                    let distance = u.scale(r).sub(eye).norm();
                    assert!(f.min_dist_to_point(eye) <= distance + 1e-6, "{:?}", key);
                    // The brightest star that may be at this point.
                    let from_g = TIERED_MIN_G as f64 - 5.0 * r.log10() + 5.0;
                    let mg = box_tier(key.tier).mg_lo.map_or(from_g, |lo| lo.max(from_g));
                    let app_mag = mg + 5.0 * distance.max(0.05).log10() - 5.0;
                    assert!(bound <= app_mag + 1e-6, "{:?} from {:?}", key, eye);
                }
            }
        }
    }

    #[test]
    fn test_every_star_is_cut_into_exactly_one_box() {
        let (tier, shell, order, ipix) = (5, 12, 3, 300u64);
        let (p_lo, p_hi) = box_shell_plx(shell);
        let rows: Vec<GaiaRow> = (0..240_000u64)
            .map(|i| {
                let spread = |n: u64| (i.wrapping_mul(n) % 240_007) as f64 / 240_007.0;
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
        let boxes = cut_into_boxes((tier, shell), order, ipix..ipix + 1, stars.clone());
        assert_eq!(boxes.iter().map(|(_, s)| s.len()).sum::<usize>(), stars.len());
        assert!(boxes.iter().any(|(k, _)| k.order == box_order(tier, shell)));
        assert!(boxes.iter().any(|(k, _)| k.order < box_order(tier, shell)), "sparse parts stay whole");
        for (i, (key, inside)) in boxes.iter().enumerate() {
            assert!(inside.iter().all(|s| key.contains(s)));
            assert!(inside.len() <= MAX_STARS_PER_BOX || key.order == box_order(tier, shell));
            assert!(boxes[..i].iter().all(|(o, _)| !o.is_within(*key) && !key.is_within(*o)));
            let f = HpxFrustum3D::from_box(*key).unwrap();
            for s in inside {
                let r = s.dist_pc as f64;
                assert!(r >= f.d_near && r <= f.d_far);
            }
        }
        // The boxes fill the whole patch, so that every place is known.
        let volume: f64 = boxes.iter().map(|(k, _)| 0.125f64.powi((k.order - order) as i32)).sum();
        assert!((volume - 4.0).abs() < 1e-9);

        let mut index = BoxIndex::default();
        for (key, _) in &boxes {
            index.insert(*key);
        }
        let root = BoxKey { tier, shell, order, ipix, part: 0 };
        assert!(index.must_descend(root.at_order(1)));
        assert!(boxes.iter().all(|(k, _)| index.is_largest(*k)));
        index.insert(boxes[0].0.children().next().unwrap());
        assert!(!index.is_largest(boxes[0].0.children().next().unwrap()));
    }

    #[test]
    fn test_empty_regions_are_single_boxes() {
        let boxes = cut_into_boxes((7, 12), 3, 11..12, Vec::new());
        assert_eq!(boxes.len(), 4, "one for each part of the shell at order 3");
        assert!(cut_into_boxes((8, 13), 3, 11..12, Vec::new()).is_empty(), "nothing can be there");
        assert_eq!(cut_into_boxes((8, 0), 0, 0..12, Vec::new()).len(), 1, "one ball");
    }
}
