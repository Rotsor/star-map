//! Reads stars from ESA's Gaia archive database with asynchronous ADQL queries.

use science::star::{Origin, COLUMNS, ORIGIN_COLUMN};
use science::RawStar;
use crate::source_cdn::Cost;
use anyhow::{anyhow, Context, Result};
use std::time::{Duration, Instant};

const ASYNC_URL: &str = "https://gea.esac.esa.int/tap-server/tap/async";
const MAXREC: usize = 2_000_000;
/// ESA's limit for queries that do not send `MAXREC`. It cuts the result without any error.
const SILENT_LIMIT: usize = 50_000;
/// Anonymous queries are stopped after about a minute on the server.
const GIVE_UP: Duration = Duration::from_secs(100);
/// Widens the server-side limits; the exact test is repeated locally.
const SLACK: f64 = 1e-6;

/// ADQL for "the distance in `Mode::GaiaOnly` is in `[d0, d1)`", using arithmetic only.
pub fn distance_predicate((d0, d1): (f64, f64)) -> Option<String> {
    if d0 <= 0.0 && d1.is_infinite() {
        return None;
    }
    // The bias is missing for about 5% of the parallaxes, and a comparison with NULL would drop those
    // stars. ESA's parser accepts neither COALESCE here nor a comparison that starts with a bracket.
    let w = |op: &str, limit: String| {
        format!(
            "((tentative_parallax_bias IS NULL AND parallax {op} {limit}) \
             OR parallax - tentative_parallax_bias {op} {limit})"
        )
    };
    let var = "parallax_error * parallax_error";
    let (mut good, mut phot, mut weak) = (
        vec!["parallax_over_error >= 4.999".to_string()],
        vec![],
        vec!["distance_gspphot IS NULL".to_string()],
    );
    if d0 > 0.0 {
        // The weak distance is 1000/x with x - s^2/x = w, so x <= p means w <= p - s^2/p.
        let p = 1000.0 / d0 * (1.0 + SLACK);
        good.push(w("<=", format!("{p:.9}")));
        phot.push(format!("distance_gspphot >= {:.6}", d0 * (1.0 - SLACK)));
        weak.push(w("<=", format!("{p:.9} - {var} / {p:.9}")));
    }
    if d1.is_finite() {
        let p = 1000.0 / d1 * (1.0 - SLACK);
        good.push(w(">=", format!("{p:.9}")));
        phot.push(format!("distance_gspphot <= {:.6}", d1 * (1.0 + SLACK)));
        weak.push(w(">=", format!("{p:.9} - {var} / {p:.9}")));
    }
    Some(format!(
        "(({}) OR ({}) OR ({}))",
        good.join(" AND "),
        phot.join(" AND "),
        weak.join(" AND ")
    ))
}

pub fn sql(ranges: &[(u64, u64)], dist: (f64, f64), g: (f64, f64)) -> String {
    let ids: Vec<String> = ranges
        .iter()
        .map(|(a, b)| format!("(source_id >= {a} AND source_id <= {b})"))
        .collect();
    let mut cond = vec![format!("({})", ids.join(" OR "))];
    if g.0 > 0.0 {
        cond.push(format!("phot_g_mean_mag >= {:.6}", g.0 - SLACK));
    }
    if g.1.is_finite() {
        cond.push(format!("phot_g_mean_mag <= {:.6}", g.1 + SLACK));
    }
    cond.extend(distance_predicate(dist));
    format!(
        "SELECT TOP {MAXREC} {} FROM gaiadr4.gaia_source WHERE {}",
        columns().collect::<Vec<_>>().join(", "),
        cond.join(" AND ")
    )
}

fn tag(xml: &str, name: &str) -> Option<String> {
    let at = xml.find(&format!("<uws:{name}"))?;
    let rest = &xml[at..];
    let body = &rest[rest.find('>')? + 1..];
    Some(body[..body.find('<')?].to_string())
}

