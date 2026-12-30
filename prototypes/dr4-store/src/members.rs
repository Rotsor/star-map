//! Stars of the Magellanic Clouds and of globular clusters, by published lists of members, and where to put them. See
//! `docs/dr4/distvel.md`.
//!
//! Their parallaxes say nothing about their distances, and gdr4distvel assumes that every star is one of our
//! Galaxy, far from any cluster. So the distance comes from the published shape of the object. Its depth is real as a
//! whole, but the place of a single star in it is drawn by its ID.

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
pub const FILE: &str = "all.members";
/// The globular clusters of Hunt et al. 2026, arXiv:2612.39517, with a published distance: their number there, name,
/// centre, distance in pc, and projected half-light radius in pc. All but the first two are from the table of
/// Baumgardt et al., <https://people.smp.uq.edu.au/HolgerBaumgardt/globular/>, fetched on 2026-12-30.
const CLUSTERS: &str = include_str!("globular_clusters.csv");
/// The members that Hunt et al. use for the distances of their clusters.
const MIN_PROBABILITY: f64 = 0.5;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Object {
    Lmc,
    Smc,
    /// A line of [`CLUSTERS`], counted from 0.
    Cluster(u8),
}

#[derive(Debug)]
struct Cluster {
    /// In the list of members.
    id: i32,
    ra: f64,
    dec: f64,
    pc: f64,
    half_light_pc: f64,
}

fn clusters() -> &'static [Cluster] {
    static ALL: std::sync::OnceLock<Vec<Cluster>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| {
        let read = |line: &str| {
            let f: Vec<&str> = line.split(',').collect();
            let n = |i: usize| f[i].parse().unwrap();
            Cluster { id: f[0].parse().unwrap(), ra: n(2), dec: n(3), pc: n(4), half_light_pc: n(5) }
        };
        CLUSTERS.lines().skip(1).map(read).collect()
    })
}

impl Cluster {
    /// A Plummer sphere, whose projected half-light radius is its scale. The star is at a known distance from the line
    /// to the centre, and `uniform` from 0 to 1 says where along its own line of sight.
    fn distance(&self, ra: f64, dec: f64, uniform: f64) -> f64 {
        let (star, centre) = (sky::radec_to_galactic(ra, dec), sky::radec_to_galactic(self.ra, self.dec));
        let cos = star.iter().zip(centre).map(|(a, b)| a * b).sum::<f64>().min(1.0);
        let aside2 = self.pc * self.pc * (1.0 - cos * cos);
        // The density along the line is (scale^2 + aside^2 + z^2)^(-5/2). With s = z / sqrt(scale^2 + aside^2 + z^2),
        // the share before z is 1/2 + 3/4 (s - s^3/3), which is solved with the sine of a third of an angle.
        let s = 2.0 * ((2.0 * uniform - 1.0).asin() / 3.0).sin();
        self.pc * cos + s / (1.0 - s * s).max(1e-9).sqrt() * (self.half_light_pc.powi(2) + aside2).sqrt()
    }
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
    fn code(self) -> u8 {
        match self {
            Self::Lmc => 1,
            Self::Smc => 2,
            Self::Cluster(i) => 3 + i,
        }
    }

    fn from_code(code: u8) -> Result<Self> {
        ensure!(code > 0 && (code as usize) < 3 + clusters().len(), "unknown object {code}");
        Ok(match code {
            1 => Self::Lmc,
            2 => Self::Smc,
            c => Self::Cluster(c - 3),
        })
    }

