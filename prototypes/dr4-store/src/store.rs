//! The voxel store: one SQLite table of cell fragments, plus a record of which batches are in it.
//!
//! A batch (a file, or one lazy request) adds at most one fragment per cell and is written in the
//! same transaction as its coverage row. So a crash never leaves half a batch, and repeating one is a
//! no-op. Readers merge the fragments of a cell.

use crate::model::{Cell, Grid, Placed, DETAIL_BYTES, RENDER_BYTES};
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

/// Names the record layout. Change it together with the records.
const RECORDS: &str = "r14-dust d12";

pub struct Store {
    pub db: Connection,
    pub grid: Grid,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Written {
    pub stars: usize,
    pub fragments: usize,
}

/// What a batch cost and delivered.
#[derive(Debug, Default, Clone, Copy)]
pub struct Coverage {
    pub rows: u64,
    pub unplaced: u64,
    pub requests: u64,
    pub bytes: u64,
    pub seconds: f64,
}

impl Store {
    /// Opens or creates a store. `strategy` names how batches are cut: mixing two in one store would
    /// store stars twice, so that is refused.
    pub fn open(path: &Path, grid: Grid, strategy: &str) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA page_size = 16384; PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA cache_size = -4194304;
             CREATE TABLE IF NOT EXISTS meta (name TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS batch (
                 id INTEGER PRIMARY KEY, unit TEXT NOT NULL UNIQUE, id_lo INTEGER, id_hi INTEGER,
                 rows INTEGER, unplaced INTEGER, requests INTEGER, bytes INTEGER, seconds REAL);
             CREATE TABLE IF NOT EXISTS render (
                 cell INTEGER, batch INTEGER, data BLOB, PRIMARY KEY (cell, batch)) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS detail (
                 cell INTEGER, batch INTEGER, data BLOB, PRIMARY KEY (cell, batch)) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS requested (cell INTEGER PRIMARY KEY);",
        )?;
        let want = format!("{} {} {strategy} {RECORDS}", grid.base_pc, grid.min_pc);
        db.execute("INSERT OR IGNORE INTO meta VALUES ('layout', ?1)", [&want])?;
        let have: String =
            db.query_row("SELECT value FROM meta WHERE name = 'layout'", [], |r| {
                r.get(0)
            })?;
        anyhow::ensure!(
            have == want,
            "{path:?} was made with layout {have:?}, not {want:?}"
        );
        Ok(Self { db, grid })
    }

    pub fn open_existing(path: &Path) -> Result<Self> {
        anyhow::ensure!(path.exists(), "{path:?} does not exist");
        let db = Connection::open(path)?;
        let v: String = db.query_row("SELECT value FROM meta WHERE name = 'layout'", [], |r| {
            r.get(0)
        })?;
        anyhow::ensure!(
            v.ends_with(RECORDS),
            "{path:?} has other star records: {v:?}, not {RECORDS:?}"
        );
        let mut it = v.split(' ');
        let mut num = || -> Result<f64> { Ok(it.next().context("layout")?.parse()?) };
        let grid = Grid {
            base_pc: num()?,
            min_pc: num()?,
        };
        Ok(Self { db, grid })
    }

    /// Order of the stars in a batch.
    pub fn order(s: &Placed) -> (Cell, u16, u64) {
        (s.cell, s.mag, s.source_id)
    }

    pub fn has_batch(&self, unit: &str) -> Result<bool> {
        Ok(self
            .db
            .query_row("SELECT 1 FROM batch WHERE unit = ?1", [unit], |_| Ok(()))
            .optional()?
            .is_some())
    }

