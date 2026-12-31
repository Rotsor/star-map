//! Collects the corrections of `crate::corrections` from ESA's tables, into one file.

use super::archive::{ask, ask_again, id, number, Row};
use super::{gaia, parallel, ALL_IDS, ALL_ROWS};
use crate::corrections::{duplicates, Correction, Entry};
use crate::star::Origin;
use anyhow::{ensure, Context, Result};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;
use std::sync::Mutex;

const MAGIC: &[u8; 4] = b"COR1";
const FILE: &str = "all.corrections";
/// ID, kind, and two numbers.
const BYTES: usize = 8 + 1 + 8 + 4;

/// ESA's list of false sources in `gaia_source_environment`, from the file `gaia-dr4-known-issue-SourceEnvSpuriousSources.zip` that the page
/// with the known issues links to. Fetched on 2026-12-31.
const SPURIOUS: &str = include_str!("spurious.txt");
/// Double stars whose parallax the main table lacks: tables, kinds of solutions, and how many ESA says there are.
const DOUBLE_STARS: [(&str, &str, u64); 3] = [
    ("Non-single_stars/NssAccelerationAstro", "JerkColour", 2_995_624),
    ("Non-single_stars/NssTwoBodyOrbit", "OrbitalPoorlyConstrained", 539_790),
    ("Non-single_stars/NssTwoBodyOrbit", "AstroSpectroSB2", 1_108),
];
/// The questions of ESA's page, and how many answers it says there are.
const DUST: (&str, usize) = (
    "SELECT gs.source_id, xp.ag_gspphot AS ag, xp.ebpminrp_gspphot AS ebpminrp FROM gaiadr4.ap_hot AS hs INNER JOIN gaiadr4.gaia_source AS gs \
     ON hs.source_id = gs.source_id INNER JOIN gaiadr4.ap_xp AS xp ON xp.source_id = gs.source_id \
     WHERE gs.ap_origin = 'ap_hot' AND hs.flags_esphs <> '0'",
    71_213,
);
const ZEROS: (&str, usize) =
    ("SELECT source_id, parallax, pmra, pmdec FROM gaiadr4.gaia_source_environment WHERE parallax = 0 OR pmra = 0 OR pmdec = 0", 21_584);
/// The same sources often have another ID in the main table. This one has both.
const MATCHES: &str = "All-source/AllSourceMatch";
/// "Nearly 33 thousand".
const BRIGHTNESS: &str = "SELECT gs.source_id, a.raw_g_mean_mag, gs.phot_g_mean_mag FROM gaiadr4.gaia_source AS gs \
     JOIN gaiadr4.all_source_photometry AS p ON p.source_id = gs.source_id JOIN gaiadr4.all_source_astrometry AS a ON a.source_id = gs.source_id \
     WHERE gs.unreliable_g_photometry = 'false' AND gs.g_photometry_origin = 'all_source_photometry' AND p.unreliable_g = 'true'";
/// The archive gives up on it for the whole sky. IDs start with the pixel of HEALPix, and there are 12 large ones.
const PARTS: u64 = 48;
/// Even one of these is too much toward the centre of the Galaxy.
const PARTS_OF_PART: u64 = 16;

/// Asks for the IDs from `first` to before `next`.
fn ask_part(answers: &Path, name: &str, first: u64, next: u64, waits: &[u64]) -> Result<Vec<Row>> {
    ask_again(answers, name, &format!("{BRIGHTNESS} AND gs.source_id >= {first} AND gs.source_id < {next}"), waits)
}

fn brightness(answers: &Path) -> Result<Vec<Row>> {
    let step = (12 << 59) / PARTS;
    let all = Mutex::new(Vec::new());
    // A few at a time, to not be a burden.
    parallel(PARTS as usize, 3, |i| {
        let (name, first) = (format!("brightness-{i:02}"), i as u64 * step);
        let small = |k: u64| answers.join(format!("{name}-{k:02}.csv"));
        // Without another try if it was too much before.
        let whole = if small(0).exists() { None } else { ask_part(answers, &name, first, first + step, &[]).ok() };
        let rows = match whole {
            Some(rows) => rows,
            None => {
                let (step, mut rows) = (step / PARTS_OF_PART, Vec::new());
                for k in 0..PARTS_OF_PART {
                    let first = first + k * step;
                    rows.extend(ask_part(answers, &format!("{name}-{k:02}"), first, first + step, &[10, 30, 60, 120, 240])?);
                }
                rows
            }
        };
        all.lock().unwrap().extend(rows);
        Ok(())
    })?;
    Ok(all.into_inner().unwrap())
}

