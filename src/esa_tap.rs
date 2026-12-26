//! ESA Gaia Archive `TAP/async` client tuned for latency, plus a parser for its FITS results.
//!
//! Measured against the live archive (see `tap_query.log`), three things dominated each job besides
//! the query itself, and this module addresses each one:
//! - **Random stalls.** Roughly 1 request in 25 sits for 1, 3 or 9 seconds before the first byte, no
//!   matter which connection it uses, and one job needs around ten requests. Every request here is
//!   idempotent and *hedged*: if no response starts within [`HEDGE_AFTER`], the same request is sent
//!   again and the first answer wins. Jobs are created un-started and then switched to `RUN`, so a
//!   hedged duplicate is deleted before it ever executes a query.
//! - **Connection setup.** All jobs share one keep-alive connection pool.
//! - **Idle archive slots.** The archive runs a few queries per user at once. A job waits for its turn
//!   only after it was created, so the next query starts the moment a slot frees up.
//! - **Result size.** `FORMAT=fits` sends exact binary columns: 44 bytes per star instead of ~107 for
//!   CSV, bit-identical values, and no text parsing.

use crate::gaia3d::{
    append_tap_query_log, esa_signed_in_user, get_esa_session_cookie, TapTimings, ESA_TAP_ASYNC_URL,
};
use anyhow::{anyhow, Result};
use crossbeam_channel::{bounded, RecvTimeoutError};
use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::header::{COOKIE, LOCATION};
use reqwest::StatusCode;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Delays after which a request that has not started answering is sent once more.
const HEDGE_AFTER: [Duration; 2] = [Duration::from_millis(1_200), Duration::from_millis(3_000)];
const SHORT_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const DOWNLOAD_ATTEMPTS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapFormat {
    Csv,
    Fits,
}

impl TapFormat {
    fn param(self) -> &'static str {
        match self {
            TapFormat::Csv => "csv",
            TapFormat::Fits => "fits",
        }
    }

    /// Reject error pages and truncated bodies before they can reach the cache.
    fn validate(self, body: &[u8]) -> Result<usize> {
        match self {
            TapFormat::Csv => {
                let text = std::str::from_utf8(body)?;
                let head = text.lines().next().unwrap_or("").to_ascii_lowercase();
                if !head.contains("ra") || !head.contains("dec") {
                    let snippet: String = text.chars().take(160).collect();
                    return Err(anyhow!("Unexpected ESA TAP CSV: {}", snippet));
                }
                Ok(text.lines().skip(1).filter(|l| !l.trim().is_empty()).count())
            }
            TapFormat::Fits => Ok(FitsTable::parse(body)?.rows),
        }
    }
}

fn client() -> Result<&'static Client> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let built = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .pool_max_idle_per_host(8)
        .pool_idle_timeout(Duration::from_secs(20))
        .tcp_keepalive(Duration::from_secs(20))
        .user_agent("RomanStarMapExplorer/0.2")
        .build()?;
    Ok(CLIENT.get_or_init(|| built))
}

/// Send `build()` and re-send it after each [`HEDGE_AFTER`] delay (or right after a transport error)
/// until one attempt answers. Answers that lose the race are handed to `discard`.
fn send_hedged(
    build: impl Fn() -> Result<RequestBuilder>,
    discard: impl Fn(Response) + Clone + Send + 'static,
) -> Result<Response> {
    // Rendezvous channel: a send only succeeds if the answer was really taken, so every losing
    // response is guaranteed to reach `discard`.
    let (tx, rx) = bounded::<reqwest::Result<Response>>(0);
    let launch = |rb: RequestBuilder| {
        let (tx, discard) = (tx.clone(), discard.clone());
        std::thread::spawn(move || {
            if let Err(lost) = tx.send(rb.send()) {
                if let Ok(resp) = lost.into_inner() {
                    discard(resp);
                }
            }
        });
    };

    launch(build()?);
    let mut outstanding = 1usize;
    let mut hedges = HEDGE_AFTER.iter();
    let mut next_hedge = hedges.next();
    loop {
        let wait = next_hedge.copied().unwrap_or(DOWNLOAD_TIMEOUT);
        let failure = match rx.recv_timeout(wait) {
            Ok(Ok(resp)) => return Ok(resp),
            Ok(Err(e)) => {
                outstanding -= 1;
                Some(anyhow::Error::from(e))
            }
            Err(RecvTimeoutError::Timeout) if next_hedge.is_none() => {
                return Err(anyhow!("ESA TAP request got no answer"));
            }
            Err(_) => None,
        };
        if next_hedge.is_some() {
            launch(build()?);
            outstanding += 1;
            next_hedge = hedges.next();
        } else if let (0, Some(e)) = (outstanding, failure) {
            return Err(e);
        }
    }
}