    fn shape(self) -> Shape {
        match self {
            Self::Cluster(i) => {
                let c = &clusters()[i as usize];
                Shape { ra: c.ra, dec: c.dec, pc: c.pc, disc: None, depth: c.half_light_pc }
            }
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
        match self {
            Self::Cluster(i) => clusters()[i as usize].distance(ra, dec, uniform(source_id, 1)),
            _ => self.plane_pc(ra, dec) + self.shape().depth * normal(source_id),
        }
    }
}

/// A number from 0 to 1, made from an ID by SplitMix64. Another salt gives another one.
fn uniform(id: u64, salt: u64) -> f64 {
    let mut z = id.wrapping_add(salt.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    z = (z ^ z >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ z >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((z ^ z >> 31) >> 11) as f64 / (1u64 << 53) as f64
}

/// The same from the standard normal distribution.
fn normal(id: u64) -> f64 {
    (-2.0 * (1.0 - uniform(id, 1)).ln()).sqrt() * (2.0 * std::f64::consts::PI * uniform(id, 2)).cos()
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
        let objects = data[8 * n..].iter().map(|b| Object::from_code(*b)).collect::<Result<_>>()?;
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

/// Reads three columns of ESA's table, and keeps the members. `members.parquet` of Hunt et al. has those of clusters.
pub fn fetch(dir: &Path, clusters_file: Option<&Path>, jobs: usize) -> Result<Members> {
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
    if let Some(file) = clusters_file {
        let (ids, cluster, probability) = source_cdn::read_cluster_members(file)?;
        let numbers: std::collections::HashMap<i32, u8> =
            clusters().iter().enumerate().map(|(i, c)| (c.id, i as u8)).collect();
        found.extend((0..ids.len()).filter(|&i| probability[i] > MIN_PROBABILITY).filter_map(|i| {
            Some((ids[i], Object::Cluster(*numbers.get(&cluster[i])?)))
        }));
    }
    // Some clusters are in front of the Clouds. Being in a cluster says more.
    found.sort_unstable_by_key(|m| (m.0, std::cmp::Reverse(m.1.code())));
    found.dedup_by_key(|m| m.0);
    let (ids, objects) = found.into_iter().unzip();
    let members = Members { ids, objects };
    members.save(dir)?;
    let in_clusters = members.objects.iter().filter(|o| matches!(o, Object::Cluster(_))).count();
    println!(
        "{rows} rows: {} stars of the LMC, {} of the SMC, and {in_clusters} of {} globular clusters",
        members.count(Object::Lmc), members.count(Object::Smc), clusters().len(),
    );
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
    fn clusters_are_round() {
        let c = Cluster { id: 0, ra: 250.0, dec: 36.0, pc: 7_400.0, half_light_pc: 4.0 };
        let d: Vec<f64> = (0..100_000).map(|i| c.distance(c.ra, c.dec, (i as f64 + 0.5) / 1e5) - c.pc).collect();
        // Toward the centre, half of the stars are within 0.3704 times the scale: 3/4 (s - s^3/3) = 1/4 for s = 0.3473,
        // and z = s / sqrt(1 - s^2).
        let half = d.iter().filter(|z| z.abs() < 4.0 * 0.37035).count();
        assert!((half as f64 / 1e5 - 0.5).abs() < 0.001, "{half}");
        assert!((d.iter().sum::<f64>() / 1e5).abs() < 0.01 && d.is_sorted());
        // Far from the centre they spread over about as much as they are away from it. 0.31 degrees are 40 pc.
        let mut far: Vec<f64> = (0..1000).map(|i| (c.distance(c.ra, c.dec + 0.31, (i as f64 + 0.5) / 1e3) - c.pc).abs()).collect();
        far.sort_unstable_by(f64::total_cmp);
        assert!((far[500] - 0.37035 * 40.24).abs() < 0.5, "{}", far[500]);
        // As a whole, as wide in depth as on the sky, for stars at places drawn from the same sphere.
        let (mut depth, mut aside) = (Vec::new(), Vec::new());
        for i in 0..50_000u64 {
            // Half of a Plummer sphere is within its scale on the sky: (r / scale)^2 = u / (1 - u).
            let u = uniform(i, 5);
            let r = 4.0 * (u / (1.0 - u)).sqrt();
            let angle = 2.0 * std::f64::consts::PI * uniform(i, 6);
            let dec = c.dec + (r * angle.sin() / c.pc).to_degrees();
            let ra = c.ra + (r * angle.cos() / c.pc).to_degrees() / dec.to_radians().cos();
            depth.push((c.distance(ra, dec, uniform(i, 1)) - c.pc).abs());
            aside.push((r * angle.cos()).abs());
        }
        depth.sort_unstable_by(f64::total_cmp);
        aside.sort_unstable_by(f64::total_cmp);
        for at in [10_000, 25_000, 40_000] {
            assert!((depth[at] / aside[at] - 1.0).abs() < 0.03, "{} {}", depth[at], aside[at]);
        }
    }

    #[test]
    fn members_round_trip() {
        let dir = std::env::temp_dir().join("dr4_store_members_test");
        let members = Members { ids: vec![3, 8, 1 << 60], objects: vec![Object::Lmc, Object::Smc, Object::Cluster(156)] };
        members.save(&dir).unwrap();
        let back = Members::load(&dir).unwrap();
        assert_eq!((back.of(8), back.of(9), back.of(1 << 60)), (Some(Object::Smc), None, Some(Object::Cluster(156))));
        assert_eq!(clusters().len(), 157);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
