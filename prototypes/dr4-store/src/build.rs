//! Makes the packed files straight from ESA's cached columns, without a database.
//!
//! 1. Read a sample of every file, to cut the cells into parts with about the same number of stars.
//! 2. Read all files in parallel. Append each file's stars to one temporary file per part.
//! 3. Sort and compress the parts in parallel, and write them in order. Each temporary file is
//!    deleted once it is read, so the disk never holds all of them next to the finished files.

use crate::model::{place, Cell, Grid, Placed, DETAIL_BYTES, RENDER_BYTES};
use crate::pack::{self, Chunk, Packed};
use crate::source_cdn::{self, SkyFile};
use crate::store::Store;
use anyhow::{Context, Result};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::Instant;

/// Rows of `gaiadr4.gaia_source`.
pub const ALL_ROWS: u64 = 2_000_033_276;
/// Bytes before each run of stars in one cell: cell and number of stars.
const RUN_BYTES: usize = 12;

pub struct Options<'a> {
    pub cache: &'a Path,
    pub out: &'a Path,
    pub jobs: usize,
    pub parts: usize,
    pub grid: Grid,
    pub whole_sky: bool,
}

/// Runs `work` for 0..n on `jobs` threads, until one fails.
pub fn parallel(n: usize, jobs: usize, work: impl Fn(usize) -> Result<()> + Sync) -> Result<()> {
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        let threads: Vec<_> = (0..jobs)
            .map(|_| {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, Relaxed);
                    if i >= n {
                        return Ok(());
                    }
                    if let Err(e) = work(i) {
                        next.store(n, Relaxed);
                        return Err(e);
                    }
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|t| t.join().expect("worker panicked"))
            .fold(Ok(()), |all, r| all.and(r))
    })
}

/// First cells of all parts but the first.
fn split_points(mut sample: Vec<Cell>, parts: usize) -> Vec<Cell> {
    sample.sort_unstable();
    let mut out: Vec<Cell> = (1..parts)
        .filter_map(|i| sample.get(i * sample.len() / parts).copied())
        .collect();
    out.dedup();
    out
}

fn part_of(splits: &[Cell], cell: Cell) -> usize {
    splits.partition_point(|s| *s <= cell)
}

/// Appends stars that are sorted by cell to `out`.
fn write_runs(stars: &[Placed], out: &mut Vec<u8>) {
    for run in stars.chunk_by(|a, b| a.cell == b.cell) {
        out.extend(run[0].cell.0.to_le_bytes());
        out.extend((run.len() as u32).to_le_bytes());
        for s in run {
            out.extend(s.render);
            out.extend(s.detail);
        }
    }
}

fn read_runs(mut data: &[u8]) -> Result<Vec<Placed>> {
    const STAR: usize = RENDER_BYTES + DETAIL_BYTES;
    let mut out = Vec::with_capacity(data.len() / STAR);
    while !data.is_empty() {
        let (head, rest) = data.split_at_checked(RUN_BYTES).context("cut off")?;
        let cell = Cell(u64::from_le_bytes(head[..8].try_into()?));
        let n = u32::from_le_bytes(head[8..].try_into()?) as usize;
        let (stars, rest) = rest.split_at_checked(n * STAR).context("cut off")?;
        out.extend(stars.chunks_exact(STAR).map(|s| {
            Placed::from_records(
                cell,
                s[..RENDER_BYTES].try_into().unwrap(),
                s[RENDER_BYTES..].try_into().unwrap(),
            )
        }));
        data = rest;
    }
    Ok(out)
}

