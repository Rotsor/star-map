//! Marks for places where Gaia's data ends: a faint `×` where stars could be visible from the camera that
//! Gaia cannot place, because they are too faint or their parallaxes are too small. Unlike a `?`, which is
//! about data that is not downloaded yet, nothing can be done about it.

use crate::dr4_store::Dr4Distances;
use crate::gaia3d::{CacheBackend3D, Gaia3DState, View3D};
use crate::wcs::Vec3;
use eframe::egui;

/// Median parallax error in mas by `G` magnitude, measured in the DR3 boxes and the DR4 store.
type Errors = [(f64, f64)];
const DR3_ERRORS: &Errors = &[
    (13.0, 0.016), (14.0, 0.019), (15.0, 0.029), (16.0, 0.044), (17.0, 0.073), (18.0, 0.14),
    (19.0, 0.33), (20.0, 0.75), (21.0, 1.6),
];
const DR4_ERRORS: &Errors = &[
    (12.0, 0.0071), (13.0, 0.0085), (14.0, 0.012), (15.0, 0.0175), (16.0, 0.028), (17.0, 0.047),
    (18.0, 0.083), (19.0, 0.156), (20.0, 0.36), (21.0, 0.9),
];
/// The catalogs become incomplete here.
const FAINTEST_G: f64 = 20.7;
/// `distance_gspphot` exists for nearly all stars up to here, and for hardly any after that.
const FAINTEST_G_WITH_SPECTRUM: f64 = 19.9;

/// Stars per cubic parsec near the Sun that are brighter than an absolute magnitude, counted in the DR4
/// store. The last two are guesses.
const STAR_DENSITY: [(f64, f64); 12] = [
    (-0.5, 1.6e-5), (1.0, 1.3e-4), (2.5, 4.6e-4), (4.0, 2.2e-3), (5.5, 5.7e-3), (7.0, 0.010),
    (8.5, 0.017), (10.0, 0.029), (11.5, 0.049), (13.0, 0.065), (14.5, 0.085), (16.0, 0.10),
];

/// A mark stands for a cube this many times smaller than its distance from the camera, at most.
const NEAR: f64 = 2.5;

/// Piecewise linear in the logarithm of the second value. `None` before the first point.
fn log_interpolate(points: &[(f64, f64)], x: f64) -> Option<f64> {
    if x < points[0].0 {
        return None;
    }
    let pair = points.windows(2).find(|w| x <= w[1].0);
    let Some(&[(x0, y0), (x1, y1)]) = pair.and_then(|w| w.first_chunk()) else {
        return points.last().map(|p| p.1);
    };
    Some((y0.ln() + (y1 / y0).ln() * (x - x0) / (x1 - x0)).exp())
}

/// Faintest `G` magnitude at which a typical star at this distance from the Sun is in the map.
fn faintest_g(backend: CacheBackend3D, distances: Dr4Distances, dist_pc: f64) -> Option<f64> {
    let errors = match backend {
        CacheBackend3D::DirectHpx => DR3_ERRORS,
        CacheBackend3D::Dr4Store => DR4_ERRORS,
        // They leave out faint stars themselves, wherever Gaia's data ends.
        CacheBackend3D::TieredMg | CacheBackend3D::Legacy40pc => return None,
    };
    // Stars need `parallax_over_error > 5`.
    let largest_error = 1000.0 / dist_pc.max(0.1) / 5.0;
    let with_parallax = if largest_error < errors[0].1 {
        f64::NEG_INFINITY
    } else {
        let pair = errors.windows(2).find(|w| largest_error <= w[1].1);
        pair.map_or(FAINTEST_G, |w| {
            let ((g0, e0), (g1, e1)) = (w[0], w[1]);
            g0 + (g1 - g0) * (largest_error / e0).ln() / (e1 / e0).ln()
        })
    };
    let other = match (backend, distances) {
        (CacheBackend3D::Dr4Store, Dr4Distances::Spectrum) => FAINTEST_G_WITH_SPECTRUM,
        (CacheBackend3D::Dr4Store, Dr4Distances::All) => FAINTEST_G,
        _ => f64::NEG_INFINITY,
    };
    Some(with_parallax.max(other).min(FAINTEST_G))
}

fn abs_mag(app_mag: f64, dist: f64) -> f64 {
    app_mag + 5.0 - 5.0 * dist.max(0.01).log10()
}

/// Roughly how many stars per cubic parsec at `place` could be visible from the camera, `from_eye` parsecs
/// away, although they are not in the map.
fn missing_density(mag_limit: f64, faintest_g: f64, place: Vec3, from_eye: f64) -> f64 {
    let visible = abs_mag(mag_limit, from_eye);
    let known = abs_mag(faintest_g, place.norm());
    if visible <= known {
        return 0.0;
    }
    let density = |mag: f64| log_interpolate(&STAR_DENSITY, mag).unwrap_or(0.0);
    // The disk of the Milky Way gets thinner outwards and away from its plane.
    let from_center = (place.x - 8178.0).hypot(place.y);
    let disk = (-place.z.abs() / 300.0 - (from_center - 8178.0) / 2600.0).exp();
    (density(visible) - density(known)) * disk
}

