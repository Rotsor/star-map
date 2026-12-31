use crate::gaia3d::{Landmark3D, Landmark3DKind};
use crate::wcs::{icrs_to_galactic, radec_deg_to_vec, Vec3};

/// A star at the end of a line, with its place in the sky for J2000. The distance in parsecs is only used until the star on the map
/// is known, see [`follow_stars`].
#[derive(Debug, Clone, Copy)]
pub struct ConstStar {
    pub ra_deg: f64,
    pub dec_deg: f64,
    pub dist_pc: f64,
}

impl ConstStar {
    pub const fn new(ra_deg: f64, dec_deg: f64, dist_pc: f64) -> Self {
        Self {
            ra_deg,
            dec_deg,
            dist_pc,
        }
    }

    /// Unit vector on the ICRS celestial sphere (for 2D sky rendering).
    #[inline]
    pub fn icrs_unit(&self) -> Vec3 {
        radec_deg_to_vec(self.ra_deg, self.dec_deg)
    }

    /// 3D heliocentric Galactic Cartesian position in parsecs (for 3D Gaia rendering).
    #[inline]
    pub fn galactic_pos_pc(&self) -> Vec3 {
        icrs_to_galactic(radec_deg_to_vec(self.ra_deg, self.dec_deg)).scale(self.dist_pc)
    }
}

#[derive(Debug, Clone)]
pub struct Constellation {
    pub name: &'static str,
    #[allow(dead_code)]
    pub abbr: &'static str,
    pub stars: &'static [ConstStar],
    /// Pairs of indices into `stars` defining stick-figure edges.
    pub edges: &'static [(usize, usize)],
    /// Where the map has each of `stars`, in parsecs along the Galactic axes.
    pub places: Vec<Vec3>,
}

impl Constellation {
    /// Mean ICRS unit vector for placing a clean 2D constellation label.
    pub fn icrs_centroid(&self) -> Vec3 {
        let mut sum = Vec3::new(0.0, 0.0, 0.0);
        for s in self.stars {
            sum = sum.add(s.icrs_unit());
        }
        sum.normalize()
    }

    /// Mean Galactic 3D position (pc) for placing a subtle 3D constellation label.
    pub fn galactic_centroid_pc(&self) -> Vec3 {
        let mut sum = Vec3::new(0.0, 0.0, 0.0);
        for p in &self.places {
            sum = sum.add(*p);
        }
        let n = (self.places.len().max(1)) as f64;
        sum.scale(1.0 / n)
    }
}

// ==================== 18 MAJOR ICONIC CONSTELLATIONS ====================
// Coordinates: ICRS J2000 (degrees); Distances: Hipparcos-2 / Gaia DR3 (parsecs)

const ORION_STARS: &[ConstStar] = &[
    ConstStar::new(88.793, 7.407, 152.7),   // 0 Betelgeuse
    ConstStar::new(81.283, 6.350, 77.4),    // 1 Bellatrix
    ConstStar::new(83.784, 9.934, 359.0),   // 2 Meissa (head)
    ConstStar::new(83.002, -0.299, 212.3),  // 3 Mintaka (belt W)
    ConstStar::new(84.053, -1.202, 606.1),  // 4 Alnilam (belt C)
    ConstStar::new(85.190, -1.943, 225.7),  // 5 Alnitak (belt E)
    ConstStar::new(86.939, -9.670, 275.5),  // 6 Saiph
    ConstStar::new(78.634, -8.202, 264.6),  // 7 Rigel
];
const ORION_EDGES: &[(usize, usize)] = &[
    (0, 2), (2, 1), (0, 1), (0, 5), (1, 3), (3, 4), (4, 5), (3, 7), (5, 6), (7, 6),
];

