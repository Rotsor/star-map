//! The irregular star that an eye makes of a bright point of light.
//!
//! No eye is perfect. The fibres of its lens meet in seams, which draw a few uneven rays. Eyelashes bend
//! light into thin streaks across them, and small particles add many faint needles. All of this belongs to
//! the eye and not to the light, so every star shows the same pattern, and brighter ones more of it. The
//! next eye has another one, which is what the seed is for.
//!
//! This is a drawing of what people see, not a simulation of light waves. The pattern only moves light
//! around the star. How much there is at each distance stays as in the round halo of [`crate::night_sky`].

use std::f32::consts::{PI, TAU};
use std::sync::{Arc, Mutex};

/// Size of the table. Its columns go around the star, starting to the right and going down.
pub const ANGLES: usize = 720;
pub const RADII: usize = 64;
/// Distances of the rows follow `ln(1 + r / ROW_SCALE)`, in points, up to `REACH`.
pub const ROW_SCALE: f32 = 3.0;
const REACH: f32 = crate::night_sky::MAX_HALO_POINTS;

/// How much of the light the pattern moves.
const CONTRAST: f32 = 0.85;
/// Closer to the star than this, in points, there is no room for details.
const ROUND_WITHIN: f32 = 2.5;
/// Rays are at least this wide, in points.
const RAY_WIDTH: f32 = 0.8;

struct Ray {
    angle: f32,
    /// How far it turns while the distance grows by a factor of about 2.7.
    bend: f32,
    /// Light in the ray.
    strength: f32,
    /// Its width far from the star, as an angle.
    spread: f32,
    /// Where it is a bit brighter and darker.
    phase: f32,
}

pub struct EyePattern {
    pub seed: u32,
    /// `RADII` rows of `ANGLES` factors for the light of the round halo. The mean of each row is 1.
    pub table: Vec<f32>,
    /// The largest factor in each row, and in all of them.
    row_max: Vec<f32>,
    pub max: f32,
}

/// Rows per unit of `ln(1 + r / ROW_SCALE)`.
pub fn row_step() -> f32 {
    (RADII - 1) as f32 / (1.0 + REACH / ROW_SCALE).ln()
}

fn row_radius(row: usize) -> f32 {
    ROW_SCALE * ((row as f32 / row_step()).exp() - 1.0)
}

/// SplitMix64, as numbers from 0 to 1.
struct Random(u64);

impl Random {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let x = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((x ^ (x >> 31)) >> 40) as f32 / (1u64 << 24) as f32
    }

    fn range(&mut self, from: f32, to: f32) -> f32 {
        from + (to - from) * self.next()
    }
}

fn rays(seed: u32) -> Vec<Ray> {
    let mut random = Random(seed as u64);
    let mut rays = Vec::new();
    // Seams of the lens: a few rays all around, some with a fork.
    let seams = 6 + (random.next() * 4.0) as usize;
    let turn = random.range(0.0, TAU);
    for i in 0..seams {
        let angle = turn + (i as f32 + random.range(-0.32, 0.32)) / seams as f32 * TAU;
        let strength = random.range(0.3, 1.0).powi(2) * 0.09;
        let ray = Ray {
            angle,
            bend: random.range(-0.04, 0.04),
            strength,
            spread: random.range(0.025, 0.06),
            phase: random.range(0.0, TAU),
        };
        if random.next() < 0.4 {
            let away = if random.next() < 0.5 { -0.09 } else { 0.09 };
            rays.push(Ray { bend: ray.bend + away, strength: 0.5 * strength, ..ray });
        }
        rays.push(ray);
    }
    // Eyelashes: each one makes a thin streak at right angles to itself, to both sides of the star.
    let tilt = random.range(-0.2, 0.2);
    for _ in 0..5 {
        let angle = tilt + random.range(-0.55, 0.55);
        let (strength, spread) = (random.range(0.006, 0.018), random.range(0.012, 0.02));
        for side in [0.0, PI] {
            let strength = strength * random.range(0.6, 1.0);
            let phase = random.range(0.0, TAU);
            rays.push(Ray { angle: angle + side, bend: 0.0, strength, spread, phase });
        }
    }
    // Particles: many faint needles.
    for _ in 0..45 {
        rays.push(Ray {
            angle: random.range(0.0, TAU),
            bend: 0.0,
            strength: random.range(0.001, 0.008),
            spread: random.range(0.01, 0.02),
            phase: random.range(0.0, TAU),
        });
    }
    rays
}

