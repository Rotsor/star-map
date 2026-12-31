//! Reads chosen columns and `source_id` ranges straight out of ESA's DR4 Parquet files with HTTP range
//! requests. The needed columns of whole files can be kept in a folder, and are then read from there.
//!
//! The files tile the sky in HEALPix regions, are sorted by `source_id`, and store every column in
//! pages of 20,000 stars that can be fetched and decoded one by one.

use super::id_range;
use crate::star::{Origin, RawStar, COLUMNS, ORIGIN_COLUMN};
use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use parquet::column::reader::{get_typed_column_reader, ColumnReader};
use parquet::data_type::{BoolType, ByteArray, ByteArrayType, DataType, DoubleType, FloatType, Int32Type, Int64Type};
use parquet::errors::ParquetError;
use parquet::file::page_index::column_index::ColumnIndexMetaData;
use parquet::file::reader::{ChunkReader, FileReader, Length, SerializedFileReader};
use parquet::file::serialized_reader::ReadOptionsBuilder;
use parquet::record::Field;
use parquet::schema::types::Type;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const BASE: &str = "https://cdn.gea.esac.esa.int/Gaia/gdr4/GaiaSource/";
/// Holds the footer and the page indexes in nearly every file.
const TAIL_BYTES: u64 = 768 * 1024;
const PARALLEL_RANGES: usize = 5;

#[derive(Debug, Clone)]
pub struct SkyFile {
    pub path: String,
    pub bytes: u64,
    pub order: u8,
    pub ipix: u64,
}

pub fn client() -> Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(120))
        .build()?)
}

/// List of all files, downloaded once (about 200 KB).
pub fn catalog(client: &reqwest::blocking::Client, cache: &Path) -> Result<Vec<SkyFile>> {
    let local = cache.join("_data_file_sizes.txt");
    let text = match std::fs::read_to_string(&local) {
        Ok(t) => t,
        Err(_) => {
            let t = client
                .get(format!("{BASE}_data_file_sizes.txt"))
                .send()?
                .error_for_status()?
                .text()?;
            std::fs::create_dir_all(cache)?;
            std::fs::write(&local, &t)?;
            t
        }
    };
    let mut out = Vec::new();
    for line in text.lines().filter(|l| l.contains(".parquet")) {
        let mut it = line.split_whitespace();
        let (path, bytes) = (it.next().unwrap(), it.next().context("file size")?.parse()?);
        let path = path.trim_start_matches("./").to_string();
        // `region=A1311`: base pixel in hex, then one base-4 digit per order.
        let region = path
            .split("region=")
            .nth(1)
            .and_then(|r| r.split('/').next())
            .context("region")?;
        let ipix = u64::from_str_radix(&region[..1], 16)?;
        let ipix = region[1..]
            .bytes()
            .fold(ipix, |p, d| p * 4 + (d - b'0') as u64);
        let order = region.len() as u8 - 1;
        out.push(SkyFile {
            path,
            bytes,
            order,
            ipix,
        });
    }
    let sphere: f64 = {
        let mut regions: Vec<_> = out.iter().map(|f| (f.order, f.ipix)).collect();
        regions.sort_unstable();
        regions.dedup();
        regions
            .iter()
            .map(|r| 0.25f64.powi(r.0 as i32) / 12.0)
            .sum()
    };
    anyhow::ensure!(
        (sphere - 1.0).abs() < 1e-9,
        "files cover {sphere} of the sky"
    );
    Ok(out)
}

struct Shared {
    client: reqwest::blocking::Client,
    url: String,
    len: u64,
    chunks: Mutex<Vec<(u64, Bytes)>>,
    requests: AtomicU64,
    bytes: AtomicU64,
}

/// Where a file's columns are kept.
pub fn cached_path(cache: &Path, file: &SkyFile) -> PathBuf {
    cache.join(format!("{}.columns", file.path.rsplit('/').next().unwrap()))
}