pub fn build(files: &[SkyFile], o: &Options) -> Result<Packed> {
    let start = Instant::now();
    let client = source_cdn::client()?;
    let missing = files
        .iter()
        .filter(|f| !source_cdn::cached_path(o.cache, f).exists())
        .count();
    anyhow::ensure!(missing == 0, "{missing} files are not in the cache: run `fetch` first");
    anyhow::ensure!(
        !o.out.join("manifest.json").exists(),
        "{:?} already has packed files: choose another folder",
        o.out
    );
    let temp = o.out.join("temp");
    std::fs::create_dir_all(&temp)?;
    let read = |f: &SkyFile, ids: (u64, u64), stars: &mut Vec<Placed>| -> Result<(u64, u64)> {
        let (mut rows, mut unplaced) = (0, 0);
        source_cdn::read_file(&client, Some(o.cache), f, &[ids], |part| {
            rows += part.len() as u64;
            for r in &part {
                match place(r, &o.grid) {
                    Some(p) => stars.push(p.star),
                    None => unplaced += 1,
                }
            }
            Ok(())
        })
        .with_context(|| f.path.clone())?;
        Ok((rows, unplaced))
    };

    // A 32nd of each file's patch of sky, a different one each time.
    let sample = Mutex::new(Vec::new());
    parallel(files.len(), o.jobs, |i| {
        let f = &files[i];
        let (lo, hi) = crate::sky::id_range(f.order, f.ipix);
        let (step, mut stars) = ((hi - lo) / 32 + 1, Vec::new());
        let at = lo + step * (i as u64 * 13 % 32);
        read(f, (at, at + step - 1), &mut stars)?;
        sample.lock().unwrap().extend(stars.iter().map(|s| s.cell));
        Ok(())
    })?;
    let sample = sample.into_inner().unwrap();
    let n = sample.len();
    let splits = split_points(sample, o.parts);
    let parts = splits.len() + 1;
    println!(
        "sampled {n} stars, {parts} parts: {:.0} s",
        start.elapsed().as_secs_f64()
    );

    let path = |i: usize| -> PathBuf { temp.join(format!("{i}.part")) };
    let temps = (0..parts)
        .map(|i| Ok(Mutex::new(std::fs::File::create(path(i))?)))
        .collect::<Result<Vec<_>>>()?;
    let [rows, unplaced, stored, sum, done] = [const { AtomicU64::new(0) }; 5];
    parallel(files.len(), o.jobs, |i| {
        let mut stars = Vec::new();
        let (r, u) = read(&files[i], (0, u64::MAX >> 1), &mut stars)?;
        stars.sort_unstable_by_key(Store::order);
        let mut bytes = Vec::new();
        for part in stars.chunk_by(|a, b| part_of(&splits, a.cell) == part_of(&splits, b.cell)) {
            bytes.clear();
            write_runs(part, &mut bytes);
            let file = &temps[part_of(&splits, part[0].cell)];
            file.lock().unwrap().write_all(&bytes)?;
        }
        rows.fetch_add(r, Relaxed);
        unplaced.fetch_add(u, Relaxed);
        stored.fetch_add(stars.len() as u64, Relaxed);
        sum.fetch_add(pack::checksum(&stars), Relaxed);
        let n = done.fetch_add(1, Relaxed) + 1;
        if n % 400 == 0 || n == files.len() as u64 {
            println!(
                "PROGRESS read {n} of {} files, {:.0} million rows: {:.0} s",
                files.len(),
                rows.load(Relaxed) as f64 / 1e6,
                start.elapsed().as_secs_f64()
            );
        }
        Ok(())
    })?;
    drop(temps);
    let [rows, unplaced, stored, sum] = [rows, unplaced, stored, sum].map(AtomicU64::into_inner);
    println!("{rows} rows, {stored} stars, {unplaced} without distance");
    anyhow::ensure!(
        !o.whole_sky || rows == ALL_ROWS,
        "the whole table has {ALL_ROWS} rows"
    );

    let packed = pack::write_packed(o.out, o.jobs, parts, &|| {
        Ok(|i: usize| {
            let mut stars = read_runs(&std::fs::read(path(i))?)?;
            // The runs are sorted already, which a stable sort makes use of.
            stars.sort_by_key(Store::order);
            let mut chunk = Chunk::default();
            pack::add_cells(&stars, &mut chunk)?;
            std::fs::remove_file(path(i))?;
            Ok(chunk)
        })
    })?;
    anyhow::ensure!(
        (packed.stars as u64, packed.checksum) == (stored, sum),
        "the packed files hold other stars than were read"
    );
    std::fs::remove_dir(&temp)?;
    println!("finished: {:.0} s", start.elapsed().as_secs_f64());
    Ok(packed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_round_trip_and_parts_cover_all_cells() {
        let star = |cell: u64, mag: u16| {
            let mut render = [cell as u8; RENDER_BYTES];
            render[8..10].copy_from_slice(&mag.to_le_bytes());
            Placed::from_records(Cell(cell), render, [mag as u8; DETAIL_BYTES])
        };
        let stars = [star(3, 1), star(3, 700), star(9, 2), star(40, 5)];
        let mut bytes = Vec::new();
        write_runs(&stars[..2], &mut bytes);
        write_runs(&stars[2..], &mut bytes);
        assert_eq!(read_runs(&bytes).unwrap(), stars);
        assert!(read_runs(&bytes[..bytes.len() - 1]).is_err());

        let splits = split_points([5, 5, 5, 5, 1, 9].map(Cell).to_vec(), 3);
        assert_eq!(splits, [Cell(5)]);
        assert_eq!([0, 4, 5, 6, 100].map(|c| part_of(&splits, Cell(c))), [0, 0, 1, 1, 1]);
        assert!(split_points(Vec::new(), 8).is_empty());
    }
}
