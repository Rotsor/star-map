//! Mistakes in `gaiadr4.gaia_source` that ESA knows of (<https://www.cosmos.esa.int/web/gaia/dr4-known-issues>), and what is used
//! instead. `DISTANCES.md` lists them. `science corrections` collects them from ESA's other tables.

use crate::parallax_bias::{parallax_bias, wavenumber};
use crate::star::{Origin, RawStar};

/// What to do about a star. There can be several for one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Correction {
    /// The parallax and its error, in mas, of a double star. The main table lacks them.
    Parallax { value: f64, error: f32 },
    /// Dimming and reddening by dust: the main table has those for a hot star, which this is not. NaN if there are no others.
    Dust { ag: f32, ebpminrp: f32 },
    /// Magnitude G. That in the main table cannot be trusted.
    Brightness { g: f32 },
    /// The measurement has zeros for missing numbers.
    NotMeasured,
    /// Not a source, or there twice.
    Drop,
}

impl Correction {
    /// Returns whether the star stays.
    pub fn apply(self, s: &mut RawStar) -> bool {
        match self {
            Self::Parallax { value, error } => {
                (s.parallax, s.parallax_error, s.parallax_over_error) = (value, error, (value / error as f64) as f32);
            }
            Self::Dust { ag, ebpminrp } => (s.ag, s.ebpminrp) = (ag, ebpminrp),
            Self::Brightness { g } => s.g = g,
            Self::NotMeasured => s.unreliable = true,
            Self::Drop => return false,
        }
        true
    }
}

/// Fills in what ESA says to calculate: the bias of parallaxes from the fit for stars with close neighbours.
pub fn complete(s: &mut RawStar) {
    if s.origin == Origin::Environment && s.parallax_bias.is_nan() && s.g.is_finite() {
        s.parallax_bias = parallax_bias(s.g as f64, wavenumber(s.bp_rp as f64), s.ra, s.dec);
    }
}

/// Entries of the main table that are closer than this are the same source (ESA, `astrometric_duplicate_source_id`), in degrees.
pub const SAME_SOURCE_DEG: f64 = 0.12 / 3600.0;

/// An entry of the main table that may be there twice.
#[derive(Debug, Clone, Copy)]
pub struct Entry {
    pub source_id: u64,
    pub ra: f64,
    pub dec: f64,
    pub parallax_error: f32,
    pub has_color: bool,
}

/// How many pairs are the same source, and the entries to drop. As ESA does before (arXiv:2612.02792, Sect. 3.3), the one with the best
/// measurement stays. We take the smallest error of the parallax for that. If both have the same one, a colour decides, and then the ID.
pub fn duplicates(entries: &mut [Entry]) -> (usize, Vec<u64>) {
    entries.sort_unstable_by(|a, b| a.dec.total_cmp(&b.dec).then(a.source_id.cmp(&b.source_id)));
    let mut pairs = Vec::new();
    for (i, a) in entries.iter().enumerate() {
        let scale = a.dec.to_radians().cos();
        for (k, b) in entries[i + 1..].iter().enumerate().take_while(|(_, b)| b.dec - a.dec < SAME_SOURCE_DEG) {
            let across = (a.ra - b.ra).abs();
            if (across.min(360.0 - across) * scale).hypot(b.dec - a.dec) < SAME_SOURCE_DEG {
                pairs.push((i, i + 1 + k));
            }
        }
    }
    let rank = |i: usize| {
        let e = &entries[i];
        (if e.parallax_error > 0.0 { e.parallax_error } else { f32::INFINITY }, !e.has_color, e.source_id)
    };
    let is_better = |a: usize, b: usize| {
        let (a, b) = (rank(a), rank(b));
        a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)).is_lt()
    };
    // From the best to the worst, each stays unless it is too close to one that does.
    let mut order: Vec<usize> = pairs.iter().flat_map(|p| [p.0, p.1]).collect();
    order.sort_unstable();
    order.dedup();
    order.sort_by(|&a, &b| if is_better(a, b) { std::cmp::Ordering::Less } else { std::cmp::Ordering::Greater });
    let mut near = std::collections::HashMap::<usize, Vec<usize>>::new();
    for &(a, b) in &pairs {
        near.entry(a).or_default().push(b);
        near.entry(b).or_default().push(a);
    }
    let mut kept = std::collections::HashSet::new();
    let mut dropped = Vec::new();
    for i in order {
        if near[&i].iter().any(|n| kept.contains(n)) {
            dropped.push(entries[i].source_id);
        } else {
            kept.insert(i);
        }
    }
    dropped.sort_unstable();
    (pairs.len(), dropped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::star::tests::star;

    #[test]
    fn a_double_star_gets_its_parallax_back() {
        let mut s = RawStar { parallax: f64::NAN, parallax_error: f32::NAN, parallax_over_error: f32::NAN, ..star() };
        assert!(Correction::Parallax { value: 20.0, error: 0.1 }.apply(&mut s));
        assert_eq!((s.parallax, s.parallax_error, s.parallax_over_error), (20.0, 0.1, 200.0));
        assert!(!Correction::Drop.apply(&mut s));
    }

    #[test]
    fn only_stars_with_close_neighbours_get_a_calculated_bias() {
        let mut s = RawStar { origin: Origin::Environment, parallax_bias: f64::NAN, ..star() };
        complete(&mut s);
        assert!((-0.09..-0.02).contains(&s.parallax_bias), "{}", s.parallax_bias);
        for origin in [Origin::Usual, Origin::CrowdedField, Origin::DoubleStar] {
            let mut s = RawStar { origin, parallax_bias: f64::NAN, ..star() };
            complete(&mut s);
            assert!(s.parallax_bias.is_nan());
        }
    }

    #[test]
    fn the_best_entry_of_a_source_stays() {
        let mas = 1.0 / 3_600_000.0;
        let entry = |source_id, ra, dec, parallax_error, has_color| Entry { source_id, ra, dec, parallax_error, has_color };
        let mut all = [
            entry(1, 10.0, 60.0, 0.3, true),
            // 100 mas away, because a degree of right ascension is half as long here.
            entry(2, 10.0 + 200.0 * mas, 60.0, 0.1, false),
            entry(3, 10.0 + 500.0 * mas, 60.0, 0.5, true),
            // Around 0 degrees, and without a parallax.
            entry(4, 360.0 - 20.0 * mas, 0.0, f32::NAN, true),
            entry(5, 20.0 * mas, 0.0, 2.0, true),
            // At the same place, with the same measurement.
            entry(6, 50.0, -30.0, 0.2, false),
            entry(7, 50.0, -30.0, 0.2, true),
            entry(8, 50.0, -30.0, 0.2, true),
            // A chain: the middle one is the best, so both of its neighbours go.
            entry(9, 80.0, 0.0, 0.2, true),
            entry(10, 80.0 + 100.0 * mas, 0.0, 0.1, true),
            entry(11, 80.0 + 200.0 * mas, 0.0, 0.3, true),
        ];
        assert_eq!(duplicates(&mut all), (7, vec![1, 4, 6, 8, 9, 11]));
    }
}
