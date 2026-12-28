//! Standalone prototype: fill a voxel star store from Gaia DR4, offline or lazily.
//! See README.md for the commands and `docs/dr4/` in the repository for the two designs.

mod build;
mod chunks;
mod frames;
mod haze;
#[allow(dead_code)]
#[path = "../../../src/haze_tree.rs"]
mod haze_tree;
mod layouts;
mod lazy;
mod model;
mod pack;
mod simulate;
mod sky;
mod source_cdn;
mod source_tap;
#[allow(dead_code)]
#[path = "../../../src/star_files.rs"]
mod star_files;
mod store;

use anyhow::{anyhow, Context, Result};
use lazy::{Batch, Strategy};
use model::{place, Cell, Grid, Placed, Row};
use source_cdn::SkyFile;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;
use store::{Coverage, Store};

const USAGE: &str = "\
dr4-store files   [--sky L,B | --region R]                     list ESA's files, or the ones at a place
dr4-store fetch   --cache DIR (--all yes | --region R | --sky L,B) [--jobs 4]          keep the needed columns of ESA's files
dr4-store build   --cache DIR --out DIR (--all yes | --region R | --sky L,B) [--jobs 12] [--parts 1024]
                                                               make packed files straight from the cache
dr4-store chunks  --cache DIR --out DIR (--all yes | --region R | --sky L,B) [--jobs 12] [--bands both|seen|free|middle]
                                                               make everything that the app reads, straight from the
                                                               cache: chunk files and their haze, for views with dust
                                                               in the folder `dust`, and for others in `nodust`. With
                                                               other bands than `both`, only one set, without a folder
dr4-store haze    --chunks DIR [--out DIR] [--stars 4]          only the haze for chunk files that are there: the light
                                                               of all stars as trees of blobs, down to this many stars
dr4-store perfect-frames --chunks DIR --views FILE --hipparcos FILE --out DIR [--jobs 8]
                                                               add up every star in some views, to compare the web
                                                               version with, see docs/dr4/perfect-frames.md
dr4-store verify-chunks --out DIR [--against DIR]               read both sets and their haze back, compare with packed
                                                               files
dr4-store layout-sample --packed DIR --out F                    take 1 star in 16 from packed files ...
dr4-store layouts --packed DIR --sample F [--size 4096]         ... to compare ways to cut them into chunks
dr4-store layouts-dust --sample F [--size 2048]                 ... or ways to find stars without their dust
dr4-store offline --db F (--region R[,R..] | --sky L,B | --all yes) [--jobs 3]      stream whole files into the store
dr4-store lazy    --db F --strategy S (--at L,B,PC --abs M | --like F --count N [--seed N]) [--source tap|cdn]
                  fetch only what the cells need; --like picks random cells of another store
dr4-store stats   --db F
dr4-store pack    --db F --out DIR [--jobs 12]
dr4-store verify  --out DIR                                     read packed files back, compare with the store
dr4-store compare --db A --with B                              cells requested in B must be equal in A
dr4-store compare --db A --with B --whole yes                  every star in the sky covered by B (file, column)
dr4-store reach                                                sky needed for one cell, by distance
dr4-store simulate --db F                                      replay lazy strategies on a populated store
S is voxel, shell:K, slice:K, column:K (K = HEALPix order) or file (whole ESA files, shared with offline). Common options: --base 2560 --min 80 (pc)";

/// The smallest blobs of the haze have at most this many stars.
const HAZE_STARS: usize = 4;

struct Args(HashMap<String, String>);

impl Args {
    fn get(&self, k: &str) -> Option<&str> {
        self.0.get(k).map(String::as_str)
    }
    fn need(&self, k: &str) -> Result<&str> {
        self.get(k)
            .with_context(|| format!("--{k} is missing\n{USAGE}"))
    }
    fn num<T: std::str::FromStr>(&self, k: &str, default: T) -> Result<T> {
        self.get(k).map_or(Ok(default), |v| {
            v.parse().map_err(|_| anyhow!("--{k}: bad value {v:?}"))
        })
    }
    fn floats(&self, k: &str) -> Result<Vec<f64>> {
        self.need(k)?.split(',').map(|v| Ok(v.parse()?)).collect()
    }
    fn grid(&self) -> Result<Grid> {
        Ok(Grid {
            base_pc: self.num("base", 2560.0)?,
            min_pc: self.num("min", 80.0)?,
        })
    }
}