fn with_cookie(rb: RequestBuilder, cookie: &Option<String>) -> RequestBuilder {
    match cookie {
        Some(c) => rb.header(COOKIE, c.as_str()),
        None => rb,
    }
}

fn job_url_of(resp: &Response) -> Option<String> {
    let url = resp.headers().get(LOCATION)?.to_str().ok()?;
    Some(url.trim_end_matches('/').to_string())
}

fn delete_job(url: &str, cookie: &Option<String>) {
    if let Ok(c) = client() {
        let _ = with_cookie(c.delete(url), cookie).timeout(SHORT_TIMEOUT).send();
    }
}

/// Create a pending (not yet running) job.
fn create_job(
    adql: &str,
    maxrec: usize,
    format: TapFormat,
    cookie: &Option<String>,
) -> Result<Response> {
    let maxrec = maxrec.to_string();
    let owner = cookie.clone();
    send_hedged(
        || {
            let rb = client()?.post(ESA_TAP_ASYNC_URL).timeout(SHORT_TIMEOUT).form(&[
                ("REQUEST", "doQuery"),
                ("LANG", "ADQL"),
                ("FORMAT", format.param()),
                ("MAXREC", maxrec.as_str()),
                ("QUERY", adql),
            ]);
            Ok(with_cookie(rb, cookie))
        },
        move |duplicate| {
            if let Some(url) = job_url_of(&duplicate) {
                delete_job(&url, &owner);
            }
        },
    )
}

/// Queries the archive executes for us at the same time: 5 when signed in, 4 when anonymous.
pub fn execution_slots() -> usize {
    if esa_signed_in_user().is_some() {
        5
    } else {
        4
    }
}

/// Held while one of our queries executes on the archive.
struct ExecutionSlot;

static EXECUTING: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

impl ExecutionSlot {
    fn wait() -> Self {
        let mut executing = EXECUTING.0.lock().unwrap();
        while *executing >= execution_slots() {
            executing = EXECUTING.1.wait(executing).unwrap();
        }
        *executing += 1;
        Self
    }
}

impl Drop for ExecutionSlot {
    fn drop(&mut self) {
        *EXECUTING.0.lock().unwrap() -= 1;
        EXECUTING.1.notify_one();
    }
}

/// Run one query through `TAP/async` and return the validated result body and its row count.
/// `max_wait` limits how long the archive may take to execute it.
pub fn run_async_query(
    label: &str,
    adql: &str,
    maxrec: usize,
    format: TapFormat,
    max_wait: Duration,
) -> Result<(Vec<u8>, usize)> {
    let auth = esa_signed_in_user().unwrap_or_else(|| "anon".to_string());
    let mut t = TapTimings::default();
    let start = Instant::now();
    let outcome = run_phases(adql, maxrec, format, max_wait, &mut t);
    t.total_s = start.elapsed().as_secs_f64();
    let status = match &outcome {
        Ok((body, rows)) => {
            t.bytes = body.len();
            t.rows = *rows;
            "OK".to_string()
        }
        Err(e) => format!("ERR({})", e),
    };
    append_tap_query_log(label, &status, &auth, &t, adql);
    outcome
}

fn run_phases(
    adql: &str,
    maxrec: usize,
    format: TapFormat,
    max_wait: Duration,
    t: &mut TapTimings,
) -> Result<(Vec<u8>, usize)> {
    let submit_start = Instant::now();
    let mut cookie = get_esa_session_cookie(false);
    let mut resp = create_job(adql, maxrec, format, &cookie)?;
    if matches!(resp.status(), StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) && cookie.is_some()
    {
        cookie = get_esa_session_cookie(true);
        resp = create_job(adql, maxrec, format, &cookie)?;
    }
    let status = resp.status();
    let job_url = match job_url_of(&resp) {
        Some(url) if status == StatusCode::SEE_OTHER || status.is_success() => url,
        _ => return Err(anyhow!("ESA TAP/async submit returned HTTP {}", status)),
    };
    drop(resp);
    t.submit_s = submit_start.elapsed().as_secs_f64();

    let result = run_created_job(&job_url, format, max_wait, &cookie, t);
    // Always release the server-side job, off this thread: nothing waits for the answer.
    std::thread::spawn(move || delete_job(&job_url, &cookie));
    result
}

/// ESA stopped a query, usually because it ran for longer than about a minute.
#[derive(Debug)]
pub struct Aborted(String);

impl std::fmt::Display for Aborted {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "ESA TAP/async ABORTED: {}", self.0)
    }
}

