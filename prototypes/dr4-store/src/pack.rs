//! Rewrites a finished store as three static files for a web server: compressed render blocks,
//! compressed detail blocks and an index. Cells are in space-filling order, so a node of the octree
//! and everything near it is one contiguous byte range.

use crate::model::{Cell, Placed, AG, DETAIL_BYTES, EBPMINRP, NO_DUST, RENDER_BYTES};
use crate::store::Store;
use anyhow::Result;
use std::collections::BTreeMap;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

const BLOCK_STARS: usize = 8192;
const LEVEL: i32 = 9;
const ENTRY_BYTES: usize = 40;

#[derive(Debug, Default)]
pub struct Packed {
    pub stars: usize,
    pub cells: usize,
    pub blocks: usize,
    pub render_bytes: usize,
    pub detail_bytes: usize,
    pub index_bytes: usize,
    pub checksum: u64,
}

/// Bytes of equal significance next to each other compress better.
pub fn shuffle<const N: usize>(records: impl Iterator<Item = [u8; N]> + Clone, out: &mut Vec<u8>) {
    for b in 0..N {
        out.extend(records.clone().map(|r| r[b]));
    }
}

pub fn unshuffle<const N: usize>(data: &[u8]) -> Vec<[u8; N]> {
    let n = data.len() / N;
    (0..n)
        .map(|i| std::array::from_fn(|b| data[b * n + i]))
        .collect()
}

fn encode(stars: &[Placed]) -> Result<(Vec<u8>, Vec<u8>)> {
    let runs: Vec<&[Placed]> = stars.chunk_by(|a, b| a.cell == b.cell).collect();
    let mut r = (runs.len() as u32).to_le_bytes().to_vec();
    for run in &runs {
        r.extend(run[0].cell.0.to_le_bytes());
        r.extend((run.len() as u32).to_le_bytes());
    }
    // Magnitudes ascend within a cell, so store the steps.
    let mut last = (Cell(u64::MAX), 0u16);
    let steps: Vec<[u8; RENDER_BYTES]> = stars
        .iter()
        .map(|s| {
            let from = if last.0 == s.cell { last.1 } else { 0 };
            last = (s.cell, s.mag);
            let mut rec = s.render;
            rec[8..10].copy_from_slice(&(s.mag - from).to_le_bytes());
            rec
        })
        .collect();
    shuffle(steps.iter().copied(), &mut r);
    let mut d = Vec::new();
    shuffle(stars.iter().map(|s| s.detail), &mut d);
    Ok((
        zstd::bulk::compress(&r, LEVEL)?,
        zstd::bulk::compress(&d, LEVEL)?,
    ))
}

fn decode(render: &[u8], detail: &[u8]) -> Result<Vec<Placed>> {
    const LIMIT: usize = 1 << 24;
    let (r, d) = (
        zstd::bulk::decompress(render, LIMIT)?,
        zstd::bulk::decompress(detail, LIMIT)?,
    );
    let runs = u32::from_le_bytes(r[..4].try_into()?) as usize;
    let mut stars = unshuffle::<RENDER_BYTES>(&r[4 + runs * 12..])
        .into_iter()
        .zip(unshuffle::<DETAIL_BYTES>(&d));
    let mut out = Vec::new();
    for i in 0..runs {
        let h = &r[4 + i * 12..16 + i * 12];
        let cell = Cell(u64::from_le_bytes(h[..8].try_into()?));
        let mut mag = 0;
        for _ in 0..u32::from_le_bytes(h[8..].try_into()?) {
            let (mut render, detail) = stars.next().unwrap();
            mag += u16::from_le_bytes([render[8], render[9]]);
            render[8..10].copy_from_slice(&mag.to_le_bytes());
            out.push(Placed::from_records(cell, render, detail));
        }
    }
    Ok(out)
}

/// Compresses a block, and checks that it decodes to the same stars.
fn encode_checked(block: &[Placed]) -> Result<(Vec<u8>, Vec<u8>)> {
    let (r, d) = encode(block)?;
    anyhow::ensure!(
        decode(&r, &d)? == *block,
        "block does not decode to the same stars"
    );
    Ok((r, d))
}

