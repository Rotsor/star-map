//! Which stars of the Hipparcos catalogue are added to those of Gaia, which cannot measure the brightest ones well. The
//! reasons and their sources are in `DISTANCES.md`.

use crate::distance::GOOD_PARALLAX;

/// Stars of Hipparcos up to this magnitude are shown if Gaia lacks them. Our choice: Gaia has nearly all fainter ones.
pub const ALONE_V: f32 = 5.0;
/// Fainter ones up to this magnitude only replace stars that Gaia has but that are not shown. Our choice: enough for nearly
/// all stars up to [`BRIGHT_G`]. Only very red ones are more than 1.2 mag fainter in V than in G.
pub const FETCH_V: f32 = 8.0;
/// Gaia's stars that are brighter than this are compared with Hipparcos.
pub const BRIGHT_G: f64 = 6.8;
/// Two entries this close to each other are the same star. Our choice: the fastest one moved by 270 arcseconds between both
/// catalogues, but nearly all others by less than these 90.
pub const MATCH_DEG: f32 = 0.025;
/// Unless Gaia's is fainter than this many magnitudes below the other. Our choice: it is a faint neighbour then.
pub const MATCH_MAG: f32 = 2.0;

/// Distance in pc from a parallax in mas. Our choice: at most 4,000 pc, so that supergiants with a tiny or negative parallax
/// are far away, but not lost.
pub fn distance_pc(parallax_mas: f64) -> f64 {
    (1000.0 / parallax_mas.max(0.25)).max(0.5)
}

/// Whether the magnitudes allow two entries at the same place to be the same star.
pub fn could_be_same(gaia_g: f32, hipparcos_v: f32) -> bool {
    gaia_g < hipparcos_v + MATCH_MAG
}

/// Whether a star of Hipparcos is added. `shown` and `hidden` say how far away on the sky the closest match among Gaia's stars is,
/// in any unit: among those that are shown now, and among those that are not, because their distance is unreliable.
pub fn is_added(v: f32, distance_pc: f64, parallax_error_mas: f64, shown: Option<f32>, hidden: Option<f32>) -> bool {
    let replaces = hidden.is_some_and(|h| shown.is_none_or(|s| h < s));
    if v < ALONE_V {
        return shown.is_none() || replaces;
    }
    // The same rule as for Gaia's own parallaxes.
    replaces && parallax_error_mas * GOOD_PARALLAX as f64 * distance_pc < 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_star_is_shown_twice_and_no_bright_one_is_missing() {
        let added = |v, shown, hidden| is_added(v, 100.0, 1.0, shown, hidden);
        // Sirius is not in Gaia.
        assert!(added(-1.4, None, None));
        assert!(!added(4.0, Some(1.0), None));
        // Gaia has it, but it is hidden. The other one is a neighbour.
        assert!(added(4.0, None, Some(1.0)) && added(6.0, None, Some(1.0)) && added(6.0, Some(2.0), Some(1.0)));
        assert!(!added(6.0, Some(1.0), Some(2.0)));
        // Gaia's list of bright stars does not go far enough to know that it lacks this one.
        assert!(!added(6.0, None, None));
        // The parallax is 10 mas with an error of 3.
        assert!(!is_added(6.0, 100.0, 3.0, None, Some(1.0)) && is_added(4.0, 100.0, 3.0, None, Some(1.0)));
    }

    #[test]
    fn distances_have_limits() {
        assert_eq!([100.0, 0.25, 0.0, -3.0].map(distance_pc), [10.0, 4000.0, 4000.0, 4000.0]);
    }
}