/// In the order of IDs.
#[derive(Debug, Default, PartialEq)]
pub struct Corrections(Vec<(u64, Correction)>);

impl Corrections {
    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(FILE);
        let file = std::fs::read(&path).with_context(|| format!("{path:?}: make it with `science corrections` first"))?;
        ensure!(file.starts_with(MAGIC) && file.len() > 12, "{path:?} is not a list of corrections");
        let n = u64::from_le_bytes(file[4..12].try_into()?) as usize;
        let data = zstd::bulk::decompress(&file[12..], BYTES * n)?;
        ensure!(data.len() == BYTES * n, "{path:?} is damaged");
        let read = |b: &[u8]| {
            let (a, b, id) = (f64::from_le_bytes(b[9..17].try_into().unwrap()), f32::from_le_bytes(b[17..].try_into().unwrap()), &b[..9]);
            let correction = match id[8] {
                1 => Correction::Parallax { value: a, error: b },
                2 => Correction::Dust { ag: a as f32, ebpminrp: b },
                3 => Correction::Brightness { g: b },
                4 => Correction::NotMeasured,
                5 => Correction::Drop,
                _ => return None,
            };
            Some((u64::from_le_bytes(id[..8].try_into().unwrap()), correction))
        };
        let all: Vec<_> = data.chunks_exact(BYTES).map(read).collect::<Option<_>>().with_context(|| format!("{path:?} has unknown corrections"))?;
        ensure!(all.is_sorted_by_key(|c| c.0), "{path:?} is not sorted");
        Ok(Self(all))
    }

    fn save(&self, dir: &Path) -> Result<()> {
        let mut data = Vec::with_capacity(BYTES * self.0.len());
        for (id, correction) in &self.0 {
            let (kind, a, b) = match *correction {
                Correction::Parallax { value, error } => (1, value, error),
                Correction::Dust { ag, ebpminrp } => (2, ag as f64, ebpminrp),
                Correction::Brightness { g } => (3, 0.0, g),
                Correction::NotMeasured => (4, 0.0, 0.0),
                Correction::Drop => (5, 0.0, 0.0),
            };
            data.extend(id.to_le_bytes());
            data.push(kind);
            data.extend(a.to_le_bytes());
            data.extend(b.to_le_bytes());
        }
        let mut file = [&MAGIC[..], &(self.0.len() as u64).to_le_bytes()].concat();
        file.extend(zstd::bulk::compress(&data, 9)?);
        std::fs::create_dir_all(dir)?;
        let part = dir.join("corrections.part");
        std::fs::write(&part, file)?;
        Ok(std::fs::rename(part, dir.join(FILE))?)
    }

    pub fn of(&self, source_id: u64) -> impl Iterator<Item = Correction> + '_ {
        let first = self.0.partition_point(|c| c.0 < source_id);
        self.0[first..].iter().take_while(move |c| c.0 == source_id).map(|c| c.1)
    }

    /// Entries of the main table that are left out.
    pub fn dropped(&self) -> u64 {
        self.0.iter().filter(|c| c.1 == Correction::Drop).count() as u64
    }
}

/// Reads a file of ESA, with some patience.
fn read_columns(client: &reqwest::blocking::Client, url: &str, names: &[&str]) -> Result<(Vec<u64>, Vec<gaia::Column>)> {
    let mut read = gaia::read_columns(client, url, names);
    for wait in [2, 10, 30] {
        if read.is_err() {
            std::thread::sleep(std::time::Duration::from_secs(wait));
            read = gaia::read_columns(client, url, names);
        }
    }
    read.with_context(|| url.to_string())
}