/// Order-independent checksum of all records, to compare the store with the files.
pub fn checksum(stars: &[Placed]) -> u64 {
    stars.iter().fold(0u64, |sum, s| {
        let mut h = s.cell.0;
        for part in [&s.render[..], &s.detail[..]] {
            for w in part.chunks(8) {
                let mut b = [0; 8];
                b[..w.len()].copy_from_slice(w);
                h = (h ^ u64::from_le_bytes(b)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                h ^= h >> 29;
            }
        }
        sum.wrapping_add(h)
    })
}

/// A part of the files, in the order of cells.
#[derive(Default)]
pub struct Chunk {
    cells: usize,
    checksum: u64,
    /// First cell, stars, brightest magnitude, render and detail bytes of each block.
    blocks: Vec<(Cell, u32, u16, Vec<u8>, Vec<u8>)>,
}

fn add_block(block: &[Placed], out: &mut Chunk) -> Result<()> {
    let Some(first) = block.first() else {
        return Ok(());
    };
    let (r, d) = encode_checked(block)?;
    let brightest = block.iter().map(|s| s.mag).min().unwrap();
    out.checksum = out.checksum.wrapping_add(checksum(block));
    out.blocks
        .push((first.cell, block.len() as u32, brightest, r, d));
    Ok(())
}

/// Adds whole cells, sorted by [`Store::order`].
pub fn add_cells(stars: &[Placed], out: &mut Chunk) -> Result<()> {
    out.cells += stars.chunk_by(|a, b| a.cell == b.cell).count();
    stars
        .chunks(BLOCK_STARS)
        .try_for_each(|block| add_block(block, out))
}

fn pack_ranges(store: &Store, ranges: &[(i64, i64)]) -> Result<Chunk> {
    let mut out = Chunk::default();
    let mut block: Vec<Placed> = Vec::with_capacity(BLOCK_STARS);
    for &r in ranges {
        store.for_cells_in(r, |_, stars| {
            out.cells += 1;
            for s in stars {
                block.push(s);
                if block.len() == BLOCK_STARS {
                    add_block(&block, &mut out)?;
                    block.clear();
                }
            }
            Ok(())
        })?;
    }
    add_block(&block, &mut out)?;
    Ok(out)
}

/// Packs a store that is complete.
pub fn pack(db: &Path, dir: &Path, jobs: usize) -> Result<Packed> {
    let ranges = Store::open_existing(db)?.split()?;
    let tier = |r: &(i64, i64)| Cell(r.0 as u64).tier();
    // Each task ends with one block that is not full, so tasks should not be too small either.
    let tasks: Vec<&[(i64, i64)]> = ranges
        .chunk_by(|a, b| tier(a) == tier(b))
        .flat_map(|t| t.chunks(if tier(&t[0]) < 6 { 16 } else { 4 }))
        .collect();
    println!("{} ranges in {} tasks", ranges.len(), tasks.len());
    let tasks = &tasks;
    write_packed(dir, jobs, tasks.len(), &|| {
        let store = Store::open_existing(db)?;
        Ok(move |i: usize| pack_ranges(&store, tasks[i]))
    })
}

/// Runs `tasks` on `jobs` threads, each with its own worker, and hands over the results in order.
pub fn in_order<T: Send, W: FnMut(usize) -> Result<T>>(
    jobs: usize,
    tasks: usize,
    worker: &(impl Fn() -> Result<W> + Sync),
    mut use_result: impl FnMut(usize, T) -> Result<()>,
) -> Result<()> {
    /// How far tasks may run ahead, to bound memory.
    const AHEAD: usize = 64;
    let (next, written) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let (tx, rx) = crossbeam_channel::unbounded();
    std::thread::scope(|s| -> Result<()> {
        for _ in 0..jobs {
            let (tx, next, written) = (tx.clone(), &next, &written);
            s.spawn(move || {
                let mut work = worker();
                loop {
                    let i = next.fetch_add(1, Relaxed);
                    if i >= tasks {
                        return;
                    }
                    while i > written.load(Relaxed).saturating_add(AHEAD) {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    let got = match &mut work {
                        Ok(w) => w(i),
                        Err(e) => Err(anyhow::anyhow!("{e:#}")),
                    };
                    if tx.send((i, got)).is_err() {
                        return;
                    }
                }
            });
        }
        drop(tx);
        let mut early = BTreeMap::new();
        let mut use_all = || -> Result<()> {
            for (i, got) in &rx {
                early.insert(i, got?);
                while let Some(result) = early.remove(&written.load(Relaxed)) {
                    use_result(written.load(Relaxed), result)?;
                    written.fetch_add(1, Relaxed);
                }
            }
            Ok(())
        };
        let result = use_all();
        // Let waiting workers run out if something failed.
        next.store(tasks, Relaxed);
        written.store(usize::MAX, Relaxed);
        drop(rx);
        result
    })
}

/// Reads all stars of packed files. Returns their number, the sum of their [`Star::identity`], and ID,
/// position and magnitude of the picked ones.
pub fn scan(
    dir: &Path,
    jobs: usize,
    is_picked: fn(u64) -> bool,
) -> Result<(u64, u64, Vec<(u64, [f64; 3], u16)>)> {
    const RUN: usize = 64;
    let index = std::fs::read(dir.join("index.bin"))?;
    let entries: Vec<&[u8]> = index.chunks_exact(ENTRY_BYTES).collect();
    let files = [std::fs::File::open(dir.join("render.bin"))?, std::fs::File::open(dir.join("detail.bin"))?];
    let total = std::sync::Mutex::new((0, 0u64, Vec::new()));
    let grid = crate::model::Grid { base_pc: 2560.0, min_pc: 80.0 };
    crate::build::parallel(entries.len().div_ceil(RUN), jobs, |i| {
        let run = &entries[i * RUN..((i + 1) * RUN).min(entries.len())];
        let u64_at = |e: &[u8], i: usize| u64::from_le_bytes(e[i..i + 8].try_into().unwrap());
        let u32_at = |e: &[u8], i: usize| u32::from_le_bytes(e[i..i + 4].try_into().unwrap()) as usize;
        let read = |k: usize| {
            let bytes = run.iter().map(|e| u32_at(e, 24 + 4 * k)).sum();
            crate::chunks::read_at(&files[k], u64_at(run[0], 8 + 8 * k), bytes)
        };
        let (render, detail) = (read(0)?, read(1)?);
        let (mut render, mut detail) = (&render[..], &detail[..]);
        let (mut count, mut sum, mut picked) = (0, 0u64, Vec::new());
        for e in run {
            let (r, rest) = render.split_at(u32_at(e, 24));
            render = rest;
            let (d, rest) = detail.split_at(u32_at(e, 28));
            detail = rest;
            for s in decode(r, d)? {
                count += 1;
                let look = s.render[10..14].try_into().unwrap();
                sum = sum.wrapping_add(crate::chunks::Star::identity(s.mag, look, &s.detail));
                if is_picked(s.source_id) {
                    picked.push((s.source_id, crate::model::position(s.cell, &s.render, &grid), s.mag));
                }
            }
        }
        let mut total = total.lock().unwrap();
        total.0 += count;
        total.1 = total.1.wrapping_add(sum);
        total.2.extend(picked);
        Ok(())
    })?;
    Ok(total.into_inner().unwrap())
}

/// Makes `tasks` chunks on `jobs` threads, each with its own worker, and writes them in order.
pub fn write_packed<W: FnMut(usize) -> Result<Chunk>>(
    dir: &Path,
    jobs: usize,
    tasks: usize,
    worker: &(impl Fn() -> Result<W> + Sync),
) -> Result<Packed> {
    std::fs::create_dir_all(dir)?;
    let file = |n: &str| -> Result<_> { Ok(BufWriter::new(std::fs::File::create(dir.join(n))?)) };
    let (mut rf, mut df, mut xf) = (file("render.bin")?, file("detail.bin")?, file("index.bin")?);
    let mut sum = Packed::default();
    in_order(jobs, tasks, worker, |i, c| {
        sum.cells += c.cells;
        sum.checksum = sum.checksum.wrapping_add(c.checksum);
        for (cell, stars, brightest, r, d) in c.blocks {
            let mut entry = Vec::with_capacity(ENTRY_BYTES);
            entry.extend(cell.0.to_le_bytes());
            entry.extend((sum.render_bytes as u64).to_le_bytes());
            entry.extend((sum.detail_bytes as u64).to_le_bytes());
            entry.extend((r.len() as u32).to_le_bytes());
            entry.extend((d.len() as u32).to_le_bytes());
            entry.extend(stars.to_le_bytes());
            entry.extend((brightest as u32).to_le_bytes());
            rf.write_all(&r)?;
            df.write_all(&d)?;
            xf.write_all(&entry)?;
            sum.stars += stars as usize;
            sum.blocks += 1;
            sum.render_bytes += r.len();
            sum.detail_bytes += d.len();
            sum.index_bytes += entry.len();
        }
        if (i + 1) % (tasks / 20).max(1) == 0 {
            println!(
                "PROGRESS packed {} of {tasks} parts, {:.0} million stars",
                i + 1,
                sum.stars as f64 / 1e6
            );
        }
        Ok(())
    })?;
    for f in [&mut rf, &mut df, &mut xf] {
        f.flush()?;
    }
    let dust = |c: crate::model::DustCode| serde_json::json!({"step_mag": (c.step as f64 * 1e4).round() / 1e4, "code_of_zero": c.zero, "no_estimate": NO_DUST});
    let manifest = serde_json::json!({
        "stars": sum.stars, "cells": sum.cells, "blocks": sum.blocks,
        "checksum": format!("{:016x}", sum.checksum),
        "render_record": {"bytes": RENDER_BYTES, "fields": "u64 position, 3 x 21 bits in the cell; u16 absolute magnitude (M + 20) * 1000, stored as steps within a cell; u8 colour (bp_rp + 1) * 36, 0 = none; u8 distance kind << 6 | signal-to-noise * 2; u8 ebpminrp; u8 ag"},
        "detail_record": {"bytes": DETAIL_BYTES, "fields": "u64 source_id; u16 parallax error in 0.1 uas; u16 G in mmag"},
        "ebpminrp": dust(EBPMINRP), "ag": dust(AG),
        "note": "Magnitudes and colours are not corrected for dust. Stars are sorted by uncorrected absolute magnitude.",
    });
    std::fs::write(
        dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest)?,
    )?;
    Ok(sum)
}

/// Reads the packed files back from disk and compares them with the checksum taken from the store.
pub fn verify(dir: &Path, jobs: usize) -> Result<()> {
    let index = std::fs::read(dir.join("index.bin"))?;
    let entries: Vec<&[u8]> = index.chunks_exact(ENTRY_BYTES).collect();
    let next = AtomicUsize::new(0);
    let parts: Vec<Result<(usize, u64)>> = std::thread::scope(|s| {
        let work: Vec<_> = (0..jobs)
            .map(|_| {
                s.spawn(|| {
                    let (mut rf, mut df) = (
                        std::fs::File::open(dir.join("render.bin"))?,
                        std::fs::File::open(dir.join("detail.bin"))?,
                    );
                    let (mut n, mut sum) = (0, 0u64);
                    loop {
                        let at = next.fetch_add(64, Relaxed);
                        if at >= entries.len() {
                            return Ok((n, sum));
                        }
                        for e in &entries[at..(at + 64).min(entries.len())] {
                            let u64_at =
                                |i: usize| u64::from_le_bytes(e[i..i + 8].try_into().unwrap());
                            let u32_at =
                                |i: usize| u32::from_le_bytes(e[i..i + 4].try_into().unwrap());
                            let (mut r, mut d) =
                                (vec![0; u32_at(24) as usize], vec![0; u32_at(28) as usize]);
                            rf.seek(SeekFrom::Start(u64_at(8)))?;
                            rf.read_exact(&mut r)?;
                            df.seek(SeekFrom::Start(u64_at(16)))?;
                            df.read_exact(&mut d)?;
                            let stars = decode(&r, &d)?;
                            anyhow::ensure!(
                                stars.len() == u32_at(32) as usize && stars[0].cell.0 == u64_at(0),
                                "index does not match its block"
                            );
                            n += stars.len();
                            sum = sum.wrapping_add(checksum(&stars));
                        }
                    }
                })
            })
            .collect();
        work.into_iter().map(|w| w.join().unwrap()).collect()
    });
    let (mut n, mut sum) = (0, 0u64);
    for p in parts {
        let (a, b) = p?;
        n += a;
        sum = sum.wrapping_add(b);
    }
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("manifest.json"))?)?;
    let want = (manifest["stars"].as_u64(), manifest["checksum"].as_str());
    println!("{} blocks, {n} stars, checksum {sum:016x}", entries.len());
    anyhow::ensure!(
        want == (Some(n as u64), Some(format!("{sum:016x}").as_str())),
        "the manifest says {want:?}"
    );
    println!("packed files match the store");
    Ok(())
}