impl std::error::Error for Aborted {}

/// What an error document says, without its XML tags.
fn error_text(xml: &str) -> String {
    let text = xml.split('<').filter_map(|part| part.split_once('>')).map(|(_, text)| text.trim());
    let text: Vec<&str> = text.filter(|text| !text.is_empty()).collect();
    let text = match text.is_empty() {
        true if xml.contains('<') || xml.trim().is_empty() => "no reason given".to_string(),
        true => xml.trim().to_string(),
        false => text.join(" "),
    };
    text.chars().take(180).collect()
}

fn run_created_job(
    job_url: &str,
    format: TapFormat,
    max_wait: Duration,
    cookie: &Option<String>,
    t: &mut TapTimings,
) -> Result<(Vec<u8>, usize)> {
    let phase_url = format!("{}/phase", job_url);
    let http = client()?;
    let get = |url: &str, timeout: Duration| {
        send_hedged(
            || Ok(with_cookie(http.get(url).timeout(timeout), cookie)),
            |_| {},
        )
    };

    let created = Instant::now();
    let slot = ExecutionSlot::wait();
    let slot_free = Instant::now();
    t.slot_s = (slot_free - created).as_secs_f64();
    // Starting a job twice is harmless: it is already running or done by then.
    let started = send_hedged(
        || {
            let rb = http.post(&phase_url).timeout(SHORT_TIMEOUT).form(&[("PHASE", "RUN")]);
            Ok(with_cookie(rb, cookie))
        },
        |_| {},
    )?;
    if started.status().is_client_error() || started.status().is_server_error() {
        return Err(anyhow!("ESA TAP/async start returned HTTP {}", started.status()));
    }
    let submitted = Instant::now();
    t.submit_s += (submitted - slot_free).as_secs_f64();

    // The fastest useful queries finish in about 1.3 s.
    let mut pause = Duration::from_millis(500);
    let mut executing_since: Option<Instant> = None;
    loop {
        std::thread::sleep(pause);
        pause = if t.polls == 0 {
            Duration::from_millis(300)
        } else {
            pause.mul_f64(1.15).min(Duration::from_millis(800))
        };
        if submitted.elapsed() > max_wait {
            return Err(anyhow!("ESA TAP/async timed out after {}s", max_wait.as_secs()));
        }
        t.polls += 1;
        let phase = match get(&phase_url, SHORT_TIMEOUT) {
            Ok(r) if r.status().is_success() => r.text().unwrap_or_default(),
            _ => continue,
        };
        match phase.trim() {
            "EXECUTING" => {
                executing_since.get_or_insert_with(Instant::now);
            }
            "COMPLETED" => break,
            failed @ ("ERROR" | "ABORTED") => {
                let detail = get(&format!("{}/error", job_url), SHORT_TIMEOUT)
                    .and_then(|r| Ok(r.text()?))
                    .unwrap_or_default();
                let detail = error_text(&detail);
                if failed == "ABORTED" {
                    return Err(Aborted(detail).into());
                }
                return Err(anyhow!("ESA TAP/async {}: {}", failed, detail));
            }
            _ => {}
        }
    }
    let completed = Instant::now();
    let exec_from = executing_since.unwrap_or(submitted);
    t.queued_s = (exec_from - submitted).as_secs_f64();
    t.exec_s = (completed - exec_from).as_secs_f64();
    drop(slot);

    let result_url = format!("{}/results/result", job_url);
    let mut last_err = anyhow!("ESA TAP/async result was not downloaded");
    for _ in 0..DOWNLOAD_ATTEMPTS {
        let attempt = get(&result_url, DOWNLOAD_TIMEOUT).and_then(|r| {
            if !r.status().is_success() {
                return Err(anyhow!("ESA TAP/async result returned HTTP {}", r.status()));
            }
            let body = r.bytes()?.to_vec();
            let rows = format.validate(&body)?;
            Ok((body, rows))
        });
        match attempt {
            Ok(done) => {
                t.dl_s = completed.elapsed().as_secs_f64();
                return Ok(done);
            }
            Err(e) => last_err = e,
        }
    }
    t.dl_s = completed.elapsed().as_secs_f64();
    Err(last_err)
}

// =========================================================================
// FITS BINARY TABLE
// =========================================================================

const FITS_BLOCK: usize = 2880;
const FITS_CARD: usize = 80;

struct FitsColumn {
    name: String,
    code: u8,
    offset: usize,
}

/// View of the first `BINTABLE` extension of a FITS file with scalar columns.
struct FitsTable<'a> {
    columns: Vec<FitsColumn>,
    row_bytes: usize,
    rows: usize,
    data: &'a [u8],
}