/// The IDs that the main table has for these IDs of `gaia_source_environment`, where they are not the same. Kept in `answers`.
fn in_main_table(answers: &Path, ids: &[u64], jobs: usize) -> Result<Vec<u64>> {
    let path = answers.join("zeros-in-main.csv");
    if !path.exists() {
        let wanted: std::collections::HashSet<i64> = ids.iter().map(|id| *id as i64).collect();
        let client = gaia::client()?;
        let files = gaia::table_files(&client, MATCHES)?;
        let found = Mutex::new((0, Vec::new()));
        parallel(files.len(), jobs, |i| {
            let (main, columns) = read_columns(&client, &files[i], &["sea_source_id"])?;
            let hits = (0..main.len()).filter(|&i| columns[0].integer(i).is_some_and(|id| wanted.contains(&id))).map(|i| main[i]);
            let mut found = found.lock().unwrap();
            found.1.extend(hits);
            found.0 += 1;
            if found.0 % 200 == 0 {
                println!("PROGRESS {} of {} files, {} matches", found.0, files.len(), found.1.len());
            }
            Ok(())
        })?;
        let mut found = found.into_inner().unwrap().1;
        found.sort_unstable();
        let lines: Vec<String> = found.iter().map(u64::to_string).collect();
        std::fs::write(&path, format!("source_id\n{}\n", lines.join("\n")))?;
    }
    let text = std::fs::read_to_string(&path)?;
    text.lines().skip(1).map(|l| l.parse().with_context(|| format!("{path:?} is damaged"))).collect()
}

/// ID, parallax and its error of the double stars that the main table has no parallax for. Kept in `answers`.
fn double_stars(answers: &Path, jobs: usize) -> Result<Vec<(u64, f64, f32)>> {
    let path = answers.join("double_stars.csv");
    if !path.exists() {
        let client = gaia::client()?;
        let mut tables: Vec<&str> = DOUBLE_STARS.iter().map(|d| d.0).collect();
        tables.dedup();
        let mut files = Vec::new();
        for table in tables {
            files.extend(gaia::table_files(&client, table)?.into_iter().map(|f| (table, f)));
        }
        let found = Mutex::new((0, BTreeMap::<&str, u64>::new(), Vec::new()));
        parallel(files.len(), jobs, |i| {
            let (table, url) = &files[i];
            let (ids, columns) = read_columns(&client, url, &["solution_type", "parallax", "parallax_error"])?;
            let mut found = found.lock().unwrap();
            for (i, id) in ids.iter().enumerate() {
                let Some(kind) = DOUBLE_STARS.iter().find(|d| d.0 == *table && d.1 == columns[0].text(i)) else { continue };
                *found.1.entry(kind.1).or_default() += 1;
                found.2.push((*id, columns[1].number(i), columns[2].number(i)));
            }
            found.0 += 1;
            if found.0 % 200 == 0 {
                println!("PROGRESS {} of {} files, {} double stars", found.0, files.len(), found.2.len());
            }
            Ok(())
        })?;
        let (_, counts, mut stars) = found.into_inner().unwrap();
        for (_, kind, expected) in DOUBLE_STARS {
            let n = counts.get(kind).copied().unwrap_or(0);
            println!("{kind}: {n} stars, and ESA says {expected}");
        }
        stars.sort_unstable_by_key(|s| s.0);
        let mut text = String::from("source_id,parallax,parallax_error\n");
        stars.iter().for_each(|(id, parallax, error)| writeln!(text, "{id},{parallax},{error}").unwrap());
        std::fs::create_dir_all(answers)?;
        std::fs::write(&path, text)?;
    }
    let line = |l: &str| -> Option<(u64, f64, f32)> {
        let mut cells = l.split(',');
        Some((cells.next()?.parse().ok()?, cells.next()?.parse().ok()?, cells.next()?.parse().ok()?))
    };
    let stars: Vec<_> = std::fs::read_to_string(&path)?.lines().skip(1).map(line).collect::<Option<_>>().with_context(|| format!("{path:?} is damaged"))?;
    Ok(stars.into_iter().filter(|s| s.1.is_finite() && s.2 > 0.0).collect())
}

