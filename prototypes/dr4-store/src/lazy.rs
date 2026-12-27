//! Cutting on-demand requests into batches: the trade-off between batch size and repeated work.

use crate::model::{Cell, Grid};
use crate::sky;
use anyhow::{anyhow, Result};

/// Distance shells of the `shell` strategy, in pc.
pub const SHELLS: [f64; 9] = [
    0.0,
    125.0,
    250.0,
    500.0,
    1000.0,
    2000.0,
    4000.0,
    8000.0,
    f64::INFINITY,
];
/// Earth-magnitude slices of the `slice` strategy.
pub const SLICES: [f64; 4] = [f64::NEG_INFINITY, 15.0, 18.0, f64::INFINITY];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Strategy {
    /// Only the stars that were asked for: the cell's own sky patch, distances and magnitudes.
    Voxel,
    /// Sky pixel of a fixed order, cut into distance shells.
    Shell(u8),
    /// Sky pixel of a fixed order, cut into slices of magnitude seen from Earth.
    Slice(u8),
    /// Everything in a sky pixel of a fixed order.
    Column(u8),
}

/// One request to the source. Batches of one strategy never overlap, except for `Voxel`, which is
/// filtered to a single cell instead.
#[derive(Debug, Clone, PartialEq)]
pub struct Batch {
    pub unit: String,
    pub ranges: Vec<(u64, u64)>,
    pub dist: (f64, f64),
    pub g: (f64, f64),
    pub only: Option<Cell>,
}

impl Strategy {
    pub fn parse(s: &str) -> Result<Self> {
        let (name, order) = s.split_once(':').unwrap_or((s, "6"));
        let order: u8 = order.parse()?;
        anyhow::ensure!(order <= 12, "order must be at most 12");
        Ok(match name {
            "voxel" => Strategy::Voxel,
            "shell" => Strategy::Shell(order),
            "slice" => Strategy::Slice(order),
            "column" => Strategy::Column(order),
            _ => {
                return Err(anyhow!(
                    "strategy must be voxel, shell:K, slice:K or column:K"
                ))
            }
        })
    }

    pub fn name(&self) -> String {
        match self {
            Strategy::Voxel => "voxel".into(),
            Strategy::Shell(k) => format!("shell:{k}"),
            Strategy::Slice(k) => format!("slice:{k}"),
            Strategy::Column(k) => format!("column:{k}"),
        }
    }

    /// Batches that must be in the store before `cell` is complete.
    pub fn batches(&self, cell: Cell, grid: &Grid) -> Vec<Batch> {
        const ALL: (f64, f64) = (0.0, f64::INFINITY);
        const ALL_G: (f64, f64) = (f64::NEG_INFINITY, f64::INFINITY);
        let sun = cell.sun_distances(grid);
        let g = cell.g_range(grid);
        let cut = |edges: &[f64], (lo, hi): (f64, f64)| -> Vec<(usize, (f64, f64))> {
            edges
                .windows(2)
                .enumerate()
                .filter(|(i, w)| (w[1] > lo || i + 2 == edges.len()) && (w[0] <= hi || *i == 0))
                .map(|(i, w)| (i, (w[0], w[1])))
                .collect()
        };
        let pixels = |order: u8, kind: &str, parts: Vec<(usize, (f64, f64), (f64, f64))>| {
            let mut out = Vec::new();
            for ipix in sky::cover(cell, grid, order) {
                for (i, dist, g) in &parts {
                    out.push(Batch {
                        unit: format!("{kind}/{order}/{ipix}/{i}"),
                        ranges: vec![sky::id_range(order, ipix)],
                        dist: *dist,
                        g: *g,
                        only: None,
                    });
                }
            }
            out
        };
        match *self {
            Strategy::Voxel => {
                let order = (sky::matching_order(cell, grid) + 1).min(12);
                let ranges = sky::cover(cell, grid, order)
                    .into_iter()
                    .map(|p| sky::id_range(order, p))
                    .collect();
                vec![Batch {
                    unit: format!("voxel/{}", cell.0),
                    ranges: sky::merge_ranges(ranges),
                    dist: sun,
                    g,
                    only: Some(cell),
                }]
            }
            Strategy::Column(k) => pixels(k, "column", vec![(0, ALL, ALL_G)]),
            Strategy::Shell(k) => pixels(
                k,
                "shell",
                cut(&SHELLS, sun)
                    .into_iter()
                    .map(|(i, d)| (i, d, ALL_G))
                    .collect(),
            ),
            Strategy::Slice(k) => pixels(
                k,
                "slice",
                cut(&SLICES, g)
                    .into_iter()
                    .map(|(i, g)| (i, ALL, g))
                    .collect(),
            ),
        }
    }
}

