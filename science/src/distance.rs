//! How far away a star is, in each version of the map. The reasons and their sources are in `DISTANCES.md`.

use crate::star::{Origin, RawStar};

/// A parallax this many times larger than its error is good enough to use its inverse as the distance: the error is below
/// 20%, up to which that works well (Bailer-Jones 2015, arXiv:1507.02105).
pub const GOOD_PARALLAX: f32 = 5.0;
/// Largest error of a parallax in mas, for stars from the calculation for close neighbours: Hunt et al. 2026 (arXiv:2612.39517), Sect. 2.
pub const MAX_ENVIRONMENT_ERROR: f32 = 0.2;
/// Our choice: nothing is farther than this, in pc. It only stops guesses that make no sense.
pub const MAX_PC: f64 = 100_000.0;
/// Our choice: stars without any distance are on a sphere of this radius in pc. So their light is in the view from Earth, and
/// they do not mix with stars that have a distance.
pub const NO_DISTANCE_PC: f64 = 110_000.0;

/// A version of the map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// "Current distances": the parallax, or ESA's estimate from the spectrum, or a guess.
    #[default]
    GaiaOnly,
    /// "New distances": those of `gdr4distvel` by Bailer-Jones and Malhan, which know where the Milky Way has its stars.
    MilkyWay,
    /// "New distances, clusters and Clouds in place": the same, but members of globular clusters and of the Magellanic Clouds
    /// are there.
    WithMembers,
}

/// Where a distance comes from. The app shows the first two as `Measured & estimated`, and all three as `+ Unreliable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The parallax decides it.
    Parallax = 1,
    /// Other knowledge has a large part in it: the spectrum, a model of the Galaxy, or the object that the star is in.
    Estimate = 2,
    /// Probably wrong. Do not use it for science.
    Unreliable = 3,
}

impl Mode {
    pub const ALL: [Self; 3] = [Self::GaiaOnly, Self::MilkyWay, Self::WithMembers];

    /// As in `manifest.json` and `catalog.json` of the star files, and in commands.
    pub fn name(self) -> &'static str {
        match self {
            Self::GaiaOnly => "none",
            Self::MilkyWay => "prefer-kinegeo",
            Self::WithMembers => "kinegeo-members",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.name() == name)
    }

    /// Distance in pc. `None` if this version leaves the star out.
    pub fn distance(self, s: &RawStar) -> Option<(f64, Kind)> {
        match self {
            Self::GaiaOnly => gaia_only(s),
            Self::MilkyWay => milky_way(s),
            Self::WithMembers => in_its_object(s).or_else(|| milky_way(s)),
        }
    }
}

fn has_good_parallax(s: &RawStar) -> bool {
    s.parallax_over_error >= GOOD_PARALLAX && s.unbiased_parallax() > 0.0
}

/// Whether the measurement can be used, by the rules of Hunt et al. 2026 (arXiv:2612.39517), Sect. 2, for each of ESA's calculations.
/// ESA's mark is about the usual one, and is empty for most of the others.
fn is_sound(s: &RawStar) -> bool {
    match s.origin {
        // Without a mark, ESA lacked what it is calculated from.
        Origin::Usual => !s.unreliable && !s.unmarked,
        Origin::Environment => !s.unreliable && s.parallax_error < MAX_ENVIRONMENT_ERROR,
        // They leave all of these out, because the errors are much larger.
        Origin::CrowdedField => false,
        Origin::DoubleStar => true,
    }
}

/// 1. The inverse of a good parallax of a sound measurement: the others put millions of distant stars next to the Sun.
/// 2. ESA's estimate from the spectrum.
/// 3. A guess, if there is a parallax at all.
fn gaia_only(s: &RawStar) -> Option<(f64, Kind)> {
    let (pc, kind) = if has_good_parallax(s) && is_sound(s) {
        (1000.0 / s.unbiased_parallax(), Kind::Parallax)
    } else if s.distance_gspphot > 0.0 {
        (s.distance_gspphot as f64, Kind::Estimate)
    } else {
        (guess(s)?, Kind::Unreliable)
    };
    Some((pc.min(MAX_PC), kind))
}

/// Our own formula, not a published one, and only for stars that are shown as unreliable. With the parallax w and its error s,
/// the inverse of the distance is the positive root of x - s^2 / x = w. That is close to w for a good parallax, and never
/// zero or negative for a bad one.
fn guess(s: &RawStar) -> Option<f64> {
    let (w, error) = (s.unbiased_parallax(), s.parallax_error as f64);
    (w.is_finite() && error > 0.0).then(|| 2000.0 / (w + (w * w + 4.0 * error * error).sqrt()))
}

/// The distance in the catalogue, for every star that it has. Whether the measurement is sound only decides about the kind.
fn milky_way(s: &RawStar) -> Option<(f64, Kind)> {
    let median = [s.r_med_kinegeo, s.r_med_geo].into_iter().find(|&pc| pc > 0.0);
    let Some(pc) = median else {
        let is_somewhere = s.ra.is_finite() && s.dec.is_finite();
        return is_somewhere.then_some((NO_DISTANCE_PC, Kind::Unreliable));
    };
    let kind = if !is_sound(s) {
        Kind::Unreliable
    } else if has_good_parallax(s) {
        Kind::Parallax
    } else {
        Kind::Estimate
    };
    Some(((pc as f64).min(MAX_PC), kind))
}

