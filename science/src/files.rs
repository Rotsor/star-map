//! Downloads and reads the published catalogues, and joins them star by star. It decides nothing: see the other modules.

pub mod archive;
pub mod bright;
pub mod clusters;
pub mod corrections;
pub mod gaia;
pub mod gdr4distvel;
pub mod members;

use crate::corrections::complete;
use crate::distance::Mode;
use crate::star::{lb_to_galactic, galactic_to_lonlat, RawStar};
use anyhow::{ensure, Context, Result};
use corrections::Corrections;
use gaia::SkyFile;
use members::Members;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// All rows of `gaiadr4.gaia_source`.
pub const ALL_ROWS: u64 = 2_000_033_276;
/// All IDs that a star can have.
pub const ALL_IDS: (u64, u64) = (0, u64::MAX >> 1);

/// The downloaded catalogues.
pub struct Inputs {
    client: reqwest::blocking::Client,
    gaia: PathBuf,
    distances: Option<PathBuf>,
    members: Option<Members>,
    corrections: Corrections,
}

impl Inputs {
    /// Folders with the columns of ESA's files, with the corrections, with gdr4distvel, and with the list of members.
    pub fn open(gaia: &Path, corrections: &Path, distances: Option<&Path>, members: Option<&Path>) -> Result<Self> {
        Ok(Self {
            client: gaia::client()?,
            gaia: gaia.to_path_buf(),
            distances: distances.map(Path::to_path_buf),
            members: members.map(Members::load).transpose()?,
            corrections: Corrections::load(corrections)?,
        })
    }

    /// Fails if something is missing that this version needs for these files.
    pub fn check(&self, files: &[SkyFile], mode: Mode) -> Result<()> {
        let missing = files.iter().filter(|f| !gaia::cached_path(&self.gaia, f).exists()).count();
        ensure!(missing == 0, "{missing} of ESA's files are not in {:?}: fetch them first", self.gaia);
        let missing = files.iter().filter(|f| !gaia::origins_path(&self.gaia, f).exists()).count();
        ensure!(missing == 0, "the origins of the stars are missing for {missing} of ESA's files: fetch them first");
        if mode != Mode::GaiaOnly {
            let missing = files.iter().filter(|f| !self.has_distances(f)).count();
            ensure!(missing == 0, "gdr4distvel is missing for {missing} files: fetch it first");
        }
        ensure!(mode != Mode::WithMembers || self.members.is_some(), "the list of members is missing: fetch it first");
        Ok(())
    }

    /// How many stars [`Inputs::read`] gives for the whole sky.
    pub fn all_stars(&self) -> u64 {
        ALL_ROWS - self.corrections.dropped()
    }

    pub fn has_distances(&self, f: &SkyFile) -> bool {
        self.distances.as_ref().is_some_and(|dir| gdr4distvel::cached_path(dir, f.order, f.ipix).exists())
    }

    /// The stars of a file with these IDs, with all that this version needs to know about them, in several parts. ESA's mistakes are
    /// corrected.
    pub fn read(&self, f: &SkyFile, ids: (u64, u64), mode: Mode, mut sink: impl FnMut(Vec<RawStar>) -> Result<()>) -> Result<()> {
        let table = match &self.distances {
            _ if mode == Mode::GaiaOnly => None,
            Some(dir) => Some(gdr4distvel::load_region(dir, f.order, f.ipix)?),
            None => anyhow::bail!("gdr4distvel is missing"),
        };
        let members = (mode == Mode::WithMembers).then(|| self.members.as_ref().context("the list of members is missing")).transpose()?;
        gaia::read_file(&self.client, Some(&self.gaia), f, &[ids], |mut part| {
            part.retain_mut(|s| self.corrections.of(s.source_id).all(|c| c.apply(s)));
            part.iter_mut().for_each(complete);
            if let Some(t) = &table {
                t.attach(&mut part);
            }
            if let Some(m) = members {
                part.iter_mut().for_each(|s| s.member_of = m.of(s.source_id));
            }
            sink(part)
        })
        .with_context(|| f.path.clone())?;
        Ok(())
    }
}

/// ESA's files at a place, by Galactic longitude and latitude in degrees.
pub fn files_at(all: &[SkyFile], l: f64, b: f64) -> Vec<SkyFile> {
    let (lon, lat) = galactic_to_lonlat(lb_to_galactic(l, b, 1.0));
    all.iter().filter(|f| cdshealpix::nested::hash(f.order, lon, lat) == f.ipix).cloned().collect()
}

/// Inclusive range of the IDs in a pixel of HEALPix. An ID starts with the star's nested ICRS pixel.
pub fn id_range(order: u8, ipix: u64) -> (u64, u64) {
    let shift = 59 - 2 * order as u32;
    (ipix << shift, ((ipix + 1) << shift) - 1)
}

/// Runs `work` for 0..n on `jobs` threads, until one fails.
pub fn parallel(n: usize, jobs: usize, work: impl Fn(usize) -> Result<()> + Sync) -> Result<()> {
    let next = AtomicUsize::new(0);
    let worker = || loop {
        let i = next.fetch_add(1, Relaxed);
        if i >= n {
            return Ok(());
        }
        if let Err(e) = work(i) {
            next.store(n, Relaxed);
            return Err(e);
        }
    };
    std::thread::scope(|s| {
        let threads: Vec<_> = (0..jobs).map(|_| s.spawn(worker)).collect();
        threads.into_iter().map(|t| t.join().expect("worker panicked")).fold(Ok(()), |all, r| all.and(r))
    })
}
