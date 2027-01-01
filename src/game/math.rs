//! Turning, random numbers, and the projection of things that are near the ship.

use crate::gaia3d::View3D;
use crate::wcs::Vec3;
use egui::{pos2, Pos2, Rect};

/// Where a ship points. All three have a length of 1 and are at right angles.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Attitude {
    pub right: Vec3,
    pub up: Vec3,
    pub forward: Vec3,
}

impl Attitude {
    /// Point somewhere, with the galactic north pole up as far as possible.
    pub fn towards(direction: Vec3) -> Self {
        let forward = direction.normalize();
        let north = if forward.z.abs() > 0.999 { Vec3::new(1.0, 0.0, 0.0) } else { Vec3::new(0.0, 0.0, 1.0) };
        let right = forward.cross(north).normalize();
        Self { right, up: right.cross(forward), forward }
    }

    /// Turn by angles in radians: the nose up, the right wing down (clockwise for the pilot), and the nose to the right.
    pub fn turned(self, pitch: f64, roll: f64, yaw: f64) -> Self {
        let turn = |a: Vec3, b: Vec3, angle: f64| {
            let (s, c) = angle.sin_cos();
            (a.scale(c).add(b.scale(s)), b.scale(c).sub(a.scale(s)))
        };
        let (forward, up) = turn(self.forward, self.up, pitch);
        let (_, right) = turn(up, self.right, roll);
        let (forward, right) = turn(forward, right, yaw);
        // Rounding errors would add up.
        let forward = forward.normalize();
        let right = right.sub(forward.scale(right.dot(forward))).normalize();
        Self { right, up: right.cross(forward), forward }
    }

    /// From coordinates of the ship (right, up, forward) to those of the world.
    pub fn out(self, p: Vec3) -> Vec3 {
        self.right.scale(p.x).add(self.up.scale(p.y)).add(self.forward.scale(p.z))
    }

    /// From coordinates of the world to those of the ship.
    pub fn into(self, p: Vec3) -> Vec3 {
        Vec3::new(p.dot(self.right), p.dot(self.up), p.dot(self.forward))
    }
}

/// How things at some meters from the ship get to the screen. The map does the same for stars, in parsecs.
#[derive(Debug, Clone, Copy)]
pub struct Lens {
    pub eye: Vec3,
    pub att: Attitude,
    pub center: Pos2,
    pub focal: f64,
    pub rect: Rect,
}

impl Lens {
    pub const NEAR: f64 = 0.5;

    /// `eye` is the place of the ship in meters. The direction is that of the map, so that both fit together.
    pub fn new(view: &View3D, eye: Vec3) -> Self {
        let att = Attitude { right: view.right, up: view.up, forward: view.forward };
        Self { eye, att, center: view.center, focal: view.focal_px, rect: view.rect }
    }

    /// Where something is on the screen, and how many meters in front.
    pub fn project(&self, p: Vec3) -> Option<(Pos2, f64)> {
        self.place(self.att.into(p.sub(self.eye)))
    }

    /// Where something very far away in this direction is.
    pub fn project_direction(&self, d: Vec3) -> Option<Pos2> {
        self.place(self.att.into(d.normalize().scale(1e6))).map(|p| p.0)
    }

    fn place(&self, c: Vec3) -> Option<(Pos2, f64)> {
        (c.z > Self::NEAR).then(|| {
            let k = self.focal / c.z;
            (pos2(self.center.x + (c.x * k) as f32, self.center.y - (c.y * k) as f32), c.z)
        })
    }

    /// A line, cut off where it gets behind the pilot.
    pub fn segment(&self, a: Vec3, b: Vec3) -> Option<[Pos2; 2]> {
        let (mut a, mut b) = (self.att.into(a.sub(self.eye)), self.att.into(b.sub(self.eye)));
        let near = Self::NEAR * 1.01;
        if a.z <= near && b.z <= near {
            return None;
        }
        let cut = |behind: Vec3, front: Vec3| behind.add(front.sub(behind).scale((near - behind.z) / (front.z - behind.z)));
        if a.z < near {
            a = cut(a, b);
        } else if b.z < near {
            b = cut(b, a);
        }
        Some([self.place(a)?.0, self.place(b)?.0])
    }
}

/// Random numbers that are the same for the same seed, on all computers (splitmix64).
#[derive(Debug, Clone)]
pub struct Rng(pub u64);

impl Rng {
    /// For one purpose: the same parts always give the same numbers.
    pub fn of(parts: &[u64]) -> Self {
        let mut rng = Self(0x9e37_79b9_7f4a_7c15);
        for &p in parts {
            rng.0 ^= p;
            rng.0 = rng.next();
        }
        rng
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// From 0 to 1, without 1.
    pub fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn between(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.unit()
    }

    /// Less than `n`, which must not be 0.
    pub fn below(&mut self, n: usize) -> usize {
        ((self.unit() * n as f64) as usize).min(n - 1)
    }

    pub fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }

    pub fn direction(&mut self) -> Vec3 {
        let (z, a) = (self.between(-1.0, 1.0), self.between(0.0, std::f64::consts::TAU));
        let r = (1.0 - z * z).sqrt();
        Vec3::new(r * a.cos(), r * a.sin(), z)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_turning_goes_the_right_way_and_stays_square() {
        let start = Attitude::towards(Vec3::new(1.0, 0.0, 0.0));
        assert!(start.up.z > 0.99);
        assert!(start.turned(0.1, 0.0, 0.0).forward.dot(start.up) > 0.0);
        assert!(start.turned(0.0, 0.1, 0.0).right.dot(start.up) < 0.0);
        assert!(start.turned(0.0, 0.0, 0.1).forward.dot(start.right) > 0.0);
        let mut a = start;
        for i in 0..10_000 {
            a = a.turned(0.03, (i as f64).sin() * 0.05, 0.01);
        }
        for v in [a.right, a.up, a.forward] {
            assert!((v.norm() - 1.0).abs() < 1e-9);
        }
        assert!(a.right.dot(a.up).abs() < 1e-9 && a.up.dot(a.forward).abs() < 1e-9);
        let p = Vec3::new(1.0, 2.0, 3.0);
        assert!(a.into(a.out(p)).sub(p).norm() < 1e-9);
    }

    /// Ships would slide over the stars if both had another projection.
    #[test]
    fn test_near_things_are_in_line_with_stars() {
        let att = Attitude::towards(Vec3::new(0.3, -0.5, 0.2)).turned(0.4, 1.0, -0.2);
        let camera = crate::gaia3d::Camera3D { attitude: Some([att.right, att.up, att.forward]), ..Default::default() };
        let view = camera.build_view(Rect::from_min_size(pos2(10.0, 20.0), egui::vec2(800.0, 600.0)));
        let direction = att.out(Vec3::new(0.2, -0.1, 1.0));
        let star = view.project(view.eye.add(direction.scale(50.0))).unwrap().0;
        let ship = Lens::new(&view, Vec3::new(5.0, 6.0, 7.0)).project(Vec3::new(5.0, 6.0, 7.0).add(direction.scale(900.0))).unwrap().0;
        assert!((star - ship).length() < 0.01);
    }
}
