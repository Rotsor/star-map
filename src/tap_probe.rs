//! `--probe-esa <file>`: time ESA Gaia queries for patches of sky, through the app's own query path.
//!
//! Each line of the file is one query: a label, the direction in Galactic degrees, the HEALPix order of
//! the patch there, the distance range in parsecs and the absolute magnitude range, such as
//! `centre 0 0 4 1500 2500 4 7`. Results are thrown away. A line that starts with `sql ` is sent as it is,
//! and its result is printed.

use crate::esa_tap::{run_async_query, TapFormat};
use crate::gaia3d::init_tap_query_log;
use crate::gaia_hpx::hpx_source_id_range;
use crate::wcs::{galactic_to_icrs, vec_to_radec_deg, Vec3};
use anyhow::{anyhow, Result};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const CONCURRENT: usize = 3;
const MAXREC: usize = 3_000_000;

fn sql(line: &str) -> Result<String> {
    let v: Vec<f64> = line
        .split_whitespace()
        .skip(1)
        .map(|s| s.parse())
        .collect::<Result<_, _>>()
        .map_err(|e| anyhow!("{}: {}", line, e))?;
    let [l, b, order, d_near, d_far, mag_lo, mag_hi] = v[..] else {
        return Err(anyhow!("Expected 7 numbers after the label: {}", line));
    };
    let (l, b) = (l.to_radians(), b.to_radians());
    let direction = Vec3::new(b.cos() * l.cos(), b.cos() * l.sin(), b.sin());
    let (ra, dec) = vec_to_radec_deg(galactic_to_icrs(direction));
    let ipix = cdshealpix::nested::get(order as u8).hash(ra.to_radians(), dec.to_radians());
    let (id_min, id_max) = hpx_source_id_range(order as u8, ipix);
    let k = |mag: f64| 10f64.powf(0.2 * (mag + 10.0));
    Ok(format!(
        "SELECT TOP {MAXREC} source_id, ra, dec, parallax, parallax_error, phot_g_mean_mag, bp_rp \
         FROM gaiadr3.gaia_source WHERE source_id >= {id_min} AND source_id <= {id_max} \
         AND parallax_over_error > 5 AND phot_g_mean_mag >= 8.20 \
         AND parallax >= {:.6} AND parallax < {:.6} \
         AND parallax * POWER(10, 0.2 * phot_g_mean_mag) >= {:.6} \
         AND parallax * POWER(10, 0.2 * phot_g_mean_mag) < {:.6}",
        1000.0 / d_far,
        1000.0 / d_near,
        k(mag_lo),
        k(mag_hi)
    ))
}

pub fn run(file: &Path) -> Result<()> {
    let text = std::fs::read_to_string(file)?;
    let log_dir = file.parent().unwrap_or(Path::new("."));
    init_tap_query_log(log_dir);
    let lines: Vec<&str> =
        text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
    let queue = Mutex::new(lines.into_iter());
    std::thread::scope(|scope| {
        for _ in 0..CONCURRENT {
            scope.spawn(|| loop {
                let Some(line) = queue.lock().unwrap().next() else {
                    return;
                };
                let start = Instant::now();
                if let Some(adql) = line.strip_prefix("sql ") {
                    let wait = Duration::from_secs(240);
                    let result = run_async_query("sql", adql, MAXREC, TapFormat::Csv, wait);
                    let text = match result {
                        Ok((body, _)) => String::from_utf8_lossy(&body).into_owned(),
                        Err(e) => format!("FAILED: {}", e),
                    };
                    println!("{}\n{:.1} s\n{}", adql, start.elapsed().as_secs_f64(), text);
                    continue;
                }
                let result = sql(line).and_then(|adql| {
                    run_async_query(line, &adql, MAXREC, TapFormat::Fits, Duration::from_secs(240))
                });
                let seconds = start.elapsed().as_secs_f64();
                match result {
                    Ok((_, rows)) => println!(
                        "{:<44} {:>6.1} s {:>8} rows {:>7.0} rows/s",
                        line, seconds, rows, rows as f64 / seconds
                    ),
                    Err(e) => println!("{:<44} {:>6.1} s FAILED: {}", line, seconds, e),
                }
            });
        }
    });
    println!("Phases of each query: {:?}", log_dir.join("tap_query.log"));
    Ok(())
}
