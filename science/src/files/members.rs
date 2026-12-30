//! The list of members, from two published ones. See `crate::members` for what counts as a member.

use super::{gaia, parallel};
use crate::members::Object;
use crate::star::radec_to_galactic;
use anyhow::{ensure, Context, Result};
use std::path::Path;

/// `gaiadr4.lmc_smc_members`, by Gaia Collaboration, Jimenez-Arranz et al. 2026, arXiv:2612.04025.
const TABLE: &str = "https://cdn.gea.esac.esa.int/Gaia/gdr4/Performance_verification/LmcSmcMembers/";
/// Of `members.parquet` in version 26.1.0 of the catalogue of Hunt et al., <https://zenodo.org/records/25562149>.
const CLUSTER_MEMBERS_MD5: &str = "f0a0c4101c99e4767a1951488dc5d03b";
const MAGIC: &[u8; 4] = b"MEM1";
const FILE: &str = "all.members";

/// IDs in order, and what they belong to.
#[derive(Debug, Default)]
pub struct Members {
    ids: Vec<u64>,
    objects: Vec<Object>,
}

impl Members {
    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(FILE);
        let file = std::fs::read(&path).with_context(|| format!("{path:?}: fetch it first"))?;
        ensure!(file.starts_with(MAGIC) && file.len() > 12, "{path:?} is not a list of members");
        let n = u64::from_le_bytes(file[4..12].try_into()?) as usize;
        let data = zstd::bulk::decompress(&file[12..], 9 * n)?;
        ensure!(data.len() == 9 * n, "{path:?} is damaged");
        let ids: Vec<u64> = data[..8 * n].chunks_exact(8).map(|b| u64::from_le_bytes(b.try_into().unwrap())).collect();
        ensure!(ids.is_sorted_by(|a, b| a < b), "{path:?} is not sorted");
        let objects = data[8 * n..].iter().map(|b| Object::from_code(*b)).collect::<Option<_>>().with_context(|| format!("{path:?} has unknown objects"))?;
        Ok(Self { ids, objects })
    }

    fn save(&self, dir: &Path) -> Result<()> {
        let mut data: Vec<u8> = self.ids.iter().flat_map(|id| id.to_le_bytes()).collect();
        data.extend(self.objects.iter().map(|o| o.code()));
        let mut file = [&MAGIC[..], &(self.ids.len() as u64).to_le_bytes()].concat();
        file.extend(zstd::bulk::compress(&data, 9)?);
        std::fs::create_dir_all(dir)?;
        let part = dir.join("members.part");
        std::fs::write(&part, file)?;
        Ok(std::fs::rename(part, dir.join(FILE))?)
    }

    pub fn of(&self, source_id: u64) -> Option<Object> {
        self.ids.binary_search(&source_id).ok().map(|i| self.objects[i])
    }

    /// Stars of the Large Cloud, the Small one, and globular clusters.
    pub fn counts(&self) -> [usize; 3] {
        let mut n = [0; 3];
        self.objects.iter().for_each(|o| n[(o.code() as usize).min(3) - 1] += 1);
        n
    }
}

/// Reads three columns of ESA's table, and keeps the members. `members.parquet` of Hunt et al. has those of clusters.
pub fn fetch(dir: &Path, clusters_file: &Path, jobs: usize) -> Result<Members> {
    let file = std::fs::read(clusters_file).with_context(|| format!("{clusters_file:?}"))?;
    ensure!(format!("{:x}", md5::compute(&file)) == CLUSTER_MEMBERS_MD5, "{clusters_file:?} is damaged, or another version");
    drop(file);
    let client = gaia::client()?;
    let list = client.get(format!("{TABLE}_data_file_sizes.txt")).send()?.error_for_status()?.text()?;
    let files: Vec<&str> = list.split_whitespace().filter(|w| w.ends_with(".parquet")).collect();
    ensure!(!files.is_empty(), "ESA lists no files");
    let found = std::sync::Mutex::new((0u64, Vec::new()));
    parallel(files.len(), jobs, |i| {
        let url = format!("{TABLE}{}", files[i].trim_start_matches("./"));
        let (ids, [lmc, smc]) = gaia::read_floats(&client, url, ["probability_lmc", "probability_smc"])?;
        let mut found = found.lock().unwrap();
        found.0 += ids.len() as u64;
        found.1.extend((0..ids.len()).filter_map(|i| Some((ids[i], Object::by_scores(lmc[i], smc[i])?))));
        Ok(())
    })?;
    let (rows, mut found) = found.into_inner().unwrap();
    let (ids, cluster, probability) = gaia::read_cluster_members(clusters_file)?;
    found.extend((0..ids.len()).filter_map(|i| Some((ids[i], Object::by_cluster(cluster[i], probability[i])?))));
    found.sort_unstable_by_key(|m| (m.0, std::cmp::Reverse(m.1.code())));
    found.dedup_by_key(|m| m.0);
    let (ids, objects) = found.into_iter().unzip();
    let members = Members { ids, objects };
    members.save(dir)?;
    let [lmc, smc, clusters] = members.counts();
    println!("{rows} rows: {lmc} stars of the LMC, {smc} of the SMC, and {clusters} of globular clusters");
    Ok(members)
}

/// Compares [`Object::plane_pc`] with ESA's coordinates in the plane of the LMC. Prints the largest differences in pc of
/// the distance from its centre, in the stars of one file that are also in `places` (ID, right ascension, declination).
pub fn check_plane(places: impl Fn(&[u64]) -> Result<Vec<(u64, f64, f64)>>) -> Result<()> {
    let client = gaia::client()?;
    let url = format!("{TABLE}data/LmcSmcMembers-1.parquet");
    let (ids, [lmc, x, y]) = gaia::read_floats(&client, url, ["probability_lmc", "x_prime", "y_prime"])?;
    let theirs: std::collections::HashMap<u64, (f64, f64)> =
        (0..ids.len()).filter(|&i| Object::by_scores(lmc[i], 0.0).is_some()).map(|i| (ids[i], (x[i] as f64, y[i] as f64))).collect();
    let mut wanted: Vec<u64> = theirs.keys().copied().collect();
    wanted.sort_unstable();
    let s = Object::Lmc.shape();
    let centre = radec_to_galactic(s.ra, s.dec);
    let mut differences = Vec::new();
    for (id, ra, dec) in places(&wanted)? {
        let Some((x, y)) = theirs.get(&id) else { continue };
        let d = Object::Lmc.plane_pc(ra, dec);
        let ours = radec_to_galactic(ra, dec).iter().zip(centre).map(|(a, b)| (a * d - b * s.pc).powi(2)).sum::<f64>();
        differences.push(((ours.sqrt() - 1000.0 * x.hypot(*y)).abs(), 1000.0 * x.hypot(*y), d));
    }
    differences.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    ensure!(!differences.is_empty(), "no star to compare");
    let at = |p: f64| differences[((differences.len() - 1) as f64 * p) as usize];
    println!("{} stars; (difference, ESA's distance from the centre, our distance from the Sun):", differences.len());
    println!("median {:.0?}, 99% {:.0?}, largest {:.0?}", at(0.5), at(0.99), at(1.0));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn members_round_trip() {
        let dir = std::env::temp_dir().join("science_members_test");
        let members = Members { ids: vec![3, 8, 1 << 60], objects: vec![Object::Lmc, Object::Smc, Object::Cluster(156)] };
        members.save(&dir).unwrap();
        let back = Members::load(&dir).unwrap();
        assert_eq!((back.of(8), back.of(9), back.of(1 << 60)), (Some(Object::Smc), None, Some(Object::Cluster(156))));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