fn column_numbers(reader: &SerializedFileReader<Remote>) -> Result<Vec<usize>> {
    let schema = reader.metadata().file_metadata().schema_descr();
    COLUMNS
        .iter()
        .map(|name| {
            schema
                .columns()
                .iter()
                .position(|c| c.name() == *name)
                .with_context(|| format!("column {name}"))
        })
        .collect()
}

/// Downloads the needed columns of a file, exactly as published, and saves them. Returns the bytes.
///
/// Format: u32 length of a JSON header, the header (columns, length of the original file, position
/// and length of each part in it), then the parts.
pub fn fetch(client: &reqwest::blocking::Client, file: &SkyFile, cache: &Path) -> Result<u64> {
    let remote = Remote::open(client, format!("{BASE}{}", file.path))?;
    anyhow::ensure!(remote.0.len == file.bytes, "ESA's file has another size than listed");
    let reader = SerializedFileReader::new(remote.clone())?;
    let mut parts = Vec::new();
    for g in reader.metadata().row_groups() {
        for &c in &column_numbers(&reader)? {
            let (start, len) = g.column(c).byte_range();
            parts.push((start, start + len));
        }
    }
    remote.prefetch(parts)?;
    let chunks = remote.0.chunks.lock().unwrap();
    let places: Vec<_> = chunks.iter().map(|(at, data)| (*at, data.len())).collect();
    let header = serde_json::to_vec(
        &serde_json::json!({"columns": COLUMNS, "file_bytes": remote.0.len, "parts": places}),
    )?;
    // Renamed when complete, so a file with the final name is always whole.
    let (to, part) = (cached_path(cache, file), cached_path(cache, file).with_extension("part"));
    let mut out = std::fs::File::create(&part)?;
    out.write_all(&(header.len() as u32).to_le_bytes())?;
    out.write_all(&header)?;
    for (_, data) in chunks.iter() {
        out.write_all(data)?;
    }
    drop(out);
    std::fs::rename(part, to)?;
    Ok(chunks.iter().map(|c| c.1.len() as u64).sum())
}

/// Where the origins of the stars of a file are kept: how many there are, then a compressed byte for each.
pub fn origins_path(cache: &Path, file: &SkyFile) -> PathBuf {
    cache.join(format!("{}.origins", file.path.rsplit('/').next().unwrap()))
}

/// Downloads where the numbers of each star are from, after [`fetch`]. Returns the bytes.
pub fn fetch_origins(client: &reqwest::blocking::Client, file: &SkyFile, cache: &Path) -> Result<u64> {
    // This already has the footer of the file.
    let remote = Remote::open_cached(client, format!("{BASE}{}", file.path), &cached_path(cache, file))?;
    let reader = SerializedFileReader::new(remote.clone())?;
    let column = origin_number(&reader)?;
    let ranges = reader.metadata().row_groups().iter().map(|g| {
        let (start, len) = g.column(column).byte_range();
        (start, start + len)
    });
    remote.prefetch(ranges.collect())?;
    let mut codes = Vec::new();
    for (g, meta) in reader.metadata().row_groups().iter().enumerate() {
        let origins = read_origins(reader.get_row_group(g)?.get_column_reader(column)?, 0, meta.num_rows() as usize)?;
        codes.extend(origins.iter().map(|&o| o as u8));
    }
    let data = [&(codes.len() as u32).to_le_bytes()[..], &zstd::bulk::compress(&codes, 9)?].concat();
    let (to, part) = (origins_path(cache, file), origins_path(cache, file).with_extension("origins-part"));
    std::fs::write(&part, data)?;
    std::fs::rename(part, to)?;
    Ok(remote.0.bytes.load(Relaxed))
}

fn load_origins(path: &Path, rows: usize) -> Result<Vec<Origin>> {
    let data = std::fs::read(path)?;
    let (count, data) = data.split_first_chunk::<4>().context("a file with origins is cut off")?;
    let codes = zstd::bulk::decompress(data, u32::from_le_bytes(*count) as usize)?;
    anyhow::ensure!(codes.len() == rows, "{path:?} has {} stars, not {rows}: delete it and fetch again", codes.len());
    codes.into_iter().map(|c| Origin::ALL.get(c as usize).copied().context("unknown origin")).collect()
}

