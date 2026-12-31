//! Stars that are bright from Earth and whose distance in the star files is missing, doubtful, or in the wrong group. The map takes
//! them from `bright_stars.csv` instead, in every version. So the star files do not have to be made again for them.
//! `science bright` makes that list. The reasons and their sources are in `DISTANCES.md`.

use crate::distance::GOOD_PARALLAX;
use crate::star::radec_to_galactic;
use std::collections::HashSet;
use std::sync::OnceLock;

/// `root.bin` lists the stars up to this magnitude, so that those on our list can be found in the star files. Our choice: about
/// what the eye can see in a dark place.
pub const BRIGHT_G: f64 = 6.8;
/// Our list ends a bit earlier. The magnitudes in the star files are rounded, so a star right at the limit could be missing there,
/// and would be shown twice.
pub const LISTED_G: f64 = BRIGHT_G - 0.01;

/// Who measured a parallax.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Source {
    /// Gaia DR4, by the orbit of a double star, or by the fit for stars with close neighbours. ESA's warning is not about these.
    Gaia,
    /// The special fits for the brightest stars of all, `bright_source_astrometry` of Gaia DR4.
    GaiaBrightest,
    /// The new reduction of Hipparcos, van Leeuwen 2007.
    Hipparcos,
}

impl Source {
    pub const ALL: [Self; 3] = [Self::Gaia, Self::GaiaBrightest, Self::Hipparcos];

    pub fn name(self) -> &'static str {
        ["gaia", "gaia-brightest", "hipparcos"][self as usize]
    }
}

/// In mas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Parallax {
    pub value: f64,
    pub error: f64,
    pub source: Source,
}

impl Parallax {
    /// The same limit as for all parallaxes that are inverted.
    pub fn is_good(&self) -> bool {
        self.value > 0.0 && self.value >= GOOD_PARALLAX as f64 * self.error
    }
}

/// The parallax to use. `own` is that of Gaia for this star, unless ESA warns of it. `others` are measurements of the same star by
/// others: the one with the smallest error wins. `None` if no parallax is good.
pub fn choose(own: Option<Parallax>, others: &[Parallax]) -> Option<Parallax> {
    let own = own.filter(Parallax::is_good);
    own.or_else(|| others.iter().copied().filter(Parallax::is_good).min_by(|a, b| a.error.total_cmp(&b.error)))
}

/// A star that the map takes from the list.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BrightStar {
    /// Its ID in Gaia DR4, if that has it. The star with this ID in the star files is not shown.
    pub gaia_id: Option<u64>,
    /// Its number in the Hipparcos catalogue, or 0.
    pub hip: u32,
    /// Direction from the Sun in Galactic axes, with a length of 1.
    pub direction: [f64; 3],
    /// G for stars of Gaia, or else V.
    pub mag: f32,
    pub bp_rp: f32,
    pub parallax: Parallax,
    /// Dimming and reddening by dust, as estimated by ESA, or 0.
    pub ag: f32,
    pub ebpminrp: f32,
}

impl BrightStar {
    pub fn distance_pc(&self) -> f64 {
        crate::hipparcos::distance_pc(self.parallax.value)
    }

    /// In pc, along the Galactic axes.
    pub fn position(&self) -> [f64; 3] {
        self.direction.map(|v| v * self.distance_pc())
    }
}

pub const HEADER: &str = "gaia_id,hip,ra,dec,mag,bp_rp,parallax,error,source,ag,ebpminrp";

fn parse(line: &str) -> Option<BrightStar> {
    let cells: Vec<&str> = line.split(',').collect();
    let &[gaia_id, hip, ra, dec, mag, bp_rp, value, error, source, ag, ebpminrp] = &cells[..] else { return None };
    let optional = |cell: &str| if cell.is_empty() { Some(0.0) } else { cell.parse().ok() };
    let source = Source::ALL.into_iter().find(|s| s.name() == source)?;
    Some(BrightStar {
        gaia_id: if gaia_id.is_empty() { None } else { Some(gaia_id.parse().ok()?) },
        hip: if hip.is_empty() { 0 } else { hip.parse().ok()? },
        direction: radec_to_galactic(ra.parse().ok()?, dec.parse().ok()?),
        mag: mag.parse().ok()?,
        bp_rp: bp_rp.parse().ok()?,
        parallax: Parallax { value: value.parse().ok()?, error: error.parse().ok()?, source },
        ag: optional(ag)?,
        ebpminrp: optional(ebpminrp)?,
    })
}

/// All stars of the list.
pub fn stars() -> &'static [BrightStar] {
    static STARS: OnceLock<Vec<BrightStar>> = OnceLock::new();
    STARS.get_or_init(|| {
        let lines = include_str!("bright_stars.csv").lines().filter(|l| !l.starts_with('#')).skip(1);
        lines.map(|l| parse(l).unwrap_or_else(|| panic!("bright_stars.csv has a bad line: {l}"))).collect()
    })
}