const SCORPIUS_STARS: &[ConstStar] = &[
    ConstStar::new(241.359, -19.805, 123.9), // 0 Graffias (Beta Sco)
    ConstStar::new(240.083, -22.622, 150.6), // 1 Dschubba (Delta Sco)
    ConstStar::new(239.713, -26.114, 137.4), // 2 Pi Sco
    ConstStar::new(245.297, -25.593, 213.7), // 3 Sigma Sco
    ConstStar::new(247.352, -26.432, 169.8), // 4 Antares
    ConstStar::new(248.971, -28.216, 145.3), // 5 Tau Sco
    ConstStar::new(252.541, -34.293, 19.54),  // 6 Epsilon Sco
    ConstStar::new(252.968, -38.047, 171.2), // 7 Mu1 Sco
    ConstStar::new(253.646, -42.362, 41.31),  // 8 Zeta2 Sco
    ConstStar::new(258.038, -43.239, 22.24),  // 9 Eta Sco
    ConstStar::new(264.330, -42.998, 92.08),  // 10 Sargas (Theta Sco)
    ConstStar::new(265.622, -39.030, 148.2), // 11 Kappa Sco
    ConstStar::new(263.402, -37.104, 175.1), // 12 Shaula (stinger, right near M7!)
    ConstStar::new(262.691, -37.296, 176.7), // 13 Lesath
];
const SCORPIUS_EDGES: &[(usize, usize)] = &[
    (0, 1), (1, 2), (1, 3), (3, 4), (4, 5), (5, 6), (6, 7), (7, 8), (8, 9), (9, 10), (10, 11), (11, 12), (12, 13),
];

const URSA_MAJOR_STARS: &[ConstStar] = &[
    ConstStar::new(165.932, 61.751, 37.68), // 0 Dubhe
    ConstStar::new(165.460, 56.382, 24.42), // 1 Merak
    ConstStar::new(178.458, 53.695, 26.6), // 2 Phecda
    ConstStar::new(183.857, 57.033, 24.78), // 3 Megrez
    ConstStar::new(193.507, 55.960, 25.31), // 4 Alioth
    ConstStar::new(200.981, 54.925, 24.93), // 5 Mizar
    ConstStar::new(206.885, 49.313, 32.76), // 6 Alkaid
];
const URSA_MAJOR_EDGES: &[(usize, usize)] = &[
    (0, 1), (1, 2), (2, 3), (3, 0), (3, 4), (4, 5), (5, 6),
];

const URSA_MINOR_STARS: &[ConstStar] = &[
    ConstStar::new(37.954, 89.264, 109.7),  // 0 Polaris
    ConstStar::new(263.054, 86.586, 55.77),  // 1 Yildun
    ConstStar::new(251.493, 82.037, 95.97),  // 2 Epsilon UMi
    ConstStar::new(236.015, 77.794, 109.5), // 3 Zeta UMi
    ConstStar::new(222.676, 74.156, 40.14),  // 4 Kochab
    ConstStar::new(230.182, 71.834, 158.2), // 5 Pherkad
    ConstStar::new(244.376, 75.755, 29.7),  // 6 Eta UMi
];
const URSA_MINOR_EDGES: &[(usize, usize)] = &[
    (0, 1), (1, 2), (2, 3), (3, 4), (4, 5), (5, 6), (6, 3),
];

const CASSIOPEIA_STARS: &[ConstStar] = &[
    ConstStar::new(2.295, 59.150, 16.61),  // 0 Caph
    ConstStar::new(10.127, 56.537, 69.28), // 1 Schedar
    ConstStar::new(14.177, 60.717, 199.1),// 2 Gamma Cas
    ConstStar::new(21.454, 60.235, 29.82), // 3 Ruchbah
    ConstStar::new(28.599, 63.670, 141.1),// 4 Segin
];
const CASSIOPEIA_EDGES: &[(usize, usize)] = &[(0, 1), (1, 2), (2, 3), (3, 4)];

const CYGNUS_STARS: &[ConstStar] = &[
    ConstStar::new(310.358, 45.280, 432.9), // 0 Deneb
    ConstStar::new(305.557, 40.257, 578.9), // 1 Sadr
    ConstStar::new(292.680, 27.960, 135.4), // 2 Albireo
    ConstStar::new(311.553, 33.970, 22.19),  // 3 Gienah (Epsilon Cyg)
    ConstStar::new(296.244, 45.131, 50.86),  // 4 Fawaris (Delta Cyg)
    ConstStar::new(318.234, 30.227, 46.74),  // 5 Zeta Cyg
    ConstStar::new(289.276, 53.368, 37.81),  // 6 Kappa Cyg
];
const CYGNUS_EDGES: &[(usize, usize)] = &[
    (0, 1), (1, 2), (1, 3), (3, 5), (1, 4), (4, 6),
];