fn fits_header(bytes: &[u8], mut at: usize) -> Result<(Vec<(String, String)>, usize)> {
    let mut cards = Vec::new();
    loop {
        let block = bytes
            .get(at..at + FITS_BLOCK)
            .ok_or_else(|| anyhow!("Truncated FITS header"))?;
        at += FITS_BLOCK;
        for card in block.chunks_exact(FITS_CARD) {
            let key = String::from_utf8_lossy(&card[..8]).trim().to_string();
            if key == "END" {
                return Ok((cards, at));
            }
            if &card[8..10] != b"= " {
                continue;
            }
            let raw = String::from_utf8_lossy(&card[10..]);
            let raw = raw.trim_start();
            let value = match raw.strip_prefix('\'') {
                Some(quoted) => quoted.split('\'').next().unwrap_or(""),
                None => raw.split('/').next().unwrap_or(""),
            };
            cards.push((key, value.trim().to_string()));
        }
    }
}

impl<'a> FitsTable<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        if !bytes.starts_with(b"SIMPLE  =") {
            let snippet: String = String::from_utf8_lossy(&bytes[..bytes.len().min(160)]).into();
            return Err(anyhow!("Not a FITS file: {}", snippet));
        }
        let (_, table_at) = fits_header(bytes, 0)?;
        let (cards, data_at) = fits_header(bytes, table_at)?;
        let text = |key: &str| cards.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        let number = |key: &str| -> Result<usize> {
            text(key)
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| anyhow!("FITS table has no valid {}", key))
        };
        if text("XTENSION") != Some("BINTABLE") {
            return Err(anyhow!("FITS result has no binary table"));
        }
        let (row_bytes, rows) = (number("NAXIS1")?, number("NAXIS2")?);
        let mut columns = Vec::new();
        let mut offset = 0usize;
        for i in 1..=number("TFIELDS")? {
            let form = text(&format!("TFORM{}", i)).unwrap_or("");
            let code = *form.as_bytes().last().unwrap_or(&b'?');
            let repeat = &form[..form.len().saturating_sub(1)];
            let width = match code {
                b'K' | b'D' => 8,
                b'J' | b'E' => 4,
                _ => return Err(anyhow!("Unsupported FITS column format '{}'", form)),
            };
            if !matches!(repeat, "" | "1") {
                return Err(anyhow!("Unsupported FITS column format '{}'", form));
            }
            columns.push(FitsColumn {
                name: text(&format!("TTYPE{}", i)).unwrap_or("").to_ascii_lowercase(),
                code,
                offset,
            });
            offset += width;
        }
        if offset != row_bytes {
            return Err(anyhow!("FITS columns span {} bytes, rows have {}", offset, row_bytes));
        }
        let data = bytes
            .get(data_at..data_at + rows * row_bytes)
            .ok_or_else(|| anyhow!("Truncated FITS table ({} rows expected)", rows))?;
        Ok(Self { columns, row_bytes, rows, data })
    }

    /// Byte offset of column `name`, which must hold the FITS type `code`.
    fn offset_of(&self, name: &str, code: u8) -> Result<usize> {
        self.columns
            .iter()
            .find(|c| c.name == name && c.code == code)
            .map(|c| c.offset)
            .ok_or_else(|| anyhow!("FITS result has no {}-type column '{}'", code as char, name))
    }
}

/// One `gaia_source` row with the archive's exact column types. NULL reals are `NaN`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GaiaRow {
    pub source_id: u64,
    pub ra: f64,
    pub dec: f64,
    pub parallax: f64,
    pub parallax_error: f32,
    pub g_mag: f32,
    pub bp_rp: f32,
}

pub fn parse_gaia_fits(bytes: &[u8]) -> Result<Vec<GaiaRow>> {
    let table = FitsTable::parse(bytes)?;
    if table.rows == 0 {
        return Ok(Vec::new());
    }
    let id = table.offset_of("source_id", b'K')?;
    let ra = table.offset_of("ra", b'D')?;
    let dec = table.offset_of("dec", b'D')?;
    let plx = table.offset_of("parallax", b'D')?;
    let err = table.offset_of("parallax_error", b'E')?;
    let g = table.offset_of("phot_g_mean_mag", b'E')?;
    let col = table.offset_of("bp_rp", b'E')?;
    let b8 = |row: &[u8], at: usize| -> [u8; 8] { row[at..at + 8].try_into().unwrap() };
    let b4 = |row: &[u8], at: usize| -> [u8; 4] { row[at..at + 4].try_into().unwrap() };
    Ok(table
        .data
        .chunks_exact(table.row_bytes)
        .map(|row| GaiaRow {
            source_id: u64::from_be_bytes(b8(row, id)),
            ra: f64::from_be_bytes(b8(row, ra)),
            dec: f64::from_be_bytes(b8(row, dec)),
            parallax: f64::from_be_bytes(b8(row, plx)),
            parallax_error: f32::from_be_bytes(b4(row, err)),
            g_mag: f32::from_be_bytes(b4(row, g)),
            bp_rp: f32::from_be_bytes(b4(row, col)),
        })
        .collect())
}

