//! The small error that all parallaxes of Gaia DR4 share, by the recipe of Lindegren et al. 2026. ESA publishes the result for its usual
//! calculation as `tentative_parallax_bias`. For stars close to a brighter one it does not, but says to calculate it in the same way
//! (validation of DR4, arXiv:2612.02792, Sect. 6.1).
//!
//! This is `calcZ.py` of <https://github.com/esa/gaia-dr4-parallax-bias-correction> with the final solution `A48_CY31`, see the
//! folder `parallax_bias` for its license.

use std::sync::OnceLock;

/// Magnitudes between which the bias changes linearly (`knots_A48_CY31.csv`).
const KNOTS: [f64; 8] = [11.0, 12.4, 13.0, 14.0, 16.0, 18.0, 20.0, 21.0];
/// Effective wavenumbers, in 1/μm (`nuEff_A48_CY31.csv`): the reference, and the range with data.
const REFERENCE: f64 = 1.49;
const RANGE: [f64; 2] = [1.08, 1.9];
/// ESA's value for stars without a colour. It is close to the mean of faint stars (arXiv:2612.03167, Sect. 2).
pub const UNKNOWN_WAVENUMBER: f64 = 1.43;

const MAX_L: usize = 3;
const TERMS: usize = (MAX_L + 1) * (MAX_L + 1);

/// Effective wavenumber in 1/μm from BP - RP: Lindegren et al. 2021, arXiv:2012.03380, Eq. 3. That is for EDR3. There is no new one for DR4.
pub fn wavenumber(bp_rp: f64) -> f64 {
    if bp_rp.is_nan() {
        return UNKNOWN_WAVENUMBER;
    }
    1.76 - 1.61 / std::f64::consts::PI * (0.531 * bp_rp).atan()
}

struct Term {
    knot: usize,
    /// Power of the colour.
    power: usize,
    /// Which of the functions of the place.
    harmonic: usize,
    mas: f64,
}

struct Model {
    terms: Vec<Term>,
    max_l: usize,
}

fn model() -> &'static Model {
    static MODEL: OnceLock<Model> = OnceLock::new();
    MODEL.get_or_init(|| {
        let mut max_l = 0;
        let terms = include_str!("parallax_bias/xValp_A48_CY31.csv").lines().skip(1).map(|line| {
            let cells: Vec<f64> = line.split(',').map(|c| c.trim().parse().unwrap()).collect();
            let &[_, i, j, l, m, value] = &cells[..] else { panic!("bad line {line}") };
            max_l = max_l.max(l as usize);
            Term { knot: i as usize, power: j as usize, harmonic: (l * (l + 1.0) + m) as usize, mas: value * 0.001 }
        });
        let terms = terms.collect();
        assert!(max_l <= MAX_L);
        Model { terms, max_l }
    })
}

/// Real spherical harmonics with a mean square of 1. The one of degree l and order m is at l (l + 1) + m.
fn harmonics(max_l: usize, ra: f64, dec: f64) -> [f64; TERMS] {
    let ((x, c), mut out) = (dec.sin_cos(), [0.0; TERMS]);
    // Of order m: sine and cosine of m times the angle, and the function of degree m.
    let (mut s_m, mut c_m, mut p_mm) = (0.0f64, 1.0f64, 1.0f64);
    for m in 0..=max_l {
        if m > 0 {
            let (s, cos) = ra.sin_cos();
            (s_m, c_m) = (s_m * cos + c_m * s, c_m * cos - s_m * s);
            let m = m as f64;
            // Normalized for m > 0, so the square root of 2 comes in once.
            p_mm *= c * if m == 1.0 { 1.0 } else { ((2.0 * m - 1.0) / (2.0 * m)).sqrt() };
        }
        let (mut before, mut p) = (0.0, p_mm);
        for l in m..=max_l {
            let factor = (2.0 * l as f64 + 1.0).sqrt() * p;
            out[l * (l + 1) + m] = factor * c_m;
            if m > 0 {
                out[l * (l + 1) - m] = factor * s_m;
            }
            let (l, m) = (l as f64, m as f64);
            let next = ((2.0 * l + 1.0) * x * p - (l * l - m * m).sqrt() * before) / ((l + 1.0).powi(2) - m * m).sqrt();
            (before, p) = (p, next);
        }
    }
    out
}

/// In mas, to be subtracted from the parallax. Magnitude G, effective wavenumber in 1/μm, and place in degrees.
pub fn parallax_bias(g: f64, wavenumber: f64, ra: f64, dec: f64) -> f64 {
    let model = model();
    let place = harmonics(model.max_l, ra.to_radians(), dec.to_radians());
    let color = (wavenumber.clamp(RANGE[0], RANGE[1]) - REFERENCE) / 0.3;
    let g = g.clamp(KNOTS[0], KNOTS[KNOTS.len() - 1]);
    let low = KNOTS[1..KNOTS.len() - 1].partition_point(|k| *k <= g);
    let share = (g - KNOTS[low]) / (KNOTS[low + 1] - KNOTS[low]);
    let term = |t: &Term| {
        let near = if t.knot == low { 1.0 - share } else if t.knot == low + 1 { share } else { return 0.0 };
        near * color.powi(t.power as i32) * place[t.harmonic] * t.mas
    };
    model.terms.iter().map(term).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_gives_the_expected_values_of_esa() {
        // A sample of ESA's test data: G, wavenumber, right ascension, declination, bias.
        let lines = include_str!("parallax_bias/test.csv").lines().skip(1);
        let mut count = 0;
        for line in lines {
            let v: Vec<f64> = line.split(',').map(|c| c.parse().unwrap()).collect();
            let found = parallax_bias(v[0], v[1], v[2], v[3]);
            assert!((found - v[4]).abs() < 1e-5, "{found} instead of {}: {line}", v[4]);
            count += 1;
        }
        assert!(count > 200);
    }

    #[test]
    fn colours_become_wavenumbers() {
        assert_eq!(wavenumber(f64::NAN), 1.43);
        assert!((wavenumber(crate::star::UNKNOWN_BP_RP as f64) - UNKNOWN_WAVENUMBER).abs() < 1e-3);
        assert!(wavenumber(0.0) > wavenumber(1.0));
    }
}
