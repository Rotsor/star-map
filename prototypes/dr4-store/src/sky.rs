//! HEALPix and coordinate helpers. A Gaia `source_id` starts with the star's nested ICRS pixel.

use crate::model::{Cell, Grid};
use std::f64::consts::PI;

const ICRS_TO_GAL: [[f64; 3]; 3] = [
    [
        -0.0548755604162154,
        -0.8734370902348850,
        -0.4838350155487132,
    ],
    [0.4941094278755837, -0.4448296299600112, 0.7469822444972189],
    [-0.8676661490190047, -0.1980763734312015, 0.4559837761750669],
];
/// Stars keep the ID of the pixel they were first seen in, so they can sit just outside it.
const PAD_RAD: f64 = 2.0 / 60.0 * PI / 180.0;

pub fn radec_to_galactic(ra: f64, dec: f64) -> [f64; 3] {
    let ((sa, ca), (sd, cd)) = (ra.to_radians().sin_cos(), dec.to_radians().sin_cos());
    let v = [cd * ca, cd * sa, sd];
    ICRS_TO_GAL.map(|m| m[0] * v[0] + m[1] * v[1] + m[2] * v[2])
}

pub fn galactic_to_lonlat(p: [f64; 3]) -> (f64, f64) {
    let v: [f64; 3] = std::array::from_fn(|i| (0..3).map(|k| ICRS_TO_GAL[k][i] * p[k]).sum());
    let n = v.iter().map(|x| x * x).sum::<f64>().sqrt();
    (
        v[1].atan2(v[0]).rem_euclid(2.0 * PI),
        (v[2] / n).clamp(-1.0, 1.0).asin(),
    )
}

pub fn lb_to_galactic(l: f64, b: f64, d: f64) -> [f64; 3] {
    let ((sl, cl), (sb, cb)) = (l.to_radians().sin_cos(), b.to_radians().sin_cos());
    [d * cb * cl, d * cb * sl, d * sb]
}

/// Inclusive `source_id` range of a pixel.
pub fn id_range(order: u8, ipix: u64) -> (u64, u64) {
    let shift = 59 - 2 * order as u32;
    (ipix << shift, ((ipix + 1) << shift) - 1)
}

pub fn pixel_of(source_id: u64, order: u8) -> u64 {
    source_id >> (59 - 2 * order as u32)
}

pub fn pixel_center_offset_rad(source_id: u64, ra: f64, dec: f64) -> f64 {
    let (lon, lat) = cdshealpix::nested::center(12, pixel_of(source_id, 12));
    let (ra, dec) = (ra.to_radians(), dec.to_radians());
    let h = ((dec - lat) / 2.0).sin().powi(2)
        + dec.cos() * lat.cos() * ((ra - lon) / 2.0).sin().powi(2);
    2.0 * h.sqrt().asin()
}

/// Angular radius of a cell seen from the Sun, or `None` if the Sun is inside its bounding sphere.
pub fn cell_radius_rad(cell: Cell, grid: &Grid) -> Option<f64> {
    let l = grid.size(cell.tier());
    let c = cell.origin(grid).map(|o| o + l / 2.0);
    let d = c.iter().map(|x| x * x).sum::<f64>().sqrt();
    let r = l * 0.75f64.sqrt();
    (d > r).then(|| (r / d).asin())
}

/// Whether some direction within `radius` of the unit vector `v` meets the cube `[lo, lo + l]`.
/// Errs on the side of yes.
fn beam_meets_cube(v: [f64; 3], radius: f64, lo: [f64; 3], l: f64) -> bool {
    let e = 2.0 * (radius / 2.0).sin();
    // Distances t along the beam for which t * (v +- e) can be inside the cube, axis by axis.
    let (mut t0, mut t1) = (0.0f64, f64::INFINITY);
    for i in 0..3 {
        // t * (v + e) >= lo  and  -t * (v - e) >= -hi
        for (slope, bound) in [(v[i] + e, lo[i]), (e - v[i], -(lo[i] + l))] {
            if slope > 0.0 {
                t0 = t0.max(bound / slope);
            } else if slope < 0.0 {
                t1 = t1.min(bound / slope);
            } else if bound > 0.0 {
                return false;
            }
        }
    }
    t0 <= t1 && t1 > 0.0
}

/// All pixels that can hold stars of `cell`. The Sun is a corner of the grid, so no cell spans more
/// than one octant of the sky.
pub fn cover(cell: Cell, grid: &Grid, order: u8) -> Vec<u64> {
    let (l, lo) = (grid.size(cell.tier()), cell.origin(grid));
    let near: Vec<u64> = match cell_radius_rad(cell, grid) {
        None => (0..12u64 << (2 * order)).collect(),
        Some(radius) => {
            let (lon, lat) = galactic_to_lonlat(lo.map(|o| o + l / 2.0));
            cdshealpix::nested::cone_coverage_approx(order, lon, lat, radius + PAD_RAD)
                .to_flat_array()
                .to_vec()
        }
    };
    let meets = |p: &u64| {
        let (lon, lat) = cdshealpix::nested::center(order, *p);
        let radius = cdshealpix::largest_center_to_vertex_distance(order, lon, lat) + PAD_RAD;
        beam_meets_cube(
            radec_to_galactic(lon.to_degrees(), lat.to_degrees()),
            radius,
            lo,
            l,
        )
    };
    near.into_iter().filter(meets).collect()
}

/// Order whose pixels are about as large as the cell.
pub fn matching_order(cell: Cell, grid: &Grid) -> u8 {
    match cell_radius_rad(cell, grid) {
        None => 0,
        Some(r) => ((58.6 / (2.0 * r.to_degrees())).log2().floor()).clamp(0.0, 10.0) as u8,
    }
}

pub fn merge_ranges(mut r: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    r.sort_unstable();
    let mut out: Vec<(u64, u64)> = Vec::new();
    for (lo, hi) in r {
        match out.last_mut() {
            Some(last) if lo <= last.1.saturating_add(1) => last.1 = last.1.max(hi),
            _ => out.push((lo, hi)),
        }
    }
    out
}
