//! Fetches and caches per-region distance estimates from Bailer-Jones & Malhan's Gaia DR4
//! distance and transverse velocity catalogue (`gdr4distvel.main` at GAVO `dc.g-vo.org`).
//!
//! `gdr4distvel` is distributed separately from ESA's DR4 CDN. Here we query it per unique
//! HEALPix region `(order, ipix)` over GAVO's TAP service and store a compact zstd-compressed
//! sidecar file (`region_o{order}_p{ipix}.distvel`) alongside, but separate from, `gaia-columns`.
//! Both streams are sorted by `source_id`, so joining them during `chunks` or analysis is a
//! single linear merge.

use crate::model::Row;
use crate::sky::id_range;
use crate::source_cdn::SkyFile;
use anyhow::{anyhow, ensure, Context, Result};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

const GAVO_TAP_SYNC: &str = "https://dc.g-vo.org/tap/sync";
const MAGIC: &[u8; 4] = b"DV01";
/// GAVO TAP hard limit is 16,000,000 rows. Stay comfortably below it and bisect if ever reached.
const MAXREC: usize = 10_000_000;

/// One row from `gdr4distvel.main`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DistVel {
    /// Median of the geometric distance posterior (pc). NaN if NULL.
    pub r_med_geo: f32,
    /// Median of the kinegeometric distance posterior (pc). NaN if NULL.
    pub r_med_kinegeo: f32,
    /// Processing flag `1ABCD` (0 if NULL). See GAVO `tableinfo/gdr4distvel.main#note-f`.
    pub flag: u16,
}

impl DistVel {
    /// Problem digit `D` of the kinegeometric posterior (0 = no problem identified).
    #[allow(dead_code)]
    #[inline]
    pub fn kinegeo_problem(self) -> u8 {
        if self.flag >= 10_000 {
            (self.flag % 10) as u8
        } else {
            255
        }
    }
}

/// A sorted in-memory table of `gdr4distvel` entries for one HEALPix region.
#[derive(Debug, Default)]
pub struct DistVelTable {
    pub ids: Vec<u64>,
    pub vals: Vec<DistVel>,
}

impl DistVelTable {
    /// Merge-join onto a slice of `Row`s sorted by `source_id`.
    /// Returns the number of rows that matched an entry in this table.
    pub fn attach(&self, rows: &mut [Row]) -> usize {
        if rows.is_empty() || self.ids.is_empty() {
            return 0;
        }
        let mut j = self.ids.partition_point(|&id| id < rows[0].source_id);
        let mut matched = 0usize;
        for r in rows.iter_mut() {
            while j < self.ids.len() && self.ids[j] < r.source_id {
                j += 1;
            }
            if j < self.ids.len() && self.ids[j] == r.source_id {
                let v = self.vals[j];
                r.r_med_geo = v.r_med_geo;
                r.r_med_kinegeo = v.r_med_kinegeo;
                r.distvel_flag = v.flag;
                matched += 1;
                j += 1;
            }
        }
        matched
    }
}

/// Unique HEALPix regions covering `files`, sorted by `(order, ipix)`.
pub fn unique_regions(files: &[SkyFile]) -> Vec<(u8, u64)> {
    let set: BTreeSet<(u8, u64)> = files.iter().map(|f| (f.order, f.ipix)).collect();
    set.into_iter().collect()
}

pub fn cached_path(dir: &Path, order: u8, ipix: u64) -> PathBuf {
    dir.join(format!("region_o{order}_p{ipix}.distvel"))
}

pub fn client() -> Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(300))
        .user_agent("star-map-dr4-store/0.1 (gdr4distvel prototype)")
        .build()?)
}

#[derive(Debug, Default, Clone, Copy)]
pub struct FetchStats {
    pub rows: u64,
    pub bytes_on_disk: u64,
    pub requests: u64,
}

/// Downloads `gdr4distvel.main` for one HEALPix region and saves its sidecar cache file.
pub fn fetch_region(
    client: &reqwest::blocking::Client,
    dir: &Path,
    order: u8,
    ipix: u64,
) -> Result<FetchStats> {
    let (lo, hi) = id_range(order, ipix);
    let mut entries = Vec::new();
    let mut requests = 0u64;
    fetch_range(client, lo, hi, &mut entries, &mut requests)?;
    entries.sort_unstable_by_key(|e| e.0);
    entries.dedup_by_key(|e| e.0);
    let path = cached_path(dir, order, ipix);
    let bytes_on_disk = write_sidecar(&path, lo, hi, &entries)?;
    Ok(FetchStats {
        rows: entries.len() as u64,
        bytes_on_disk,
        requests,
    })
}

