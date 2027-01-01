//! The brightest stars around places in the sky, to line up photos with them. See `tools/photos/eso.py`.

use crate::source_cdn::{self, SkyFile};
use anyhow::{Context, Result};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// As many as this for each place.
const MOST: usize = 2000;
/// Stars keep the ID of the pixel they were first seen in, so they can sit just outside it.
const PAD_RAD: f64 = 2.0 / 60.0 * std::f64::consts::PI / 180.0;

struct Circle {
    name: String,
    middle: [f64; 3],
    /// The square of the straight distance from the middle to the edge, on a sphere of radius 1.
    reach: f64,
    /// IDs of stars that can be inside.
    ranges: Vec<(u64, u64)>,
}

fn unit(ra: f64, dec: f64) -> [f64; 3] {
    let (ra, dec) = (ra.to_radians(), dec.to_radians());
    [dec.cos() * ra.cos(), dec.cos() * ra.sin(), dec.sin()]
}

fn read_circle(line: &str) -> Result<Circle> {
    let (name, numbers) = line.split_once(',').context("no comma")?;
    let n = numbers.split(',').map(|n| Ok(n.trim().parse()?)).collect::<Result<Vec<f64>>>()?;
    let [ra, dec, radius] = n[..] else { anyhow::bail!("not 3 numbers") };
    let radius = radius.to_radians();
    // Pixels a few times smaller than the circle
    let order = ((0.25 / radius).log2().ceil().max(0.0) as u8 + 1).min(12);
    let pixels = cdshealpix::nested::cone_coverage_approx(order, ra.to_radians(), dec.to_radians(), radius + PAD_RAD);
    let ranges = pixels.flat_iter().map(|p| crate::sky::id_range(order, p)).collect();
    Ok(Circle { name: name.into(), middle: unit(ra, dec), reach: (2.0 * (radius / 2.0).sin()).powi(2), ranges })
}

/// Sorted, and without overlaps.
fn merged(mut ranges: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    ranges.sort_unstable();
    let mut out: Vec<(u64, u64)> = Vec::new();
    for (a, b) in ranges {
        match out.last_mut().filter(|last| a <= last.1.saturating_add(1)) {
            Some(last) => last.1 = last.1.max(b),
            None => out.push((a, b)),
        }
    }
    out
}

fn keep_brightest(stars: &mut Vec<[f64; 3]>) {
    stars.sort_unstable_by(|a, b| a[2].total_cmp(&b[2]));
    stars.truncate(MOST);
}

/// For each line `name,ra,dec,radius` (degrees) of a file, write `name.csv` with right ascension, declination and magnitude.
pub fn near(all: &[SkyFile], cache: &Path, circles: &Path, out: &Path, jobs: usize) -> Result<()> {
    let text = std::fs::read_to_string(circles)?;
    let circles = text.lines().map(|l| read_circle(l).with_context(|| l.to_string())).collect::<Result<Vec<_>>>()?;
    let found: Vec<Mutex<Vec<[f64; 3]>>> = circles.iter().map(|_| Mutex::default()).collect();
    let files = source_cdn::files_for(all, &merged(circles.iter().flat_map(|c| c.ranges.clone()).collect()));
    for f in &files {
        anyhow::ensure!(source_cdn::cached_path(cache, f).exists(), "{} is not in the cache", f.path);
    }
    println!("{} places, {} files", circles.len(), files.len());
    let client = source_cdn::client()?;
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        let work = || -> Result<()> {
            while let Some(file) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                let (first, last) = crate::sky::id_range(file.order, file.ipix);
                let mut here: Vec<(usize, Vec<[f64; 3]>)> = (0..circles.len())
                    .filter(|i| circles[*i].ranges.iter().any(|r| first <= r.1 && last >= r.0))
                    .map(|i| (i, Vec::new()))
                    .collect();
                let ranges = merged(here.iter().flat_map(|(i, _)| circles[*i].ranges.clone()).collect());
                source_cdn::read_file(&client, Some(cache), file, &ranges, |stars| {
                    for star in stars.iter().filter(|s| s.g.is_finite()) {
                        let v = unit(star.ra, star.dec);
                        for (i, kept) in &mut here {
                            let c = &circles[*i];
                            if (0..3).map(|k| (v[k] - c.middle[k]).powi(2)).sum::<f64>() < c.reach {
                                kept.push([star.ra, star.dec, star.g as f64]);
                                if kept.len() >= 8 * MOST {
                                    keep_brightest(kept);
                                }
                            }
                        }
                    }
                    Ok(())
                })?;
                for (i, kept) in here {
                    let mut all = found[i].lock().unwrap();
                    all.extend(kept);
                    keep_brightest(&mut all);
                }
            }
            Ok(())
        };
        let threads: Vec<_> = (0..jobs).map(|_| s.spawn(work)).collect();
        threads.into_iter().try_for_each(|t| t.join().unwrap())
    })?;
    std::fs::create_dir_all(out)?;
    for (circle, stars) in circles.iter().zip(found) {
        let rows: String = stars.into_inner().unwrap().iter().map(|s| format!("{:.8},{:.8},{:.3}\n", s[0], s[1], s[2])).collect();
        std::fs::write(out.join(format!("{}.csv", circle.name)), format!("ra,dec,mag\n{rows}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ids_of_a_circle() {
        let circle = read_circle("a,83.8,-5.4,0.1").unwrap();
        let id = |ra: f64, dec: f64| cdshealpix::nested::hash(12, ra.to_radians(), dec.to_radians()) << 35;
        let is_in = |id| circle.ranges.iter().any(|r| (r.0..=r.1).contains(&id));
        assert!(is_in(id(83.8, -5.4)) && is_in(id(83.89, -5.4)) && is_in(id(83.8, -5.31)));
        assert!(!is_in(id(85.0, -5.4)) && !is_in(id(263.8, 5.4)));
        assert_eq!(merged(vec![(5, 9), (0, 2), (3, 4), (20, 30), (22, 25)]), [(0, 9), (20, 30)]);
    }
}
