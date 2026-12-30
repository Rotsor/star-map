//! Stars of the Magellanic Clouds, by ESA's list of members, and where to put them. See `docs/dr4/distvel.md`.
//!
//! Their parallaxes say nothing about their distances, and gdr4distvel assumes that every star is one of our
//! Galaxy. So the distance comes from the published shape of the Clouds. Its depth is real as a whole, but the
//! place of a single star in it is drawn by its ID.

use crate::model::Row;
use crate::sky;
use crate::source_cdn;
use anyhow::{ensure, Context, Result};
use std::path::Path;

/// `gaiadr4.lmc_smc_members`, by Gaia Collaboration, Jimenez-Arranz et al. 2026, arXiv:2612.04025.
const TABLE: &str = "https://cdn.gea.esac.esa.int/Gaia/gdr4/Performance_verification/LmcSmcMembers/";
/// Members have a higher score than this, as in Sect. 2.2.1 there.
const MIN_SCORE: f32 = 0.01;
const MAGIC: &[u8; 4] = b"MEM1";
pub const FILE: &str = "clouds.members";

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Object {
    Lmc = 1,
    Smc = 2,
}

struct Shape {
    /// Of the centre, ICRS degrees (Table 1 of the same paper).
    ra: f64,
    dec: f64,
    pc: f64,
    /// Inclination, and the position angle of the receding side of the major axis, in degrees (Table 4). `None` if the
    /// object is not known to be a disc.
    disc: Option<(f64, f64)>,
    /// Standard deviation of the depth along the line of sight, in pc: Subramanian and Subramaniam 2009,
    /// arXiv:0809.4362, for the disks. Stars of different kinds add to it, so the true one may be smaller.
    depth: f64,
}

impl Object {
    fn shape(self) -> Shape {
        match self {
            // The distance is by Pietrzynski et al. 2019, as in the model that the angles are from.
            Self::Lmc => Shape { ra: 81.28, dec: -69.78, pc: 49_500.0, disc: Some((28.5, 318.0)), depth: 3_440.0 },
            // Cioni et al. 2000.
            Self::Smc => Shape { ra: 12.75, dec: -73.12, pc: 62_800.0, disc: None, depth: 4_230.0 },
        }
    }

    /// Distance in pc at which this direction meets the middle plane of the object, or that of its centre if it has none.
    pub fn plane_pc(self, ra: f64, dec: f64) -> f64 {
        let s = self.shape();
        let Some((tilt, major)) = s.disc else { return s.pc };
        let ((sd, cd), (sd0, cd0)) = (dec.to_radians().sin_cos(), s.dec.to_radians().sin_cos());
        let (sa, ca) = (ra - s.ra).to_radians().sin_cos();
        // Of the unit vector to the star: towards the centre, east and north.
        let (ahead, east, north) = (sd * sd0 + cd * cd0 * ca, cd * sa, sd * cd0 - cd * sd0 * ca);
        // The plane contains the major axis. At a right angle to it, 90 degrees further to the west, is the far side.
        let far = (major - 90.0).to_radians();
        let across = east * far.sin() + north * far.cos();
        s.pc / (ahead - tilt.to_radians().tan() * across)
    }

    /// Distance in pc for the star with this ID, always the same one.
    pub fn distance(self, source_id: u64, ra: f64, dec: f64) -> f64 {
        self.plane_pc(ra, dec) + self.shape().depth * normal(source_id)
    }
}

/// A number from the standard normal distribution, made from an ID.
fn normal(id: u64) -> f64 {
    let uniform = |salt: u64| {
        // SplitMix64
        let mut z = id.wrapping_add(salt.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        z = (z ^ z >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ z >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ z >> 31) >> 11) as f64 / (1u64 << 53) as f64
    };
    (-2.0 * (1.0 - uniform(1)).ln()).sqrt() * (2.0 * std::f64::consts::PI * uniform(2)).cos()
}