fn main() -> Result<()> {
    let mut argv = std::env::args().skip(1);
    let cmd = argv.next().unwrap_or_default();
    let mut map = HashMap::new();
    while let Some(k) = argv.next() {
        let k = k
            .strip_prefix("--")
            .with_context(|| format!("unexpected {k:?}\n{USAGE}"))?
            .to_string();
        map.insert(k, argv.next().context(USAGE)?);
    }
    let a = Args(map);
    match cmd.as_str() {
        "files" => files(&a),
        "fetch" => fetch(&a),
        "offline" => offline(&a),
        "lazy" => lazy_fetch(&a),
        "stats" => stats(&Store::open_existing(Path::new(a.need("db")?))?),
        "build" => {
            let all = source_cdn::catalog(&source_cdn::client()?, &cache_dir())?;
            let options = build::Options {
                cache: Path::new(a.need("cache")?),
                out: Path::new(a.need("out")?),
                jobs: a.num("jobs", 12)?,
                parts: a.num("parts", 1024)?,
                grid: a.grid()?,
                whole_sky: a.get("all") == Some("yes"),
            };
            report(build::build(&chosen_files(&a, &all)?, &options)?);
            Ok(())
        }
        "chunks" => {
            let all = source_cdn::catalog(&source_cdn::client()?, &cache_dir())?;
            let (out, jobs) = (Path::new(a.need("out")?), a.num("jobs", 12)?);
            let sets = match a.get("bands").unwrap_or("both") {
                "both" => {
                    chunks::SETS.map(|(bands, folder)| (bands, out.join(folder))).to_vec()
                }
                bands => vec![(chunks::Bands::parse(bands)?, out.to_path_buf())],
            };
            let files = chosen_files(&a, &all)?;
            for (bands, out) in &sets {
                println!("making {}", out.display());
                let cache = Path::new(a.need("cache")?);
                let whole_sky = a.get("all") == Some("yes");
                chunks::build(&files, &chunks::Options { bands: *bands, cache, out, jobs, whole_sky })?;
                haze::build(out, out, HAZE_STARS, jobs)?;
            }
            Ok(())
        }
        "haze" => {
            let chunks = Path::new(a.need("chunks")?);
            haze::build(chunks, a.get("out").map_or(chunks, Path::new), a.num("stars", HAZE_STARS)?, a.num("jobs", 12)?)
        }
        "perfect-frames" => frames::build(
            Path::new(a.need("chunks")?),
            Path::new(a.need("views")?),
            Path::new(a.need("hipparcos")?),
            Path::new(a.need("out")?),
            a.num("jobs", 8)?,
        ),
        "verify-chunks" => {
            let out = Path::new(a.need("out")?);
            let mut sets: Vec<PathBuf> =
                chunks::SETS.iter().map(|(_, folder)| out.join(folder)).filter(|s| s.exists()).collect();
            if sets.is_empty() {
                sets.push(out.to_path_buf());
            }
            for out in &sets {
                println!("reading {}", out.display());
                chunks::verify(out, a.get("against").map(Path::new), a.num("jobs", 12)?)?;
                haze::verify(out)?;
            }
            Ok(())
        }
        "pack" => {
            let t = Instant::now();
            report(pack::pack(
                Path::new(a.need("db")?),
                Path::new(a.need("out")?),
                a.num("jobs", 12)?,
            )?);
            println!("{:.1} s", t.elapsed().as_secs_f64());
            Ok(())
        }
        "verify" => pack::verify(Path::new(a.need("out")?), a.num("jobs", 12)?),
        "layout-sample" => layouts::sample(Path::new(a.need("packed")?), Path::new(a.need("out")?)),
        "layouts" => layouts::compare(Path::new(a.need("packed")?), Path::new(a.need("sample")?), &[a.num("size", 4096)?]),
        "layouts-dust" => layouts::compare_dust(Path::new(a.need("sample")?), a.num("size", 2048)?),
        "compare" => compare(&a),
        "reach" => reach(&a),
        "simulate" => simulate::run(&Store::open_existing(Path::new(a.need("db")?))?),
        _ => {
            println!("{USAGE}");
            Ok(())
        }
    }
}