const CRUX_STARS: &[ConstStar] = &[
    ConstStar::new(186.650, -63.099, 98.72), // 0 Acrux
    ConstStar::new(187.791, -57.113, 27.15), // 1 Gacrux
    ConstStar::new(191.930, -59.689, 100.7), // 2 Mimosa
    ConstStar::new(183.786, -58.749, 103.3),// 3 Imai (Delta Cru)
];
const CRUX_EDGES: &[(usize, usize)] = &[(0, 1), (2, 3)];

const CANIS_MAJOR_STARS: &[ConstStar] = &[
    ConstStar::new(101.287, -16.716, 2.64),  // 0 Sirius
    ConstStar::new(95.675, -17.956, 151.1),  // 1 Mirzam
    ConstStar::new(105.940, -15.633, 130.9), // 2 Muliphein
    ConstStar::new(107.098, -26.393, 685.7), // 3 Wezen
    ConstStar::new(104.656, -28.972, 124.2), // 4 Adhara
    ConstStar::new(111.024, -29.303, 683.2), // 5 Aludra
];
const CANIS_MAJOR_EDGES: &[(usize, usize)] = &[
    (1, 0), (0, 2), (0, 3), (3, 4), (3, 5),
];

const TAURUS_STARS: &[ConstStar] = &[
    ConstStar::new(68.980, 16.509, 20.43),  // 0 Aldebaran
    ConstStar::new(81.573, 28.607, 41.05),  // 1 Elnath (Beta Tau)
    ConstStar::new(84.411, 21.143, 149.4), // 2 Tianguan (Zeta Tau)
    ConstStar::new(64.948, 15.628, 45.74),  // 3 Hyadum I (Gamma Tau)
    ConstStar::new(67.154, 19.180, 45.49),  // 4 Ain (Epsilon Tau)
    ConstStar::new(67.166, 15.871, 46.08),  // 5 Theta2 Tau
    ConstStar::new(60.170, 12.490, 141.5), // 6 Lambda Tau
];
const TAURUS_EDGES: &[(usize, usize)] = &[
    (2, 0), (0, 5), (5, 3), (3, 4), (4, 1), (3, 6),
];

const LYRA_STARS: &[ConstStar] = &[
    ConstStar::new(279.235, 38.784, 7.68),  // 0 Vega
    ConstStar::new(281.085, 39.670, 48.95),  // 1 Epsilon Lyr
    ConstStar::new(281.193, 37.605, 48.41),  // 2 Zeta1 Lyr
    ConstStar::new(282.520, 33.363, 292.4), // 3 Sheliak (Beta Lyr)
    ConstStar::new(284.736, 32.690, 192.5), // 4 Sulafat (Gamma Lyr)
    ConstStar::new(283.626, 36.899, 247.3), // 5 Delta2 Lyr
];
const LYRA_EDGES: &[(usize, usize)] = &[
    (0, 1), (1, 2), (2, 0), (2, 3), (3, 4), (4, 5), (5, 2),
];

const AQUILA_STARS: &[ConstStar] = &[
    ConstStar::new(297.696, 8.868, 5.13),  // 0 Altair
    ConstStar::new(296.565, 10.613, 148.6),// 1 Tarazed
    ConstStar::new(298.828, 6.407, 13.64),  // 2 Alshain
    ConstStar::new(291.375, 3.115, 15.53),  // 3 Delta Aql
    ConstStar::new(286.353, 13.863, 25.52), // 4 Zeta Aql
    ConstStar::new(302.826, -0.821, 75.5), // 5 Theta Aql
    ConstStar::new(286.562, -4.883, 39.07), // 6 Lambda Aql
];
const AQUILA_EDGES: &[(usize, usize)] = &[
    (1, 0), (0, 2), (1, 4), (4, 3), (3, 6), (2, 5), (5, 3),
];

