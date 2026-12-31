//! What is used of a star, and how that becomes a place in the map.

use crate::distance::{Kind, Mode};
use crate::members::Object;
use std::f64::consts::PI;

/// The columns of ESA's `gaiadr4.gaia_source` that are used. All of its rows are read, without any filter.
pub const COLUMNS: [&str; 13] = [
    "source_id",
    "ra",
    "dec",
    "parallax",
    "parallax_error",
    "parallax_over_error",
    "phot_g_mean_mag",
    "bp_rp",
    "distance_gspphot",
    "tentative_parallax_bias",
    "ebpminrp",
    "ag",
    "unreliable_astrometry",
];

/// Colour of stars without one, in mag: the effective wavenumber that ESA uses for them, 1.43 per μm (arXiv:2612.03167), by Eq. 3 of
/// Lindegren et al. 2021, arXiv:2012.03380. That is the mean of faint stars, which nearly all of them are.
pub const UNKNOWN_BP_RP: f32 = 1.413;

/// One more column. It has names of tables, see [`Origin`].
pub const ORIGIN_COLUMN: &str = "astrometry_origin";

/// Which of ESA's calculations the position and the parallax of a star are from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The usual one, for single stars.
    Usual,
    /// For stars close to a brighter one (SEAPipe).
    Environment,
    /// For the most crowded places.
    CrowdedField,
    /// With the orbit or the curved path of a double star.
    DoubleStar,
}

impl Origin {
    pub const ALL: [Self; 4] = [Self::Usual, Self::Environment, Self::CrowdedField, Self::DoubleStar];

    /// From the name of the table that has the whole result.
    pub fn parse(table: &str) -> Option<Self> {
        match table {
            "all_source_astrometry" => Some(Self::Usual),
            "gaia_source_environment" => Some(Self::Environment),
            // The documentation says `crowded_field_source`.
            "crowded_field_source" | "crowded_field" => Some(Self::CrowdedField),
            _ => table.starts_with("nss_").then_some(Self::DoubleStar),
        }
    }
}

/// A star as published, with what other catalogues have about it. Missing values are NaN.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RawStar {
    pub source_id: u64,
    /// ICRS, degrees.
    pub ra: f64,
    pub dec: f64,
    /// In mas, not corrected for `parallax_bias`.
    pub parallax: f64,
    pub parallax_error: f32,
    pub parallax_over_error: f32,
    pub g: f32,
    pub bp_rp: f32,
    /// ESA's estimate from the spectrum, the brightness and the parallax, in pc.
    pub distance_gspphot: f32,
    pub parallax_bias: f64,
    /// Dust: reddening of BP-RP and dimming in G, in mag, by the same estimate.
    pub ebpminrp: f32,
    pub ag: f32,
    /// ESA's warning that the position fit, and so the parallax, may be wrong. Missing counts as false.
    pub unreliable: bool,
    /// ESA has no such mark for this star. What that means depends on the origin.
    pub unmarked: bool,
    pub origin: Origin,
    /// Medians of the geometric and the kinegeometric distance in `gdr4distvel.main`, in pc.
    pub r_med_geo: f32,
    pub r_med_kinegeo: f32,
    /// In a published list of the members of this object.
    pub member_of: Option<Object>,
}

impl RawStar {
    /// The parallax without the small error that is common to all of Gaia's. ESA calls the correction tentative. It is
    /// unknown for about 5% of the stars, and counts as zero there.
    pub fn unbiased_parallax(&self) -> f64 {
        self.parallax - if self.parallax_bias.is_nan() { 0.0 } else { self.parallax_bias }
    }
}

/// A star in the map.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedStar {
    /// In pc from the Sun, along the Galactic axes: to the Galactic centre, in the direction of rotation, and north.
    pub position: [f64; 3],
    pub distance_pc: f64,
    pub kind: Kind,
    /// Brightness as seen from Earth, and as seen from 10 pc. Neither is corrected for dust, because half of the stars have
    /// no estimate of that. Views without dust subtract `ag` from both, and `ebpminrp` from the color, where these are known.
    pub g: f64,
    pub abs_g: f64,
}

