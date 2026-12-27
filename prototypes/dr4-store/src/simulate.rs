//! Replays lazy strategies against a populated store, without any network access: how much sky has to
//! be read for the first request, and how often the same star is read once every cell was asked for.

use crate::lazy::{Batch, Strategy};
use crate::model::{position, Cell};
use crate::sky;
use crate::store::Store;
use anyhow::Result;
use std::collections::{HashMap, HashSet};

struct Star {
    id: u64,
    dist: f64,
    g: f64,
}

pub fn inside(cell: Cell, store: &Store, covered: &[(u64, u64)]) -> bool {
    let order = (sky::matching_order(cell, &store.grid) + 2).min(12);
    sky::cell_radius_rad(cell, &store.grid).is_some()
        && sky::cover(cell, &store.grid, order).into_iter().all(|p| {
            let (a, b) = sky::id_range(order, p);
            covered.iter().any(|r| r.0 <= a && b <= r.1)
        })
}

/// Small deterministic generator, so runs can be repeated.
pub struct Rng(pub u64);
impl Rng {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n as u64) as usize
    }
}

/// Cells of random stars that lie completely inside the covered sky.
pub fn sample_cells(store: &Store, count: usize, seed: u64) -> Result<Vec<Cell>> {
    let mut cells: Vec<(Cell, usize)> = Vec::new();
    store.for_each_cell(|c, s| {
        cells.push((c, s.len()));
        Ok(())
    })?;
    let covered = store.covered()?;
    let total: usize = cells.iter().map(|c| c.1).sum();
    let (mut rng, mut out) = (Rng(seed), Vec::new());
    for _ in 0..count * 200 {
        let mut at = rng.below(total);
        let cell = cells
            .iter()
            .find(|c| {
                if at < c.1 {
                    true
                } else {
                    at -= c.1;
                    false
                }
            })
            .unwrap()
            .0;
        if !out.contains(&cell) && inside(cell, store, &covered) {
            out.push(cell);
            if out.len() == count {
                break;
            }
        }
    }
    Ok(out)
}

fn median(v: &mut [f64], q: f64) -> f64 {
    v.sort_unstable_by(f64::total_cmp);
    v.get(((v.len() as f64 - 1.0) * q) as usize)
        .copied()
        .unwrap_or(0.0)
}

pub fn run(store: &Store) -> Result<()> {
    let mut stars = Vec::new();
    let mut need: HashMap<Cell, usize> = HashMap::new();
    let mut outside = 0;
    store.for_each_cell(|cell, list| {
        let cover: HashSet<u64> = sky::cover(cell, &store.grid, 6).into_iter().collect();
        outside += list
            .iter()
            .filter(|s| !cover.contains(&sky::pixel_of(s.source_id, 6)))
            .count();
        need.insert(cell, list.len());
        for s in list {
            let p = position(cell, &s.render, &store.grid);
            stars.push(Star {
                id: s.source_id,
                dist: p.iter().map(|v| v * v).sum::<f64>().sqrt(),
                g: u16::from_le_bytes([s.detail[10], s.detail[11]]) as f64 / 1000.0,
            });
        }
        Ok(())
    })?;
    stars.sort_unstable_by_key(|s| s.id);
    let covered = store.covered()?;
    let slice = |r: &(u64, u64)| {
        &stars[stars.partition_point(|s| s.id < r.0)..stars.partition_point(|s| s.id <= r.1)]
    };
    let firsts = sample_cells(store, 300, 7)?;
    let sky_share: f64 =
        covered.iter().map(|r| (r.1 - r.0) as f64).sum::<f64>() / (12.0 * 2f64.powi(59));
    println!(
        "{} stars in {} cells, {:.4}% of the sky; first requests: {} cells fully inside it",
        stars.len(),
        need.len(),
        sky_share * 100.0,
        firsts.len()
    );
    println!("stars outside the sky cover computed for their cell: {outside}");
    println!(
        "{:<10} | first request (median, p95): stars scanned | returned | returned per star needed (median) | \
         all cells: times each star is scanned | requests",
        "strategy"
    );
    let strategies = [
        Strategy::Voxel,
        Strategy::Shell(5),
        Strategy::Shell(6),
        Strategy::Shell(7),
        Strategy::Slice(4),
        Strategy::Slice(5),
        Strategy::Slice(6),
        Strategy::Slice(7),
        Strategy::Column(4),
        Strategy::Column(5),
        Strategy::Column(6),
        Strategy::Column(7),
        Strategy::Column(8),
    ];
    let mut stmt = store.db.prepare("SELECT unit, id_lo, id_hi FROM batch")?;
    let files: Vec<(String, (u64, u64))> = stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                (r.get::<_, i64>(1)? as u64, r.get::<_, i64>(2)? as u64),
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    // `None` stands for fetching whole files, which are what this store was filled from.
    for s in strategies.into_iter().map(Some).chain([None]) {
        let batches_of = |cell: Cell| match s {
            Some(s) => s.batches(cell, &store.grid),
            None => {
                let sky = Strategy::Column(8).batches(cell, &store.grid);
                let hit = |r: &(u64, u64)| {
                    sky.iter()
                        .any(|b| b.ranges[0].0 <= r.1 && b.ranges[0].1 >= r.0)
                };
                let all = (f64::NEG_INFINITY, f64::INFINITY);
                files
                    .iter()
                    .filter(|f| hit(&f.1))
                    .map(|f| Batch {
                        unit: f.0.clone(),
                        ranges: vec![f.1],
                        dist: all,
                        g: all,
                        only: None,
                    })
                    .collect()
            }
        };
        let scanned = |b: &Batch| b.ranges.iter().map(|r| slice(r).len()).sum::<usize>();
        // The server filters by distance and magnitude, but knows nothing about cells.
        let returned = |b: &Batch| {
            let hit = |s: &&Star| {
                s.dist >= b.dist.0 && s.dist <= b.dist.1 && s.g >= b.g.0 && s.g <= b.g.1
            };
            b.ranges
                .iter()
                .map(|r| slice(r).iter().filter(hit).count())
                .sum::<usize>()
        };
        let (mut scan1, mut ret1, mut waste) = (vec![], vec![], vec![]);
        for &c in &firsts {
            let batches = batches_of(c);
            let (a, b) = batches
                .iter()
                .fold((0, 0), |t, x| (t.0 + scanned(x), t.1 + returned(x)));
            scan1.push(a as f64);
            ret1.push(b as f64);
            waste.push(b as f64 / need[&c] as f64);
        }
        let (mut seen, mut total, mut requests) = (HashSet::new(), 0usize, 0usize);
        for &c in need.keys() {
            for b in batches_of(c) {
                let n = scanned(&b);
                if n > 0 && seen.insert(b.unit) {
                    total += n;
                    requests += 1;
                }
            }
        }
        println!(
            "{:<10} | {:>8.0} {:>8.0} | {:>7.0} {:>7.0} | {:>7.1} | {:>8.1}x | {:>7}",
            s.map_or("file".into(), |s| s.name()),
            median(&mut scan1, 0.5),
            median(&mut scan1, 0.95),
            median(&mut ret1, 0.5),
            median(&mut ret1, 0.95),
            median(&mut waste, 0.5),
            total as f64 / stars.len() as f64,
            requests
        );
    }
    Ok(())
}
