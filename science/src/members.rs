//! Stars of the Magellanic Clouds and of globular clusters: which stars published lists count as members, and where to put
//! them. The reasons and their sources are in `DISTANCES.md`.
//!
//! Their parallaxes say nothing about their distances, and gdr4distvel assumes that every star is one of our
//! Galaxy, far from any cluster. So the distance comes from the published shape of the object. Its depth is real as a
//! whole, but the place of a single star in it is drawn by its ID.

use crate::star::radec_to_galactic;

/// Members of the Clouds have a higher score than this in `gaiadr4.lmc_smc_members`, as in Sect. 2.2.1 of Gaia Collaboration,
/// Jimenez-Arranz et al. 2026, arXiv:2612.04025.
const MIN_SCORE: f32 = 0.01;
/// The globular clusters of Hunt et al. 2026, arXiv:2612.39517, with a published distance: their number there, name,
/// centre, distance in pc, and projected half-light radius in pc. All but the first two are from the table of
/// Baumgardt et al., <https://people.smp.uq.edu.au/HolgerBaumgardt/globular/>, fetched on 2026-12-30. The command
/// `science clusters` makes this file.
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
pub struct Cluster {
    /// In the list of members.
    pub id: i32,
    ra: f64,
    dec: f64,
    pc: f64,
    half_light_pc: f64,
}

/// Those that [`Object::Cluster`] counts.
pub fn clusters() -> &'static [Cluster] {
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
        let (star, centre) = (radec_to_galactic(ra, dec), radec_to_galactic(self.ra, self.dec));
        let cos = star.iter().zip(centre).map(|(a, b)| a * b).sum::<f64>().min(1.0);
        let aside2 = self.pc * self.pc * (1.0 - cos * cos);
        // The density along the line is (scale^2 + aside^2 + z^2)^(-5/2). With s = z / sqrt(scale^2 + aside^2 + z^2),
        // the share before z is 1/2 + 3/4 (s - s^3/3), which is solved with the sine of a third of an angle.
        let s = 2.0 * ((2.0 * uniform - 1.0).asin() / 3.0).sin();
        self.pc * cos + s / (1.0 - s * s).max(1e-9).sqrt() * (self.half_light_pc.powi(2) + aside2).sqrt()
    }
}

pub struct Shape {
    /// Of the centre, ICRS degrees.
    pub ra: f64,
    pub dec: f64,
    pub pc: f64,
    /// Inclination, and the position angle of the receding side of the major axis, in degrees (Table 4). `None` if the
    /// object is not known to be a disc.
    disc: Option<(f64, f64)>,
    /// Standard deviation of the depth along the line of sight, in pc: Subramanian and Subramaniam 2009,
    /// arXiv:0809.4362, for the disks. Stars of different kinds add to it, so the true one may be smaller.
    depth: f64,
}

impl Object {
    /// The object that a star of the list of the Clouds is a member of, by its scores. NaN is no score.
    pub fn by_scores(lmc: f32, smc: f32) -> Option<Self> {
        if lmc > MIN_SCORE && !(smc > lmc) {
            Some(Self::Lmc)
        } else {
            (smc > MIN_SCORE).then_some(Self::Smc)
        }
    }

    /// The same for a star of the list of clusters, by the number of its cluster there.
    pub fn by_cluster(id: i32, probability: f64) -> Option<Self> {
        let at = clusters().binary_search_by_key(&id, |c| c.id).ok()?;
        (probability > MIN_PROBABILITY).then_some(Self::Cluster(at as u8))
    }

    /// For files. If a star is in two lists, the one with the higher code counts: some clusters are in front of the Clouds, and
    /// being in a cluster says more.
    pub fn code(self) -> u8 {
        match self {
            Self::Lmc => 1,
            Self::Smc => 2,
            Self::Cluster(i) => 3 + i,
        }
    }

    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Lmc),
            2 => Some(Self::Smc),
            c => c.checked_sub(3).filter(|&i| (i as usize) < clusters().len()).map(Self::Cluster),
        }
    }

    pub fn shape(self) -> Shape {
        match self {
            Self::Cluster(i) => {
                let c = &clusters()[i as usize];
                Shape { ra: c.ra, dec: c.dec, pc: c.pc, disc: None, depth: c.half_light_pc }
            }
            // The centre and the angles belong together: both are from the model in Table 4 of the paper with the list. The distance is what
            // that model assumes. Pietrzynski et al. 2019 measured 49,590 pc.
            Self::Lmc => Shape { ra: 80.98, dec: -69.30, pc: 49_500.0, disc: Some((28.5, 318.0)), depth: 3_440.0 },
            // The centre is from Table 1 of that paper. The distance is by Graczyk et al. 2020, arXiv:2010.08754, from double stars that eclipse
            // each other, like that of the Large Cloud.
            Self::Smc => Shape { ra: 12.75, dec: -73.12, pc: 62_440.0, disc: None, depth: 4_230.0 },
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

    /// Distance in pc for the star with this ID, always the same one. Its depth is drawn from the shape of the object.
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
        let point = |ra: f64, dec: f64| radec_to_galactic(ra, dec).map(|v| v * Object::Lmc.plane_pc(ra, dec));
        let p = [point(81.0, -69.0), point(75.0, -72.0), point(90.0, -66.0), point(95.0, -73.0)];
        let v: [[f64; 3]; 3] = std::array::from_fn(|i| std::array::from_fn(|k| p[i + 1][k] - p[0][k]));
        let cross = |a: [f64; 3], b: [f64; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
        let dot = |a: [f64; 3], b: [f64; 3]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
        let n = cross(v[0], v[1]);
        assert!((dot(n, v[2]) / dot(n, n).sqrt()).abs() < 1e-3);
        // And it is tilted by what the paper says.
        let line_of_sight = radec_to_galactic(s.ra, s.dec);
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
    fn lists_say_who_is_a_member() {
        assert_eq!(Object::by_scores(0.9, 0.02), Some(Object::Lmc));
        assert_eq!(Object::by_scores(0.005, 0.02), Some(Object::Smc));
        assert_eq!(Object::by_scores(0.5, f32::NAN), Some(Object::Lmc));
        assert_eq!((Object::by_scores(0.01, 0.01), Object::by_scores(f32::NAN, f32::NAN)), (None, None));
        assert!(clusters().len() == 157 && clusters().is_sorted_by(|a, b| a.id < b.id));
        assert_eq!(Object::by_cluster(clusters()[156].id, 0.6), Some(Object::Cluster(156)));
        assert_eq!((Object::by_cluster(clusters()[156].id, 0.5), Object::by_cluster(-1, 1.0)), (None, None));
        for code in 0..=255 {
            assert!(Object::from_code(code).is_none_or(|o| o.code() == code));
        }
        assert_eq!((Object::from_code(0), Object::from_code(159), Object::from_code(160)), (None, Some(Object::Cluster(156)), None));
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
}