/// Where a star is in this version of the map. `None` if that has no distance for it, or if ESA has no brightness for it.
pub fn place(s: &RawStar, mode: Mode) -> Option<PlacedStar> {
    let (distance_pc, kind) = mode.distance(s)?;
    let g = s.g as f64;
    if g.is_nan() {
        return None;
    }
    let position = radec_to_galactic(s.ra, s.dec).map(|v| v * distance_pc);
    Some(PlacedStar { position, distance_pc, kind, g, abs_g: g - 5.0 * (distance_pc / 10.0).log10() })
}

/// From ICRS to Galactic axes: The Hipparcos and Tycho Catalogues (ESA SP-1200, 1997), Vol. 1, Eq. 1.5.11. Gaia uses the
/// same.
const ICRS_TO_GAL: [[f64; 3]; 3] = [
    [-0.0548755604162154, -0.8734370902348850, -0.4838350155487132],
    [0.4941094278755837, -0.4448296299600112, 0.7469822444972189],
    [-0.8676661490190047, -0.1980763734312015, 0.4559837761750669],
];

/// Unit vector along the Galactic axes, from degrees.
pub fn radec_to_galactic(ra: f64, dec: f64) -> [f64; 3] {
    let ((sa, ca), (sd, cd)) = (ra.to_radians().sin_cos(), dec.to_radians().sin_cos());
    let v = [cd * ca, cd * sa, sd];
    ICRS_TO_GAL.map(|m| m[0] * v[0] + m[1] * v[1] + m[2] * v[2])
}

/// The way back, to right ascension and declination in radians.
pub fn galactic_to_lonlat(p: [f64; 3]) -> (f64, f64) {
    let v: [f64; 3] = std::array::from_fn(|i| (0..3).map(|k| ICRS_TO_GAL[k][i] * p[k]).sum());
    let n = v.iter().map(|x| x * x).sum::<f64>().sqrt();
    (v[1].atan2(v[0]).rem_euclid(2.0 * PI), (v[2] / n).clamp(-1.0, 1.0).asin())
}

/// From Galactic longitude and latitude in degrees, and a distance.
pub fn lb_to_galactic(l: f64, b: f64, d: f64) -> [f64; 3] {
    let ((sl, cl), (sb, cb)) = (l.to_radians().sin_cos(), b.to_radians().sin_cos());
    [d * cb * cl, d * cb * sl, d * sb]
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 283 pc away, with a good parallax.
    pub fn star() -> RawStar {
        RawStar {
            source_id: 4035653770788905600,
            ra: 268.46,
            dec: -34.79,
            parallax: 3.5,
            parallax_error: 0.02,
            parallax_over_error: 175.0,
            g: 11.0,
            bp_rp: 0.7,
            distance_gspphot: f32::NAN,
            parallax_bias: -0.03,
            ebpminrp: 0.5,
            ag: 1.0,
            unreliable: false,
            unmarked: false,
            origin: Origin::Usual,
            r_med_geo: f32::NAN,
            r_med_kinegeo: f32::NAN,
            member_of: None,
        }
    }

    #[test]
    fn stars_are_where_their_distance_puts_them() {
        let p = place(&star(), Mode::GaiaOnly).unwrap();
        let d = 1000.0 / 3.53;
        assert!((p.distance_pc - d).abs() < 1e-9);
        assert!((p.position.iter().map(|v| v * v).sum::<f64>().sqrt() - d).abs() < 1e-9);
        assert!((p.abs_g - (11.0 - 5.0 * (d / 10.0).log10())).abs() < 1e-12);
        assert_eq!(place(&RawStar { g: f32::NAN, ..star() }, Mode::GaiaOnly), None);
    }

    #[test]
    fn the_galactic_axes_are_the_usual_ones() {
        // The centre of the Galaxy (Sgr A*) and the north pole of the Galaxy.
        for (ra, dec, want) in [(266.4168, -29.0078, [1.0, 0.0, 0.0]), (192.85948, 27.12825, [0.0, 0.0, 1.0])] {
            let got = radec_to_galactic(ra, dec);
            assert!((0..3).all(|i| (got[i] - want[i]).abs() < 2e-3), "{got:?}");
            let (lon, lat) = galactic_to_lonlat(got);
            assert!((lon.to_degrees() - ra).abs() < 1e-9 && (lat.to_degrees() - dec).abs() < 1e-9);
        }
    }
}