fn report(p: pack::Packed) {
    let per = |b: usize| b as f64 / p.stars.max(1) as f64;
    println!("{p:?}");
    println!(
        "bytes per star: render {:.2}, detail {:.2}, index {:.3}; {:.0} KB per render block",
        per(p.render_bytes),
        per(p.detail_bytes),
        per(p.index_bytes),
        p.render_bytes as f64 / p.blocks.max(1) as f64 / 1024.0
    );
}

fn cache_dir() -> PathBuf {
    PathBuf::from("data")
}

fn chosen_files(a: &Args, all: &[SkyFile]) -> Result<Vec<SkyFile>> {
    if a.get("all") == Some("yes") {
        return Ok(all.to_vec());
    }
    if let Some(r) = a.get("region") {
        let names: Vec<String> = r.split(',').map(|r| format!("region={r}/")).collect();
        return Ok(all
            .iter()
            .filter(|f| names.iter().any(|n| f.path.contains(n.as_str())))
            .cloned()
            .collect());
    }
    let v = a.floats("sky")?;
    let (lon, lat) = sky::galactic_to_lonlat(sky::lb_to_galactic(v[0], v[1], 1.0));
    Ok(all
        .iter()
        .filter(|f| cdshealpix::nested::hash(f.order, lon, lat) == f.ipix)
        .cloned()
        .collect())
}

fn files(a: &Args) -> Result<()> {
    let all = source_cdn::catalog(&source_cdn::client()?, &cache_dir())?;
    println!(
        "{} files, {:.1} GB",
        all.len(),
        all.iter().map(|f| f.bytes).sum::<u64>() as f64 / 1e9
    );
    if a.0.is_empty() {
        return Ok(());
    }
    for f in chosen_files(a, &all)? {
        println!(
            "{} order {} pixel {} {:.1} MB",
            f.path,
            f.order,
            f.ipix,
            f.bytes as f64 / 1e6
        );
    }
    Ok(())
}

/// Downloads the columns of the chosen files that are not in the cache yet.
fn fetch(a: &Args) -> Result<()> {
    let (start, client) = (Instant::now(), source_cdn::client()?);
    let cache = Path::new(a.need("cache")?);
    std::fs::create_dir_all(cache)?;
    let mut todo = chosen_files(a, &source_cdn::catalog(&client, &cache_dir())?)?;
    anyhow::ensure!(!todo.is_empty(), "no such file");
    todo.retain(|f| !source_cdn::cached_path(cache, f).exists());
    let total = todo.len();
    println!("{total} files to download");
    let queue = Mutex::new(todo.into_iter());
    let sum = Mutex::new((0, 0u64, Vec::new()));
    std::thread::scope(|s| {
        for _ in 0..a.num("jobs", 4).unwrap_or(4) {
            s.spawn(|| loop {
                let Some(f) = queue.lock().unwrap().next() else {
                    return;
                };
                let got = source_cdn::fetch(&client, &f, cache);
                let mut sum = sum.lock().unwrap();
                match got {
                    Ok(bytes) => {
                        sum.0 += 1;
                        sum.1 += bytes;
                    }
                    Err(e) => {
                        println!("FAILED {}: {e:#}", f.path);
                        sum.2.push(f.path);
                    }
                }
                if sum.0 % 100 == 0 || sum.0 == total {
                    println!(
                        "PROGRESS {} of {total} files, {:.1} GB, {:.0} s",
                        sum.0,
                        sum.1 as f64 / 1e9,
                        start.elapsed().as_secs_f64()
                    );
                }
            });
        }
    });
    let failed = sum.into_inner().unwrap().2.len();
    anyhow::ensure!(failed == 0, "{failed} files failed: run the same command again");
    Ok(())
}

