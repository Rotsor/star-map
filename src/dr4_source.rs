//! Where the 3D map reads Gaia DR4 from: one setting that is a folder with packed files, the address of a
//! web server that has them, or a SQLite store.

use crate::dr4_packed::{open_folder, Packed};
use crate::dr4_server::{open_server, Downloads};
use crate::dr4_store::{load_cube, Dr4Cube, Dr4Distances, Dr4Index, Dr4Version};
use crate::gaia3d::Star3D;
use anyhow::{ensure, Context, Result};
use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::Arc;

/// In the app's own folder, with what was typed in the panel.
const SETTING_FILE: &str = "dr4_source.txt";
/// Where the packed files are, unless the user says otherwise.
const DEFAULT_SERVER: &str = "https://204-168-132-196.sslip.io/gaia-dr4";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dr4Source {
    /// Packed files in a folder.
    Folder(PathBuf),
    /// The same files on a web server.
    Server(String),
    /// The store that the packed files are made from.
    Sqlite(PathBuf),
}

impl Default for Dr4Source {
    fn default() -> Self {
        Self::Server(DEFAULT_SERVER.to_string())
    }
}

impl Dr4Source {
    /// The one to use: after `--dr4-source`, or as saved by the panel, or the default server.
    pub fn chosen(data_root: &Path) -> Self {
        let args: Vec<String> = std::env::args().collect();
        let given = |flag: &str| {
            let at = args.iter().position(|a| a == flag)?;
            args.get(at + 1).cloned()
        };
        let saved = || std::fs::read_to_string(data_root.join("gaia3d").join(SETTING_FILE)).ok();
        given("--dr4-source")
            .or_else(|| given("--dr4-store"))
            .or_else(saved)
            .and_then(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    /// Save what was typed in the panel for the next start. Nothing means the default.
    pub fn choose(text: &str, data_root: &Path) -> Result<Self> {
        let file = data_root.join("gaia3d").join(SETTING_FILE);
        let Some(source) = Self::parse(text) else {
            if file.exists() {
                std::fs::remove_file(&file)?;
            }
            return Ok(Self::default());
        };
        std::fs::create_dir_all(data_root.join("gaia3d"))?;
        std::fs::write(&file, source.to_string())
            .with_context(|| format!("cannot write {}", file.display()))?;
        Ok(source)
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().trim_matches('"');
        if text.is_empty() {
            return None;
        }
        let lower = text.to_ascii_lowercase();
        Some(if lower.starts_with("http://") || lower.starts_with("https://") {
            Self::Server(text.trim_end_matches('/').to_string())
        } else if lower.starts_with("file:") || lower.ends_with(".db") {
            Self::Sqlite(text.into())
        } else {
            Self::Folder(text.into())
        })
    }
}

impl std::fmt::Display for Dr4Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Folder(path) | Self::Sqlite(path) => write!(f, "{}", path.display()),
            Self::Server(url) => f.write_str(url),
        }
    }
}

/// Reads the stars of DR4.
pub enum Dr4Reader {
    Packed(Packed),
    /// Reads only the blocks that were downloaded.
    Server(Packed, Downloads),
    Sqlite { path: PathBuf, last_batch: i64 },
}

impl Dr4Reader {
    pub fn load(&self, cube: Dr4Cube, distances: Dr4Distances) -> Result<Vec<Star3D>> {
        match self {
            Self::Packed(files) => files.load(cube, distances),
            Self::Server(files, downloads) => {
                let stars = files.load(cube, distances);
                if stars.is_err() {
                    downloads.forget(cube);
                }
                stars
            }
            Self::Sqlite { path, last_batch } => load_cube(path, cube, *last_batch, distances),
        }
    }

    pub fn downloads(&self) -> Option<&Downloads> {
        match self {
            Self::Server(_, downloads) => Some(downloads),
            _ => None,
        }
    }
}

impl std::fmt::Debug for OpenDr4 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "OpenDr4({:?})", self.index.version)
    }
}

pub struct OpenDr4 {
    pub index: Dr4Index,
    pub reader: Dr4Reader,
}