fn origin_number(reader: &SerializedFileReader<Remote>) -> Result<usize> {
    let schema = reader.metadata().file_metadata().schema_descr();
    schema.columns().iter().position(|c| c.name() == ORIGIN_COLUMN).with_context(|| format!("column {ORIGIN_COLUMN}"))
}

fn read_origins(reader: ColumnReader, skip: usize, n: usize) -> Result<Vec<Origin>> {
    let names = read_column::<ByteArrayType>(reader, skip, n, ByteArray::from(""))?;
    let origin = |name: &ByteArray| {
        let name = name.as_utf8()?;
        Origin::parse(name).with_context(|| format!("unknown origin {name:?}"))
    };
    names.iter().map(origin).collect()
}

/// A file on the CDN. Ranges that were announced with `prefetch` are served from memory.
#[derive(Clone)]
struct Remote(Arc<Shared>);

impl Remote {
    fn open(client: &reqwest::blocking::Client, url: String) -> Result<Self> {
        let (start, len, data) = get_range(client, &url, &format!("bytes=-{TAIL_BYTES}"))?;
        Ok(Remote(Arc::new(Shared {
            client: client.clone(),
            url,
            len,
            requests: AtomicU64::new(1),
            bytes: AtomicU64::new(data.len() as u64),
            chunks: Mutex::new(vec![(start, data)]),
        })))
    }

    /// Reads a file saved by [`fetch`].
    fn open_cached(client: &reqwest::blocking::Client, url: String, path: &Path) -> Result<Self> {
        let mut f = std::fs::File::open(path)?;
        let mut n = [0; 4];
        f.read_exact(&mut n)?;
        let mut header = vec![0; u32::from_le_bytes(n) as usize];
        f.read_exact(&mut header)?;
        let header: serde_json::Value = serde_json::from_slice(&header)?;
        anyhow::ensure!(
            header["columns"] == serde_json::json!(COLUMNS),
            "{path:?} holds other columns: delete it and fetch again"
        );
        let mut data = Vec::new();
        f.read_to_end(&mut data)?;
        let (mut data, mut chunks) = (Bytes::from(data), Vec::new());
        for p in header["parts"].as_array().context("parts")? {
            let (at, len) = (p[0].as_u64().context("part")?, p[1].as_u64().context("part")?);
            anyhow::ensure!(len as usize <= data.len(), "{path:?} is cut off");
            chunks.push((at, data.split_to(len as usize)));
        }
        Ok(Remote(Arc::new(Shared {
            client: client.clone(),
            url,
            len: header["file_bytes"].as_u64().context("file_bytes")?,
            requests: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            chunks: Mutex::new(chunks),
        })))
    }

    fn fetch(&self, start: u64, end: u64) -> Result<()> {
        let (_, _, data) = get_range(
            &self.0.client,
            &self.0.url,
            &format!("bytes={start}-{}", end - 1),
        )?;
        anyhow::ensure!(data.len() as u64 == end - start, "short range");
        self.0.requests.fetch_add(1, Relaxed);
        self.0.bytes.fetch_add(data.len() as u64, Relaxed);
        self.0.chunks.lock().unwrap().push((start, data));
        Ok(())
    }

    fn prefetch(&self, ranges: Vec<(u64, u64)>) -> Result<()> {
        let queue = Mutex::new(ranges);
        std::thread::scope(|s| {
            let workers: Vec<_> = (0..PARALLEL_RANGES)
                .map(|_| {
                    s.spawn(|| -> Result<()> {
                        loop {
                            let next = queue.lock().unwrap().pop();
                            match next {
                                Some((a, b)) if self.cached(a, (b - a) as usize).is_none() => {
                                    self.fetch(a, b)?
                                }
                                Some(_) => {}
                                None => return Ok(()),
                            }
                        }
                    })
                })
                .collect();
            workers.into_iter().try_for_each(|w| w.join().unwrap())
        })
    }