/// IDs in order, and what they belong to.
#[derive(Debug, Default)]
pub struct Members {
    ids: Vec<u64>,
    objects: Vec<Object>,
}

impl Members {
    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(FILE);
        let file = std::fs::read(&path).with_context(|| format!("{path:?}: run `fetch-members` first"))?;
        ensure!(file.starts_with(MAGIC) && file.len() > 12, "{path:?} is not a list of members");
        let n = u64::from_le_bytes(file[4..12].try_into()?) as usize;
        let data = zstd::bulk::decompress(&file[12..], 9 * n)?;
        ensure!(data.len() == 9 * n, "{path:?} is damaged");
        let ids: Vec<u64> = data[..8 * n].chunks_exact(8).map(|b| u64::from_le_bytes(b.try_into().unwrap())).collect();
        ensure!(ids.is_sorted_by(|a, b| a < b), "{path:?} is not sorted");
        let objects = data[8 * n..].iter().map(|b| if *b == 1 { Object::Lmc } else { Object::Smc }).collect();
        Ok(Self { ids, objects })
    }

    fn save(&self, dir: &Path) -> Result<()> {
        let mut data: Vec<u8> = self.ids.iter().flat_map(|id| id.to_le_bytes()).collect();
        data.extend(self.objects.iter().map(|o| *o as u8));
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

    /// Sets the distances of members.
    pub fn attach(&self, rows: &mut [Row]) {
        for r in rows {
            if let Some(object) = self.of(r.source_id) {
                r.member_pc = object.distance(r.source_id, r.ra, r.dec) as f32;
            }
        }
    }

    pub fn count(&self, object: Object) -> usize {
        self.objects.iter().filter(|o| **o == object).count()
    }
}

/// Reads three columns of ESA's table, and keeps the members.
pub fn fetch(dir: &Path, jobs: usize) -> Result<Members> {
    let client = source_cdn::client()?;
    let list = client.get(format!("{TABLE}_data_file_sizes.txt")).send()?.error_for_status()?.text()?;
    let files: Vec<&str> = list.split_whitespace().filter(|w| w.ends_with(".parquet")).collect();
    ensure!(!files.is_empty(), "ESA lists no files");
    let found = std::sync::Mutex::new((0u64, Vec::new()));
    crate::build::parallel(files.len(), jobs, |i| {
        let url = format!("{TABLE}{}", files[i].trim_start_matches("./"));
        let (ids, [lmc, smc]) = source_cdn::read_floats(&client, url, ["probability_lmc", "probability_smc"])?;
        let of = |i: usize| match (lmc[i], smc[i]) {
            // NaN is neither.
            (l, s) if l > MIN_SCORE && !(s > l) => Some(Object::Lmc),
            (_, s) if s > MIN_SCORE => Some(Object::Smc),
            _ => None,
        };
        let mut found = found.lock().unwrap();
        found.0 += ids.len() as u64;
        found.1.extend((0..ids.len()).filter_map(|i| Some((ids[i], of(i)?))));
        Ok(())
    })?;
    let (rows, mut found) = found.into_inner().unwrap();
    found.sort_unstable_by_key(|m| m.0);
    found.dedup_by_key(|m| m.0);
    let (ids, objects) = found.into_iter().unzip();
    let members = Members { ids, objects };
    members.save(dir)?;
    println!("{rows} rows: {} stars of the LMC, {} of the SMC", members.count(Object::Lmc), members.count(Object::Smc));
    Ok(members)
}