/// Batches that are fetched with one query and split up locally. A query costs seconds before the
/// first star arrives, so neighbouring pixels should not each pay for that.
#[derive(Debug, Clone)]
pub struct Request {
    pub batches: Vec<Batch>,
    pub ranges: Vec<(u64, u64)>,
}

pub fn merge(batches: Vec<Batch>, max_batches: usize) -> Vec<Request> {
    let mut groups: Vec<Vec<Batch>> = Vec::new();
    for b in batches {
        match groups
            .iter_mut()
            .find(|g| g.len() < max_batches && g[0].dist == b.dist && g[0].g == b.g)
        {
            Some(g) => g.push(b),
            None => groups.push(vec![b]),
        }
    }
    groups
        .into_iter()
        .map(|batches| Request {
            ranges: sky::merge_ranges(batches.iter().flat_map(|b| b.ranges.clone()).collect()),
            batches,
        })
        .collect()
}

impl Batch {
    /// The exact membership test, applied to whatever the source returned.
    pub fn keeps(&self, id: u64, dist: f64, g: f64, cell: Cell) -> bool {
        match self.only {
            Some(c) => c == cell,
            None => {
                self.ranges.iter().any(|r| (r.0..=r.1).contains(&id))
                    && dist >= self.dist.0
                    && dist < self.dist.1
                    && g >= self.g.0
                    && g < self.g.1
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRID: Grid = Grid {
        base_pc: 640.0,
        min_pc: 20.0,
    };

    #[test]
    fn every_star_of_a_cell_is_in_exactly_one_batch() {
        for (tier, p) in [
            (3u8, [900.0, 200.0, -50.0]),
            (8, [40.0, 10.0, 90.0]),
            (0, [-5000.0, 100.0, 300.0]),
            (9, [3.0, -4.0, 5.0]),
        ] {
            let cell = Cell::at(tier, p, &GRID);
            let (lo, l) = (cell.origin(&GRID), GRID.size(tier));
            let abs = crate::model::tier_mags(tier);
            let abs = if abs.0.is_finite() { abs.0 } else { -3.0 };
            for s in [
                Strategy::Voxel,
                Strategy::Shell(4),
                Strategy::Slice(3),
                Strategy::Column(5),
            ] {
                let batches = s.batches(cell, &GRID);
                for corner in 0..8 {
                    let q: [f64; 3] = std::array::from_fn(|a| {
                        lo[a] + l * if corner >> a & 1 == 1 { 0.999 } else { 0.001 }
                    });
                    let d = q.iter().map(|v| v * v).sum::<f64>().sqrt();
                    let (lon, lat) = sky::galactic_to_lonlat(q);
                    let id = cdshealpix::nested::hash(12, lon, lat) << 35;
                    let g = abs + 5.0 * (d / 10.0).log10();
                    let n = batches.iter().filter(|b| b.keeps(id, d, g, cell)).count();
                    assert_eq!(
                        n, 1,
                        "{s:?} tier {tier} corner {corner}: distance {d}, G {g}"
                    );
                }
            }
        }
    }
}
