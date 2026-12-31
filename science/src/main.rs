//! Repeats the way from the published catalogues to the stars of the map. See `README.md`.

mod measure;

use anyhow::{anyhow, ensure, Context, Result};
use parquet::data_type::{DoubleType, FloatType, Int32Type, Int64Type};
use parquet::file::properties::WriterProperties;
use parquet::file::writer::SerializedFileWriter;
use science::distance::{MAX_PC, NO_DISTANCE_PC};
use science::files::gaia::{self, SkyFile};
use science::files::{bright, clusters, corrections, files_at, gdr4distvel, members, parallel, Inputs, ALL_IDS};
use science::{place, Kind, Mode, PlacedStar, RawStar};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

const USAGE: &str = "\
science fetch    --gaia DIR [--distances DIR] PLACE [--jobs 4]     download the used columns of ESA's files (100 GB), and gdr4distvel (30 GB).
                                                                 Repeat it if something failed: finished files are skipped
science members  --members DIR --cluster-members members.parquet    download ESA's list of the stars of the Magellanic Clouds, and
                                                                 add those of globular clusters. With --gaia DIR, also compare
                                                                 our plane of the Large Cloud with ESA's
science clusters --clusters clusters.parquet --page parameter.html  print globular_clusters.csv, made from these two files
science bright   --answers DIR --out bright_stars.csv             make the list of bright stars that need a better distance, from
                                                                 tables in ESA's archive. Its answers are kept in the folder
science corrections --gaia DIR --corrections DIR --answers DIR       collect what replaces known mistakes in ESA's main table, from its other
                                                                 tables. Needs all of the sky. Its answers are kept in the folder
science check    --gaia DIR --distances DIR                      whether the downloads are complete and fit together
science ingest   --gaia DIR --corrections DIR [--distances DIR] [--members DIR] PLACE [--mode MODE] [--out DIR] [--jobs 8]
                                                                 decide where each star is. Prints a summary with a checksum, and
                                                                 with --out writes the stars as Parquet files
