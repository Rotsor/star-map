//! How stars of the Hipparcos catalogue are found among those of Gaia. The reasons and their sources are in `DISTANCES.md`.

pub use crate::bright::BRIGHT_G;

/// Stars of Hipparcos up to this magnitude are shown if Gaia lacks them. Our choice: Gaia has nearly all fainter ones.
pub const ALONE_V: f32 = 5.0;
/// Fainter ones up to this magnitude can give a better distance to stars that Gaia has. That is enough for nearly all up to
/// [`BRIGHT_G`]. Only very red ones are more than 1.2 mag fainter in V than in G.
pub const FETCH_V: f32 = 8.0;
/// From the date of the places in Hipparcos, 1991.25, to that of Gaia DR4, 2017.5.
const YEARS: f64 = 2017.5 - 1991.25;
/// Two entries this close to each other at the same date can be the same star. Our choice: enough for double stars, whose
/// motion around each other was not known, and too little for neighbours.
pub const MATCH_DEG: f32 = 10.0 / 3600.0;
/// Unless Gaia's is fainter than this many magnitudes below the other. Our choice: it is a faint neighbour then.
pub const MATCH_MAG: f32 = 2.0;

/// Where a star of Hipparcos is at the date of Gaia DR4. All in degrees, with the motions per year. That to the east is a true
/// angle, as in both editions of the catalogue. The fastest stars move by more than two arcminutes.
pub fn at_gaias_date(ra: f64, dec: f64, motion_east: f64, motion_north: f64) -> (f64, f64) {
    let ((sa, ca), (sd, cd)) = (ra.to_radians().sin_cos(), dec.to_radians().sin_cos());
    let (e, n) = (motion_east.to_radians() * YEARS, motion_north.to_radians() * YEARS);
    let v = [cd * ca - e * sa - n * sd * ca, cd * sa + e * ca - n * sd * sa, sd + n * cd];
    let length = v.iter().map(|x| x * x).sum::<f64>().sqrt();
    (v[1].atan2(v[0]).to_degrees().rem_euclid(360.0), (v[2] / length).asin().to_degrees())
}

/// Distance in pc from a parallax in mas. Our choice: at most 4,000 pc, so that supergiants with a tiny or negative parallax
/// are far away, but not lost.
pub fn distance_pc(parallax_mas: f64) -> f64 {
    (1000.0 / parallax_mas.max(0.25)).max(0.5)
}

/// Whether the magnitudes allow two entries at the same place to be the same star.
pub fn could_be_same(gaia_g: f32, hipparcos_v: f32) -> bool {
    gaia_g < hipparcos_v + MATCH_MAG
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_stars_are_where_gaia_sees_them() {
        // Epsilon Indi moves by 2.1 arcminutes.
        let (ra, dec) = at_gaias_date(330.82266498, -56.77980602, 0.0010999916666666668, -0.0007052333333333334);
        assert!((ra - 330.8753).abs() < 5e-4 && (dec + 56.79831).abs() < 5e-4, "{ra} {dec}");
        // At a pole too, and without a motion nothing changes.
        assert!((at_gaias_date(10.0, 89.9999, 0.0, 0.001).1 - 89.97385).abs() < 1e-4);
        let (ra, dec) = at_gaias_date(359.9, -20.0, 0.0, 0.0);
        assert!((ra - 359.9).abs() < 1e-9 && (dec + 20.0).abs() < 1e-9);
    }

    #[test]
    fn distances_have_limits() {
        assert_eq!([100.0, 0.25, 0.0, -3.0].map(distance_pc), [10.0, 4000.0, 4000.0, 4000.0]);
    }
}