const LEO_STARS: &[ConstStar] = &[
    ConstStar::new(152.093, 11.967, 24.31), // 0 Regulus
    ConstStar::new(151.833, 16.763, 474.1),// 1 Eta Leo
    ConstStar::new(154.993, 19.841, 39.89), // 2 Algieba (Gamma Leo)
    ConstStar::new(154.173, 23.417, 79.46), // 3 Adhafera (Zeta Leo)
    ConstStar::new(148.191, 26.007, 38.56), // 4 Rasalas (Mu Leo)
    ConstStar::new(146.463, 23.774, 72.21), // 5 Epsilon Leo
    ConstStar::new(168.527, 20.524, 17.96), // 6 Zosma (Delta Leo)
    ConstStar::new(168.560, 15.430, 52.06), // 7 Chertan (Theta Leo)
    ConstStar::new(177.265, 14.572, 11.0), // 8 Denebola (Beta Leo)
];
const LEO_EDGES: &[(usize, usize)] = &[
    (0, 1), (1, 2), (2, 3), (3, 4), (4, 5), (2, 6), (6, 8), (8, 7), (7, 6), (7, 0),
];

const GEMINI_STARS: &[ConstStar] = &[
    ConstStar::new(113.649, 31.888, 15.6), // 0 Castor
    ConstStar::new(116.329, 28.026, 10.36),// 1 Pollux
    ConstStar::new(99.428, 16.399, 33.51),  // 2 Alhena
    ConstStar::new(110.031, 21.982, 18.45), // 3 Wasat
    ConstStar::new(100.983, 25.131, 246.1),// 4 Mebsuta
    ConstStar::new(95.740, 22.514, 74.7),  // 5 Tejat
    ConstStar::new(106.027, 20.570, 368.1),// 6 Mekbuda
];
const GEMINI_EDGES: &[(usize, usize)] = &[
    (0, 1), (0, 4), (4, 5), (1, 3), (3, 6), (6, 2),
];

const SAGITTARIUS_STARS: &[ConstStar] = &[
    ConstStar::new(276.043, -34.385, 43.94), // 0 Kaus Australis (near M7!)
    ConstStar::new(275.249, -29.828, 115.0),// 1 Kaus Media
    ConstStar::new(276.993, -25.422, 23.37), // 2 Kaus Borealis
    ConstStar::new(271.452, -30.424, 31.22), // 3 Alnasl (Teapot spout, near Galactic Center!)
    ConstStar::new(283.816, -26.297, 72.89), // 4 Nunki
    ConstStar::new(285.653, -29.880, 27.04), // 5 Ascella
    ConstStar::new(281.414, -26.991, 73.37), // 6 Phi Sgr
    ConstStar::new(286.735, -27.670, 36.05), // 7 Tau Sgr
];
const SAGITTARIUS_EDGES: &[(usize, usize)] = &[
    (3, 0), (3, 1), (1, 0), (1, 2), (2, 6), (6, 1), (0, 5), (5, 6), (6, 4), (4, 7), (7, 5),
];

const CENTAURUS_STARS: &[ConstStar] = &[
    ConstStar::new(219.902, -60.834, 1.32), // 0 Alpha Centauri
    ConstStar::new(210.956, -60.373, 120.2),// 1 Hadar (Beta Cen)
    ConstStar::new(211.671, -36.370, 18.03), // 2 Menkent (Theta Cen)
    ConstStar::new(190.379, -48.960, 39.9), // 3 Muhlifain (Gamma Cen)
    ConstStar::new(204.972, -53.466, 135.7),// 4 Epsilon Cen
    ConstStar::new(208.885, -47.288, 117.1),// 5 Zeta Cen
    ConstStar::new(218.877, -42.158, 100.4), // 6 Eta Cen
];
const CENTAURUS_EDGES: &[(usize, usize)] = &[
    (0, 1), (1, 4), (4, 3), (4, 5), (5, 2), (2, 6), (6, 5),
];