/// Where the star files have the stars that the list replaces, so that these can be left out. The files do not have to know their IDs
/// for that. `files` are the stars of `root.bin`: positions in pc, and magnitudes G from Earth.
pub fn replaced(files: impl Iterator<Item = ([f32; 3], f32)>) -> Vec<[f32; 3]> {
    const STRIPS: f64 = 1000.0;
    let strip = |z: f64| ((z + 1.0) * STRIPS / 2.0) as i64;
    let mut strips = vec![Vec::new(); STRIPS as usize + 1];
    for (number, (at, g)) in files.enumerate() {
        let v = at.map(|v| v as f64);
        let length = v.iter().map(|v| v * v).sum::<f64>().sqrt();
        if length > 0.0 {
            let v = v.map(|v| v / length);
            strips[strip(v[2]) as usize].push((v, g, at, number));
        }
    }
    // Both have the same measurement of the same star, so little more than rounding is allowed.
    let mut matches = Vec::new();
    for (i, s) in stars().iter().enumerate().filter(|(_, s)| s.gaia_id.is_some()) {
        let n = strip(s.direction[2]);
        for (v, g, at, number) in (n - 1..=n + 1).filter_map(|n| strips.get(usize::try_from(n).ok()?)).flatten() {
            let apart2: f64 = (0..3).map(|i| (s.direction[i] - v[i]).powi(2)).sum();
            if apart2 < (0.2f64 / 206_265.0).powi(2) && (s.mag - g).abs() < 0.02 {
                matches.push((apart2, i, *number, *at));
            }
        }
    }
    // The two stars of some double stars are as close and as similar as that. So the closest match is first, and each star has just one.
    matches.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (mut listed, mut found) = (HashSet::new(), HashSet::new());
    matches.retain(|m| !listed.contains(&m.1) && !found.contains(&m.2) && listed.insert(m.1) && found.insert(m.2));
    matches.into_iter().map(|m| m.3).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn the_best_measurement_is_used() {
        let plx = |value, error, source| Parallax { value, error, source };
        let (gaia, brightest, hip) = (plx(10.0, 0.5, Source::Gaia), plx(10.5, 0.4, Source::GaiaBrightest), plx(11.0, 0.3, Source::Hipparcos));
        // Gaia's own is used unless ESA warns of it, and then the one with the smallest error.
        assert_eq!(choose(Some(gaia), &[brightest, hip]), Some(gaia));
        assert_eq!(choose(None, &[brightest, hip]), Some(hip));
        assert_eq!(choose(Some(plx(1.0, 0.5, Source::Gaia)), &[brightest]), Some(brightest));
        assert_eq!(choose(Some(plx(-1.0, 0.01, Source::Gaia)), &[plx(1.0, 0.3, Source::Hipparcos)]), None);
    }

    #[test]
    fn the_list_is_complete_and_has_no_star_twice() {
        let stars = stars();
        assert!(stars.len() > 2500, "only {} stars", stars.len());
        let ids: HashSet<u64> = stars.iter().filter_map(|s| s.gaia_id).collect();
        assert_eq!(ids.len(), stars.iter().filter(|s| s.gaia_id.is_some()).count());
        // Those without an ID of Gaia have a number of Hipparcos, and only one star each.
        let alone: Vec<&BrightStar> = stars.iter().filter(|s| s.gaia_id.is_none()).collect();
        let hips: HashSet<u32> = alone.iter().map(|s| s.hip).collect();
        assert!(alone.len() > 40 && hips.len() == alone.len() && !hips.contains(&0));
        for s in stars {
            assert!((s.direction.iter().map(|v| v * v).sum::<f64>() - 1.0).abs() < 1e-9);
            assert!(s.gaia_id.is_none() || s.parallax.is_good(), "{s:?}");
        }
        // Sirius, Vega and Menkalinan, by distances known for long.
        for (hip, pc) in [(32349, 2.64), (91262, 7.68), (28360, 24.9)] {
            let s = stars.iter().find(|s| s.hip == hip).unwrap();
            assert!((s.distance_pc() / pc - 1.0).abs() < 0.02, "HIP {hip} is {} pc away", s.distance_pc());
        }
    }

    #[test]
    fn replaced_stars_are_found_wherever_the_files_have_them() {
        let of_gaia: Vec<&BrightStar> = stars().iter().filter(|s| s.gaia_id.is_some()).collect();
        let at = |s: &BrightStar, pc: f64| s.direction.map(|v| (v * pc) as f32);
        for pc in [1.0, 300.0, 110_000.0] {
            let files = of_gaia.iter().map(|s| (at(s, pc), s.mag));
            assert_eq!(replaced(files).len(), of_gaia.len(), "at {pc} pc");
        }
        // One star of a close pair is not taken for the other.
        for part in of_gaia.chunks(97) {
            assert_eq!(replaced(part.iter().step_by(2).map(|s| (at(s, 300.0), s.mag))).len(), part.len().div_ceil(2));
        }
        let mut both: Vec<[f32; 3]> = replaced(of_gaia.iter().map(|s| (at(s, 300.0), s.mag)));
        both.sort_by(|a, b| a.partial_cmp(b).unwrap());
        both.dedup();
        assert_eq!(both.len(), of_gaia.len());
        // A companion of another brightness is left alone, and so is everything else.
        assert!(replaced(of_gaia.iter().map(|s| (at(s, 10.0), s.mag + 0.5))).len() < 20);
        assert!(replaced([([1.0, 2.0, 3.0], 5.0)].into_iter()).is_empty());
    }
}