    fn cached(&self, start: u64, len: usize) -> Option<Bytes> {
        self.0.chunks.lock().unwrap().iter().find_map(|(at, data)| {
            let from = start.checked_sub(*at)? as usize;
            (from + len <= data.len()).then(|| data.slice(from..from + len))
        })
    }

    /// Frees downloaded data that has been used. Data from the cache stays until the file is done.
    fn release_data(&self) {
        if self.0.requests.load(Relaxed) > 0 {
            self.0.chunks.lock().unwrap().truncate(1);
        }
    }
}

fn get_range(
    client: &reqwest::blocking::Client,
    url: &str,
    range: &str,
) -> Result<(u64, u64, Bytes)> {
    let mut last = anyhow!("no attempt");
    for attempt in 0..4u64 {
        std::thread::sleep(Duration::from_millis(500 * attempt * attempt));
        let got = client
            .get(url)
            .header("Range", range)
            .send()
            .and_then(|r| r.error_for_status())
            .and_then(|r| {
                let h = r
                    .headers()
                    .get("content-range")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                Ok((r.status(), h, r.bytes()?))
            });
        match got {
            Ok((status, Some(h), data)) if status.as_u16() == 206 => {
                // `bytes 100-199/5000`
                let (span, len) = h
                    .trim_start_matches("bytes ")
                    .split_once('/')
                    .context("content-range")?;
                return Ok((span.split('-').next().unwrap().parse()?, len.parse()?, data));
            }
            Ok((status, ..)) => last = anyhow!("{url}: no partial content (HTTP {status})"),
            Err(e) => last = e.into(),
        }
    }
    Err(last)
}

impl Length for Remote {
    fn len(&self) -> u64 {
        self.0.len
    }
}

impl ChunkReader for Remote {
    type T = std::io::Cursor<Bytes>;

    fn get_read(&self, start: u64) -> parquet::errors::Result<Self::T> {
        let len = (self.0.len - start).min(64 * 1024) as usize;
        Ok(std::io::Cursor::new(self.get_bytes(start, len)?))
    }