/// Compares [`Object::plane_pc`] with ESA's coordinates in the plane of the LMC. Prints the largest differences in pc of
/// the distance from its centre, in the stars of one file that are also in `places` (ID, right ascension, declination).
pub fn check_plane(places: impl Fn(&[u64]) -> Result<Vec<(u64, f64, f64)>>) -> Result<()> {
    let client = source_cdn::client()?;
    let url = format!("{TABLE}data/LmcSmcMembers-1.parquet");
    let (ids, [lmc, x, y]) = source_cdn::read_floats(&client, url, ["probability_lmc", "x_prime", "y_prime"])?;
    let theirs: std::collections::HashMap<u64, (f64, f64)> =
        (0..ids.len()).filter(|&i| lmc[i] > MIN_SCORE).map(|i| (ids[i], (x[i] as f64, y[i] as f64))).collect();
    let mut wanted: Vec<u64> = theirs.keys().copied().collect();
    wanted.sort_unstable();
    let s = Object::Lmc.shape();
    let centre = sky::radec_to_galactic(s.ra, s.dec);
    let mut differences = Vec::new();
    for (id, ra, dec) in places(&wanted)? {
        let Some((x, y)) = theirs.get(&id) else { continue };
        let d = Object::Lmc.plane_pc(ra, dec);
        let ours = sky::radec_to_galactic(ra, dec).iter().zip(centre).map(|(a, b)| (a * d - b * s.pc).powi(2)).sum::<f64>();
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
    fn the_large_cloud_is_a_tilted_disc() {
        let s = Object::Lmc.shape();
        assert!((Object::Lmc.plane_pc(s.ra, s.dec) - s.pc).abs() < 1e-6);
        // Its north-east is closer to us, by about tan(28.5 deg) times the way across.
        let (near, far) = (Object::Lmc.plane_pc(s.ra + 9.0, s.dec + 3.0), Object::Lmc.plane_pc(s.ra - 9.0, s.dec - 3.0));
        assert!(near < s.pc - 1_000.0 && far > s.pc + 1_000.0, "{near} {far}");
        // All of the points are in one plane.
        let point = |ra: f64, dec: f64| sky::radec_to_galactic(ra, dec).map(|v| v * Object::Lmc.plane_pc(ra, dec));
        let p = [point(81.0, -69.0), point(75.0, -72.0), point(90.0, -66.0), point(95.0, -73.0)];
        let v: [[f64; 3]; 3] = std::array::from_fn(|i| std::array::from_fn(|k| p[i + 1][k] - p[0][k]));
        let cross = |a: [f64; 3], b: [f64; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
        let dot = |a: [f64; 3], b: [f64; 3]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
        let n = cross(v[0], v[1]);
        assert!((dot(n, v[2]) / dot(n, n).sqrt()).abs() < 1e-3);
        // And it is tilted by what the paper says.
        let line_of_sight = sky::radec_to_galactic(s.ra, s.dec);
        let tilt = (dot(n, line_of_sight).abs() / dot(n, n).sqrt()).acos().to_degrees();
        assert!((tilt - 28.5).abs() < 1e-3, "{tilt}");
    }

    #[test]
    fn depths_are_normal_and_repeat() {
        let all: Vec<f64> = (0..100_000u64).map(|i| normal(i << 20)).collect();
        let mean = all.iter().sum::<f64>() / all.len() as f64;
        let sd = (all.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / all.len() as f64).sqrt();
        assert!(mean.abs() < 0.015 && (sd - 1.0).abs() < 0.015, "{mean} {sd}");
        assert!(all.iter().all(|v| v.is_finite() && v.abs() < 9.0));
        assert_eq!(Object::Smc.distance(5, 12.0, -73.0), Object::Smc.distance(5, 12.0, -73.0));
    }

    #[test]
    fn members_round_trip() {
        let dir = std::env::temp_dir().join("dr4_store_members_test");
        let members = Members { ids: vec![3, 8, 1 << 60], objects: vec![Object::Lmc, Object::Smc, Object::Lmc] };
        members.save(&dir).unwrap();
        let back = Members::load(&dir).unwrap();
        assert_eq!((back.of(8), back.of(9), back.of(1 << 60)), (Some(Object::Smc), None, Some(Object::Lmc)));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