fn place_all(rows: &[Row], grid: &Grid, batch: Option<&Batch>) -> (Vec<Placed>, u64) {
    let mut unplaced = 0;
    let stars = rows
        .iter()
        .filter_map(|r| match place(r, grid) {
            None => {
                unplaced += 1;
                None
            }
            Some(p) => batch
                .is_none_or(|b| b.keeps(r.source_id, p.dist, p.g, p.star.cell))
                .then_some(p.star),
        })
        .collect();
    (stars, unplaced)
}

/// Reads files (in the given order) with `jobs` workers, each holding one file's stars in memory.
/// The calling thread is the only writer. Serves the offline run and `lazy --strategy file` alike.
fn ingest_files(
    store: &mut Store,
    client: &reqwest::blocking::Client,
    todo: Vec<SkyFile>,
    jobs: usize,
) -> Result<()> {
    let grid = store.grid;
    let (start, total) = (Instant::now(), todo.len());
    let (mut done, mut stars_done, mut bytes, mut writing, mut failed) = (0, 0, 0, 0.0, Vec::new());
    let queue = Mutex::new(todo.into_iter());
    let (tx, rx) = crossbeam_channel::bounded(1);
    std::thread::scope(|s| -> Result<()> {
        for _ in 0..jobs {
            let (tx, queue) = (tx.clone(), &queue);
            s.spawn(move || loop {
                let Some(f) = queue.lock().unwrap().next() else {
                    return;
                };
                let t = Instant::now();
                let (mut stars, mut cov, mut stray) = (Vec::new(), Coverage::default(), 0u64);
                let got = source_cdn::read_file(client, None, &f, &[(0, u64::MAX >> 1)], |rows| {
                    cov.rows += rows.len() as u64;
                    let out = |r: &&Row| {
                        sky::pixel_center_offset_rad(r.source_id, r.ra, r.dec) > 2.5 / 3438.0
                    };
                    stray += rows.iter().filter(out).count() as u64;
                    let (p, u) = place_all(&rows, &grid, None);
                    stars.extend(p);
                    cov.unplaced += u;
                    Ok(())
                });
                let got = got.map(|c| {
                    (cov.requests, cov.bytes, cov.seconds) =
                        (c.requests, c.bytes, t.elapsed().as_secs_f64());
                    // The writer is the bottleneck, so leave it as little work as possible.
                    stars.sort_unstable_by_key(Store::order);
                    (stars, cov, stray)
                });
                if tx.send((f, got)).is_err() {
                    return;
                }
            });
        }
        drop(tx);
        for (f, got) in rx {
            // One bad download must not end a run of thousands. The batch stays missing, so repeating
            // the command fetches it.
            let (stars, cov, stray) = match got {
                Ok(v) => v,
                Err(e) => {
                    println!("FAILED {}: {e:#}", f.path);
                    failed.push(f.path);
                    continue;
                }
            };
            let t = Instant::now();
            let w = store.write_batch(&f.path, sky::id_range(f.order, f.ipix), stars, cov)?;
            println!(
                "{}: {} stars ({} without distance, {} far from their ID's pixel), {:.1} of {:.1} MB in {} requests, \
                 {:.1} s to read, {} fragments, {:.1} s to write",
                f.path, cov.rows, cov.unplaced, stray, cov.bytes as f64 / 1e6, f.bytes as f64 / 1e6,
                cov.requests, cov.seconds, w.fragments, t.elapsed().as_secs_f64()
            );
            done += 1;
            stars_done += cov.rows;
            bytes += cov.bytes;
            writing += t.elapsed().as_secs_f64();
            if done % 100 == 0 {
                println!(
                    "PROGRESS {done} of {total} files, {:.0} million stars, {:.1} GB, {:.0} s; last 100 files: {:.2} s each to write",
                    stars_done as f64 / 1e6, bytes as f64 / 1e9, start.elapsed().as_secs_f64(), writing / 100.0
                );
                writing = 0.0;
            }
        }
        anyhow::ensure!(
            failed.is_empty(),
            "{} files failed: run the same command again",
            failed.len()
        );
        Ok(())
    })
}