science measure  --gaia DIR --corrections DIR --distances DIR --members DIR PLACE  how good the distances are: the numbers in DISTANCES.md
PLACE is --all yes, or --region 110,0012 (names of ESA's files), or --sky L,B (Galactic degrees), or --every N (one of N files).
MODE is none, prefer-kinegeo or kinegeo-members. Without it, all three that the given folders are enough for.";

struct Args(HashMap<String, String>);

impl Args {
    fn get(&self, k: &str) -> Option<&str> {
        self.0.get(k).map(String::as_str)
    }

    fn path(&self, k: &str) -> Option<&Path> {
        self.get(k).map(Path::new)
    }

    fn need(&self, k: &str) -> Result<&Path> {
        self.path(k).with_context(|| format!("--{k} is missing\n{USAGE}"))
    }

    fn jobs(&self, usual: usize) -> Result<usize> {
        self.get("jobs").map_or(Ok(usual), |v| v.parse().context("--jobs is no number"))
    }

    /// ESA's list of files, and those of them at PLACE.
    fn files(&self) -> Result<(Vec<SkyFile>, Vec<SkyFile>)> {
        let all = gaia::catalog(&gaia::client()?, self.need("gaia")?)?;
        let chosen: Vec<SkyFile> = match (self.get("all"), self.get("region"), self.get("sky"), self.get("every")) {
            (Some("yes"), None, None, None) => all.clone(),
            (None, Some(names), None, None) => {
                let names: Vec<String> = names.split(',').map(|n| format!("region={n}/")).collect();
                all.iter().filter(|f| names.iter().any(|n| f.path.contains(n))).cloned().collect()
            }
            (None, None, Some(place), None) => {
                let (l, b) = place.split_once(',').context("--sky needs two numbers")?;
                files_at(&all, l.parse()?, b.parse()?)
            }
            (None, None, None, Some(n)) => all.iter().step_by(n.parse::<usize>()?.max(1)).cloned().collect(),
            _ => return Err(anyhow!("say which part of the sky\n{USAGE}")),
        };
        ensure!(!chosen.is_empty(), "ESA has no such file");
        Ok((all, chosen))
    }

    fn inputs(&self) -> Result<Inputs> {
        Inputs::open(self.need("gaia")?, self.need("corrections")?, self.path("distances"), self.path("members"))
    }
}

fn main() -> Result<()> {
    let mut argv = std::env::args().skip(1);
    let command = argv.next().unwrap_or_default();
    let mut map = HashMap::new();
    while let Some(k) = argv.next() {
        let k = k.strip_prefix("--").with_context(|| format!("unexpected {k:?}\n{USAGE}"))?.to_string();
        map.insert(k, argv.next().context(USAGE)?);
    }
    let a = Args(map);
    match command.as_str() {
        "fetch" => fetch(&a),
        "members" => fetch_members(&a),
        "clusters" => {
            print!("{}", clusters::table(a.need("clusters")?, a.need("page")?)?);
            Ok(())
        }
        "bright" => Ok(std::fs::write(a.need("out")?, bright::table(a.need("answers")?)?)?),
        "corrections" => corrections::fetch(a.need("corrections")?, a.need("gaia")?, a.need("answers")?, a.jobs(8)?),
        "check" => measure::check(a.need("gaia")?, a.need("distances")?, a.jobs(8)?),
        "ingest" => ingest(&a),
        "measure" => {
            let (all, files) = a.files()?;
            measure::measure(&a.inputs()?, &all, &files, a.jobs(4)?)
        }
        _ => {
            println!("{USAGE}");
            Ok(())
        }
    }
}

/// Runs all of these and says which failed.
fn try_all(what: &str, n: usize, jobs: usize, work: impl Fn(usize) -> Result<u64> + Sync) -> Result<()> {
    println!("{n} {what} to download");
    let start = Instant::now();
    let done = Mutex::new((0, 0u64, 0));
    parallel(n, jobs, |i| {
        let got = work(i);
        let mut done = done.lock().unwrap();
        match got {
            Ok(bytes) => done.1 += bytes,
            Err(e) => {
                println!("FAILED: {e:#}");
                done.2 += 1;
            }
        }
        done.0 += 1;
        if done.0 % 50 == 0 || done.0 == n {
            println!("PROGRESS {} of {n} {what}, {:.1} GB: {:.0} s", done.0, done.1 as f64 / 1e9, start.elapsed().as_secs_f64());
        }
        Ok(())
    })?;
    let failed = done.into_inner().unwrap().2;
    ensure!(failed == 0, "{failed} {what} failed: run the same command again");
    Ok(())
}

fn fetch(a: &Args) -> Result<()> {
    let (dir, jobs) = (a.need("gaia")?, a.jobs(4)?);
    std::fs::create_dir_all(dir)?;
    let (_, files) = a.files()?;
    let client = gaia::client()?;
    let todo: Vec<&SkyFile> = files.iter().filter(|f| !gaia::cached_path(dir, f).exists()).collect();
    try_all("of ESA's files", todo.len(), jobs, |i| {
        gaia::fetch(&client, todo[i], dir).with_context(|| todo[i].path.clone())
    })?;
    // Separate, because these were needed later.
    let todo: Vec<&SkyFile> = files.iter().filter(|f| !gaia::origins_path(dir, f).exists()).collect();
    try_all("files with the origins of the stars", todo.len(), jobs, |i| {
        gaia::fetch_origins(&client, todo[i], dir).with_context(|| todo[i].path.clone())
    })?;
    let Some(dir) = a.path("distances") else { return Ok(()) };
    std::fs::create_dir_all(dir)?;
    let mut todo = gdr4distvel::unique_regions(&files);
    todo.retain(|&(order, ipix)| !gdr4distvel::is_complete(dir, order, ipix));
    let client = gdr4distvel::client()?;
    try_all("regions of gdr4distvel", todo.len(), jobs, |i| {
        Ok(gdr4distvel::fetch_region(&client, dir, todo[i].0, todo[i].1)?.bytes_on_disk)
    })
}

fn fetch_members(a: &Args) -> Result<()> {
    members::fetch(a.need("members")?, a.need("cluster-members")?, a.jobs(4)?)?;
    let Some(dir) = a.path("gaia") else { return Ok(()) };
    let client = gaia::client()?;
    let all = gaia::catalog(&client, dir)?;
    members::check_plane(|ids| {
        let has = |f: &&SkyFile| {
            let (lo, hi) = science::files::id_range(f.order, f.ipix);
            ids.partition_point(|id| *id < lo) < ids.partition_point(|id| *id <= hi)
        };
        let mut places = Vec::new();
        for f in all.iter().filter(has).step_by(5) {
            gaia::read_file(&client, Some(dir), f, &[ALL_IDS], |part| {
                places.extend(part.iter().map(|s| (s.source_id, s.ra, s.dec)));
                Ok(())
            })?;
        }
        Ok(places)
    })
}

/// What became of the stars in one version of the map.
#[derive(Default, Clone, Copy)]
struct Summary {
    /// By [`Kind`].
    stars: [u64; 3],
    left_out: u64,
    /// Without a distance, and at the largest one.
    nowhere: u64,
    farthest: u64,
    members: u64,
    /// The same for the same stars with the same distances and kinds, in any order.
    checksum: u64,
}

impl Summary {
    fn add(&mut self, s: &RawStar, placed: Option<&PlacedStar>, mode: Mode) {
        let Some(p) = placed else {
            self.left_out += 1;
            return;
        };
        self.stars[p.kind as usize - 1] += 1;
        self.nowhere += (p.distance_pc == NO_DISTANCE_PC) as u64;
        self.farthest += (p.distance_pc == MAX_PC) as u64;
        self.members += (mode == Mode::WithMembers && s.member_of.is_some()) as u64;
        let words = [s.source_id, ((p.distance_pc as f32).to_bits() as u64) << 32 | (p.g as f32).to_bits() as u64, p.kind as u64];
        self.checksum = self.checksum.wrapping_add(words.into_iter().fold(0, |h, w| {
            let h = (h ^ w).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            h ^ h >> 29
        }));
    }

    fn join(&mut self, o: &Self) {
        (0..3).for_each(|i| self.stars[i] += o.stars[i]);
        self.left_out += o.left_out;
        self.nowhere += o.nowhere;
        self.farthest += o.farthest;
        self.members += o.members;
        self.checksum = self.checksum.wrapping_add(o.checksum);
    }
}

fn ingest(a: &Args) -> Result<()> {
    let start = Instant::now();
    let (_, files) = a.files()?;
    let inputs = a.inputs()?;
    let modes = match a.get("mode") {
        Some(name) => vec![Mode::parse(name).with_context(|| format!("unknown mode {name:?}\n{USAGE}"))?],
        None => {
            let enough = 1 + (a.get("distances").is_some() as usize) * (1 + a.get("members").is_some() as usize);
            Mode::ALL[..enough].to_vec()
        }
    };
    // Each of them needs all that the ones before it need.
    let most = *modes.last().unwrap();
    inputs.check(&files, most)?;
    let out = a.path("out");
    if let Some(out) = out {
        for m in &modes {
            std::fs::create_dir_all(out.join(m.name()))?;
        }
    }
    let total = Mutex::new((vec![Summary::default(); modes.len()], 0));
    parallel(files.len(), a.jobs(8)?, |i| {
        let mut sums = vec![Summary::default(); modes.len()];
        let mut kept = vec![Vec::new(); modes.len()];
        inputs.read(&files[i], ALL_IDS, most, |part| {
            for (m, mode) in modes.iter().enumerate() {
                for s in &part {
                    let placed = place(s, *mode);
                    sums[m].add(s, placed.as_ref(), *mode);
                    kept[m].extend(placed.filter(|_| out.is_some()).map(|p| (*s, p)));
                }
            }
            Ok(())
        })?;
        if let Some(out) = out {
            let name = files[i].path.rsplit('/').next().unwrap();
            for (mode, stars) in modes.iter().zip(&kept) {
                write(&out.join(mode.name()).join(name), stars).with_context(|| name.to_string())?;
            }
        }
        let mut total = total.lock().unwrap();
        total.0.iter_mut().zip(&sums).for_each(|(t, s)| t.join(s));
        total.1 += 1;
        if total.1 % 200 == 0 {
            println!("PROGRESS {} of {} files: {:.0} s", total.1, files.len(), start.elapsed().as_secs_f64());
        }
        Ok(())
    })?;
    for (mode, s) in modes.iter().zip(total.into_inner().unwrap().0) {
        let [parallax, estimate, unreliable] = [Kind::Parallax, Kind::Estimate, Kind::Unreliable].map(|k| s.stars[k as usize - 1]);
        println!(
            "{}: {} stars, checksum {:016x}\n  {parallax} by a good parallax, {estimate} estimated, {unreliable} unreliable\n  \
             {} left out, {} without a distance, {} at the largest one, {} in clusters and Clouds",
            mode.name(), s.stars.iter().sum::<u64>(), s.checksum, s.left_out, s.nowhere, s.farthest, s.members,
        );
    }
    println!("{} files: {:.0} s", files.len(), start.elapsed().as_secs_f64());
    Ok(())
}

/// The stars of one of ESA's files as a Parquet file. Unknown values are NaN.
fn write(path: &Path, stars: &[(RawStar, PlacedStar)]) -> Result<()> {
    const SCHEMA: &str = "message stars {
        required int64 source_id; required double x_pc; required double y_pc; required double z_pc; required double distance_pc;
        required double abs_g; required float g; required float bp_rp; required float ag; required float ebpminrp;
        required int32 kind; }";
    let schema = parquet::schema::parser::parse_message_type(SCHEMA)?;
    let compression = parquet::basic::Compression::ZSTD(Default::default());
    let properties = WriterProperties::builder().set_compression(compression).build();
    let part = path.with_extension("part");
    let mut file = SerializedFileWriter::new(std::fs::File::create(&part)?, schema.into(), properties.into())?;
    let mut group = file.next_row_group()?;
    macro_rules! column {
        ($kind:ty, $value:expr) => {{
            let values: Vec<_> = stars.iter().map($value).collect();
            let mut column = group.next_column()?.context("too few columns")?;
            column.typed::<$kind>().write_batch(&values, None, None)?;
            column.close()?;
        }};
    }
    column!(Int64Type, |(s, _)| s.source_id as i64);
    column!(DoubleType, |(_, p)| p.position[0]);
    column!(DoubleType, |(_, p)| p.position[1]);
    column!(DoubleType, |(_, p)| p.position[2]);
    column!(DoubleType, |(_, p)| p.distance_pc);
    column!(DoubleType, |(_, p)| p.abs_g);
    column!(FloatType, |(s, _)| s.g);
    column!(FloatType, |(s, _)| s.bp_rp);
    column!(FloatType, |(s, _)| s.ag);
    column!(FloatType, |(s, _)| s.ebpminrp);
    column!(Int32Type, |(_, p)| p.kind as i32);
    group.close()?;
    file.close()?;
    // Renamed when complete, so a file with the final name is always whole.
    Ok(std::fs::rename(part, path)?)
}
