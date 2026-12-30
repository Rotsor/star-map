//! Makes `bright_stars.csv` from tables in ESA's archive. See `crate::bright` for which parallax is used.

use super::gdr4distvel;
use crate::bright::{choose, Parallax, Source, HEADER, LISTED_G};
use crate::hipparcos::{at_gaias_date, could_be_same, ALONE_V, MATCH_DEG};
use crate::star::radec_to_galactic;
use anyhow::{ensure, Context, Result};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::Duration;

const ESA_TAP: &str = "https://gea.esac.esa.int/tap-server/tap/sync";
/// Stars of Gaia that can match one of Hipparcos of magnitude [`ALONE_V`].
const FAINTEST_G: f64 = 7.0;

type Row = HashMap<String, String>;

/// The answer to a query. It is kept in `dir`, because the server is often busy.
fn ask(dir: &Path, name: &str, query: &str) -> Result<Vec<Row>> {
    let path = dir.join(format!("{name}.csv"));
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(_) => {
            let client = gdr4distvel::client()?;
            let form = [("REQUEST", "doQuery"), ("LANG", "ADQL"), ("FORMAT", "csv"), ("QUERY", query)];
            let answer = || -> Result<String> {
                let answer = client.post(ESA_TAP).form(&form).send()?;
                let (status, text) = (answer.status(), answer.text()?);
                ensure!(status.is_success() && !text.starts_with('<'), "{status}: {}", text.lines().find(|l| l.contains("Message") || l.contains("Cannot") || l.contains("Unknown")).unwrap_or("no reason given").trim());
                Ok(text)
            };
            let mut text = answer();
            for wait in [10, 30, 60] {
                if let Err(e) = &text {
                    println!("{name}: {e:#}. Trying again in {wait} s");
                    std::thread::sleep(Duration::from_secs(wait));
                    text = answer();
                }
            }
            let text = text.with_context(|| format!("cannot get {name}"))?;
            std::fs::create_dir_all(dir)?;
            std::fs::write(&path, &text)?;
            text
        }
    };
    let mut lines = text.lines();
    let names: Vec<&str> = lines.next().context("an empty answer")?.split(',').collect();
    let rows: Vec<Row> =
        lines.map(|l| names.iter().zip(l.split(',')).map(|(n, v)| (n.to_string(), v.trim_matches('"').to_string())).collect()).collect();
    ensure!(!rows.is_empty(), "{path:?} is empty");
    println!("{name}: {} rows", rows.len());
    Ok(rows)
}

fn number(row: &Row, name: &str) -> Option<f64> {
    row.get(name)?.parse().ok().filter(|v: &f64| v.is_finite())
}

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
    for table in ["nss_acceleration_astro", "nss_two_body_orbit", "nss_multiple_orbits"] {
        for row in ask(dir, table, &format!(
            "SELECT n.source_id, n.parallax, n.parallax_error FROM gaiadr4.{table} AS n JOIN gaiadr4.gaia_source AS g \
             ON g.source_id = n.source_id WHERE g.phot_g_mean_mag < {FAINTEST_G:?} AND n.parallax IS NOT NULL"
        ))? {
            let Some(new) = parallax(&row, Source::Gaia) else { continue };
            let best = doubles.entry((table.to_string(), row["source_id"].clone())).or_insert(new);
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
        if g as f64 >= LISTED_G || mark == "false" {
            continue;
        }
        let bias = number(r, "tentative_parallax_bias").unwrap_or(0.0);
        let own = parallax(r, Source::Gaia).or_else(|| doubles.get(&(origin.clone(), r["source_id"].clone())).copied());
        let own = own.map(|p| Parallax { value: p.value - bias, ..p }).filter(|_| mark != "true");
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
            r["source_id"], number(r, "bp_rp").unwrap_or(0.8), best.value, best.error, best.source.name(), dust("ag"), dust("ebpminrp"),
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