const PEGASUS_STARS: &[ConstStar] = &[
    ConstStar::new(346.190, 15.205, 41.57),  // 0 Markab
    ConstStar::new(345.944, 28.083, 60.1),  // 1 Scheat
    ConstStar::new(3.309, 15.184, 127.4),   // 2 Algenib
    ConstStar::new(2.097, 29.091, 32.42),    // 3 Alpheratz (Andromeda corner)
    ConstStar::new(326.046, 9.875, 182.5),  // 4 Enif
    ConstStar::new(332.550, 6.198, 28.79),   // 5 Biham
    ConstStar::new(340.366, 10.831, 65.45),  // 6 Homam
];
const PEGASUS_EDGES: &[(usize, usize)] = &[
    (0, 1), (1, 3), (3, 2), (2, 0), (0, 6), (6, 5), (5, 4),
];

const PERSEUS_STARS: &[ConstStar] = &[
    ConstStar::new(51.081, 49.861, 155.3), // 0 Mirfak
    ConstStar::new(47.042, 40.956, 27.57),  // 1 Algol
    ConstStar::new(55.731, 47.788, 123.7), // 2 Delta Per
    ConstStar::new(59.463, 40.010, 188.7), // 3 Epsilon Per
    ConstStar::new(58.533, 31.884, 301.2), // 4 Zeta Per
    ConstStar::new(42.674, 55.896, 291.6), // 5 Eta Per
    ConstStar::new(46.199, 53.506, 83.25),  // 6 Gamma Per
];
const PERSEUS_EDGES: &[(usize, usize)] = &[
    (5, 6), (6, 0), (0, 1), (0, 2), (2, 3), (3, 4),
];

const CARINA_STARS: &[ConstStar] = &[
    ConstStar::new(95.988, -52.696, 94.79),  // 0 Canopus
    ConstStar::new(138.300, -69.717, 34.7), // 1 Miaplacidus
    ConstStar::new(125.629, -59.510, 185.5),// 2 Avior
    ConstStar::new(139.273, -59.275, 234.7),// 3 Aspidiske
    ConstStar::new(160.739, -64.394, 184.9),// 4 Theta Car
];
const CARINA_EDGES: &[(usize, usize)] = &[
    (0, 2), (2, 3), (3, 4), (4, 1), (1, 2),
];

pub fn all_constellations() -> Vec<Constellation> {
    let mut all = vec![
        Constellation { name: "Orion", abbr: "Ori", stars: ORION_STARS, edges: ORION_EDGES, places: Vec::new() },
        Constellation { name: "Scorpius", abbr: "Sco", stars: SCORPIUS_STARS, edges: SCORPIUS_EDGES, places: Vec::new() },
        Constellation { name: "Ursa Major", abbr: "UMa", stars: URSA_MAJOR_STARS, edges: URSA_MAJOR_EDGES, places: Vec::new() },
        Constellation { name: "Ursa Minor", abbr: "UMi", stars: URSA_MINOR_STARS, edges: URSA_MINOR_EDGES, places: Vec::new() },
        Constellation { name: "Cassiopeia", abbr: "Cas", stars: CASSIOPEIA_STARS, edges: CASSIOPEIA_EDGES, places: Vec::new() },
        Constellation { name: "Cygnus", abbr: "Cyg", stars: CYGNUS_STARS, edges: CYGNUS_EDGES, places: Vec::new() },
        Constellation { name: "Crux", abbr: "Cru", stars: CRUX_STARS, edges: CRUX_EDGES, places: Vec::new() },
        Constellation { name: "Canis Major", abbr: "CMa", stars: CANIS_MAJOR_STARS, edges: CANIS_MAJOR_EDGES, places: Vec::new() },
        Constellation { name: "Taurus", abbr: "Tau", stars: TAURUS_STARS, edges: TAURUS_EDGES, places: Vec::new() },
        Constellation { name: "Lyra", abbr: "Lyr", stars: LYRA_STARS, edges: LYRA_EDGES, places: Vec::new() },
        Constellation { name: "Aquila", abbr: "Aql", stars: AQUILA_STARS, edges: AQUILA_EDGES, places: Vec::new() },
        Constellation { name: "Leo", abbr: "Leo", stars: LEO_STARS, edges: LEO_EDGES, places: Vec::new() },
        Constellation { name: "Gemini", abbr: "Gem", stars: GEMINI_STARS, edges: GEMINI_EDGES, places: Vec::new() },
        Constellation { name: "Sagittarius", abbr: "Sgr", stars: SAGITTARIUS_STARS, edges: SAGITTARIUS_EDGES, places: Vec::new() },
        Constellation { name: "Centaurus", abbr: "Cen", stars: CENTAURUS_STARS, edges: CENTAURUS_EDGES, places: Vec::new() },
        Constellation { name: "Pegasus", abbr: "Peg", stars: PEGASUS_STARS, edges: PEGASUS_EDGES, places: Vec::new() },
        Constellation { name: "Perseus", abbr: "Per", stars: PERSEUS_STARS, edges: PERSEUS_EDGES, places: Vec::new() },
        Constellation { name: "Carina", abbr: "Car", stars: CARINA_STARS, edges: CARINA_EDGES, places: Vec::new() },
    ];
    // The rest, from `tools/star-names/places.py`.
    all.extend_from_slice(crate::places::more_constellations());
    for c in &mut all {
        c.places = c.stars.iter().map(ConstStar::galactic_pos_pc).collect();
    }
    all
}

