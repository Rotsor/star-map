//! Standalone prototype: fill a voxel star store from Gaia DR4, offline or lazily.
//! See README.md for the commands and `docs/dr4/` in the repository for the two designs.

mod build;
mod catalog;
mod chunks;
mod frames;
mod haze;
#[allow(dead_code)]
#[path = "../../../src/haze_tree.rs"]
mod haze_tree;
mod layouts;
mod lazy;
mod members;
mod model;
mod pack;
mod simulate;
mod sky;
mod source_cdn;
mod source_distvel;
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
dr4-store fetch-distvel (--out DIR | --root DIR) (--all yes | --region R | --sky L,B) [--cache DIR] [--jobs 4]
                                                               fetch gdr4distvel.main from GAVO TAP into sidecar files
dr4-store fetch-members --out DIR [--clusters FILE] [--cache DIR]   fetch ESA's list of the stars of the Magellanic Clouds, and
                                                               add those of globular clusters from `members.parquet`.
                                                               With --cache, compare the tilt of the LMC with ESA's
dr4-store marked-distances --cache DIR --distvel DIR [--every 28]    compare both for stars that ESA marks as unreliable
dr4-store check-distvel --cache DIR --distvel DIR [--jobs 10]     compare the stars of a finished download with ESA's
dr4-store compare-distvel --cache DIR --distvel DIR (--all yes | --region R | --sky L,B)
                                                               compare Gaia DR4 distances with gdr4distvel on cached regions
dr4-store known-distances --cache DIR --distvel DIR [--members DIR]   where each way to choose distances puts clusters and
                                                               galaxies whose distance is known
dr4-store register --root DIR --id ID --path REL [--label TEXT] [--all yes | --region R | --sky L,B] [--cache DIR] [--distvel-mode MODE] [--set-default yes]
                                                               register an existing chunk release folder in <root>/catalog.json
dr4-store build   --cache DIR --out DIR (--all yes | --region R | --sky L,B) [--jobs 12] [--parts 1024]
                                                               make packed files straight from the cache
dr4-store chunks  (--out DIR | --root DIR --id ID [--label TEXT] [--set-default yes]) [--cache DIR] (--all yes | --region R | --sky L,B) [--jobs 12] [--bands both|seen|free|middle] [--distvel DIR] [--distvel-mode replace-weak|geo-only|prefer-kinegeo|kinegeo-members] [--members DIR] [--partial-distvel yes]
                                                               make everything that the app reads, straight from the
                                                               cache: chunk files and their haze, for views with dust
                                                               in the folder `dust`, and for others in `nodust`. With
                                                               other bands than `both`, only one set, without a folder
dr4-store haze    --chunks DIR [--out DIR] [--stars 4] [--distances every|parallax|spectrum|all]
                                                               only the haze for chunk files that are there: the light
                                                               of all stars as trees of blobs, down to this many stars
dr4-store perfect-frames --chunks DIR --views FILE --hipparcos FILE --out DIR [--jobs 8]
                                                               add up every star in some views, to compare the web
                                                               version with, see docs/dr4/perfect-frames.md
