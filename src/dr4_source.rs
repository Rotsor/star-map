//! Where the 3D map reads Gaia DR4 from: one setting that is a folder with packed files, the address of a
//! web server that has them, or a SQLite store.

use crate::dr4_chunks::{self, ChunkIndex, WITHOUT_DUST};
use crate::dr4_packed::{open_folder, Packed};
use crate::dr4_server::{open_server, Downloads, NotThere};
use crate::dr4_store::{
    load_cube, Aabb, BrightStar, Dr4Cube, Dr4Distances, Dr4Index, Dr4Version,
};
use crate::gaia3d::{Star3D, ViewFrustum};
use crate::wcs::Vec3;
use anyhow::{ensure, Context, Result};
use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::Arc;

/// In the app's own folder, with what was typed in the panel.
const SETTING_FILE: &str = "dr4_source.txt";
/// Where the chunk files are, unless the user says otherwise. The web version reads the same ones.
const DEFAULT_SERVER: &str = "https://starmapexplorer.com/gaia-dr4";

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

    /// Where the files for views without dust are, if there are any.
    fn without_dust(&self) -> Option<Self> {
        match self {
            Self::Folder(dir) => Some(dir.join(WITHOUT_DUST)).filter(|d| d.is_dir()).map(Self::Folder),
            Self::Server(url) => Some(Self::Server(format!("{url}/{WITHOUT_DUST}"))),
            Self::Sqlite(_) => None,
        }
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

/// What there is to load, and where in space.
#[cfg_attr(test, derive(PartialEq))]
pub enum Dr4Map {
    /// Cubes of an octree over the cells of the store and the packed files.
    Octree(Dr4Index),
    /// Chunk files.
    Chunks(ChunkIndex),
}

impl Dr4Map {
    pub fn version(&self) -> Dr4Version {
        match self {
            Self::Octree(index) => index.version,
            Self::Chunks(index) => index.version,
        }
    }

    /// Stars as bright as those in the Hipparcos catalog.
    pub fn bright(&self) -> &[BrightStar] {
        match self {
            Self::Octree(index) => &index.bright,
            Self::Chunks(index) => &index.bright,
        }
    }

    pub fn num_stars(&self, distances: Dr4Distances) -> u64 {
        match self {
            Self::Octree(index) => index.num_stars(distances),
            Self::Chunks(index) => index.num_stars(distances),
        }
    }

    pub fn stars_in(&self, cube: Dr4Cube, distances: Dr4Distances) -> u64 {
        match self {
            Self::Octree(index) => index.stars_in(cube, distances),
            Self::Chunks(index) => index.stars_in(cube, distances),
        }
    }

    /// Cubes or chunks.
    pub fn num_leaves(&self) -> usize {
        match self {
            Self::Octree(index) => index.num_leaves(),
            Self::Chunks(index) => index.num_chunks(),
        }
    }

    /// Box of a cube, and the range of absolute magnitudes that its stars can have.
    pub fn extent(
        &self,
        cube: Dr4Cube,
        distances: Dr4Distances,
        without_dust: bool,
    ) -> Option<(Aabb, (f64, f64))> {
        match self {
            Self::Octree(index) => {
                Some((cube.aabb(), (index.brightest(cube, distances)?, cube.faintest_abs_mag())))
            }
            Self::Chunks(index) => index.extent(cube, distances, without_dust),
        }
    }

    /// Whether it can tell which stars are bright enough without the dust in front of them.
    pub fn knows_dust(&self) -> bool {
        matches!(self, Self::Chunks(_))
    }

    /// Whether these are the files in [`WITHOUT_DUST`].
    pub fn is_dust_free(&self) -> bool {
        matches!(self, Self::Chunks(index) if index.dust_free)
    }

    #[allow(clippy::too_many_arguments)]
    /// See [`Dr4Index::visible`]. `found` also gets the box. `without_dust` needs [`Self::knows_dust`].
    pub fn visible(
        &self,
        eye: Vec3,
        shown: &ViewFrustum,
        distances: Dr4Distances,
        without_dust: bool,
        limits: (f64, f64),
        keep: impl Fn(Aabb) -> bool,
        mut found: impl FnMut(f64, Dr4Cube, Aabb),
    ) {
        match self {
            Self::Octree(index) => index.visible(eye, shown, distances, limits, keep, |app_mag, cube| {
                found(app_mag, cube, cube.aabb())
            }),
            Self::Chunks(index) => {
                index.visible(eye, shown, distances, without_dust, limits, keep, found);
            }
        }
    }

    /// Cubes to compare with the stars themselves.
    pub fn random_cubes(&self, n: usize) -> Vec<Dr4Cube> {
        match self {
            Self::Octree(index) => index.random_cubes(n),
            Self::Chunks(index) => {
                let all: Vec<Dr4Cube> = index.chunks().map(|(cube, _)| cube).collect();
                (0..n.min(all.len())).map(|i| all[i * 7_919_333 % all.len()]).collect()
            }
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
    /// Only chunk files can be read `without_dust`. Others ignore it.
    pub fn load(&self, cube: Dr4Cube, distances: Dr4Distances, without_dust: bool) -> Result<Vec<Star3D>> {
        match self {
            Self::Packed(files) => files.load_as(cube, distances, without_dust),
            Self::Server(files, downloads) => {
                let stars = files.load_as(cube, distances, without_dust);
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
        write!(f, "OpenDr4({:?})", self.index.version())
    }
}

pub struct OpenDr4 {
    pub index: Dr4Map,
    pub reader: Dr4Reader,
}

impl OpenDr4 {
    /// Open the files for views without dust that belong to `source`, which has this many stars. `None` if
    /// there are none, or if they have other stars. Then `source` itself has to do.
    pub fn open_dust_free(
        source: &Dr4Source,
        stars: u64,
        cache_dir: &Path,
        online: Arc<AtomicBool>,
        repaint: Option<egui::Context>,
    ) -> Result<Option<Self>> {
        let Some(source) = source.without_dust() else { return Ok(None) };
        let mut open = match Self::open(&source, cache_dir, &AtomicU64::new(0), online, repaint) {
            Err(e) if e.is::<NotThere>() => return Ok(None),
            open => open?,
        };
        let Dr4Map::Chunks(index) = &mut open.index else { return Ok(None) };
        index.dust_free = true;
        Ok((index.num_stars(Dr4Distances::All) == stars).then_some(open))
    }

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
                let reader = Dr4Reader::Sqlite { path: path.clone(), last_batch };
                Ok(Self { index: Dr4Map::Octree(index), reader })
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
        println!("  {:?}, {} bright stars", open.index.version(), open.index.bright().len());
        for d in Dr4Distances::CHOICES {
            println!("  {}: {} stars", d.label(), open.index.num_stars(d));
        }
        Ok(open)
    };
    let dr4 = open(source)?;
    let other = against.map(open).transpose()?;
    if let Some(other) = &other {
        let (Dr4Map::Octree(a), Dr4Map::Octree(b)) = (&dr4.index, &other.index) else {
            anyhow::bail!("`dr4-store verify-chunks --against` compares chunk files with others");
        };
        ensure!(a.has_same_cubes(b), "the indexes differ");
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
            if let Dr4Map::Chunks(index) = &dr4.index {
                let stars = dr4.reader.load(cube, Dr4Distances::All, true)?;
                dr4_chunks::check_without_dust(index, cube, &stars).with_context(|| format!("{cube:?}"))?;
            }
            for d in Dr4Distances::CHOICES {
                let mut stars = dr4.reader.load(cube, d, false)?;
                match &dr4.index {
                    Dr4Map::Octree(index) => index.check_cube(cube, d, &stars),
                    Dr4Map::Chunks(index) => dr4_chunks::check(index, cube, &stars),
                }
                .with_context(|| format!("{cube:?}"))?;
                total += stars.len() as u64;
                if let Some(other) = &other {
                    let mut others = other.reader.load(cube, d, false)?;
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
    match &dr4.index {
        Dr4Map::Octree(index) => index.check_leaves(),
        // Checked whenever a page is read.
        Dr4Map::Chunks(_) => Ok(()),
    }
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