/// How far a star may be from where a line ends, in radians. Alpha Centauri has moved by more than an arcminute since 2000.
const SAME_STAR: f64 = 2.0 / 60.0 * std::f64::consts::PI / 180.0;

/// Have the lines end, and the landmarks for stars be, where the map shows those stars. Else they would be apart when seen from
/// elsewhere than Earth, because each version of the stars has its own distances. `stars` are positions in parsecs and magnitudes.
pub fn follow_stars(constellations: &mut [Constellation], landmarks: &mut [Landmark3D], stars: impl Iterator<Item = (Vec3, f32)>) {
    let mut stars: Vec<(Vec3, Vec3, f32)> = stars.filter(|(p, _)| p.norm() > 0.0).map(|(p, mag)| (p.normalize(), p, mag)).collect();
    stars.sort_unstable_by(|a, b| a.0.z.total_cmp(&b.0.z));
    let shown = |direction: Vec3| {
        let first = stars.partition_point(|s| s.0.z < direction.z - SAME_STAR);
        let near = stars[first..].iter().take_while(|s| s.0.z <= direction.z + SAME_STAR);
        let near = near.map(|s| (s.0.sub(direction).norm() / SAME_STAR, s)).filter(|(apart, _)| *apart <= 1.0);
        // Of the stars of a group, the bright one is meant.
        near.min_by(|(a, s), (b, t)| (a + s.2 as f64).total_cmp(&(b + t.2 as f64))).map(|(_, s)| s.1)
    };
    for c in constellations {
        c.places = c.stars.iter().map(|s| shown(s.galactic_pos_pc().normalize()).unwrap_or_else(|| s.galactic_pos_pc())).collect();
    }
    for l in landmarks.iter_mut().filter(|l| l.kind == Landmark3DKind::Star) {
        if let Some(star) = shown(l.pos_pc().normalize()) {
            l.dist_pc = star.norm();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_constellations_edges_valid_and_nonzero_3d() {
        let all = all_constellations();
        assert_eq!(all.len(), 88);
        for c in &all {
            assert!(!c.stars.is_empty());
            assert!(!c.edges.is_empty());
            for &(a, b) in c.edges {
                assert!(a < c.stars.len(), "{} edge a out of bounds", c.name);
                assert!(b < c.stars.len(), "{} edge b out of bounds", c.name);
                let pa = c.stars[a].galactic_pos_pc();
                let pb = c.stars[b].galactic_pos_pc();
                assert!(pa.norm() > 0.5 && pb.norm() > 0.5);
                assert!(pa.sub(pb).norm() > 0.1);
            }
        }
    }
}
