//! Perfect frames: the light of every single star of the chunk files in some views, to compare the web version with.
//! See `docs/dr4/perfect-frames.md`.
//!
//! The light of a cell is split by how bright its stars appear, in steps of half a magnitude. So one file fits every
//! limit for dots: the steps above it have to be in the dots, and the rest in the haze.

use crate::build::parallel;
use crate::chunks::{free, free_color, ChunkFiles, CHUNK_ENTRY, SETS};
use crate::haze::{light_of, red_and_blue, unpack, V};
use crate::pack::unshuffle;
use anyhow::{ensure, Context, Result};
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

pub const FORMAT: &str = "perfect-frames-1";
/// Size of the views in points, and of a cell.
const VIEW: [usize; 2] = [1440, 900];
const CELL: usize = 4;
const CELLS: [usize; 2] = [VIEW[0] / CELL, VIEW[1] / CELL];
/// The first step has all stars brighter than this, and the last one all that are fainter than the last limit.
const FIRST_LIMIT: f64 = 2.0;
const STEPS: usize = 30;
/// Stars closer than this count as if they were there, like in the app.
const NEAREST: f64 = 0.05;

struct Camera {
    eye: V,
    /// Right, up and forward.
    axes: [V; 3],
    focal: f64,
}

fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: V, b: V) -> V {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

impl Camera {
    /// From a link of the app.
    fn parse(link: &str) -> Result<Self> {
        let value = |name: &str| -> Result<f64> {
            let found = link.split('&').find_map(|part| part.strip_prefix(name)?.strip_prefix('='));
            found.with_context(|| format!("no {name} in {link}"))?.parse().with_context(|| format!("bad {name} in {link}"))
        };
        let (yaw, pitch, distance) = (value("yaw")?, value("pitch")?, value("dist")?);
        let forward = [pitch.cos() * yaw.cos(), pitch.cos() * yaw.sin(), -pitch.sin()];
        let right = cross(forward, [0.0, 0.0, 1.0]);
        let right = right.map(|v| v / dot(right, right).sqrt());
        let target = [value("tx")?, value("ty")?, value("tz")?];
        Ok(Self {
            eye: std::array::from_fn(|i| target[i] - forward[i] * distance),
            axes: [right, cross(right, forward), forward],
            focal: VIEW[1] as f64 / 2.0 / (value("fov")?.to_radians() / 2.0).tan(),
        })
    }

    fn relative(&self, p: V) -> V {
        let rel = std::array::from_fn(|i| p[i] - self.eye[i]);
        self.axes.map(|a| dot(a, rel))
    }

    /// The cell of a star, and the square of its distance.
    fn see(&self, p: V) -> Option<(usize, f64)> {
        let [x, y, z] = self.relative(p);
        if z <= NEAREST {
            return None;
        }
        let at = [VIEW[0] as f64 / 2.0 + x / z * self.focal, VIEW[1] as f64 / 2.0 - y / z * self.focal];
        let inside = (0..2).all(|i| at[i] >= 0.0 && at[i] < VIEW[i] as f64);
        let cell = at.map(|v| v as usize / CELL);
        inside.then(|| (cell[1] * CELLS[0] + cell[0], (x * x + y * y + z * z).max(NEAREST * NEAREST)))
    }

    /// Whether a box could be in view. All of its corners are on the same wrong side if not.
    fn could_see(&self, lo: V, hi: V) -> bool {
        let corners = (0..8).map(|c| self.relative(std::array::from_fn(|i| if c >> i & 1 == 0 { lo[i] } else { hi[i] })));
        let corners: Vec<V> = corners.collect();
        let [wide, high] = [0, 1].map(|i| VIEW[i] as f64 / 2.0 / self.focal);
        let sides: [&dyn Fn(&V) -> bool; 5] = [
            &|c| c[2] > 0.0,
            &|c| c[0] < c[2] * wide,
            &|c| -c[0] < c[2] * wide,
            &|c| c[1] < c[2] * high,
            &|c| -c[1] < c[2] * high,
        ];
        sides.iter().all(|is_inside| corners.iter().any(|c| is_inside(c)))
    }
}

/// The step of a star that appears this bright.
fn step_of(app_mag: f64) -> usize {
    (((app_mag - FIRST_LIMIT) * 2.0).floor() + 1.0).clamp(0.0, STEPS as f64 - 1.0) as usize
}

struct Frame {
    name: String,
    link: String,
    camera: Camera,
    /// Red, green and blue for each step of each cell.
    light: Mutex<Vec<f64>>,
}

impl Frame {
    fn add(&self, stars: &[(usize, f64, [f32; 3])]) {
        let mut light = self.light.lock().unwrap();
        for &(at, flux, color) in stars {
            (0..3).for_each(|i| light[at + i] += flux * color[i] as f64);
        }
    }

    /// Where the light of a star goes, and how much.
    fn place(&self, p: V, light: f64, color: [f32; 3]) -> Option<(usize, f64, [f32; 3])> {
        let (cell, d2) = self.camera.see(p)?;
        let flux = light / d2;
        let step = step_of(2.5 - 2.5 * flux.log10());
        Some(((cell * STEPS + step) * 3, flux, color))
    }
}

/// `views` is a list of names and links, and `dir` has the sets of chunk files.
pub fn build(dir: &Path, views: &Path, out: &Path, jobs: usize) -> Result<()> {
    let views: serde_json::Value = serde_json::from_slice(&std::fs::read(views).context("no list of views")?)?;
    std::fs::create_dir_all(out)?;
    let colors: Vec<[f32; 3]> = (0..=255).map(rgb).collect();
    let lights: Vec<f64> = (0..=u16::MAX).map(light_of).collect();
    for (bands, folder) in SETS {
        let mut frames = Vec::new();
        for view in views.as_array().context("the views are no list")? {
            let text = |key: &str| view[key].as_str().with_context(|| format!("a view has no {key}"));
            let (name, link) = (text("name")?, text("view")?);
            let is_free = link.split('&').any(|part| part == "nodust=1");
            if is_free != (folder == "nodust") {
                continue;
            }
            let light = Mutex::new(vec![0.0; CELLS[0] * CELLS[1] * STEPS * 3]);
            frames.push(Frame { name: name.to_string(), link: link.to_string(), camera: Camera::parse(link)?, light });
        }
        if frames.is_empty() {
            continue;
        }
        let start = Instant::now();
        let files = ChunkFiles::open(&dir.join(folder))?;
        let without_dust = files.manifest["bands"] == "free";
        ensure!(without_dust == (folder == "nodust"), "{folder} has the other stars, not {bands:?}");
        // The app shows others instead of these, see `src/bright_stars.rs`.
        let replaced = science::bright::replaced(files.bright.iter().map(|&[x, y, z, g]| ([x, y, z], g)));
        println!("{folder}: {} of {} listed stars are in the files", replaced.len(), science::bright::stars().len());
        parallel(files.pages.len(), jobs, |n| {
            let page = &files.pages[n];
            let seen = |lo: V, hi: V| frames.iter().any(|f| f.camera.could_see(lo, hi));
            // Without the guesses, like the haze.
            if page.group >> 4 > 1 || !seen(page.bounds[0].map(|v| v as f64), page.bounds[1].map(|v| v as f64)) {
                return Ok(());
            }
            let index = zstd::bulk::decompress(&files.read(n, 0)?, CHUNK_ENTRY * page.chunks as usize)?;
            let render = files.read(n, 1)?;
            let mut render = &render[..];
            let mut found = vec![Vec::new(); frames.len()];
            for e in unshuffle::<CHUNK_ENTRY>(&index) {
                let u16_at = |i: usize| u16::from_le_bytes([e[i], e[i + 1]]);
                let (this, rest) = render.split_at(u16_at(18) as usize);
                render = rest;
                let side = |s: usize| -> V {
                    std::array::from_fn(|i| {
                        let (a, b) = (page.bounds[0][i] as f64, page.bounds[1][i] as f64);
                        a + (b - a) * u16_at(6 * s + 2 * i) as f64 / 65535.0
                    })
                };
                let (lo, hi) = (side(0), side(1));
                let seen: Vec<usize> = (0..frames.len()).filter(|&f| frames[f].camera.could_see(lo, hi)).collect();
                if seen.is_empty() {
                    continue;
                }
                let is_near = |r: &[f32; 3]| (0..3).all(|i| {
                    let slack = 0.01 + 1e-4 * r[i].abs() as f64;
                    r[i] as f64 >= lo[i] - slack && r[i] as f64 <= hi[i] + slack
                });
                let replaced: Vec<V> = replaced.iter().filter(|r| is_near(r)).map(|r| r.map(|v| v as f64)).collect();
                let step = if replaced.is_empty() { 0.0 } else { crate::haze::step_of(this, u16_at(16) as usize)? };
                for (p, mag, look) in unpack(this, u16_at(16) as usize)? {
                    let apart2 = |r: &V| (0..3).map(|i| (r[i] - p[i]).powi(2)).sum::<f64>();
                    if replaced.iter().any(|r| apart2(r).sqrt() <= step + 1e-6 * dot(p, p).sqrt()) {
                        continue;
                    }
                    let (mag, color) =
                        if without_dust { (free(mag, look[3]), free_color(look[0], look[2])) } else { (mag, look[0]) };
                    for &f in &seen {
                        found[f].extend(frames[f].place(p, lights[mag as usize], colors[color as usize]));
                    }
                }
            }
            frames.iter().zip(&found).for_each(|(f, stars)| f.add(stars));
            Ok(())
        })?;
        for star in science::bright::stars() {
            let (ag, reddening) = if without_dust { (star.ag, star.ebpminrp) } else { (0.0, 0.0) };
            let (p, mag) = (star.position(), (star.mag - ag) as f64 - 5.0 * star.distance_pc().log10() + 5.0);
            // Absolute, like the stars of Gaia.
            let light = 10f64.powf(-0.4 * (mag - 5.0 - 2.5));
            let code = ((star.bp_rp - reddening + 1.0) * 36.0).floor().clamp(1.0, 255.0) as usize;
            frames.iter().for_each(|f| f.add(f.place(p, light, colors[code]).as_slice()));
        }
        for f in frames {
            let light = f.light.into_inner().unwrap();
            let bytes: Vec<u8> = light.iter().flat_map(|&v| (v as f32).to_le_bytes()).collect();
            let head = serde_json::json!({
                "format": FORMAT, "view": f.link, "stars": files.manifest["checksum"], "cells": CELLS, "cell": CELL,
                "first_limit": FIRST_LIMIT, "steps": STEPS,
            });
            std::fs::write(out.join(format!("{}.light.zst", f.name)), zstd::bulk::compress(&bytes, 6)?)?;
            std::fs::write(out.join(format!("{}.json", f.name)), serde_json::to_vec_pretty(&head)?)?;
            println!("{}: {:.1} light", f.name, light.iter().sum::<f64>());
        }
        println!("{folder}: {:.0} s", start.elapsed().as_secs_f64());
    }
    Ok(())
}

/// Linear color with a luminance of 1.
fn rgb(code: u8) -> [f32; 3] {
    let [red, blue] = red_and_blue(code);
    [red, (1.0 - 0.2126 * red - 0.0722 * blue) / 0.7152, blue]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_stars_are_where_the_app_shows_them() {
        // 100 pc along x from the target, looking along x.
        let camera = Camera::parse("mode=3d&tx=10&ty=0&tz=0&dist=5&yaw=0&pitch=0&fov=50&nodust=1").unwrap();
        assert_eq!(camera.eye, [5.0, 0.0, 0.0]);
        let middle = CELLS[1] / 2 * CELLS[0] + CELLS[0] / 2;
        let (cell, d2) = camera.see([105.0, -0.01, -0.01]).unwrap();
        assert!(cell == middle && (d2 - 10000.0002).abs() < 1e-6);
        // Up is north of the Galaxy, and right is towards negative y.
        let (up, _) = camera.see([105.0, -0.01, 20.0]).unwrap();
        let (right, _) = camera.see([105.0, -20.0, -0.01]).unwrap();
        assert!(up < middle && up % CELLS[0] == middle % CELLS[0]);
        assert!(right > middle && right / CELLS[0] == middle / CELLS[0]);
        assert_eq!(camera.see([-100.0, 0.0, 0.0]), None);
        assert!(camera.could_see([100.0, -1.0, -1.0], [110.0, 1.0, 1.0]));
        assert!(!camera.could_see([-110.0, -1.0, -1.0], [-100.0, 1.0, 1.0]));
        assert!(!camera.could_see([100.0, 200.0, -1.0], [110.0, 210.0, 1.0]));
        assert!(Camera::parse("tx=1").is_err());
    }

    #[test]
    fn test_steps_end_at_limits_of_the_app() {
        assert_eq!([-3.0, 1.999, 2.0, 2.499, 2.5, 7.999, 8.0, 40.0].map(step_of), [0, 0, 1, 1, 2, 12, 13, STEPS - 1]);
    }
}