    pub fn write_batch(
        &mut self,
        unit: &str,
        ids: (u64, u64),
        mut stars: Vec<Placed>,
        cov: Coverage,
    ) -> Result<Written> {
        stars.sort_unstable_by_key(Self::order);
        let tx = self.db.transaction()?;
        let new = tx.execute(
            "INSERT OR IGNORE INTO batch (unit, id_lo, id_hi, rows, unplaced, requests, bytes, seconds)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                unit, ids.0 as i64, ids.1 as i64, cov.rows as i64, cov.unplaced as i64,
                cov.requests as i64, cov.bytes as i64, cov.seconds
            ],
        )?;
        let mut out = Written::default();
        if new == 0 {
            return Ok(out);
        }
        let batch = tx.last_insert_rowid();
        {
            let mut render = tx.prepare("INSERT INTO render VALUES (?1, ?2, ?3)")?;
            let mut detail = tx.prepare("INSERT INTO detail VALUES (?1, ?2, ?3)")?;
            for part in stars.chunk_by(|a, b| a.cell == b.cell) {
                let cell = part[0].cell.0 as i64;
                let r: Vec<u8> = part.iter().flat_map(|s| s.render).collect();
                let d: Vec<u8> = part.iter().flat_map(|s| s.detail).collect();
                render.execute(params![cell, batch, r])?;
                detail.execute(params![cell, batch, d])?;
                out.stars += part.len();
                out.fragments += 1;
            }
        }
        tx.commit()?;
        Ok(out)
    }

    /// Stars of a cell brighter than `max_abs_mag`, brightest first, merged from all batches.
    pub fn cell(&self, cell: Cell, max_abs_mag: f64) -> Result<Vec<Placed>> {
        let mut stmt = self.db.prepare_cached(
            "SELECT r.data, d.data FROM render r JOIN detail d USING (cell, batch) WHERE r.cell = ?1",
        )?;
        let mut rows = stmt.query([cell.0 as i64])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let part = decode(cell, row.get_ref(0)?.as_blob()?, row.get_ref(1)?.as_blob()?);
            out.extend(part.take_while(|s| (s.mag as f64) < (max_abs_mag + 20.0) * 1000.0));
        }
        out.sort_unstable_by_key(|s| (s.mag, s.source_id));
        Ok(out)
    }

    /// Calls `f` for every occupied cell, in file order.
    pub fn for_each_cell(&self, f: impl FnMut(Cell, Vec<Placed>) -> Result<()>) -> Result<()> {
        self.for_cells_in((0, i64::MAX), f)
    }

    /// Calls `f` for every occupied cell with a code in `[lo, hi)`, in file order.
    pub fn for_cells_in(
        &self,
        (lo, hi): (i64, i64),
        mut f: impl FnMut(Cell, Vec<Placed>) -> Result<()>,
    ) -> Result<()> {
        // Both tables have the same keys in the same order, so two scans in step replace a join.
        let sql = |t: &str| {
            format!("SELECT cell, batch, data FROM {t} WHERE cell >= ?1 AND cell < ?2 ORDER BY cell, batch")
        };
        let (mut r, mut d) = (
            self.db.prepare_cached(&sql("render"))?,
            self.db.prepare_cached(&sql("detail"))?,
        );
        let (mut r, mut d) = (r.query([lo, hi])?, d.query([lo, hi])?);
        let mut now: Option<(Cell, Vec<Placed>)> = None;
        while let Some(row) = r.next()? {
            let other = d.next()?.context("detail row missing")?;
            let key =
                |x: &rusqlite::Row| -> rusqlite::Result<(i64, i64)> { Ok((x.get(0)?, x.get(1)?)) };
            anyhow::ensure!(key(row)? == key(other)?, "tables differ at {:?}", key(row)?);
            let cell = Cell(row.get::<_, i64>(0)? as u64);
            if now.as_ref().is_some_and(|(c, _)| *c != cell) {
                let (c, mut stars) = now.take().unwrap();
                stars.sort_unstable_by_key(|s| (s.mag, s.source_id));
                f(c, stars)?;
            }
            now.get_or_insert_with(|| (cell, Vec::new()))
                .1
                .extend(decode(
                    cell,
                    row.get_ref(2)?.as_blob()?,
                    other.get_ref(2)?.as_blob()?,
                ));
        }
        if let Some((c, mut stars)) = now {
            stars.sort_unstable_by_key(|s| (s.mag, s.source_id));
            f(c, stars)?;
        }
        Ok(())
    }

    /// Cuts the store into ranges of cell codes: occupied cubes of 16 x 16 x 16 cells, or
    /// down to 2 x 2 x 2 in the faint tiers, where a cell can hold a million stars.
    /// Finding them takes one index lookup per cube, not a scan.
    pub fn split(&self) -> Result<Vec<(i64, i64)>> {
        let mut first = self
            .db
            .prepare("SELECT cell FROM render WHERE cell >= ?1 LIMIT 1")?;
        let (mut out, mut at) = (Vec::new(), 0i64);
        while let Some(cell) = first.query_row([at], |r| r.get::<_, i64>(0)).optional()? {
            let levels = match Cell(cell as u64).tier() {
                0..=6 => 4,
                7 => 3,
                8 => 2,
                _ => 1,
            };
            let codes = 1i64 << (3 * levels);
            let lo = cell / codes * codes;
            out.push((lo, lo + codes));
            at = lo + codes;
        }
        Ok(out)
    }

    /// Sky covered by the batches, as merged `source_id` ranges.
    pub fn covered(&self) -> Result<Vec<(u64, u64)>> {
        let mut stmt = self.db.prepare("SELECT id_lo, id_hi FROM batch")?;
        let r = stmt.query_map([], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64))
        })?;
        Ok(crate::sky::merge_ranges(
            r.collect::<rusqlite::Result<_>>()?,
        ))
    }

    pub fn total(&self, sql: &str) -> Result<f64> {
        Ok(self
            .db
            .query_row(sql, [], |r| r.get::<_, Option<f64>>(0))?
            .unwrap_or(0.0))
    }
}

fn decode<'a>(cell: Cell, render: &'a [u8], detail: &'a [u8]) -> impl Iterator<Item = Placed> + 'a {
    render
        .chunks_exact(RENDER_BYTES)
        .zip(detail.chunks_exact(DETAIL_BYTES))
        .map(move |(r, d)| Placed {
            cell,
            mag: u16::from_le_bytes([r[8], r[9]]),
            source_id: u64::from_le_bytes(d[..8].try_into().unwrap()),
            render: r.try_into().unwrap(),
            detail: d.try_into().unwrap(),
        })
}
