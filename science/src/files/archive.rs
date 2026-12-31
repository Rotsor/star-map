//! Questions to ESA's archive.

use super::gdr4distvel;
use anyhow::{bail, ensure, Context, Result};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

const JOBS: &str = "https://gea.esac.esa.int/tap-server/tap/async";
/// More rows than any answer that is needed. Without it, the archive stops at 50,000 and does not say so.
const MOST_ROWS: usize = 2_900_000;

pub type Row = HashMap<String, String>;

/// Puts the question in the queue, and waits for the answer. The archive ends questions outside of the queue after a minute.
fn answer(query: &str) -> Result<String> {
    let client = gdr4distvel::client()?;
    let most = MOST_ROWS.to_string();
    let form = [("REQUEST", "doQuery"), ("LANG", "ADQL"), ("FORMAT", "csv"), ("MAXREC", &most), ("PHASE", "RUN"), ("QUERY", query)];
    let started = client.post(JOBS).form(&form).send()?.error_for_status()?;
    // It leads to the page of the new job.
    let job = started.url().to_string();
    ensure!(job.starts_with(JOBS) && job.len() > JOBS.len() + 1, "the archive did not start a job");
    let phase = || Ok::<_, reqwest::Error>(client.get(format!("{job}/phase")).send()?.error_for_status()?.text()?);
    let mut failures = 0;
    loop {
        std::thread::sleep(Duration::from_secs(5));
        let phase = match phase() {
            Ok(phase) => phase,
            // The job goes on when the server is too busy to say so.
            Err(_) if failures < 20 => {
                failures += 1;
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        match phase.trim() {
            "COMPLETED" => break,
            "ERROR" | "ABORTED" => bail!("{}", client.get(format!("{job}/error")).send()?.text()?.lines().take(12).collect::<Vec<_>>().join(" ")),
            _ => {}
        }
    }
    let text = client.get(format!("{job}/results/result")).send()?.error_for_status()?.text()?;
    ensure!(!text.starts_with('<') && text.lines().count() <= MOST_ROWS, "not a whole answer");
    Ok(text)
}

/// The answer to a query. It is kept in `dir`, because the server is often busy.
pub fn ask(dir: &Path, name: &str, query: &str) -> Result<Vec<Row>> {
    ask_again(dir, name, query, &[10, 30, 60, 120])
}

/// The same, with the seconds to wait before each of the next tries.
pub fn ask_again(dir: &Path, name: &str, query: &str, waits: &[u64]) -> Result<Vec<Row>> {
    let path = dir.join(format!("{name}.csv"));
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(_) => {
            let mut text = answer(query);
            for &wait in waits {
                if let Err(e) = &text {
                    println!("{name}: {e:#}. Trying again in {wait} s");
                    std::thread::sleep(Duration::from_secs(wait));
                    text = answer(query);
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
    println!("{name}: {} rows", rows.len());
    Ok(rows)
}

pub fn number(row: &Row, name: &str) -> Option<f64> {
    row.get(name)?.parse().ok().filter(|v: &f64| v.is_finite())
}

pub fn id(row: &Row) -> Result<u64> {
    row.get("source_id").context("no source_id")?.parse().context("not an ID")
}