fn offline(a: &Args) -> Result<()> {
    let start = Instant::now();
    let client = source_cdn::client()?;
    let mut store = Store::open(Path::new(a.need("db")?), a.grid()?, "file")?;
    let mut todo = chosen_files(a, &source_cdn::catalog(&client, &cache_dir())?)?;
    anyhow::ensure!(!todo.is_empty(), "no such file");
    todo.retain(|f| !store.has_batch(&f.path).unwrap_or(false));
    println!("{} files to do", todo.len());
    ingest_files(&mut store, &client, todo, a.num("jobs", 3)?)?;
    println!("done in {:.1} s", start.elapsed().as_secs_f64());
    if a.get("all").is_some() {
        // Counting the cells of the full store takes 20 minutes, so leave that to `stats`.
        println!(
            "{} batches from {} rows ({} without distance)",
            store.total("SELECT COUNT(*) * 1.0 FROM batch")?,
            store.total("SELECT SUM(rows) * 1.0 FROM batch")?,
            store.total("SELECT SUM(unplaced) * 1.0 FROM batch")?
        );
        return Ok(());
    }
    stats(&store)
}

fn lazy_fetch(a: &Args) -> Result<()> {
    let client = source_cdn::client()?;
    let (cells, grid) = if let Some(like) = a.get("like") {
        let other = Store::open_existing(Path::new(like))?;
        (
            simulate::sample_cells(&other, a.num("count", 3)?, a.num("seed", 1)?)?,
            other.grid,
        )
    } else {
        let (at, grid) = (a.floats("at")?, a.grid()?);
        let p = sky::lb_to_galactic(at[0], at[1], at[2]);
        (
            vec![Cell::at(model::tier_of(a.num("abs", 4.0)?), p, &grid)],
            grid,
        )
    };
    let name = a.need("strategy")?;
    // The same batches as the offline run, so both can fill one store.
    let whole_files = name == "file";
    let strategy = if whole_files {
        Strategy::Column(8)
    } else {
        Strategy::parse(name)?
    };
    let layout = if whole_files {
        "file".to_string()
    } else {
        strategy.name()
    };
    let mut store = Store::open(Path::new(a.need("db")?), grid, &layout)?;
    let tap = match a
        .get("source")
        .unwrap_or(if whole_files { "cdn" } else { "tap" })
    {
        "tap" if !whole_files => true,
        "cdn" => false,
        s => return Err(anyhow!("--source {s:?} does not work with this strategy")),
    };
    let files = if tap {
        Vec::new()
    } else {
        source_cdn::catalog(&client, &cache_dir())?
    };
    for cell in cells {
        let t = Instant::now();
        let batches = strategy.batches(cell, &grid);
        let (near, far) = cell.sun_distances(&grid);
        print!(
            "cell {} (tier {}, {:.0} pc, {near:.0}-{far:.0} pc away): ",
            cell.0,
            cell.tier(),
            grid.size(cell.tier())
        );
        if whole_files {
            let ranges: Vec<_> = batches.iter().flat_map(|b| b.ranges.clone()).collect();
            let mut todo: Vec<SkyFile> = source_cdn::files_for(&files, &ranges)
                .into_iter()
                .cloned()
                .collect();
            let all = todo.len();
            todo.retain(|f| !store.has_batch(&f.path).unwrap_or(false));
            println!("{all} files, {} missing", todo.len());
            ingest_files(&mut store, &client, todo, a.num("jobs", 3)?)?;
        } else {
            let missing: Vec<Batch> = batches
                .iter()
                .filter(|b| !store.has_batch(&b.unit).unwrap_or(false))
                .cloned()
                .collect();
            println!("{} batches, {} missing", batches.len(), missing.len());
            fetch_batches(&mut store, &client, &files, tap, missing)?;
        }
        store.db.execute(
            "INSERT OR IGNORE INTO requested VALUES (?1)",
            [cell.0 as i64],
        )?;
        println!(
            "  {} stars in the cell after {:.1} s",
            store.cell(cell, 99.0)?.len(),
            t.elapsed().as_secs_f64()
        );
    }
    stats(&store)
}

