//! Makes `bright_stars.csv` from tables in ESA's archive. See `crate::bright` for which parallax is used.

use super::archive::{ask, number, Row};
use crate::bright::{choose, Parallax, Source, HEADER, LISTED_G};
use crate::hipparcos::{at_gaias_date, could_be_same, ALONE_V, MATCH_DEG};
use crate::parallax_bias::{parallax_bias, wavenumber};
use crate::star::{radec_to_galactic, UNKNOWN_BP_RP};
use anyhow::{Context, Result};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// Stars of Gaia that can match one of Hipparcos of magnitude [`ALONE_V`].
const FAINTEST_G: f64 = 7.0;

fn parallax(row: &Row, source: Source) -> Option<Parallax> {
    Some(Parallax { value: number(row, "parallax")?, error: number(row, "parallax_error")?, source })
}

fn place(row: &Row) -> Result<[f64; 2]> {
    Ok([number(row, "ra").context("a star has no place")?, number(row, "dec").context("a star has no place")?])
}

/// A star of the Hipparcos catalogue, where Gaia sees it.
struct Old {
    hip: u32,
    at: [f64; 2],
    direction: [f64; 3],
    v: f32,
    b_v: f64,
    parallax: Option<Parallax>,
}

fn is_near(a: [f64; 3], b: [f64; 3]) -> bool {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>() < (MATCH_DEG as f64).to_radians().powi(2)
}