/// Encode rows the way the archive does, for tests.
#[cfg(test)]
pub fn encode_gaia_fits(rows: &[GaiaRow]) -> Vec<u8> {
    fn header(cards: &[String]) -> Vec<u8> {
        let mut out = Vec::new();
        for c in cards.iter().map(|s| s.as_str()).chain(["END"]) {
            out.extend_from_slice(format!("{:<80}", c).as_bytes());
        }
        out.resize(out.len().div_ceil(FITS_BLOCK) * FITS_BLOCK, b' ');
        out
    }
    let cols = [
        ("source_id", "K"),
        ("ra", "D"),
        ("dec", "D"),
        ("parallax", "D"),
        ("parallax_error", "E"),
        ("phot_g_mean_mag", "E"),
        ("bp_rp", "E"),
    ];
    let mut out = header(&["SIMPLE  =                    T / conforms to FITS".to_string()]);
    let mut cards = vec![
        "XTENSION= 'BINTABLE'           / binary table".to_string(),
        "NAXIS1  =                   44 / width of table in bytes".to_string(),
        format!("NAXIS2  = {:>20} / number of rows", rows.len()),
        "TFIELDS =                    7 / number of columns".to_string(),
    ];
    for (i, (name, form)) in cols.iter().enumerate() {
        cards.push(format!("TTYPE{:<3}= '{}'", i + 1, name));
        cards.push(format!("TFORM{:<3}= '{}'", i + 1, form));
    }
    out.extend(header(&cards));
    for r in rows {
        out.extend_from_slice(&r.source_id.to_be_bytes());
        for v in [r.ra, r.dec, r.parallax] {
            out.extend_from_slice(&v.to_be_bytes());
        }
        for v in [r.parallax_error, r.g_mag, r.bp_rp] {
            out.extend_from_slice(&v.to_be_bytes());
        }
    }
    out.resize(out.len().div_ceil(FITS_BLOCK) * FITS_BLOCK, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: u64) -> GaiaRow {
        GaiaRow {
            source_id: id,
            ra: 268.463_123_456_789_01,
            dec: -34.793,
            parallax: 3.571_234_567_890_1,
            parallax_error: 0.04,
            g_mag: 11.25,
            bp_rp: 0.7,
        }
    }

    #[test]
    fn test_error_text_leaves_out_xml() {
        let xml = "<?xml version=\"1.0\"?>\n<uws:errorSummary a=\"b\"><uws:message>Too slow</uws:message>";
        assert_eq!(error_text(xml), "Too slow");
        assert_eq!(error_text("<uws:errorSummary/>"), "no reason given");
        assert_eq!(error_text(" plain "), "plain");
    }

    #[test]
    fn test_fits_round_trip_is_bit_exact_and_keeps_nulls() {
        let mut rows: Vec<GaiaRow> = (0..200).map(|i| row(4_039_978_718_000_000 + i)).collect();
        rows[7].bp_rp = f32::NAN;
        let parsed = parse_gaia_fits(&encode_gaia_fits(&rows)).unwrap();
        assert_eq!(parsed.len(), rows.len());
        assert!(parsed[7].bp_rp.is_nan());
        assert_eq!(parsed[8], rows[8]);
        assert_eq!(parsed[199], rows[199]);
        assert!(parse_gaia_fits(&encode_gaia_fits(&[])).unwrap().is_empty());
    }

    #[test]
    fn test_truncated_fits_and_error_pages_are_rejected() {
        let full = encode_gaia_fits(&[row(1); 200]);
        assert_eq!(TapFormat::Fits.validate(&full).unwrap(), 200);
        assert!(TapFormat::Fits.validate(&full[..full.len() - 2 * FITS_BLOCK]).is_err());
        assert!(TapFormat::Fits.validate(&full[..FITS_BLOCK + 100]).is_err());
        assert!(TapFormat::Fits.validate(b"<html>503</html>").is_err());
        assert!(TapFormat::Csv.validate(b"<html>503</html>").is_err());
        assert_eq!(TapFormat::Csv.validate(b"source_id,ra,dec\n1,2,3\n").unwrap(), 1);
    }
}