fn fetch_batches(
    store: &mut Store,
    client: &reqwest::blocking::Client,
    files: &[SkyFile],
    tap: bool,
    missing: Vec<Batch>,
) -> Result<()> {
    let grid = store.grid;
    let queue = Mutex::new(lazy::merge(missing, 48));
    let (tx, rx) = crossbeam_channel::unbounded();
    std::thread::scope(|s| -> Result<()> {
        for _ in 0..3 {
            let (tx, queue) = (tx.clone(), &queue);
            s.spawn(move || loop {
                let Some(r) = queue.lock().unwrap().pop() else {
                    return;
                };
                let t = Instant::now();
                let got = if tap {
                    let b = &r.batches[0];
                    source_tap::query(client, &source_tap::sql(&r.ranges, b.dist, b.g))
                } else {
                    source_cdn::read_ranges(client, files, &r.ranges)
                        .map(|(rows, c)| (rows, c, 0.0))
                };
                if tx.send((r, got, t.elapsed().as_secs_f64())).is_err() {
                    return;
                }
            });
        }
        drop(tx);
        for (r, got, seconds) in rx {
            let (rows, cost, ready) = got.with_context(|| r.batches[0].unit.clone())?;
            let mut stored = 0;
            for (i, b) in r.batches.iter().enumerate() {
                let mine = |x: &&Row| b.ranges.iter().any(|q| (q.0..=q.1).contains(&x.source_id));
                let mine: Vec<Row> = rows.iter().filter(mine).copied().collect();
                let (stars, unplaced) = place_all(&mine, &grid, Some(b));
                // The first batch carries the cost of the shared request.
                let (requests, bytes, seconds) = if i == 0 {
                    (cost.requests, cost.bytes, seconds)
                } else {
                    (0, 0, 0.0)
                };
                let cov = Coverage {
                    rows: mine.len() as u64,
                    unplaced,
                    requests,
                    bytes,
                    seconds,
                };
                let ids = (b.ranges[0].0, b.ranges[b.ranges.len() - 1].1);
                stored += store.write_batch(&b.unit, ids, stars, cov)?.stars;
            }
            println!(
                "  {} +{}: {} rows returned ({} decoded), {stored} stored, {:.2} MB, {} requests, {seconds:.1} s ({ready:.1} s until ready)",
                r.batches[0].unit, r.batches.len() - 1, rows.len(), cost.rows_read, cost.bytes as f64 / 1e6, cost.requests
            );
        }
        Ok(())
    })
}

fn stats(s: &Store) -> Result<()> {
    let pages = s.total("SELECT page_count * 1.0 FROM pragma_page_count()")?
        * s.total("SELECT page_size * 1.0 FROM pragma_page_size()")?;
    // Rows are stored in cell order, so this is one pass over the table.
    let mut stmt = s.db.prepare(
        &format!("SELECT cell >> 57, SUM(LENGTH(data)) / {}, COUNT(DISTINCT cell), COUNT(*) FROM render GROUP BY 1", model::RENDER_BYTES),
    )?;
    let tiers: Vec<[i64; 4]> = stmt
        .query_map([], |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?]))?
        .collect::<rusqlite::Result<_>>()?;
    let sum = |i: usize| tiers.iter().map(|t| t[i]).sum::<i64>() as f64;
    println!(
        "{} stars, {} cells ({:.1} stars each), {} fragments ({:.2} per cell), {} batches from {} rows \
         ({} without distance); database {:.1} MB = {:.1} bytes per star",
        sum(1), sum(2), sum(1) / sum(2), sum(3), sum(3) / sum(2),
        s.total("SELECT COUNT(*) * 1.0 FROM batch")?, s.total("SELECT SUM(rows) * 1.0 FROM batch")?,
        s.total("SELECT SUM(unplaced) * 1.0 FROM batch")?, pages / 1e6, pages / sum(1)
    );
    for [t, stars, cells, _] in tiers {
        println!(
            "  tier {t}: {:>5.0} pc cubes, {stars:>10} stars, {cells:>8} cells, {:.1} stars per cell",
            s.grid.size(t as u8), stars as f64 / cells as f64
        );
    }
    Ok(())
}