impl EyePattern {
    fn new(seed: u32) -> Self {
        let rays = rays(seed);
        let mut table = vec![0.0_f32; ANGLES * RADII];
        for (i, row) in table.chunks_exact_mut(ANGLES).enumerate() {
            let r = row_radius(i);
            for ray in &rays {
                let width = (ray.spread.powi(2) + (RAY_WIDTH / r.max(0.1)).powi(2)).sqrt();
                let far = (1.0 + r / 8.0).ln();
                let middle = ray.angle + ray.bend * far;
                let light = ray.strength / width * (1.0 + 0.3 * (ray.phase + 4.0 * far).sin());
                for (column, value) in row.iter_mut().enumerate() {
                    let away = (column as f32 / ANGLES as f32 * TAU - middle + PI).rem_euclid(TAU) - PI;
                    *value += light * (-0.5 * (away / width).powi(2)).exp();
                }
            }
            let mean = row.iter().sum::<f32>() / ANGLES as f32;
            let contrast = CONTRAST * r * r / (r * r + ROUND_WITHIN * ROUND_WITHIN);
            for value in row.iter_mut() {
                *value = 1.0 + contrast * (*value / mean - 1.0);
            }
        }
        let largest = |row: &[f32]| row.iter().copied().fold(0.0, f32::max);
        let row_max: Vec<f32> = table.chunks_exact(ANGLES).map(largest).collect();
        let max = largest(&row_max);
        Self { seed, table, row_max, max }
    }

    /// The pattern of one eye. The last one is kept, because every frame asks for it.
    pub fn of(seed: u32) -> Arc<Self> {
        static LAST: Mutex<Option<Arc<EyePattern>>> = Mutex::new(None);
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        match &*last {
            Some(pattern) if pattern.seed == seed => pattern.clone(),
            _ => last.insert(Arc::new(Self::new(seed))).clone(),
        }
    }

    /// Factor for the light of the round halo at an offset from the star in points, `y` pointing down.
    pub fn at(&self, x: f32, y: f32) -> f32 {
        let r = (x * x + y * y).sqrt();
        if r < 1e-3 {
            return 1.0;
        }
        let row = ((1.0 + r / ROW_SCALE).ln() * row_step()).min((RADII - 1) as f32);
        let column = (y.atan2(x) / TAU + 1.0) * ANGLES as f32;
        let (row0, column0) = (row.floor(), column.floor());
        let (down, across) = (row - row0, column - column0);
        let value = |row: usize, column: usize| {
            self.table[row.min(RADII - 1) * ANGLES + column % ANGLES]
        };
        let along = |row: usize| {
            let column = column0 as usize;
            value(row, column) * (1.0 - across) + value(row, column + 1) * across
        };
        along(row0 as usize) * (1.0 - down) + along(row0 as usize + 1) * down
    }

    /// Largest product of the pattern and a falloff from the star, which is given by distance in points.
    pub fn brightest(&self, falloff: impl Fn(f32) -> f32) -> f32 {
        // Between two rows, no more than the larger factor with the light at the nearer one.
        let rows = self.row_max.windows(2).enumerate();
        rows.map(|(i, pair)| pair[0].max(pair[1]) * falloff(row_radius(i))).fold(0.0, f32::max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pattern_only_moves_light_around_the_star() {
        for seed in 0..5 {
            let pattern = EyePattern::new(seed);
            for r in [0.5_f32, 3.0, 10.0, 40.0, 150.0] {
                let around = (0..7_200).map(|i| (i as f32 / 7_200.0 * TAU).sin_cos());
                let values: Vec<f32> = around.map(|(s, c)| pattern.at(r * c, r * s)).collect();
                let mean = values.iter().sum::<f32>() / values.len() as f32;
                assert!((mean - 1.0).abs() < 0.01, "seed {seed}: {mean} at {r}");
                assert!(values.iter().all(|&v| v >= 0.0 && v <= pattern.max));
                let most = values.iter().copied().fold(0.0, f32::max);
                assert!(if r < 1.0 { most < 1.2 } else { r < 10.0 || most > 2.0 }, "{most} at {r}");
            }
        }
    }

    #[test]
    fn test_every_eye_has_its_own_pattern() {
        assert!(Arc::ptr_eq(&EyePattern::of(3), &EyePattern::of(3)));
        let (a, b) = (EyePattern::new(3), EyePattern::new(4));
        assert_eq!(a.table, EyePattern::new(3).table);
        let differ = a.table.iter().zip(&b.table).filter(|(a, b)| (*a - *b).abs() > 0.2).count();
        assert!(differ > a.table.len() / 4, "only {differ}");
    }
}