    fn get_bytes(&self, start: u64, length: usize) -> parquet::errors::Result<Bytes> {
        if let Some(b) = self.cached(start, length) {
            return Ok(b);
        }
        self.fetch(start, start + length as u64)
            .map_err(|e| ParquetError::General(e.to_string()))?;
        Ok(self.cached(start, length).unwrap())
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Cost {
    pub requests: u64,
    pub bytes: u64,
    /// Stars in the pages that had to be decoded.
    pub rows_read: u64,
}

fn read_column<T: DataType>(
    reader: ColumnReader,
    skip: usize,
    n: usize,
    null: T::T,
) -> Result<Vec<T::T>>
where
    T::T: Clone,
{
    let mut col = get_typed_column_reader::<T>(reader);
    anyhow::ensure!(col.skip_records(skip)? == skip, "skip past end");
    let (mut out, mut values, mut defs) = (Vec::with_capacity(n), Vec::new(), Vec::new());
    while out.len() < n {
        values.clear();
        defs.clear();
        let (records, _, _) =
            col.read_records(n - out.len(), Some(&mut defs), None, &mut values)?;
        anyhow::ensure!(records > 0, "column ended early");
        if defs.is_empty() {
            out.extend_from_slice(&values);
        } else {
            let mut v = values.iter();
            out.extend(
                defs.iter()
                    .map(|d| if *d > 0 { v.next().unwrap().clone() } else { null.clone() }),
            );
        }
    }
    Ok(out)
}

/// All IDs of another table of DR4, and some of its columns with 32-bit numbers. NaN if missing.
pub fn read_floats<const N: usize>(
    client: &reqwest::blocking::Client,
    url: String,
    names: [&str; N],
) -> Result<(Vec<u64>, [Vec<f32>; N])> {
    let remote = Remote::open(client, url)?;
    let reader = SerializedFileReader::new(remote.clone())?;
    let schema = reader.metadata().file_metadata().schema_descr_ptr();
    let number = |name: &str| schema.columns().iter().position(|c| c.name() == name).with_context(|| format!("column {name}"));
    let (id, mut columns) = (number("source_id")?, [0; N]);
    for (c, name) in columns.iter_mut().zip(names) {
        *c = number(name)?;
    }
    let (mut ids, mut out) = (Vec::new(), [const { Vec::new() }; N]);
    for (g, meta) in reader.metadata().row_groups().iter().enumerate() {
        let range = |c: usize| {
            let (start, len) = meta.column(c).byte_range();
            (start, start + len)
        };
        remote.prefetch(std::iter::once(id).chain(columns).map(range).collect())?;
        let (group, n) = (reader.get_row_group(g)?, meta.num_rows() as usize);
        ids.extend(read_column::<Int64Type>(group.get_column_reader(id)?, 0, n, 0)?.into_iter().map(|i| i as u64));
        for (c, out) in columns.into_iter().zip(&mut out) {
            out.extend(read_column::<FloatType>(group.get_column_reader(c)?, 0, n, f32::NAN)?);
        }
        remote.release_data();
    }
    Ok((ids, out))
}

/// A column of any table.
pub enum Column {
    /// Missing ones are NaN. Truth values are 0 and 1.
    Numbers(Vec<f64>),
    /// Whole numbers, such as IDs. Missing ones are `i64::MIN`.
    Integers(Vec<i64>),
    /// Missing ones are empty.
    Texts(Vec<String>),
}

impl Column {
    pub fn number(&self, i: usize) -> f64 {
        if let Self::Numbers(v) = self { v[i] } else { panic!("not a column of numbers") }
    }

    pub fn integer(&self, i: usize) -> Option<i64> {
        if let Self::Integers(v) = self { Some(v[i]).filter(|v| *v != i64::MIN) } else { panic!("not a column of whole numbers") }
    }

    pub fn text(&self, i: usize) -> &str {
        if let Self::Texts(v) = self { &v[i] } else { panic!("not a column of texts") }
    }
}

/// The names of all files of a table of ESA, by the folder it is in.
pub fn table_files(client: &reqwest::blocking::Client, table: &str) -> Result<Vec<String>> {
    let base = format!("https://cdn.gea.esac.esa.int/Gaia/gdr4/{table}/");
    let list = client.get(format!("{base}_data_file_sizes.txt")).send()?.error_for_status()?.text()?;
    let files: Vec<String> =
        list.split_whitespace().filter(|w| w.ends_with(".parquet")).map(|f| format!("{base}{}", f.trim_start_matches("./"))).collect();
    anyhow::ensure!(!files.is_empty(), "ESA lists no files of {table}");
    Ok(files)
}

/// All IDs of a file of another table, and some of its columns.
pub fn read_columns(client: &reqwest::blocking::Client, url: &str, names: &[&str]) -> Result<(Vec<u64>, Vec<Column>)> {
    let remote = Remote::open(client, url.to_string())?;
    let reader = SerializedFileReader::new(remote.clone())?;
    let schema = reader.metadata().file_metadata().schema_descr_ptr();
    let number = |name: &str| schema.columns().iter().position(|c| c.name() == name).with_context(|| format!("column {name} in {url}"));
    let id = number("source_id")?;
    let columns = names.iter().map(|n| number(n)).collect::<Result<Vec<_>>>()?;
    let (mut ids, mut out) = (Vec::new(), Vec::new());
    for (g, meta) in reader.metadata().row_groups().iter().enumerate() {
        let range = |c: usize| {
            let (start, len) = meta.column(c).byte_range();
            (start, start + len)
        };
        remote.prefetch(std::iter::once(id).chain(columns.iter().copied()).map(range).collect())?;
        let (group, n) = (reader.get_row_group(g)?, meta.num_rows() as usize);
        ids.extend(read_column::<Int64Type>(group.get_column_reader(id)?, 0, n, 0)?.into_iter().map(|i| i as u64));
        for (k, &c) in columns.iter().enumerate() {
            let reader = group.get_column_reader(c)?;
            let new = match reader {
                ColumnReader::ByteArrayColumnReader(_) => {
                    let texts = read_column::<ByteArrayType>(reader, 0, n, ByteArray::from(""))?;
                    Column::Texts(texts.iter().map(|t| Ok(t.as_utf8()?.to_string())).collect::<Result<_>>()?)
                }
                // With a second look at which are missing, because these types have no value for that.
                ColumnReader::BoolColumnReader(_) => {
                    let known = read_column::<BoolType>(reader, 0, n, false)?;
                    let other = read_column::<BoolType>(group.get_column_reader(c)?, 0, n, true)?;
                    let value = |(a, b): (bool, bool)| if a == b { a as u8 as f64 } else { f64::NAN };
                    Column::Numbers(known.into_iter().zip(other).map(value).collect())
                }
                ColumnReader::Int32ColumnReader(_) => {
                    let numbers = read_column::<Int32Type>(reader, 0, n, i32::MIN)?;
                    Column::Numbers(numbers.into_iter().map(|v| if v == i32::MIN { f64::NAN } else { v as f64 }).collect())
                }
                ColumnReader::Int64ColumnReader(_) => Column::Integers(read_column::<Int64Type>(reader, 0, n, i64::MIN)?),
                ColumnReader::FloatColumnReader(_) => {
                    Column::Numbers(read_column::<FloatType>(reader, 0, n, f32::NAN)?.into_iter().map(f64::from).collect())
                }
                ColumnReader::DoubleColumnReader(_) => Column::Numbers(read_column::<DoubleType>(reader, 0, n, f64::NAN)?),
                _ => anyhow::bail!("column {} has an unknown type", names[k]),
            };
            match (out.get_mut(k), new) {
                (None, new) => out.push(new),
                (Some(Column::Numbers(all)), Column::Numbers(new)) => all.extend(new),
                (Some(Column::Integers(all)), Column::Integers(new)) => all.extend(new),
                (Some(Column::Texts(all)), Column::Texts(new)) => all.extend(new),
                _ => anyhow::bail!("column {} changes its type", names[k]),
            }
        }
        remote.release_data();
    }
    Ok((ids, out))
}

/// `members.parquet` of Hunt et al. 2026: the IDs of stars, the numbers of their clusters, and the probabilities.
pub fn read_cluster_members(path: &Path) -> Result<(Vec<u64>, Vec<i32>, Vec<f64>)> {
    let reader = SerializedFileReader::new(std::fs::File::open(path).with_context(|| format!("{path:?}"))?)?;
    let schema = reader.metadata().file_metadata().schema_descr_ptr();
    let number = |name: &str| schema.columns().iter().position(|c| c.name() == name).with_context(|| format!("column {name}"));
    let [id, cluster, probability] = [number("source_id")?, number("id")?, number("probability")?];
    let (mut ids, mut clusters, mut probabilities) = (Vec::new(), Vec::new(), Vec::new());
    for (g, meta) in reader.metadata().row_groups().iter().enumerate() {
        let (group, n) = (reader.get_row_group(g)?, meta.num_rows() as usize);
        ids.extend(read_column::<Int64Type>(group.get_column_reader(id)?, 0, n, 0)?.into_iter().map(|i| i as u64));
        clusters.extend(read_column::<Int32Type>(group.get_column_reader(cluster)?, 0, n, -1)?);
        probabilities.extend(read_column::<DoubleType>(group.get_column_reader(probability)?, 0, n, 0.0)?);
    }
    Ok((ids, clusters, probabilities))
}

/// A row of `clusters.parquet` of Hunt et al. 2026.
pub struct ClusterRow {
    pub id: i32,
    pub name: String,
    /// `g` for globular clusters.
    pub kind: String,
    /// In one of the Magellanic Clouds.
    pub is_in_clouds: bool,
    pub ra: f64,
    pub dec: f64,
}

pub fn read_clusters(path: &Path) -> Result<Vec<ClusterRow>> {
    let reader = SerializedFileReader::new(std::fs::File::open(path).with_context(|| format!("{path:?}"))?)?;
    let columns = ["id", "name", "type", "smc_lmc", "ra", "dec"].map(|n| n.to_string());
    let schema = reader.metadata().file_metadata().schema().clone();
    let fields: Vec<_> = schema.get_fields().iter().filter(|f| columns.contains(&f.name().to_string())).cloned().collect();
    anyhow::ensure!(fields.len() == columns.len(), "{path:?} lacks columns");
    let some = Type::group_type_builder(schema.name()).with_fields(fields).build()?;
    let mut out = Vec::new();
    for row in reader.get_row_iter(Some(some))? {
        let row = row?;
        let field = |name: &str| row.get_column_iter().find(|c| c.0 == name).map(|c| c.1).context("column");
        let text = |name: &str| match field(name)? {
            Field::Str(s) => Ok(s.clone()),
            Field::Bytes(b) => Ok(b.as_utf8()?.to_string()),
            f => Err(anyhow!("{name} is {f}")),
        };
        let number = |name: &str| if let Field::Double(v) = field(name)? { Ok(*v) } else { Err(anyhow!("{name} is no number")) };
        // There are several types for whole numbers.
        let id = field("id")?.to_string().parse().context("the number of a cluster")?;
        out.push(ClusterRow {
            id,
            name: text("name")?,
            kind: text("type")?,
            is_in_clouds: matches!(field("smc_lmc")?, Field::Bool(true)),
            ra: number("ra")?,
            dec: number("dec")?,
        });
    }
    Ok(out)
}

/// Stream the stars of `file` with IDs in any of the (sorted) `ranges` to `sink`, one row group at a time.
pub fn read_file(
    client: &reqwest::blocking::Client,
    cache: Option<&Path>,
    file: &SkyFile,
    ranges: &[(u64, u64)],
    mut sink: impl FnMut(Vec<RawStar>) -> Result<()>,
) -> Result<Cost> {
    let url = format!("{BASE}{}", file.path);
    let remote = match cache.map(|c| cached_path(c, file)).filter(|p| p.exists()) {
        Some(p) => Remote::open_cached(client, url, &p)?,
        None => Remote::open(client, url)?,
    };
    let options = ReadOptionsBuilder::new().with_page_index().build();
    let reader = SerializedFileReader::new_with_options(remote.clone(), options)?;
    let meta = reader.metadata();
    let cols = column_numbers(&reader)?;
    let origins = match cache.map(|c| origins_path(c, file)).filter(|p| p.exists()) {
        Some(path) => Some(load_origins(&path, meta.file_metadata().num_rows() as usize)?),
        None => None,
    };
    let (mut rows_read, mut next_row) = (0, 0);
    for g in 0..meta.num_row_groups() {
        let group_rows = meta.row_group(g).num_rows() as usize;
        let first_row = next_row;
        next_row += group_rows;
        let index = meta.page_index_for_row_group(g);
        let Some(ColumnIndexMetaData::INT64(ids)) = index.column_index(cols[0]) else {
            return Err(anyhow!("{} has no source_id page index", file.path));
        };
        let wanted: Vec<usize> = (0..ids.num_pages() as usize)
            .filter(|&p| {
                let (a, b) = (
                    *ids.min_value(p).unwrap_or(&i64::MAX) as u64,
                    *ids.max_value(p).unwrap_or(&0) as u64,
                );
                ranges.iter().any(|r| b >= r.0 && a <= r.1)
            })
            .collect();
        let (Some(&first), Some(&last)) = (wanted.first(), wanted.last()) else {
            continue;
        };
        let pages = |c: usize| index.page_locations(c).context("page locations");
        let row_at = |p: usize| -> Result<usize> {
            Ok(pages(cols[0])?
                .get(p)
                .map_or(group_rows, |l| l.first_row_index as usize))
        };
        let (r0, r1) = (row_at(first)?, row_at(last + 1)?);
        // Pages between two wanted ones are read too: one longer request beats two.
        let mut fetch = Vec::new();
        let origin_col = if origins.is_none() { Some(origin_number(&reader)?) } else { None };
        for &c in cols.iter().chain(&origin_col) {
            let hit = pages(c)?.iter().enumerate().filter(|(p, l)| {
                let end = pages(c)
                    .unwrap()
                    .get(p + 1)
                    .map_or(group_rows, |n| n.first_row_index as usize);
                end > r0 && (l.first_row_index as usize) < r1
            });
            let (mut a, mut b) = (u64::MAX, 0);
            for (_, l) in hit {
                a = a.min(l.offset as u64);
                b = b.max(l.offset as u64 + l.compressed_page_size as u64);
            }
            fetch.push((a, b));
        }
        remote.prefetch(fetch)?;
        let group = reader.get_row_group(g)?;
        let n = r1 - r0;
        rows_read += n as u64;
        let f64s = |i: usize| {
            read_column::<DoubleType>(group.get_column_reader(cols[i])?, r0, n, f64::NAN)
        };
        let f32s =
            |i: usize| read_column::<FloatType>(group.get_column_reader(cols[i])?, r0, n, f32::NAN);
        let id = read_column::<Int64Type>(group.get_column_reader(cols[0])?, r0, n, 0)?;
        let (ra, dec, plx, err, poe) = (f64s(1)?, f64s(2)?, f64s(3)?, f32s(4)?, f32s(5)?);
        let (gmag, col, dist, bias) = (f32s(6)?, f32s(7)?, f32s(8)?, f64s(9)?);
        let (ebp, ag) = (f32s(10)?, f32s(11)?);
        let marks = |null| read_column::<BoolType>(group.get_column_reader(cols[12])?, r0, n, null);
        let (bad, bad_or_none) = (marks(false)?, marks(true)?);
        let read_now;
        let origin = match (&origins, origin_col) {
            (Some(all), _) => &all[first_row + r0..first_row + r1],
            (None, column) => {
                read_now = read_origins(group.get_column_reader(column.context("column")?)?, r0, n)?;
                &read_now
            }
        };
        remote.release_data();
        let rows = (0..n)
            .filter(|&i| ranges.iter().any(|r| (r.0..=r.1).contains(&(id[i] as u64))))
            .map(|i| RawStar {
                source_id: id[i] as u64,
                ra: ra[i],
                dec: dec[i],
                parallax: plx[i],
                parallax_error: err[i],
                parallax_over_error: poe[i],
                g: gmag[i],
                bp_rp: col[i],
                distance_gspphot: dist[i],
                parallax_bias: bias[i],
                ebpminrp: ebp[i],
                ag: ag[i],
                unreliable: bad[i],
                unmarked: bad[i] != bad_or_none[i],
                origin: origin[i],
                r_med_geo: f32::NAN,
                r_med_kinegeo: f32::NAN,
                member_of: None,
            })
            .collect();
        sink(rows)?;
    }
    Ok(Cost {
        requests: remote.0.requests.load(Relaxed),
        bytes: remote.0.bytes.load(Relaxed),
        rows_read,
    })
}

/// Files that hold any of the IDs.
pub fn files_for<'a>(files: &'a [SkyFile], ranges: &[(u64, u64)]) -> Vec<&'a SkyFile> {
    let hit = |f: &&SkyFile| {
        let (a, b) = id_range(f.order, f.ipix);
        ranges.iter().any(|r| a <= r.1 && b >= r.0)
    };
    files.iter().filter(hit).collect()
}

/// All stars with IDs in the given ranges, from however many files that takes.
pub fn read_ranges(
    client: &reqwest::blocking::Client,
    files: &[SkyFile],
    ranges: &[(u64, u64)],
) -> Result<(Vec<RawStar>, Cost)> {
    let (mut rows, mut total) = (Vec::new(), Cost::default());
    for f in files_for(files, ranges) {
        let c = read_file(client, None, f, ranges, |r| {
            rows.extend(r);
            Ok(())
        })?;
        total.requests += c.requests;
        total.bytes += c.bytes;
        total.rows_read += c.rows_read;
    }
    Ok((rows, total))
}
