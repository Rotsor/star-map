//! How cameras get from one place to another: along the shortest path for the eye when both the place and the zoom change, by
//! [van Wijk and Nuij (2003)](https://doi.org/10.1109/INFVIS.2003.1249004). If places are far apart, it zooms out until both
//! are in view. All along, the goal gets closer to the middle of the view, measured in widths of the view. So once it is in view,
//! it stays there, which is not the case if place and zoom just change at the same time.

use crate::wcs::Vec3;

/// How much it zooms out, ρ² in the paper. With 2, the view is as wide as the way is long when it is widest.
const RISE: f64 = 2.0;

#[derive(Debug, Clone, Copy)]
pub struct ZoomPath {
    apart: f64,
    widths: [f64; 2],
    ends: [f64; 2],
}

impl ZoomPath {
    /// Between views of these widths whose middles are `apart`, in the same unit.
    pub fn new(apart: f64, from: f64, to: f64) -> Self {
        let apart = apart.max(1e-12 * from.min(to));
        let bend = |sign: f64, width: f64| (to * to - from * from + sign * (RISE * apart).powi(2)) / (2.0 * width * RISE * apart);
        Self { apart, widths: [from, to], ends: [-bend(1.0, from).asinh(), -bend(-1.0, to).asinh()] }
    }

    /// How much of the way is still to go, and the width, after this part of the time.
    pub fn at(&self, done: f64) -> (f64, f64) {
        let [start, end] = self.ends;
        let here = start + (end - start) * done;
        let width = (self.widths[0].ln() + ln_cosh(start) - ln_cosh(here)).exp();
        let to_go = self.widths[1] * ((end - start) * (1.0 - done)).sinh() / (RISE * self.apart * here.cosh());
        (to_go.clamp(0.0, 1.0), width)
    }
}

pub fn dot(a: Vec3, b: Vec3) -> f64 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

/// Move a direction to the middle of a view, or away from it. It has the parts to the right, up and forward. `change` gets and
/// returns the tangent of half the angle to the middle, because that also works for what is behind the camera.
pub fn closer(seen: Vec3, change: impl Fn(f64) -> f64) -> Vec3 {
    let side = seen.x.hypot(seen.y);
    if side < 1e-12 {
        return Vec3::new(0.0, 0.0, 1.0);
    }
    let off = 2.0 * change((0.5 * side.atan2(seen.z)).tan().min(100.0)).atan();
    Vec3::new(seen.x * off.sin() / side, seen.y * off.sin() / side, off.cos())
}

/// Yaw and pitch of a camera that sees something in the direction `place` at `seen`: how far to the right, up and forward.
/// Cameras do not roll, so this is not always possible near the poles. Then it is as close to that as they can. `usual` is about
/// the pitch that it should have.
pub fn angles_to_see(place: Vec3, seen: Vec3, usual: f64) -> (f64, f64) {
    let limit = std::f64::consts::FRAC_PI_2 - 1e-4;
    let (reach, above) = (seen.y.hypot(seen.z), seen.y.atan2(seen.z));
    let high = (place.z / reach.max(1e-12)).clamp(-1.0, 1.0).asin();
    let wrap = |a: f64| (a + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
    let pitch = [above - high, above + high - std::f64::consts::PI].map(wrap).into_iter().min_by(|a, b| (a - usual).abs().total_cmp(&(b - usual).abs()));
    let pitch = pitch.unwrap_or(usual).clamp(-limit, limit);
    let forward = seen.z * pitch.cos() + seen.y * pitch.sin();
    (wrap(place.y.atan2(place.x) + seen.x.atan2(forward)), pitch)
}

/// Without numbers that are too large.
fn ln_cosh(x: f64) -> f64 {
    x.abs() + (-2.0 * x.abs()).exp().ln_1p() - std::f64::consts::LN_2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_the_goal_always_gets_closer_to_the_middle() {
        for apart in [0.0, 1e-9, 1e-3, 0.5, 3.0, 40.0, 1e4] {
            for from in [1e-4, 0.02, 1.0, 300.0, 2e4] {
                for to in [1e-4, 0.02, 1.0, 300.0, 2e4] {
                    let path = ZoomPath::new(apart, from, to);
                    let (start, end) = (path.at(0.0), path.at(1.0));
                    assert!((start.1 / from - 1.0).abs() < 1e-6 && (end.1 / to - 1.0).abs() < 1e-6, "{apart} {from} {to}: {start:?} {end:?}");
                    assert!(end.0 == 0.0 && (apart < 1e-3 * from.min(to) || (start.0 - 1.0).abs() < 1e-6), "{apart} {from} {to}: {start:?}");
                    let mut before = f64::INFINITY;
                    for i in 0..=200 {
                        let (to_go, width) = path.at(i as f64 / 200.0);
                        let off = to_go * apart / width;
                        assert!(off <= before * (1.0 + 1e-6) + 1e-12, "{apart} {from} {to} at {i}: {off} {before}");
                        before = off;
                    }
                }
            }
        }
    }
}