/// Places for marks around the camera, with a strength from 0 to 1, out of those that are `shown`. They stay at the same places when the
/// camera moves, only their number per volume adapts to the distance. `may_miss` tells for a distance from
/// the camera and one from the Sun whether stars can be missing up to there.
fn marks(
    eye: Vec3,
    may_miss: impl Fn(f64, f64) -> bool,
    shown: impl Fn(Vec3) -> bool,
    missing: impl Fn(Vec3, f64) -> f64,
    mut found: impl FnMut(Vec3, f32),
) {
    // Cubes with edges from 1 to 1024 pc.
    for level in 0..=10 {
        let size = (1u32 << level) as f64;
        // The closest marks to the camera, and the farthest ones from the Sun.
        if !may_miss(0.9 * NEAR * size, eye.norm() + 2.0 * NEAR * size) {
            continue;
        }
        let reach = (2.0 * NEAR) as i64;
        let middle = [eye.x, eye.y, eye.z].map(|v| (v / size).floor() as i64);
        for i in 0..(2 * reach + 1).pow(3) {
            let n = 2 * reach + 1;
            let cell = [i % n, i / n % n, i / (n * n)];
            let cell: [i64; 3] = std::array::from_fn(|a| middle[a] + cell[a] - reach);
            // Most cubes can be left out by the distance to their centers alone.
            let to_center = |a: usize| cell[a] as f64 + 0.5 - [eye.x, eye.y, eye.z][a] / size;
            let center = Vec3::new(to_center(0), to_center(1), to_center(2)).norm();
            if !(0.9 * NEAR - 0.87..=2.0 * NEAR + 0.87).contains(&center) {
                continue;
            }
            let seed = cell.iter().fold(level as u64, |h, &c| mix(h ^ c as u64));
            let at = |a: usize| {
                let random = (mix(seed ^ (a as u64 + 1)) >> 11) as f64 / (1u64 << 53) as f64;
                (cell[a] as f64 + random) * size
            };
            let place = Vec3::new(at(0), at(1), at(2));
            let from_eye = place.sub(eye).norm();
            // Smaller cubes take over closer to the camera, and larger ones further away.
            let ratio = from_eye / size;
            let blend = ((ratio - 0.9 * NEAR).min(2.0 * NEAR - ratio) / (0.2 * NEAR)).clamp(0.0, 1.0);
            if blend == 0.0 || !shown(place) {
                continue;
            }
            let stars = missing(place, from_eye) * size.powi(3);
            // Nothing for less than 2 stars, full strength for 20.
            let strength = (stars / 2.0).log10().clamp(0.0, 1.0) * blend;
            if strength > 0.02 {
                found(place, strength as f32);
            }
        }
    }
}