fn fetch_range(
    client: &reqwest::blocking::Client,
    lo: u64,
    hi: u64,
    out: &mut Vec<(u64, DistVel)>,
    requests: &mut u64,
) -> Result<()> {
    let query = format!(
        "SELECT source_id, r_med_geo, r_med_kinegeo, flag \
         FROM gdr4distvel.main \
         WHERE source_id >= {lo} AND source_id <= {hi}"
    );
    let before = out.len();
    let mut last_err = anyhow!("no attempt");
    for attempt in 0..4u64 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_secs(1 << attempt));
        }
        out.truncate(before);
        *requests += 1;
        let resp = client
            .post(GAVO_TAP_SYNC)
            .form(&[
                ("REQUEST", "doQuery"),
                ("LANG", "ADQL"),
                ("FORMAT", "csv"),
                ("MAXREC", &MAXREC.to_string()),
                ("QUERY", query.as_str()),
            ])
            .send();
        match resp {
            Ok(r) if r.status().is_success() => {
                match parse_csv(BufReader::new(r), out) {
                    Ok(count) => {
                        if count >= MAXREC && lo < hi {
                            out.truncate(before);
                            let mid = lo + (hi - lo) / 2;
                            fetch_range(client, lo, mid, out, requests)?;
                            fetch_range(client, mid + 1, hi, out, requests)?;
                        }
                        return Ok(());
                    }
                    Err(e) => last_err = e,
                }
            }
            Ok(r) => {
                let status = r.status();
                let body = r.text().unwrap_or_default();
                let snippet: String = body.chars().take(240).collect();
                last_err = anyhow!("GAVO TAP HTTP {status}: {snippet}");
            }
            Err(e) => last_err = e.into(),
        }
    }
    Err(last_err).with_context(|| format!("fetching gdr4distvel range {lo}..={hi}"))
}

fn parse_f32_opt(s: &str) -> Result<f32> {
    if s.is_empty() {
        Ok(f32::NAN)
    } else {
        Ok(s.parse::<f32>()?)
    }
}

fn parse_csv(mut reader: impl BufRead, out: &mut Vec<(u64, DistVel)>) -> Result<usize> {
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    ensure!(n > 0, "empty TAP response");
    let header = line.trim();
    ensure!(
        header == "source_id,r_med_geo,r_med_kinegeo,flag",
        "unexpected TAP CSV header: {header:?}"
    );
    let mut count = 0usize;
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let s = line.trim();
        if s.is_empty() {
            continue;
        }
        let mut cols = s.split(',');
        let id: u64 = cols
            .next()
            .context("missing source_id")?
            .parse()
            .with_context(|| format!("bad source_id in {s:?}"))?;
        let geo = parse_f32_opt(cols.next().context("missing r_med_geo")?)?;
        let kine = parse_f32_opt(cols.next().context("missing r_med_kinegeo")?)?;
        let flag_str = cols.next().context("missing flag")?;
        let flag: u16 = if flag_str.is_empty() {
            0
        } else {
            flag_str.parse()?
        };
        out.push((
            id,
            DistVel {
                r_med_geo: geo,
                r_med_kinegeo: kine,
                flag,
            },
        ));
        count += 1;
    }
    Ok(count)
}