/// ESA's server drops connections now and then, so reads are repeated.
fn get_text(client: &reqwest::blocking::Client, url: &str) -> Result<String> {
    let mut last = None;
    for attempt in 0..4u64 {
        std::thread::sleep(Duration::from_secs(attempt * 2));
        match client
            .get(url)
            .send()
            .and_then(|r| r.error_for_status())
            .and_then(|r| r.text())
        {
            Ok(t) => return Ok(t),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap().into())
}

/// Runs one query. Also returns the seconds until the result was ready on the server.
pub fn query(client: &reqwest::blocking::Client, sql: &str) -> Result<(Vec<RawStar>, Cost, f64)> {
    let start = Instant::now();
    let maxrec = MAXREC.to_string();
    let form = [
        ("MAXREC", maxrec.as_str()),
        ("REQUEST", "doQuery"),
        ("LANG", "ADQL"),
        ("FORMAT", "csv"),
        ("PHASE", "RUN"),
        ("QUERY", sql),
    ];
    let job = client
        .post(ASYNC_URL)
        .form(&form)
        .send()?
        .error_for_status()?
        .url()
        .to_string();
    let mut requests = 1;
    loop {
        std::thread::sleep(Duration::from_millis(if start.elapsed().as_secs() < 5 {
            400
        } else {
            1000
        }));
        let xml = get_text(client, &job)?;
        requests += 1;
        match tag(&xml, "phase").context("no job phase")?.as_str() {
            "COMPLETED" => break,
            "ERROR" | "ABORTED" => {
                let msg = tag(&xml, "message").filter(|m| !m.trim().is_empty());
                let msg = msg
                    .or_else(|| get_text(client, &format!("{job}/error")).ok())
                    .unwrap_or(xml);
                return Err(anyhow!("ESA query failed: {msg}\n{sql}"));
            }
            _ if start.elapsed() > GIVE_UP => {
                return Err(anyhow!("ESA query still running after {GIVE_UP:?}"))
            }
            _ => {}
        }
    }
    let ready = start.elapsed().as_secs_f64();
    let body = get_text(client, &format!("{job}/results/result"))?;
    let rows = parse_csv(&body)?;
    anyhow::ensure!(
        rows.len() < MAXREC && rows.len() != SILENT_LIMIT,
        "result probably cut off at {} rows: use smaller pixels",
        rows.len()
    );
    let cost = Cost {
        requests: requests + 1,
        bytes: body.len() as u64,
        rows_read: rows.len() as u64,
    };
    Ok((rows, cost, ready))
}

fn columns() -> impl Iterator<Item = &'static str> {
    COLUMNS.into_iter().chain([ORIGIN_COLUMN])
}

pub fn parse_csv(text: &str) -> Result<Vec<RawStar>> {
    let mut lines = text.lines();
    let head = lines.next().context("empty result")?;
    anyhow::ensure!(head.split(',').eq(columns()), "unexpected columns: {head}");
    fn num<T: std::str::FromStr>(s: &str, null: T) -> Result<T> {
        match s {
            "" | "null" => Ok(null),
            _ => s.parse().map_err(|_| anyhow!("bad number {s:?}")),
        }
    }
    lines
        .map(|line| {
            let f: Vec<&str> = line.split(',').collect();
            anyhow::ensure!(f.len() == COLUMNS.len() + 1, "bad row {line:?}");
            Ok(RawStar {
                source_id: f[0].parse()?,
                ra: num(f[1], f64::NAN)?,
                dec: num(f[2], f64::NAN)?,
                parallax: num(f[3], f64::NAN)?,
                parallax_error: num(f[4], f32::NAN)?,
                parallax_over_error: num(f[5], f32::NAN)?,
                g: num(f[6], f32::NAN)?,
                bp_rp: num(f[7], f32::NAN)?,
                distance_gspphot: num(f[8], f32::NAN)?,
                parallax_bias: num(f[9], f64::NAN)?,
                ebpminrp: num(f[10], f32::NAN)?,
                ag: num(f[11], f32::NAN)?,
                unreliable: num(&f[12].to_lowercase(), false)?,
                unmarked: f[12].is_empty(),
                origin: Origin::parse(f[13]).with_context(|| format!("unknown origin {:?}", f[13]))?,
                r_med_geo: f32::NAN,
                r_med_kinegeo: f32::NAN,
                member_of: None,
            })
        })
        .collect()
}