/// Marked or not: being in the object says more than the parallax.
fn in_its_object(s: &RawStar) -> Option<(f64, Kind)> {
    // Single precision, like the distances in the catalogues.
    let pc = s.member_of?.distance(s.source_id, s.ra, s.dec) as f32;
    (pc > 0.0).then_some((pc as f64, Kind::Estimate))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::members::Object;
    use crate::star::tests::star;

    #[test]
    fn a_good_parallax_is_inverted_unless_it_is_marked() {
        assert_eq!(Mode::GaiaOnly.distance(&star()), Some((1000.0 / 3.53, Kind::Parallax)));
        let marked = RawStar { unreliable: true, ..star() };
        let (pc, kind) = Mode::GaiaOnly.distance(&marked).unwrap();
        assert!(kind == Kind::Unreliable && (pc - 1000.0 / 3.53).abs() < 0.1);
        let with_spectrum = RawStar { distance_gspphot: 900.0, ..marked };
        assert_eq!(Mode::GaiaOnly.distance(&with_spectrum), Some((900.0, Kind::Estimate)));
    }

    #[test]
    fn a_missing_mark_means_something_else_for_each_calculation() {
        let kind = |origin, unreliable, unmarked, parallax_error| {
            let s = RawStar { origin, unreliable, unmarked, parallax_error, r_med_kinegeo: 285.0, ..star() };
            // The same in both versions.
            let kinds = [Mode::GaiaOnly, Mode::MilkyWay].map(|m| m.distance(&s).unwrap().1);
            assert_eq!(kinds[0], kinds[1]);
            kinds[0]
        };
        use Origin::*;
        assert_eq!(kind(Usual, false, false, 0.3), Kind::Parallax);
        assert_eq!(kind(Usual, false, true, 0.1), Kind::Unreliable);
        assert_eq!(kind(DoubleStar, false, true, 0.3), Kind::Parallax);
        assert_eq!(kind(Environment, false, true, 0.1), Kind::Parallax);
        assert_eq!(kind(Environment, false, true, 0.2), Kind::Unreliable);
        assert_eq!(kind(Environment, true, false, 0.1), Kind::Unreliable);
        assert_eq!(kind(CrowdedField, false, true, 0.1), Kind::Unreliable);
    }

    #[test]
    fn guesses_are_positive_and_grow_as_the_parallax_shrinks() {
        let mut last = 0.0;
        for parallax in [5.0, 1.0, 0.1, 0.0, -0.1, -1.0, -5.0] {
            let s = RawStar { parallax, parallax_error: 0.5, parallax_over_error: 1.0, ..star() };
            let (pc, kind) = Mode::GaiaOnly.distance(&s).unwrap();
            assert!(kind == Kind::Unreliable && pc > last && pc <= MAX_PC, "{parallax}: {pc}");
            last = pc;
        }
        let without = RawStar { parallax: f64::NAN, parallax_over_error: f32::NAN, ..star() };
        assert_eq!(Mode::GaiaOnly.distance(&without), None);
    }

    #[test]
    fn new_distances_are_always_those_of_the_catalogue() {
        let distance = |s: RawStar| Mode::MilkyWay.distance(&s);
        let good = RawStar { r_med_geo: 290.0, r_med_kinegeo: 285.0, distance_gspphot: 900.0, ..star() };
        assert_eq!(distance(good), Some((285.0, Kind::Parallax)));
        assert_eq!(distance(RawStar { parallax_over_error: 2.0, ..good }), Some((285.0, Kind::Estimate)));
        assert_eq!(distance(RawStar { r_med_kinegeo: f32::NAN, ..good }), Some((290.0, Kind::Parallax)));
        // The mark changes the kind but not the distance.
        assert_eq!(distance(RawStar { unreliable: true, ..good }), Some((285.0, Kind::Unreliable)));
        assert_eq!(distance(RawStar { unmarked: true, ..good }), Some((285.0, Kind::Unreliable)));
        // Not in the catalogue: neither a good parallax nor a spectrum helps.
        let lacking = RawStar { r_med_geo: f32::NAN, r_med_kinegeo: f32::NAN, ..good };
        assert_eq!(distance(lacking), Some((NO_DISTANCE_PC, Kind::Unreliable)));
    }

    #[test]
    fn members_are_in_their_object_in_one_version_only() {
        let s = RawStar { ra: 81.0, dec: -69.0, r_med_kinegeo: 2_000.0, unreliable: true, member_of: Some(Object::Lmc), ..star() };
        let (pc, kind) = Mode::WithMembers.distance(&s).unwrap();
        assert!(kind == Kind::Estimate && (30_000.0..70_000.0).contains(&pc), "{pc}");
        assert_eq!(Mode::MilkyWay.distance(&s), Some((2_000.0, Kind::Unreliable)));
        let other = RawStar { member_of: None, ..s };
        assert_eq!(Mode::WithMembers.distance(&other), Mode::MilkyWay.distance(&other));
    }

    #[test]
    fn names_are_those_in_finished_files() {
        assert_eq!(Mode::ALL.map(Mode::name), ["none", "prefer-kinegeo", "kinegeo-members"]);
        assert!(Mode::ALL.iter().all(|m| Mode::parse(m.name()) == Some(*m)) && Mode::parse("other").is_none());
    }
}