/// Makes the file. `gaia` has the downloaded columns of the main table, and ESA's answers are kept in `answers`.
pub fn fetch(dir: &Path, gaia_dir: &Path, answers: &Path, jobs: usize) -> Result<()> {
    let dust = ask(answers, "dust", DUST.0)?;
    let zeros = ask(answers, "zeros", ZEROS.0)?;
    println!("ESA says {} for the first and {} for the second", DUST.1, ZEROS.1);
    let brightness = brightness(answers)?;
    println!("{} stars whose brightness cannot be trusted", brightness.len());
    let mut wanted = Vec::new();
    for r in &dust {
        let value = |name| number(r, name).map_or(f32::NAN, |v| v as f32);
        wanted.push((id(r)?, Correction::Dust { ag: value("ag"), ebpminrp: value("ebpminrp") }));
    }
    let zeros = zeros.iter().map(id).collect::<Result<Vec<_>>>()?;
    for id in in_main_table(answers, &zeros, jobs)?.into_iter().chain(zeros) {
        wanted.push((id, Correction::NotMeasured));
    }
    for r in &brightness {
        wanted.extend(number(r, "raw_g_mean_mag").map(|g| Ok::<_, anyhow::Error>((id(r)?, Correction::Brightness { g: g as f32 }))).transpose()?);
    }
    for line in SPURIOUS.lines() {
        wanted.push((line.parse()?, Correction::Drop));
    }
    wanted.extend(double_stars(answers, jobs)?.into_iter().map(|(id, value, error)| (id, Correction::Parallax { value, error })));
    wanted.sort_by_key(|c| c.0);
    wanted.dedup();
    let wanted = Corrections(wanted);

    // The main table says which of these stars it has, and which it has twice.
    let client = gaia::client()?;
    let files = gaia::catalog(&client, gaia_dir)?;
    let found = Mutex::new((0, 0, 0, Vec::new()));
    parallel(files.len(), jobs, |i| {
        let (mut rows, mut entries, mut used) = (0, Vec::new(), Vec::new());
        gaia::read_file(&client, Some(gaia_dir), &files[i], &[ALL_IDS], |part| {
            rows += part.len() as u64;
            for mut s in part {
                let is_zero = s.origin == Origin::Environment && s.parallax == 0.0;
                ensure!(!is_zero || wanted.of(s.source_id).any(|c| c == Correction::NotMeasured), "the zeros of {} are not on ESA's list", s.source_id);
                let mut stays = true;
                for c in wanted.of(s.source_id) {
                    // Some of the stars have their numbers from another calculation.
                    let is_needed = match c {
                        Correction::Parallax { .. } => s.parallax.is_nan(),
                        Correction::NotMeasured => s.origin == Origin::Environment,
                        _ => true,
                    };
                    if !is_needed {
                        continue;
                    }
                    used.push((s.source_id, c));
                    stays &= c.apply(&mut s);
                }
                if stays {
                    let (ra, dec, parallax_error) = (s.ra, s.dec, s.parallax_error);
                    entries.push(Entry { source_id: s.source_id, ra, dec, parallax_error, has_color: !s.bp_rp.is_nan() });
                }
            }
            Ok(())
        })?;
        let (pairs, twice) = duplicates(&mut entries);
        used.extend(twice.into_iter().map(|id| (id, Correction::Drop)));
        let mut found = found.lock().unwrap();
        found.0 += 1;
        found.1 += rows;
        found.2 += pairs;
        found.3.extend(used);
        if found.0 % 200 == 0 {
            println!("PROGRESS {} of {} files of the main table", found.0, files.len());
        }
        Ok(())
    })?;
    let (_, rows, pairs, mut used) = found.into_inner().unwrap();
    ensure!(rows == ALL_ROWS, "the main table has {ALL_ROWS} rows, not {rows}");
    used.sort_by_key(|c| c.0);
    let count = |is: fn(&Correction) -> bool| used.iter().filter(|c| is(&c.1)).count();
    println!(
        "{} parallaxes, {} estimates of dust, {} magnitudes, {} not measured, {} dropped. {pairs} pairs are the same source, and ESA says 118920",
        count(|c| matches!(c, Correction::Parallax { .. })),
        count(|c| matches!(c, Correction::Dust { .. })),
        count(|c| matches!(c, Correction::Brightness { .. })),
        count(|c| *c == Correction::NotMeasured),
        count(|c| *c == Correction::Drop),
    );
    Corrections(used).save(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_has_what_was_saved() {
        let dir = std::env::temp_dir().join(format!("corrections-test-{}", std::process::id()));
        let all = Corrections(vec![
            (3, Correction::Parallax { value: 1.25, error: 0.5 }),
            (3, Correction::Brightness { g: 17.5 }),
            (8, Correction::Dust { ag: 0.5, ebpminrp: 0.25 }),
            (9, Correction::NotMeasured),
            (u64::MAX >> 1, Correction::Drop),
        ]);
        all.save(&dir).unwrap();
        let loaded = Corrections::load(&dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(loaded, all);
        assert_eq!(loaded.of(3).count(), 2);
        assert_eq!(loaded.of(4).count(), 0);
        assert_eq!(loaded.dropped(), 1);
    }

    #[test]
    fn esa_lists_942_false_sources() {
        let ids: Vec<u64> = SPURIOUS.lines().map(|l| l.parse().unwrap()).collect();
        assert!(ids.len() == 942 && ids.is_sorted_by(|a, b| a < b));
    }
}