dr4-store verify-chunks --out DIR [--against DIR] [--mark yes]               read both sets and their haze back, compare with packed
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
        "fetch-distvel" => fetch_distvel(&a),
        "fetch-members" => {
            members::fetch(Path::new(a.need("out")?), a.get("clusters").map(Path::new), a.num("jobs", 4)?)?;
            let Some(cache) = a.get("cache").map(Path::new) else { return Ok(()) };
            let client = source_cdn::client()?;
            let all = source_cdn::catalog(&client, &catalog_dir_for(Some(cache)))?;
            members::check_plane(|ids| {
                let mut places = Vec::new();
                let has = |f: &&source_cdn::SkyFile| {
                    let (lo, hi) = sky::id_range(f.order, f.ipix);
                    ids.partition_point(|id| *id < lo) < ids.partition_point(|id| *id <= hi)
                };
                for f in all.iter().filter(has).step_by(5) {
                    source_cdn::read_file(&client, Some(cache), f, &[(0, u64::MAX >> 1)], |part| {
                        places.extend(part.iter().map(|r| (r.source_id, r.ra, r.dec)));
                        Ok(())
                    })?;
                }
                Ok(places)
            })
        }
        "marked-distances" => marked_distances(&a),
        "check-distvel" => check_distvel(&a),
        "compare-distvel" => compare_distvel(&a),
        "known-distances" => known_distances(&a),
        "register" => register_release(&a),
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
            let root = a.get("root").map(Path::new);
            let cache_buf = match (a.get("cache"), root) {
                (Some(c), _) => PathBuf::from(c),
                (None, Some(r)) => r.join("inputs").join("gaia-columns"),
                (None, None) => return Err(anyhow!("--cache (or --root) is missing\n{USAGE}")),
            };
            let cache = cache_buf.as_path();
            let all = source_cdn::catalog(&source_cdn::client()?, &catalog_dir_for(Some(cache)))?;
            let (out_buf, release_id) = match (a.get("out"), root) {
                (Some(o), None) => (PathBuf::from(o), None),
                (None, Some(r)) => {
                    let id = a.need("id")?;
                    let dir = catalog::ensure_id_unused(r, id)?;
                    (dir, Some(id.to_string()))
                }
                (Some(_), Some(_)) => return Err(anyhow!("pass either --out or --root --id, not both")),
                (None, None) => return Err(anyhow!("--out or --root --id is missing\n{USAGE}")),
            };
            let out = out_buf.as_path();
            let jobs = a.num("jobs", 12)?;
            let sets = match a.get("bands").unwrap_or("both") {
                "both" => {
                    chunks::SETS.map(|(bands, folder)| (bands, out.join(folder))).to_vec()
                }
                bands => vec![(chunks::Bands::parse(bands)?, out.to_path_buf())],
            };
            let files = chosen_files(&a, &all)?;
            let distvel_mode_arg = a.get("distvel-mode").map(model::DistVelMode::parse).transpose()?;
            let distvel_buf = match (a.get("distvel"), root, distvel_mode_arg) {
                (Some(d), _, _) => Some(PathBuf::from(d)),
                (None, Some(r), Some(m)) if m != model::DistVelMode::None => {
                    Some(r.join("inputs").join("gdr4distvel"))
                }
                _ => None,
            };
            let distvel = distvel_buf.as_deref();
            let distvel_mode = match (distvel, distvel_mode_arg) {
                (_, Some(m)) => m,
                (Some(_), None) => model::DistVelMode::ReplaceWeak,
                (None, None) => model::DistVelMode::None,
            };
            let partial_distvel = a.get("partial-distvel") == Some("yes");
            let members = a.get("members").map(|d| members::Members::load(Path::new(d))).transpose()?;
            let whole_sky = a.get("all") == Some("yes");
            for (bands, out) in &sets {
                println!("making {}", out.display());
                chunks::build(
                    &files,
                    &chunks::Options {
                        bands: *bands,
                        cache,
                        out,
                        jobs,
                        whole_sky,
                        distvel,
                        distvel_mode,
                        partial_distvel,
                        members: members.as_ref(),
                    },
                )?;
                haze::build_all(out, out, HAZE_STARS, jobs)?;
            }
            if let (Some(r), Some(id)) = (root, release_id) {
                let (stars, bands) = catalog::inspect_release_dir(out)?;
                let patched = if whole_sky && partial_distvel {
                    distvel.map(|dv| {
                        source_distvel::unique_regions(&files)
                            .into_iter()
                            .filter(|&(order, ipix)| source_distvel::cached_path(dv, order, ipix).exists())
                            .collect::<Vec<_>>()
                    })
                } else {
                    None
                };
                let entry = catalog::ReleaseEntry {
                    label: a.get("label").unwrap_or(&id).to_string(),
                    path: format!("releases/{id}"),
                    id: id.clone(),
                    created: catalog::utc_now_iso(),
                    stars,
                    recipe: catalog::ReleaseRecipe {
                        distvel_mode: distvel_mode.name().to_string(),
                        bands,
                    },
                    coverage: catalog::coverage_for(&files, whole_sky, patched.as_deref()),
                };
                let set_default = a.get("set-default") == Some("yes");
                let cat = catalog::append_release(r, entry, set_default)?;
                println!(
                    "registered release {id:?} in {}/catalog.json ({} total releases, default={:?})",
                    r.display(),
                    cat.releases.len(),
                    cat.default
                );
            }
            Ok(())
        }
        "haze" => {
            let chunks = Path::new(a.need("chunks")?);
            let out = a.get("out").map_or(chunks, Path::new);
            let stars = a.num("stars", HAZE_STARS)?;
            let jobs = a.num("jobs", 12)?;
            for dist in haze::HazeDistances::parse(a.get("distances").unwrap_or("every"))? {
                haze::build_for(chunks, out, stars, jobs, dist)?;
            }
            Ok(())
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
                chunks::verify(out, a.get("against").map(Path::new), a.get("mark") == Some("yes"), a.num("jobs", 12)?)?;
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

fn catalog_dir_for(cache: Option<&Path>) -> PathBuf {
    if let Some(c) = cache {
        if c.join("_data_file_sizes.txt").exists() {
            return c.to_path_buf();
        }
    }
    cache_dir()
}

/// Fetches `gdr4distvel.main` from GAVO TAP into per-region sidecar files.
fn fetch_distvel(a: &Args) -> Result<()> {
    let start = Instant::now();
    let root = a.get("root").map(Path::new);
    let out_buf = match (a.get("out"), root) {
        (Some(o), _) => PathBuf::from(o),
        (None, Some(r)) => r.join("inputs").join("gdr4distvel"),
        (None, None) => return Err(anyhow!("--out (or --root) is missing\n{USAGE}")),
    };
    let out = out_buf.as_path();
    std::fs::create_dir_all(out)?;
    let cdn_client = source_cdn::client()?;
    let cache_hint = a
        .get("cache")
        .map(PathBuf::from)
        .or_else(|| root.map(|r| r.join("inputs").join("gaia-columns")));
    let all = source_cdn::catalog(&cdn_client, &catalog_dir_for(cache_hint.as_deref()))?;
    let files = chosen_files(a, &all)?;
    anyhow::ensure!(!files.is_empty(), "no such file");
    let mut todo = source_distvel::unique_regions(&files);
    let total_regions = todo.len();
    todo.retain(|&(order, ipix)| !source_distvel::is_complete(out, order, ipix));
    // Older files without the range of the distance are replaced last.
    todo.sort_by_key(|&(order, ipix)| source_distvel::cached_path(out, order, ipix).exists());
    let pending = todo.len();
    println!(
        "{pending} of {total_regions} unique regions to fetch from GAVO gdr4distvel.main ({} GaiaSource files)",
        files.len()
    );
    if pending == 0 {
        return Ok(());
    }
    let client = source_distvel::client()?;
    let queue = Mutex::new(todo.into_iter());
    let sum = Mutex::new((0usize, 0u64, 0u64, 0u64, Vec::<String>::new()));
    let jobs = a.num("jobs", 4)?;
    std::thread::scope(|s| {
        for _ in 0..jobs {
            s.spawn(|| loop {
                let Some((order, ipix)) = queue.lock().unwrap().next() else {
                    return;
                };
                let t0 = Instant::now();
                let got = source_distvel::fetch_region(&client, out, order, ipix);
                let mut sum = sum.lock().unwrap();
                match got {
                    Ok(st) => {
                        sum.0 += 1;
                        sum.1 += st.rows;
                        sum.2 += st.bytes_on_disk;
                        sum.3 += st.requests;
                        let dt = t0.elapsed().as_secs_f64();
                        println!(
                            "[{}/{}] order {order} pixel {ipix}: {} rows, {:.2} MB ({:.1} B/star) in {:.1}s",
                            sum.0,
                            pending,
                            st.rows,
                            st.bytes_on_disk as f64 / 1e6,
                            st.bytes_on_disk as f64 / st.rows.max(1) as f64,
                            dt
                        );
                    }
                    Err(e) => {
                        println!("FAILED order {order} pixel {ipix}: {e:#}");
                        sum.4.push(format!("o{order}_p{ipix}"));
                    }
                }
            });
        }
    });
    let (done, rows, bytes, reqs, failed) = sum.into_inner().unwrap();
    let elapsed = start.elapsed().as_secs_f64();
    println!(
        "Fetched {done} regions ({reqs} TAP requests): {rows} rows, {:.2} MB ({:.2} B/star) in {:.1}s ({:.0} rows/s)",
        bytes as f64 / 1e6,
        bytes as f64 / rows.max(1) as f64,
        elapsed,
        rows as f64 / elapsed.max(1e-6)
    );
    anyhow::ensure!(
        failed.is_empty(),
        "{} regions failed: run the same command again",
        failed.len()
    );
    Ok(())
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

/// Whether `gdr4distvel` files of the whole sky are undamaged, and have the same stars with a parallax as ESA's.
fn check_distvel(a: &Args) -> Result<()> {
    let (cache, dir) = (Path::new(a.need("cache")?), Path::new(a.need("distvel")?));
    let client = source_cdn::client()?;
    let all = source_cdn::catalog(&client, &catalog_dir_for(Some(cache)))?;
    let regions = source_distvel::unique_regions(&all);
    // Rows here, rows there, in both, with a parallax, those of them that are missing here, no distance here, a
    // range that does not contain the distance, and stars in both without a parallax, and without a brightness.
    let sums = Mutex::new([0u64; 9]);
    let examples = Mutex::new(Vec::new());
    build::parallel(regions.len(), a.num("jobs", 10)?, |i| {
        let (order, ipix) = regions[i];
        anyhow::ensure!(source_distvel::is_complete(dir, order, ipix), "order {order} pixel {ipix} is not complete");
        let table = source_distvel::load_region(dir, order, ipix)?;
        anyhow::ensure!(table.ids.is_sorted_by(|a, b| a < b), "order {order} pixel {ipix} is not sorted");
        let mut n = [0u64; 9];
        n[0] = table.ids.len() as u64;
        for v in &table.vals {
            n[5] += !(v.r_med_kinegeo > 0.0) as u64;
            n[6] += (v.r_med_kinegeo > 0.0 && !(v.r_lo_kinegeo <= v.r_med_kinegeo && v.r_med_kinegeo <= v.r_hi_kinegeo)) as u64;
        }
        let mut found = Vec::new();
        for f in all.iter().filter(|f| (f.order, f.ipix) == (order, ipix)) {
            source_cdn::read_file(&client, Some(cache), f, &[(0, u64::MAX >> 1)], |part| {
                n[1] += part.len() as u64;
                for r in &part {
                    let (has, is_here) = (r.parallax.is_finite(), table.ids.binary_search(&r.source_id).is_ok());
                    n[2] += is_here as u64;
                    n[3] += has as u64;
                    n[4] += (has && !is_here) as u64;
                    n[7] += (is_here && !has) as u64;
                    n[8] += (is_here && r.g.is_nan()) as u64;
                    if has != is_here {
                        found.push(r.source_id);
                    }
                }
                Ok(())
            })?;
        }
        let mut sums = sums.lock().unwrap();
        sums.iter_mut().zip(n).for_each(|(sum, n)| *sum += n);
        examples.lock().unwrap().extend(found.into_iter().take(1));
        Ok(())
    })?;
    let [here, there, both, parallax, missing, none, odd, without, dark] = sums.into_inner().unwrap();
    println!("{} regions are undamaged: {here} stars, {none} without a distance, {odd} with a range that does not contain it", regions.len());
    println!("ESA has {there} stars, {parallax} with a parallax, of which {missing} are missing here");
    println!("{} stars here are not in ESA's files, {without} have no parallax there, and {dark} no brightness", here - both);
    let mut examples = examples.into_inner().unwrap();
    examples.sort_unstable();
    println!("some that differ: {:?}", &examples[..examples.len().min(5)]);
    Ok(())
}

/// Joins cached `gaia-columns` with `gdr4distvel` sidecars and prints quantitative comparisons.
fn compare_distvel(a: &Args) -> Result<()> {
    let cache = Path::new(a.need("cache")?);
    let dv_dir = Path::new(a.need("distvel")?);
    let client = source_cdn::client()?;
    let all = source_cdn::catalog(&client, &catalog_dir_for(Some(cache)))?;
    let files = chosen_files(a, &all)?;
    anyhow::ensure!(!files.is_empty(), "no such file");

    let mut total_rows = 0u64;
    let mut matched = 0u64;
    let mut has_geo = 0u64;
    let mut has_kine = 0u64;
    let mut by_orig_kind = [0u64; 4]; // 0=none, 1=parallax, 2=gspphot, 3=weak
    let mut weak_with_kine = 0u64;
    let mut weak_with_geo_only = 0u64;
    let mut unreliable_total = 0u64;
    let mut unreliable_matched = 0u64;
    let mut unreliable_with_gsp = 0u64;
    let mut unreliable_gsp_lt100 = 0u64;
    let mut unreliable_gsp_lt25 = 0u64;
    let mut reliable_total = 0u64;
    let mut reliable_kine_lt100 = 0u64;
    // Reliable stars whose parallax is less than 1, 2 and 5 times its error, and the others.
    let mut reliable_by_snr = [0u64; 4];
    let mut processable = 0u64;
    let mut reliable_kine_lt25 = 0u64;
    let mut unreliable_near_100_weak = 0u64;
    let mut unreliable_near_100_geo = 0u64;
    let mut unreliable_near_100_kine = 0u64;
    let mut unreliable_near_25_weak = 0u64;
    let mut unreliable_near_25_kine = 0u64;
    let mut d_unrel_gsp = Vec::new();
    let mut d_unrel_kine = Vec::new();
    let mut d_rel_kine = Vec::new();
    let mut flags: HashMap<u16, u64> = HashMap::new();

    // Sampled distances (pc) for quantile summaries (every row if <= 2M, otherwise reservoir/stride)
    let mut d_weak = Vec::new();
    let mut d_weak_geo = Vec::new();
    let mut d_weak_kine = Vec::new();
    let mut d_gsp = Vec::new();
    let mut d_gsp_kine = Vec::new();
    let mut d_all_orig = Vec::new();
    let mut d_all_replace = Vec::new();
    // High-SNR plausibility checks: r_med_kinegeo / (1000/unbiased_parallax)
    let mut plx_missing_kine = 0u64;
    let mut plx_missing_geo = 0u64;
    let mut ratio_snr20 = Vec::new();
    let mut ratio_snr10 = Vec::new();
    let mut ratio_snr5 = Vec::new();
    let mut ratio_near100 = Vec::new();
    let mut ratio_m7 = Vec::new();
    // (abs_log_ratio, source_id, g, snr, d_plx, d_geo, d_kine, flag)
    let mut worst_outliers: Vec<(f64, u64, f32, f32, f64, f32, f32, u16)> = Vec::new();
    let mut outliers_1p5 = 0u64;
    let mut outliers_2p0 = 0u64;

    for f in &files {
        let table = source_distvel::load_region(dv_dir, f.order, f.ipix)?;
        source_cdn::read_file(&client, Some(cache), f, &[(0, u64::MAX >> 1)], |mut part| {
            matched += table.attach(&mut part) as u64;
            for r in &part {
                total_rows += 1;
                processable += r.parallax.is_finite() as u64;
                if r.r_med_geo > 0.0 {
                    has_geo += 1;
                }
                if r.r_med_kinegeo > 0.0 {
                    has_kine += 1;
                }
                if r.distvel_flag != 0 {
                    *flags.entry(r.distvel_flag).or_insert(0) += 1;
                }
                let orig = r.distance();
                let repl = r.distance_with(model::DistVelMode::ReplaceWeak);
                if let Some((d, _)) = orig {
                    d_all_orig.push(d);
                }
                if let Some((d, _)) = repl {
                    d_all_replace.push(d);
                }
                match orig {
                    None => by_orig_kind[0] += 1,
                    Some((d_plx, model::DistKind::Parallax)) => {
                        by_orig_kind[1] += 1;
                        if r.r_med_kinegeo > 0.0 {
                            let ratio = r.r_med_kinegeo as f64 / d_plx;
                            let snr = r.parallax_over_error;
                            if snr >= 20.0 {
                                ratio_snr20.push(ratio);
                            } else if snr >= 10.0 {
                                ratio_snr10.push(ratio);
                            } else {
                                ratio_snr5.push(ratio);
                            }
                            if d_plx < 100.0 {
                                ratio_near100.push(ratio);
                            }
                            if (240.0..=310.0).contains(&d_plx) {
                                ratio_m7.push(ratio);
                            }
                            if ratio > 1.5 || ratio < 1.0 / 1.5 {
                                outliers_1p5 += 1;
                            }
                            if ratio > 2.0 || ratio < 0.5 {
                                outliers_2p0 += 1;
                            }
                            let score = ratio.ln().abs();
                            if worst_outliers.len() < 8
                                || score > worst_outliers.last().unwrap().0
                            {
                                worst_outliers.push((
                                    score,
                                    r.source_id,
                                    r.g,
                                    snr,
                                    d_plx,
                                    r.r_med_geo,
                                    r.r_med_kinegeo,
                                    r.distvel_flag,
                                ));
                                worst_outliers.sort_by(|a, b| b.0.total_cmp(&a.0));
                                worst_outliers.truncate(8);
                            }
                        } else {
                            plx_missing_kine += 1;
                            if !(r.r_med_geo > 0.0) {
                                plx_missing_geo += 1;
                            }
                        }
                    }
                    Some((d, model::DistKind::Gspphot)) => {
                        by_orig_kind[2] += 1;
                        d_gsp.push(d);
                        if r.r_med_kinegeo > 0.0 {
                            d_gsp_kine.push(r.r_med_kinegeo as f64);
                        }
                    }
                    Some((d, model::DistKind::Weak)) => {
                        by_orig_kind[3] += 1;
                        d_weak.push(d);
                        if r.r_med_kinegeo > 0.0 {
                            weak_with_kine += 1;
                            d_weak_kine.push(r.r_med_kinegeo as f64);
                        } else if r.r_med_geo > 0.0 {
                            weak_with_geo_only += 1;
                        }
                        if r.r_med_geo > 0.0 {
                            d_weak_geo.push(r.r_med_geo as f64);
                        }
                    }
                }
                if r.unreliable {
                    unreliable_total += 1;
                    if r.r_med_geo > 0.0 || r.r_med_kinegeo > 0.0 {
                        unreliable_matched += 1;
                    }
                    if r.distance_gspphot > 0.0 {
                        unreliable_with_gsp += 1;
                        d_unrel_gsp.push(r.distance_gspphot as f64);
                        if r.distance_gspphot < 100.0 {
                            unreliable_gsp_lt100 += 1;
                        }
                        if r.distance_gspphot < 25.0 {
                            unreliable_gsp_lt25 += 1;
                        }
                    }
                    if let Some((d, model::DistKind::Weak)) = orig {
                        if d < 100.0 {
                            unreliable_near_100_weak += 1;
                        }
                        if d < 25.0 {
                            unreliable_near_25_weak += 1;
                        }
                    }
                    if r.r_med_geo > 0.0 && r.r_med_geo < 100.0 {
                        unreliable_near_100_geo += 1;
                    }
                    if r.r_med_kinegeo > 0.0 {
                        d_unrel_kine.push(r.r_med_kinegeo as f64);
                        if r.r_med_kinegeo < 100.0 {
                            unreliable_near_100_kine += 1;
                        }
                        if r.r_med_kinegeo < 25.0 {
                            unreliable_near_25_kine += 1;
                        }
                    }
                } else if r.r_med_kinegeo > 0.0 {
                    reliable_total += 1;
                    d_rel_kine.push(r.r_med_kinegeo as f64);
                    let snr = r.parallax_over_error;
                    reliable_by_snr[[1.0, 2.0, 5.0].iter().filter(|&&limit| snr >= limit).count()] += 1;
                    if r.r_med_kinegeo < 100.0 {
                        reliable_kine_lt100 += 1;
                    }
                    if r.r_med_kinegeo < 25.0 {
                        reliable_kine_lt25 += 1;
                    }
                }
            }
            Ok(())
        })?;
    }

    let pct = |n: u64, d: u64| 100.0 * n as f64 / d.max(1) as f64;
    println!("=== gdr4distvel comparison ({} GaiaSource files) ===", files.len());
    println!(
        "Rows: {total_rows} | matched in gdr4distvel: {matched} ({:.1}%) | r_med_geo: {has_geo} ({:.1}%) | r_med_kinegeo: {has_kine} ({:.1}%)",
        pct(matched, total_rows),
        pct(has_geo, total_rows),
        pct(has_kine, total_rows)
    );
    println!(
        "Original kinds: Parallax={} ({:.1}%), Gspphot={} ({:.1}%), Weak={} ({:.1}%), None={} ({:.1}%)",
        by_orig_kind[1],
        pct(by_orig_kind[1], total_rows),
        by_orig_kind[2],
        pct(by_orig_kind[2], total_rows),
        by_orig_kind[3],
        pct(by_orig_kind[3], total_rows),
        by_orig_kind[0],
        pct(by_orig_kind[0], total_rows),
    );
    println!(
        "Of {} Weak stars: {:.1}% get r_med_kinegeo, {:.1}% get r_med_geo only, {:.1}% remain fallback",
        by_orig_kind[3],
        pct(weak_with_kine, by_orig_kind[3]),
        pct(weak_with_geo_only, by_orig_kind[3]),
        pct(by_orig_kind[3] - weak_with_kine - weak_with_geo_only, by_orig_kind[3]),
    );
    println!(
        "Unreliable astrometry: {unreliable_total} total ({unreliable_matched} in gdr4distvel, {unreliable_with_gsp} have gspphot) | <100pc: Weak={unreliable_near_100_weak}, geo={unreliable_near_100_geo}, kinegeo={unreliable_near_100_kine}, gspphot={unreliable_gsp_lt100} | <25pc: Weak={unreliable_near_25_weak}, kinegeo={unreliable_near_25_kine}, gspphot={unreliable_gsp_lt25}"
    );
    println!(
        "Reliable   astrometry: {reliable_total} in gdr4distvel | <100pc: kinegeo={reliable_kine_lt100} | <25pc: kinegeo={reliable_kine_lt25}"
    );

    let [under_1, under_2, under_5, good] = reliable_by_snr.map(|n| pct(n, reliable_total));
    println!(
        "Reliable by parallax/error: {under_1:.1}% below 1, {under_2:.1}% from 1 to 2, {under_5:.1}% from 2 to 5, {good:.1}% above. Below 1 or 2, the distance is mostly what the model of the Galaxy expects"
    );
    println!("With a parallax: {processable}, of which {:.3}% are in gdr4distvel. Much less than 100% means a damaged download", pct(matched, processable));

    let mut flag_list: Vec<(u16, u64)> = flags.into_iter().collect();
    flag_list.sort_by(|a, b| b.1.cmp(&a.1));
    print!("Top flags:");
    for (fl, cnt) in flag_list.iter().take(6) {
        print!(" {fl}={cnt} ({:.1}%)", pct(*cnt, matched));
    }
    println!();

    let show_q = |label: &str, v: &mut Vec<f64>| {
        v.sort_unstable_by(|a, b| a.total_cmp(b));
        println!(
            "  {label:<24} n={:<8} p10={:>7.0}  p25={:>7.0}  p50={:>7.0}  p75={:>7.0}  p90={:>7.0} pc",
            v.len(),
            percentile(v, 0.10),
            percentile(v, 0.25),
            percentile(v, 0.50),
            percentile(v, 0.75),
            percentile(v, 0.90),
        );
    };
    println!("Distance quantiles:");
    show_q("Weak (current formula)", &mut d_weak);
    show_q("Weak -> r_med_geo", &mut d_weak_geo);
    show_q("Weak -> r_med_kinegeo", &mut d_weak_kine);
    show_q("Gspphot (ESA)", &mut d_gsp);
    show_q("Gspphot -> r_med_kinegeo", &mut d_gsp_kine);
    show_q("Unrel -> gspphot", &mut d_unrel_gsp);
    show_q("Unrel -> r_med_kinegeo", &mut d_unrel_kine);
    show_q("Rel   -> r_med_kinegeo", &mut d_rel_kine);
    show_q("All placed (current)", &mut d_all_orig);
    show_q("All placed (replace-wk)", &mut d_all_replace);

    println!(
        "High-SNR Parallax plausibility (n={}, missing kinegeo={plx_missing_kine}, missing both={plx_missing_geo}, >1.5x={outliers_1p5}, >2x={outliers_2p0}):",
        by_orig_kind[1]
    );
    let show_r = |label: &str, v: &mut Vec<f64>| {
        if v.is_empty() {
            println!("  {label:<24} n=0");
            return;
        }
        v.sort_unstable_by(|a, b| a.total_cmp(b));
        println!(
            "  {label:<24} n={:<8} p01={:>6.3}  p10={:>6.3}  p50={:>6.3}  p90={:>6.3}  p99={:>6.3}",
            v.len(),
            percentile(v, 0.01),
            percentile(v, 0.10),
            percentile(v, 0.50),
            percentile(v, 0.90),
            percentile(v, 0.99),
        );
    };
    show_r("kinegeo/plx SNR>=20", &mut ratio_snr20);
    show_r("kinegeo/plx 10<=SNR<20", &mut ratio_snr10);
    show_r("kinegeo/plx  5<=SNR<10", &mut ratio_snr5);
    show_r("kinegeo/plx d<100pc", &mut ratio_near100);
    show_r("kinegeo/plx 240..310pc", &mut ratio_m7);
    if !worst_outliers.is_empty() {
        println!("  Worst high-SNR outliers (r_med_kinegeo vs 1000/w):");
        for (_, sid, g, snr, d_plx, d_geo, d_kine, fl) in worst_outliers.iter().take(5) {
            println!(
                "    id={sid} G={g:.2} SNR={snr:.1} plx={d_plx:.1}pc geo={d_geo:.1}pc kine={d_kine:.1}pc ratio={:.2}x flag={fl}",
                *d_kine as f64 / d_plx
            );
        }
    }
    Ok(())
}

/// Galactic longitude and latitude, radius in degrees, and distance in pc of objects that fill their middle on the sky,
/// so that most stars there belong to them.
const KNOWN: [(&str, f64, f64, f64, f64); 12] = [
    ("M67", 215.70, 31.90, 0.2, 860.0),
    ("NGC 6397", 338.17, -11.96, 0.08, 2_480.0),
    ("47 Tucanae", 305.89, -44.89, 0.15, 4_520.0),
    ("Omega Centauri", 309.10, 14.97, 0.15, 5_430.0),
    ("M13", 59.01, 40.91, 0.08, 7_420.0),
    ("M5", 3.86, 46.80, 0.08, 7_480.0),
    ("M92", 68.34, 34.86, 0.06, 8_500.0),
    ("M3", 42.22, 78.71, 0.08, 10_180.0),
    ("M15", 65.01, -27.31, 0.06, 10_710.0),
    ("M2", 53.37, -35.77, 0.06, 11_690.0),
    ("LMC", 280.47, -32.89, 0.7, 49_600.0),
    ("SMC", 302.81, -44.33, 0.5, 62_400.0),
];

/// Where each way to choose distances puts the stars of [`KNOWN`] objects.
fn known_distances(a: &Args) -> Result<()> {
    let (cache, dir) = (Path::new(a.need("cache")?), Path::new(a.need("distvel")?));
    let members = a.get("members").map(|d| members::Members::load(Path::new(d))).transpose()?;
    let client = source_cdn::client()?;
    let all = source_cdn::catalog(&client, &catalog_dir_for(Some(cache)))?;
    println!("Median distance in pc, and stars within 20% of the true one. `plausible` is what the app shows without `+ Unreliable`");
    build::parallel(KNOWN.len(), a.num("jobs", 4)?, |n| {
        let (name, l, b, radius, truth) = KNOWN[n];
        let middle = sky::lb_to_galactic(l, b, 1.0);
        let (lon, lat) = sky::galactic_to_lonlat(middle);
        let files = all.iter().filter(|f| cdshealpix::nested::hash(f.order, lon, lat) == f.ipix);
        let mut rows = Vec::new();
        for f in files {
            let Ok(table) = source_distvel::load_region(dir, f.order, f.ipix) else {
                println!("{name}: no distances downloaded yet");
                return Ok(());
            };
            source_cdn::read_file(&client, Some(cache), f, &[(0, u64::MAX >> 1)], |mut part| {
                table.attach(&mut part);
                if let Some(m) = &members {
                    m.attach(&mut part);
                }
                rows.extend(part.into_iter().filter(|r| {
                    let p = sky::radec_to_galactic(r.ra, r.dec);
                    p.iter().zip(middle).map(|(a, b)| a * b).sum::<f64>() > radius.to_radians().cos()
                }));
                Ok(())
            })?;
        }
        let mut text = format!("{name}: {} stars, {truth} pc", rows.len());
        for mode in [model::DistVelMode::None, model::DistVelMode::PreferKinegeo, model::DistVelMode::Members] {
            for (tier, guesses) in [("plausible", false), ("all", true)] {
                let mut found: Vec<f64> = rows
                    .iter()
                    .filter_map(|r| r.distance_with(mode))
                    .filter(|d| guesses || d.1 != model::DistKind::Weak)
                    .map(|d| d.0)
                    .collect();
                found.sort_unstable_by(f64::total_cmp);
                let near = found.iter().filter(|&&d| (d / truth - 1.0).abs() < 0.2).count();
                text += &format!(
                    "\n  {:<15}{tier:<10} {:>8} stars, median {:>7.0} pc, quartiles {:>6.0} to {:>6.0}, right {:>5.1}%",
                    mode.name(), found.len(), percentile(&found, 0.5), percentile(&found, 0.25), percentile(&found, 0.75),
                    100.0 * near as f64 / found.len().max(1) as f64,
                );
            }
        }
        println!("{text}");
        Ok(())
    })
}

/// For stars that ESA marks as unreliable and that have both a distance from their spectrum and one from gdr4distvel:
/// how many each of them puts close to the Sun, and how well each finds [`KNOWN`] objects.
fn marked_distances(a: &Args) -> Result<()> {
    let (cache, dir) = (Path::new(a.need("cache")?), Path::new(a.need("distvel")?));
    let client = source_cdn::client()?;
    let all = source_cdn::catalog(&client, &catalog_dir_for(Some(cache)))?;
    let every: usize = a.num("every", 28)?;
    // Marked stars, those with both distances, of the latter those within 100 and 500 pc by each, and all
    // marked stars within 100 pc.
    let sums = Mutex::new([0u64; 7]);
    let ratios = Mutex::new(Vec::new());
    let picked: Vec<_> = all.iter().step_by(every).collect();
    build::parallel(picked.len(), a.num("jobs", 3)?, |i| {
        let f = picked[i];
        let table = source_distvel::load_region(dir, f.order, f.ipix)?;
        source_cdn::read_file(&client, Some(cache), f, &[(0, u64::MAX >> 1)], |mut part| {
            table.attach(&mut part);
            let (mut n, mut r) = ([0u64; 7], Vec::new());
            for s in part.iter().filter(|s| s.unreliable) {
                n[0] += 1;
                n[6] += (s.r_med_kinegeo < 100.0) as u64;
                if s.distance_gspphot > 0.0 && s.r_med_kinegeo > 0.0 {
                    n[1] += 1;
                    n[2] += (s.distance_gspphot < 100.0) as u64;
                    n[3] += (s.r_med_kinegeo < 100.0) as u64;
                    n[4] += (s.distance_gspphot < 500.0) as u64;
                    n[5] += (s.r_med_kinegeo < 500.0) as u64;
                    r.push(s.distance_gspphot / s.r_med_kinegeo);
                }
            }
            sums.lock().unwrap().iter_mut().zip(n).for_each(|(a, b)| *a += b);
            ratios.lock().unwrap().extend(r);
            Ok(())
        })?;
        Ok(())
    })?;
    let n = sums.into_inner().unwrap();
    let mut r: Vec<f64> = ratios.into_inner().unwrap().into_iter().map(|v| v as f64).collect();
    r.sort_unstable_by(f64::total_cmp);
    println!("{} files: {} marked stars, {} of them within 100 pc by gdr4distvel, {} have both distances", picked.len(), n[0], n[6], n[1]);
    println!("of those with both, within 100 pc: {} by spectrum, {} by gdr4distvel; within 500 pc: {} and {}", n[2], n[3], n[4], n[5]);
    println!("spectrum / gdr4distvel: 10% {:.2}, median {:.2}, 90% {:.2}", percentile(&r, 0.1), percentile(&r, 0.5), percentile(&r, 0.9));
    println!("In known objects, stars with both: median distance in pc and share within 20%, by spectrum and by gdr4distvel");
    build::parallel(KNOWN.len(), a.num("jobs", 3)?, |k| {
        let (name, l, b, radius, truth) = KNOWN[k];
        let middle = sky::lb_to_galactic(l, b, 1.0);
        let (lon, lat) = sky::galactic_to_lonlat(middle);
        let mut found = [const { Vec::new() }; 2];
        for f in all.iter().filter(|f| cdshealpix::nested::hash(f.order, lon, lat) == f.ipix) {
            let table = source_distvel::load_region(dir, f.order, f.ipix)?;
            source_cdn::read_file(&client, Some(cache), f, &[(0, u64::MAX >> 1)], |mut part| {
                table.attach(&mut part);
                for r in part.iter().filter(|r| r.distance_gspphot > 0.0 && r.r_med_kinegeo > 0.0) {
                    let p = sky::radec_to_galactic(r.ra, r.dec);
                    if p.iter().zip(middle).map(|(a, b)| a * b).sum::<f64>() > radius.to_radians().cos() {
                        found[r.unreliable as usize].push([r.distance_gspphot as f64, r.r_med_kinegeo as f64]);
                    }
                }
                Ok(())
            })?;
        }
        let mut text = format!("{name} ({truth} pc)");
        for (stars, label) in found.iter().zip(["unmarked", "marked"]) {
            text += &format!("; {label} {}", stars.len());
            for i in 0..2 {
                let mut d: Vec<f64> = stars.iter().map(|s| s[i]).collect();
                d.sort_unstable_by(f64::total_cmp);
                let near = d.iter().filter(|&&d| (d / truth - 1.0).abs() < 0.2).count();
                text += &format!(" | {:.0} {:.0}%", percentile(&d, 0.5), 100.0 * near as f64 / d.len().max(1) as f64);
            }
        }
        println!("{text}");
        Ok(())
    })
}

/// Registers an already-built chunk folder into `<root>/catalog.json` without rebuilding it.
fn register_release(a: &Args) -> Result<()> {
    let root = Path::new(a.need("root")?);
    let id = a.need("id")?;
    catalog::validate_id(id)?;
    let rel_path = catalog::normalize_rel_path(a.need("path")?)?;
    let target = root.join(&rel_path);
    let (stars, bands) = catalog::inspect_release_dir(&target)?;

    let coverage = if a.get("region").is_some() || a.get("sky").is_some() {
        let cache_hint = a
            .get("cache")
            .map(PathBuf::from)
            .or_else(|| Some(root.join("inputs").join("gaia-columns")));
        let all = source_cdn::catalog(&source_cdn::client()?, &catalog_dir_for(cache_hint.as_deref()))?;
        let files = chosen_files(a, &all)?;
        catalog::coverage_for(&files, false, None)
    } else {
        catalog::ReleaseCoverage::All
    };

    let distvel_mode = a.get("distvel-mode").unwrap_or("none").to_string();
    let entry = catalog::ReleaseEntry {
        id: id.to_string(),
        label: a.get("label").unwrap_or(id).to_string(),
        path: rel_path,
        created: catalog::utc_now_iso(),
        stars,
        recipe: catalog::ReleaseRecipe {
            distvel_mode,
            bands,
        },
        coverage,
    };
    let set_default = a.get("set-default") == Some("yes");
    let cat = catalog::append_release(root, entry, set_default)?;
    println!(
        "registered release {id:?} ({stars} stars) in {}/catalog.json ({} total releases, default={:?})",
        root.display(),
        cat.releases.len(),
        cat.default
    );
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