/// The text of `bright_stars.csv`. Answers of the archive are kept in `dir`.
pub fn table(dir: &Path) -> Result<String> {
    let gaia = ask(dir, "gaia", &format!(
        "SELECT source_id, ra, dec, parallax, parallax_error, tentative_parallax_bias, phot_g_mean_mag, bp_rp, ag, ebpminrp, \
         unreliable_astrometry, astrometry_origin FROM gaiadr4.gaia_source WHERE phot_g_mean_mag < {FAINTEST_G:?}"
    ))?;
    // The parallaxes of three million double stars are missing in `gaia_source`, but not in these tables, see
    // ESA's list of known issues.
    let mut doubles: HashMap<(String, String), Parallax> = HashMap::new();
    // ESA found most of the bright double stars too late for `gaia_source`, and has them in three more tables.
    const LATE: &str = "_supp";
    let mut tables = vec!["nss_acceleration_astro", "nss_two_body_orbit", "nss_multiple_orbits"];
    tables.extend(["nss_acceleration_astro_supp", "nss_two_body_orbit_supp", "nss_multiple_orbits_supp"]);
    for table in tables {
        for row in ask(dir, table, &format!(
            "SELECT n.source_id, n.parallax, n.parallax_error FROM gaiadr4.{table} AS n JOIN gaiadr4.gaia_source AS g \
             ON g.source_id = n.source_id WHERE g.phot_g_mean_mag < {FAINTEST_G:?} AND n.parallax IS NOT NULL"
        ))? {
            let Some(new) = parallax(&row, Source::Gaia) else { continue };
            let from = if table.ends_with(LATE) { LATE } else { table };
            let best = doubles.entry((from.to_string(), row["source_id"].clone())).or_insert(new);
            if new.error < best.error {
                *best = new;
            }
        }
    }
    let brightest = ask(dir, "bright_source_astrometry", "SELECT ra, dec, parallax, parallax_error FROM gaiadr4.bright_source_astrometry")?;
    let brightest: Vec<([f64; 3], Option<Parallax>)> = brightest
        .iter()
        .map(|r| place(r).map(|[ra, dec]| (radec_to_galactic(ra, dec), parallax(r, Source::GaiaBrightest))))
        .collect::<Result<_>>()?;
    let old = ask(dir, "hipparcos", &format!(
        "SELECT n.hip, n.ra, n.dec, n.pm_ra, n.pm_de, n.plx AS parallax, n.e_plx AS parallax_error, o.vmag, n.b_v \
         FROM public.hipparcos_newreduction AS n JOIN public.hipparcos AS o ON o.hip = n.hip WHERE o.vmag < {:?}",
        crate::hipparcos::FETCH_V
    ))?;
    let mut strips: BTreeMap<i64, Vec<Old>> = BTreeMap::new();
    let strip = |v: [f64; 3]| (v[2] * 500.0).floor() as i64;
    for r in &old {
        let [ra, dec] = place(r)?;
        let motion = |name| number(r, name).unwrap_or(0.0) / 3_600_000.0;
        let (ra, dec) = at_gaias_date(ra, dec, motion("pm_ra"), motion("pm_de"));
        let direction = radec_to_galactic(ra, dec);
        let (hip, v) = (number(r, "hip").context("no number")? as u32, number(r, "vmag").context("no magnitude")? as f32);
        let star = Old { hip, at: [ra, dec], direction, v, b_v: number(r, "b_v").unwrap_or(0.65), parallax: parallax(r, Source::Hipparcos) };
        strips.entry(strip(direction)).or_default().push(star);
    }

    let of_brightest = |at: [f64; 3]| brightest.iter().filter(move |(b, _)| is_near(*b, at)).filter_map(|(_, p)| *p);
    let mut lines = Vec::new();
    let mut found = Vec::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for r in &gaia {
        let ([ra, dec], g) = (place(r)?, number(r, "phot_g_mean_mag").context("no magnitude")? as f32);
        let at = radec_to_galactic(ra, dec);
        let near = strips.range(strip(at) - 1..=strip(at) + 1).flat_map(|(_, s)| s);
        let near = near.filter(|o| is_near(o.direction, at) && could_be_same(g, o.v));
        // In a double star, the more similar one.
        let same = near.min_by(|a, b| (a.v - g).abs().total_cmp(&(b.v - g).abs()));
        found.extend(same.map(|o| o.hip));
        let (origin, mark) = (&r["astrometry_origin"], &r["unreliable_astrometry"]);
        let double = |from: &str| doubles.get(&(from.to_string(), r["source_id"].clone())).copied();
        // For other double stars, ESA prefers this over the usual measurement. So it is preferred here too, even if its error is larger. Of
        // two results for double stars, the one with the smaller error is used.
        let is_late_worse = |late: &Parallax| {
            let now = parallax(r, Source::Gaia).or_else(|| double(origin));
            origin.starts_with("nss_") && now.is_some_and(|now| now.error <= late.error)
        };
        let late = double(LATE).filter(|late| !is_late_worse(late));
        if g as f64 >= LISTED_G || (mark == "false" && late.is_none()) {
            continue;
        }
        let calculated = || {
            let color = number(r, "bp_rp").unwrap_or(f64::NAN);
            if origin == "gaia_source_environment" { parallax_bias(g as f64, wavenumber(color), ra, dec) } else { 0.0 }
        };
        let bias = number(r, "tentative_parallax_bias").unwrap_or_else(calculated);
        let own = late.or_else(|| parallax(r, Source::Gaia).or_else(|| double(origin)).filter(|_| mark != "true"));
        // As for all stars, the published numbers decide whether it is good, not the corrected ones.
        let own = own.filter(Parallax::is_good).map(|p| Parallax { value: p.value - bias, ..p });
        let others: Vec<Parallax> = of_brightest(at).chain(same.and_then(|o| o.parallax)).collect();
        let Some(best) = choose(own, &others) else {
            *counts.entry("no good parallax, left as it is".into()).or_default() += 1;
            continue;
        };
        *counts.entry(format!("in Gaia, distance by {}", best.source.name())).or_default() += 1;
        let hip = same.map_or(String::new(), |o| o.hip.to_string());
        let dust = |name| number(r, name).map_or(String::new(), |v| format!("{v:.3}"));
        lines.push((ra, format!(
            "{},{hip},{ra:.7},{dec:.7},{g:.3},{:.2},{:.4},{:.4},{},{},{}",
            r["source_id"], number(r, "bp_rp").unwrap_or(UNKNOWN_BP_RP as f64), best.value, best.error, best.source.name(), dust("ag"), dust("ebpminrp"),
        )));
    }
    for o in strips.values().flatten().filter(|o| o.v < ALONE_V) {
        // Another star of Hipparcos can be the better match of the same star of Gaia, if both are one double star.
        let is_known = |hip: &u32| strips.values().flatten().any(|b| b.hip == *hip && is_near(b.direction, o.direction));
        if found.contains(&o.hip) || found.iter().any(is_known) {
            continue;
        }
        let others: Vec<Parallax> = of_brightest(o.direction).chain(o.parallax).collect();
        // These are shown in any case, because their light would be missing.
        let Some(best) = choose(None, &others).or(o.parallax) else { continue };
        *counts.entry(format!("not in Gaia, distance by {}", best.source.name())).or_default() += 1;
        lines.push((o.at[0], format!(
            ",{},{:.7},{:.7},{:.2},{:.2},{:.4},{:.4},{},,",
            o.hip, o.at[0], o.at[1], o.v, (o.b_v * 1.28).clamp(-0.5, 3.6), best.value, best.error, best.source.name(),
        )));
    }
    counts.iter().for_each(|(what, n)| println!("{n:5} {what}"));
    lines.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let lines: Vec<String> = lines.into_iter().map(|l| l.1).collect();
    Ok(format!("# Made by `science bright`, see DISTANCES.md. Places are at 2017.5, parallaxes in mas.\n{HEADER}\n{}\n", lines.join("\n")))
}