impl OpenDr4 {
    /// `cache_dir` is where the app keeps its own files. `progress` counts the stars looked at, if the index
    /// has to be made first. Nothing is requested from a server while `online` is false.
    pub fn open(
        source: &Dr4Source,
        cache_dir: &Path,
        progress: &AtomicU64,
        online: Arc<AtomicBool>,
        repaint: Option<egui::Context>,
    ) -> Result<Self> {
        match source {
            Dr4Source::Server(url) => {
                let (files, index, downloads) = open_server(url, cache_dir, online, repaint)?;
                Ok(Self { index, reader: Dr4Reader::Server(files, downloads) })
            }
            Dr4Source::Folder(dir) => {
                let (files, index) = open_folder(dir, cache_dir, progress)?;
                Ok(Self { index, reader: Dr4Reader::Packed(files) })
            }
            Dr4Source::Sqlite(path) => {
                let index = Dr4Index::open_sqlite(path, &cache_dir.join("dr4_index.bin"), progress)?;
                let Dr4Version::Sqlite { last_batch, .. } = index.version else { unreachable!() };
                Ok(Self { index, reader: Dr4Reader::Sqlite { path: path.clone(), last_batch } })
            }
        }
    }
}

fn same_star(a: &Star3D, b: &Star3D) -> bool {
    let bits = |s: &Star3D| {
        [s.x, s.y, s.z, s.dist_pc, s.plx_err_mas, s.abs_mag, s.g_mag, s.bp_rp].map(f32::to_bits)
    };
    (a.catalog_id, a.color_rgb, a.layer) == (b.catalog_id, b.color_rgb, b.layer) && bits(a) == bits(b)
}

/// `--check-dr4`: make or read the index, then compare random cubes with it. With another source to compare
/// with, both must have the same index and the same stars in every one of these cubes.
pub fn run_check(source: &Dr4Source, against: Option<&Dr4Source>, cache_dir: &Path) -> Result<()> {
    let open = |source: &Dr4Source| -> Result<OpenDr4> {
        let start = std::time::Instant::now();
        let online = Arc::new(AtomicBool::new(true));
        let open = OpenDr4::open(source, cache_dir, &AtomicU64::new(0), online, None)?;
        println!("{source:?}\n  index ready after {:.1} s", start.elapsed().as_secs_f64());
        println!("  {:?}, {} bright stars", open.index.version, open.index.bright.len());
        for d in Dr4Distances::CHOICES {
            println!("  {}: {} stars", d.label(), open.index.num_stars(d));
        }
        Ok(open)
    };
    let dr4 = open(source)?;
    let other = against.map(open).transpose()?;
    if let Some(other) = &other {
        ensure!(dr4.index.has_same_cubes(&other.index), "the indexes differ");
        println!("Both indexes have the same cubes, stars and brightest stars");
    }
    let start = std::time::Instant::now();
    let picked = dr4.index.random_cubes(2_000);
    let compared: Vec<u64> = picked
        .par_iter()
        .map(|&cube| {
            let mut total = 0;
            for open in [Some(&dr4), other.as_ref()].into_iter().flatten() {
                open.reader.downloads().map_or(Ok(()), |d| d.fetch_now(cube))?;
            }
            for d in Dr4Distances::CHOICES {
                let mut stars = dr4.reader.load(cube, d)?;
                dr4.index.check_cube(cube, d, &stars).with_context(|| format!("{cube:?}"))?;
                total += stars.len() as u64;
                if let Some(other) = &other {
                    let mut others = other.reader.load(cube, d)?;
                    for list in [&mut stars, &mut others] {
                        list.sort_unstable_by_key(|s| s.catalog_id);
                    }
                    let same = stars.len() == others.len()
                        && stars.iter().zip(&others).all(|(a, b)| same_star(a, b));
                    ensure!(same, "{cube:?} has other stars with {}", d.label());
                }
            }
            Ok(total)
        })
        .collect::<Result<_>>()?;
    println!(
        "{} random cubes with {} stars, counted for each choice of distances, match {}, {:.1} s",
        picked.len(),
        compared.iter().sum::<u64>(),
        if other.is_some() { "star by star" } else { "the index" },
        start.elapsed().as_secs_f64()
    );
    dr4.index.check_leaves()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_source_is_the_server_unless_another_one_is_saved() {
        let root = std::env::temp_dir().join(format!("dr4_source_test_{}", std::process::id()));
        // As if typed in the panel, it is the same source.
        assert_eq!(Dr4Source::parse(DEFAULT_SERVER), Some(Dr4Source::default()));
        assert_eq!(Dr4Source::chosen(&root), Dr4Source::default());
        let folder = Dr4Source::choose("D:/stars", &root).unwrap();
        assert_eq!(folder, Dr4Source::Folder("D:/stars".into()));
        assert_eq!(Dr4Source::chosen(&root), folder);
        assert_eq!(Dr4Source::choose(" ", &root).unwrap(), Dr4Source::default());
        assert_eq!(Dr4Source::chosen(&root), Dr4Source::default());
        let _ = std::fs::remove_dir_all(&root);
    }
}