/// How many of ESA's files one cell needs, depending on its distance. Averages over 12 directions.
fn reach(a: &Args) -> Result<()> {
    let grid = a.grid()?;
    let files = source_cdn::catalog(&source_cdn::client()?, &cache_dir())?;
    println!("tier  cube  distance  files  GB to download (16% of the files' size)");
    for tier in [0u8, 2, 4, 5, 8] {
        for d in [50.0, 100.0, 200.0, 500.0, 1000.0, 3000.0, 8000.0] {
            let (mut n, mut b) = (0, 0);
            for i in 0..12 {
                let (l, sin_b) = (i as f64 * 137.5, (i as f64 + 0.5) / 6.0 - 1.0);
                let cell = Cell::at(
                    tier,
                    sky::lb_to_galactic(l, sin_b.asin().to_degrees(), d),
                    &grid,
                );
                let ranges: Vec<_> = sky::cover(cell, &grid, 6)
                    .into_iter()
                    .map(|p| sky::id_range(6, p))
                    .collect();
                let hit = source_cdn::files_for(&files, &sky::merge_ranges(ranges));
                n += hit.len();
                b += hit.iter().map(|f| f.bytes).sum::<u64>();
            }
            println!(
                "{tier:>4} {:>5.0} {d:>9.0} {:>6} {:>9.2}",
                grid.size(tier),
                n / 12,
                b as f64 / 12.0 * 0.16 / 1e9
            );
        }
    }
    Ok(())
}

fn compare(a: &Args) -> Result<()> {
    let (x, y) = (
        Store::open_existing(Path::new(a.need("db")?))?,
        Store::open_existing(Path::new(a.need("with")?))?,
    );
    if a.get("whole").is_some() {
        // B can include neighbouring pixels that A never fetched, so compare where both have data.
        let (ax, by) = (x.covered()?, y.covered()?);
        let sky: Vec<(u64, u64)> = ax
            .iter()
            .flat_map(|p| by.iter().map(move |q| (p.0.max(q.0), p.1.min(q.1))))
            .filter(|r| r.0 <= r.1)
            .collect();
        let size = |v: &[(u64, u64)]| {
            v.iter().map(|r| (r.1 - r.0) as f64).sum::<f64>() / (12.0 * 2f64.powi(59)) * 41253.0
        };
        println!(
            "sky covered: A {:.2}, B {:.2}, both {:.2} square degrees",
            size(&ax),
            size(&by),
            size(&sky)
        );
        let load = |s: &Store| -> Result<Vec<Placed>> {
            let mut out = Vec::new();
            s.for_each_cell(|_, v| {
                out.extend(
                    v.into_iter()
                        .filter(|p| sky.iter().any(|r| (r.0..=r.1).contains(&p.source_id))),
                );
                Ok(())
            })?;
            Ok(out)
        };
        let (p, q) = (load(&x)?, load(&y)?);
        println!(
            "{} and {} stars in the same sky: {}",
            p.len(),
            q.len(),
            if p == q { "identical" } else { "DIFFERENT" }
        );
        anyhow::ensure!(p == q && !p.is_empty(), "stores differ");
        return Ok(());
    }
    let mut stmt = y.db.prepare("SELECT cell FROM requested")?;
    let cells: Vec<i64> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let (mut same, mut stars, mut bad) = (0, 0, 0);
    for c in &cells {
        let (p, q) = (
            x.cell(Cell(*c as u64), 99.0)?,
            y.cell(Cell(*c as u64), 99.0)?,
        );
        if p == q {
            same += 1;
            stars += p.len();
        } else {
            bad += 1;
            let ids = |v: &[Placed]| {
                v.iter()
                    .map(|s| s.source_id)
                    .collect::<std::collections::HashSet<_>>()
            };
            let (i, j) = (ids(&p), ids(&q));
            println!(
                "cell {c}: {} and {} stars, {} only in A, {} only in B",
                p.len(),
                q.len(),
                i.difference(&j).count(),
                j.difference(&i).count()
            );
        }
    }
    println!(
        "{same} of {} cells hold identical records ({stars} stars)",
        cells.len()
    );
    anyhow::ensure!(bad == 0 && !cells.is_empty(), "stores differ");
    Ok(())
}