fn mix(x: u64) -> u64 {
    let x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// Draw the marks, and return how many there are.
pub fn draw(painter: &egui::Painter, view: &View3D, state: &Gaia3DState) -> usize {
    let settings = &state.settings;
    let distances = state.dr4.distances;
    let backend = state.cache_backend;
    if !settings.show_data_end || faintest_g(backend, distances, 1.0).is_none() {
        return 0;
    }
    let mag_limit = if settings.realistic_photometry {
        settings.limiting_mag()
    } else {
        settings.viz_mag_limit
    } as f64;
    let pivot = state.camera.target;
    let mut shapes = Vec::new();
    let missing = |place: Vec3, from_eye: f64| {
        let dist = place.norm();
        let hidden = settings.use_dist_cutoff
            && !(settings.min_dist_pc as f64..=settings.max_dist_pc as f64).contains(&dist)
            || settings.use_focus_cutoff
                && place.sub(pivot).norm() > settings.focus_radius_pc as f64;
        match faintest_g(backend, distances, dist) {
            Some(g) if !hidden => missing_density(mag_limit, g, place, from_eye),
            _ => 0.0,
        }
    };
    let on_screen = |place: Vec3| {
        let (x, y, _) = view.project_f32(place.x as f32, place.y as f32, place.z as f32)?;
        view.rect.contains(egui::pos2(x, y)).then_some((x, y))
    };
    let may_miss = |from_eye: f64, dist: f64| {
        faintest_g(backend, distances, dist)
            .is_some_and(|g| abs_mag(mag_limit, from_eye) > abs_mag(g, dist))
    };
    marks(view.eye, may_miss, |place| on_screen(place).is_some(), missing, |place, strength| {
        let Some((x, y)) = on_screen(place) else {
            return;
        };
        let arm = 2.5 + 1.5 * strength;
        let color = egui::Color32::from_rgba_unmultiplied(165, 178, 205, (125.0 * strength) as u8);
        for (dx, dy) in [(arm, arm), (arm, -arm)] {
            let ends = [egui::pos2(x - dx, y - dy), egui::pos2(x + dx, y + dy)];
            shapes.push(egui::Shape::line_segment(ends, egui::Stroke::new(1.0_f32, color)));
        }
    });
    let count = shapes.len() / 2;
    painter.extend(shapes);
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use CacheBackend3D::{DirectHpx, Dr4Store, TieredMg};

    #[test]
    fn test_faintest_magnitude_follows_the_parallax_errors() {
        let g = |backend, distances, d| faintest_g(backend, distances, d).unwrap();
        // 0.1 mas is 20% of the parallax at 2000 pc.
        let dr3 = g(DirectHpx, Dr4Distances::Parallax, 2_000.0);
        let dr4 = g(Dr4Store, Dr4Distances::Parallax, 2_000.0);
        assert!((17.0..18.0).contains(&dr3) && (18.0..19.0).contains(&dr4), "{dr3} {dr4}");
        for (backend, d) in [(DirectHpx, 50.0), (Dr4Store, 50.0)] {
            assert_eq!(g(backend, Dr4Distances::Parallax, d), FAINTEST_G);
        }
        assert_eq!(g(DirectHpx, Dr4Distances::Parallax, 20_000.0), f64::NEG_INFINITY);
        // The choice of distances is only about DR4.
        assert_eq!(g(DirectHpx, Dr4Distances::All, 2_000.0), dr3);
        assert_eq!(g(Dr4Store, Dr4Distances::Spectrum, 9_000.0), FAINTEST_G_WITH_SPECTRUM);
        assert_eq!(g(Dr4Store, Dr4Distances::All, 9_000.0), FAINTEST_G);
        assert_eq!(faintest_g(TieredMg, Dr4Distances::All, 100.0), None);
    }

    fn marks_seen_from(eye: Vec3, backend: CacheBackend3D, mag_limit: f64) -> Vec<Vec3> {
        let mut out = Vec::new();
        let missing = |place: Vec3, from_eye: f64| {
            let g = faintest_g(backend, Dr4Distances::Parallax, place.norm()).unwrap();
            missing_density(mag_limit, g, place, from_eye)
        };
        let may_miss = |from_eye: f64, dist: f64| {
            let g = faintest_g(backend, Dr4Distances::Parallax, dist).unwrap();
            abs_mag(mag_limit, from_eye) > abs_mag(g, dist)
        };
        marks(eye, may_miss, |_| true, missing, |place, _| out.push(place));
        // Leaving out whole levels must not change anything.
        let mut all = 0;
        marks(eye, |_, _| true, |_| true, missing, |_, _| all += 1);
        assert_eq!(out.len(), all);
        out
    }

    #[test]
    fn test_marks_are_where_gaia_misses_visible_stars() {
        let count = |eye, backend, limit| marks_seen_from(eye, backend, limit).len();
        let (sun, far) = (Vec3::new(1.0, 1.0, 1.0), Vec3::new(1_500.0, 1_500.0, 20.0));
        assert_eq!(count(sun, DirectHpx, 13.5), 0, "Gaia sees everything visible from the Sun");
        assert!(count(far, DirectHpx, 11.0) > count(far, Dr4Store, 11.0), "DR4 reaches further");
        assert!(count(far, Dr4Store, 13.0) > count(far, Dr4Store, 11.0));
        let above_the_disk = Vec3::new(1_500.0, 1_500.0, 6_000.0);
        assert_eq!(count(above_the_disk, DirectHpx, 11.0), 0, "no stars there");
    }

    /// Prints how long the marks take per frame: `cargo test --release data_end -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn time_marks() {
        let start = std::time::Instant::now();
        for i in 0..200 {
            std::hint::black_box(marks_seen_from(Vec3::new(i as f64, 1.0, 1.0), DirectHpx, 11.0));
        }
        println!("{:?} per frame, with all places shown", start.elapsed() / 200);
    }

    #[test]
    fn test_marks_stay_in_place_when_the_camera_moves() {
        let a = marks_seen_from(Vec3::new(1_500.0, 1_500.0, 20.0), DirectHpx, 12.0);
        let b = marks_seen_from(Vec3::new(1_501.0, 1_500.0, 20.0), DirectHpx, 12.0);
        let same = a.iter().filter(|p| b.iter().any(|q| p.sub(*q).norm() < 1e-9)).count();
        assert!(same * 10 > a.len() * 8, "{same} of {} are the same", a.len());
    }
}
