//! The cells that sky surveys are cut into: HEALPix in nested order. See Górski et al. 2005, ApJ 622, 759.

use crate::wcs::Vec3;
use std::f64::consts::FRAC_PI_4;

/// Which ring the southern corner of each of the 12 faces is on, and its longitude in steps of 45°.
const RINGS: [f64; 12] = [2.0, 2.0, 2.0, 2.0, 3.0, 3.0, 3.0, 3.0, 4.0, 4.0, 4.0, 4.0];
const LONGITUDES: [f64; 12] = [1.0, 3.0, 5.0, 7.0, 0.0, 2.0, 4.0, 6.0, 1.0, 3.0, 5.0, 7.0];

/// Every second bit of a number.
fn squeeze(number: u64) -> u32 {
    (0..32).fold(0, |v, i| v | ((number >> (2 * i) & 1) as u32) << i)
}

/// A point in a cell, as a unit vector. `x` and `y` are its place within the cell, from 0 to 1. Bit 0 of a child's number is
/// its half along `x`, and bit 1 the one along `y`.
pub fn point(order: u8, number: u64, x: f64, y: f64) -> Vec3 {
    let side = (1u64 << order) as f64;
    let face = (number >> (2 * order)) as usize;
    let inside = number & ((1 << (2 * order)) - 1);
    let (x, y) = ((squeeze(inside) as f64 + x) / side, (squeeze(inside >> 1) as f64 + y) / side);
    let ring = RINGS[face] - x - y;
    // `low` is 1 - |z| near the poles, where z itself has too few digits.
    let (near, z, sine) = if (1.0..=3.0).contains(&ring) {
        let z = (2.0 - ring) * 2.0 / 3.0;
        (1.0, z, (1.0 - z * z).sqrt())
    } else {
        let near = if ring < 1.0 { ring } else { 4.0 - ring };
        let low = near * near / 3.0;
        (near, if ring < 1.0 { 1.0 - low } else { low - 1.0 }, (low * (2.0 - low)).sqrt())
    };
    let longitude = if near < 1e-15 { 0.0 } else { FRAC_PI_4 * (LONGITUDES[face] * near + x - y) / near };
    Vec3::new(sine * longitude.cos(), sine * longitude.sin(), z)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cells_are_where_the_library_has_them() {
        use crate::catalog::SurveyFrame;
        for order in [0u8, 1, 3, 7, 14] {
            let count = 12u64 << (2 * order);
            for i in 0..400 {
                let number = (i * 7_919_113) % count;
                for (x, y) in [(0.5, 0.5), (0.1, 0.8), (0.99, 0.01), (0.25, 0.25)] {
                    let right = crate::hips::healpix_cell_dxdy_to_icrs(order, number, x, y, SurveyFrame::Equatorial);
                    let off = point(order, number, x, y).sub(right).norm();
                    assert!(off < 1e-9, "{order} {number} {x} {y}: {off}");
                }
            }
        }
    }
}