fn write_sidecar(path: &Path, lo: u64, hi: u64, entries: &[(u64, DistVel)]) -> Result<u64> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let n = entries.len();
    let mut raw = Vec::with_capacity(n * 18);
    let mut prev = 0u64;
    for &(id, _) in entries {
        raw.extend_from_slice(&(id - prev).to_le_bytes());
        prev = id;
    }
    for &(_, v) in entries {
        raw.extend_from_slice(&v.r_med_geo.to_le_bytes());
    }
    for &(_, v) in entries {
        raw.extend_from_slice(&v.r_med_kinegeo.to_le_bytes());
    }
    for &(_, v) in entries {
        raw.extend_from_slice(&v.flag.to_le_bytes());
    }
    let compressed = zstd::bulk::compress(&raw, 3)?;

    let part = path.with_extension("distvel.part");
    let mut f = std::fs::File::create(&part)?;
    f.write_all(MAGIC)?;
    f.write_all(&(n as u64).to_le_bytes())?;
    f.write_all(&lo.to_le_bytes())?;
    f.write_all(&hi.to_le_bytes())?;
    f.write_all(&compressed)?;
    f.flush()?;
    drop(f);
    std::fs::rename(&part, path)?;
    Ok(28 + compressed.len() as u64)
}

pub fn load_region(dir: &Path, order: u8, ipix: u64) -> Result<DistVelTable> {
    let path = cached_path(dir, order, ipix);
    let bytes = std::fs::read(&path)
        .with_context(|| format!("missing distvel cache file {:?}: run `fetch-distvel` first", path))?;
    ensure!(bytes.len() >= 28 && &bytes[..4] == MAGIC, "{path:?} is not a DV01 file");
    let n = u64::from_le_bytes(bytes[4..12].try_into().unwrap()) as usize;
    let lo = u64::from_le_bytes(bytes[12..20].try_into().unwrap());
    let hi = u64::from_le_bytes(bytes[20..28].try_into().unwrap());
    ensure!(
        (lo, hi) == id_range(order, ipix),
        "{path:?} has range {lo}..={hi}, expected {:?}",
        id_range(order, ipix)
    );
    let raw = zstd::bulk::decompress(&bytes[28..], n * 18)?;
    ensure!(raw.len() == n * 18, "{path:?} decompressed to wrong length");
    let (id_bytes, rest) = raw.split_at(n * 8);
    let (geo_bytes, rest) = rest.split_at(n * 4);
    let (kine_bytes, flag_bytes) = rest.split_at(n * 4);

    let mut ids = Vec::with_capacity(n);
    let mut prev = 0u64;
    for chunk in id_bytes.chunks_exact(8) {
        prev += u64::from_le_bytes(chunk.try_into().unwrap());
        ids.push(prev);
    }
    let vals = (0..n)
        .map(|i| DistVel {
            r_med_geo: f32::from_le_bytes(geo_bytes[4 * i..4 * i + 4].try_into().unwrap()),
            r_med_kinegeo: f32::from_le_bytes(kine_bytes[4 * i..4 * i + 4].try_into().unwrap()),
            flag: u16::from_le_bytes(flag_bytes[2 * i..2 * i + 2].try_into().unwrap()),
        })
        .collect();
    Ok(DistVelTable { ids, vals })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_and_sidecar_round_trip() {
        let csv = "\
source_id,r_med_geo,r_med_kinegeo,flag
100,123.5,120.25,13030
250,450.0,,13004
900,,,
";
        let mut entries = Vec::new();
        assert_eq!(parse_csv(csv.as_bytes(), &mut entries).unwrap(), 3);
        assert_eq!(entries[0].0, 100);
        assert_eq!(entries[0].1.r_med_geo, 123.5);
        assert_eq!(entries[0].1.r_med_kinegeo, 120.25);
        assert_eq!(entries[0].1.flag, 13030);
        assert_eq!(entries[0].1.kinegeo_problem(), 0);
        assert!(entries[1].1.r_med_kinegeo.is_nan());
        assert_eq!(entries[1].1.kinegeo_problem(), 4);
        assert!(entries[2].1.r_med_geo.is_nan());
        assert_eq!(entries[2].1.flag, 0);

        let dir = std::env::temp_dir().join("dr4_store_distvel_test");
        let _ = std::fs::remove_dir_all(&dir);
        let (lo, hi) = id_range(3, 0);
        let path = cached_path(&dir, 3, 0);
        write_sidecar(&path, lo, hi, &entries).unwrap();
        let table = load_region(&dir, 3, 0).unwrap();
        assert_eq!(table.ids, vec![100, 250, 900]);
        assert_eq!(table.vals[0], entries[0].1);
        assert!(table.vals[1].r_med_kinegeo.is_nan());
        assert_eq!(table.vals[1].flag, 13004);
        assert_eq!(table.vals[2].flag, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
