//! Clusters, nebulae, galaxies and constellations besides those that `gaia3d.rs` lists, how well each of them can be
//! seen from the camera, and the search for them. `tools/star-names/places.py` makes the list.
//!
//! Constellations and galaxies are spots in the sky, not places to fly to: going there means looking there from Earth.

use crate::constellations::{ConstStar, Constellation};
use crate::gaia3d::{Landmark3D, Landmark3DKind as Kind};
use crate::i18n::names::{self, Reading};
use crate::star_names::{best_fit, words};
use crate::wcs::{vec_to_radec_deg, Vec3};
use std::sync::OnceLock;

const LIST: &str = include_str!("places.tsv");
/// How far something in the sky may be from where it is seen on Earth, in radians. It is about 5°.
const RIGHT_FROM_EARTH: f64 = 0.09;
/// The focal length for a usual window, in points. When it is longer, fainter and smaller things are named.
const USUAL_FOCAL: f64 = 1_000.0;
/// The faintest clusters that get a label then, in magnitudes.
const FAINTEST: f32 = 6.0;

/// What is known about a landmark besides what [`Landmark3D`] has.
pub struct Facts {
    /// Other names, the best known ones first.
    pub others: Vec<&'static str>,
    /// Of all its stars together, dimmed by the dust between them and the Sun.
    abs_mag: f32,
    pub position: Vec3,
    /// How well known it is: less is better, in magnitudes.
    obscure: f32,
    /// What the search looks through. It is made when somebody searches.
    words: OnceLock<Vec<String>>,
    /// The ends of the lines of a constellation.
    pub figure: Vec<Vec3>,
}

impl Facts {
    fn words(&self, landmark: &Landmark3D) -> &[String] {
        let names = || [landmark.name, landmark.short_name].into_iter().chain(self.others.iter().copied());
        // In all languages, whichever is chosen.
        let translated = || [landmark.name, landmark.short_name].into_iter().flat_map(names::all);
        self.words.get_or_init(|| names().map(plain).chain(translated().map(|n| plain(&n))).collect())
    }
}

struct Line {
    kind: &'static str,
    name: &'static str,
    others: Vec<&'static str>,
    /// Right ascension, declination, distance, radius, and absolute magnitude.
    numbers: [f64; 5],
    figure: &'static str,
}

fn lines() -> impl Iterator<Item = Line> {
    LIST.lines().map(|line| {
        let c: Vec<&'static str> = line.split('\t').collect();
        let numbers = std::array::from_fn(|i| c[3 + i].parse().unwrap_or_default());
        Line { kind: c[0], name: c[1], others: c[2].split('|').filter(|o| !o.is_empty()).collect(), numbers, figure: c[8] }
    })
}

/// The constellations that `constellations.rs` does not list.
pub fn more_constellations() -> &'static [Constellation] {
    static MADE: OnceLock<Vec<Constellation>> = OnceLock::new();
    MADE.get_or_init(|| {
        let make = |line: Line| {
            let (mut stars, mut edges): (Vec<ConstStar>, Vec<(usize, usize)>) = Default::default();
            for part in line.figure.split(';') {
                let mut before = None;
                for end in part.split(',') {
                    let v: Vec<f64> = end.split(' ').filter_map(|v| v.parse().ok()).collect();
                    let &[ra, dec, distance] = &v[..] else { continue };
                    let known = stars.iter().position(|s| (s.ra_deg, s.dec_deg) == (ra, dec));
                    let i = known.unwrap_or_else(|| {
                        stars.push(ConstStar::new(ra, dec, distance));
                        stars.len() - 1
                    });
                    edges.extend(before.map(|b| (b, i)));
                    before = Some(i);
                }
            }
            // These stay for as long as the program runs, like the other ones.
            Constellation { name: line.name, abbr: line.others.first().unwrap_or(&line.name), stars: stars.leak(), edges: edges.leak(), places: Vec::new() }
        };
        lines().filter(|l| l.kind == "C").map(make).collect()
    })
}

/// Where the name of a constellation is, on the sky of Earth, and how far its stars are from there in radians.
fn middle(c: &Constellation) -> (Vec3, f64) {
    // The middle of the two parts of Serpens is in Ophiuchus. This is in its head.
    let middle = if c.abbr == "Ser" { crate::wcs::radec_deg_to_vec(236.07, 6.43) } else { c.icrs_centroid() };
    (middle, c.stars.iter().map(|s| s.icrs_unit().sub(middle).norm()).fold(0.0, f64::max))
}

/// All places as landmarks. Their priority is 0, which none of the listed ones has.
pub fn landmarks() -> Vec<Landmark3D> {
    let place = |line: Line| {
        let kind = match line.kind {
            "O" => Kind::OpenCluster,
            "G" => Kind::GlobularCluster,
            "N" => Kind::Nebula,
            "X" => Kind::Galaxy,
            _ => return None,
        };
        let [ra_deg, dec_deg, dist_pc, radius_pc, _] = line.numbers;
        let (id, name) = (line.name, line.name);
        Some(Landmark3D { id, name, short_name: name, kind, ra_deg, dec_deg, dist_pc, radius_pc, priority: 0 })
    };
    let mut all: Vec<Landmark3D> = lines().filter_map(place).collect();
    all.extend(crate::constellations::all_constellations().iter().map(|c| {
        let (middle, radius) = middle(c);
        let (ra_deg, dec_deg) = vec_to_radec_deg(middle);
        // At a distance of 1, so that its position is its direction.
        Landmark3D {
            id: c.abbr, name: c.name, short_name: c.name, kind: Kind::Constellation,
            ra_deg, dec_deg, dist_pc: 1.0, radius_pc: radius, priority: 0,
        }
    }));
    all
}

/// For each of [`crate::gaia3d::all_3d_landmarks`], in the same order.
pub fn facts() -> &'static [Facts] {
    static MADE: OnceLock<Vec<Facts>> = OnceLock::new();
    MADE.get_or_init(|| {
        let known: std::collections::HashMap<_, _> = lines().filter(|l| l.kind != "C").map(|l| (l.name, l)).collect();
        let constellations = crate::constellations::all_constellations();
        let facts = |l: &Landmark3D| {
            let line = known.get(l.id);
            let figure = constellations.iter().filter(|c| l.kind == Kind::Constellation && c.name == l.name);
            let others = line.map_or(if l.kind == Kind::Constellation { vec![l.id] } else { vec![] }, |l| l.others.clone());
// Only the main name, because a group can have the number of a cluster that it overlaps.
            let has = |start: &str| l.name.strip_prefix(start).is_some_and(|n| n.starts_with(|c: char| c.is_ascii_digit()));
            let is_famous = l.priority > 0 || l.name.contains('(') || has("M");
            let is_older = ["Collinder ", "Melotte ", "Trumpler ", "Stock ", "Platais ", "Blanco "].iter().any(|c| has(c));
            Facts {
                abs_mag: line.map_or(99.0, |l| l.numbers[4] as f32),
                position: l.pos_pc(),
                // Groups that were found in Gaia's data are only worth a label when the camera is near them.
                obscure: if is_famous { 0.0 } else if has("NGC ") || has("IC ") { 0.7 } else if is_older { 2.0 } else { 5.0 },
                words: OnceLock::new(),
                figure: figure.flat_map(|c| c.stars.iter().map(|s| s.galactic_pos_pc())).collect(),
                others,
            }
        };
        crate::gaia3d::all_3d_landmarks().iter().map(facts).collect()
    })
}

/// Whether something in the sky is about where it is seen from Earth.
pub fn is_seen_right(landmark: &Landmark3D, facts: &Facts, eye: Vec3) -> bool {
    let is_right = |p: &Vec3| p.sub(eye).normalize().sub(p.normalize()).norm() < RIGHT_FROM_EARTH;
    match landmark.kind {
        Kind::Constellation => facts.figure.iter().all(is_right),
        _ => is_right(&facts.position),
    }
}

/// The radius on screen in points, or None from inside.
pub fn size_on_screen(landmark: &Landmark3D, facts: &Facts, eye: Vec3, focal: f64) -> Option<f64> {
    let away = if landmark.kind == Kind::Constellation { 1.0 } else { facts.position.sub(eye).norm() };
    (away > landmark.radius_pc).then(|| focal * landmark.radius_pc / (away * away - landmark.radius_pc.powi(2)).sqrt())
}

/// How much more is named when the view is magnified, in magnitudes.
pub fn magnified(focal: f64) -> f32 {
    2.5 * (focal / USUAL_FOCAL).log10() as f32
}

/// How much a landmark catches the eye, on the scale of the magnitudes of stars, so less is more. None if it needs no
/// label from here: because it is too faint or too small, or so near that it is all around.
pub fn prominence(landmark: &Landmark3D, facts: &Facts, eye: Vec3, focal: f64, height: f64) -> Option<f32> {
    let size = size_on_screen(landmark, facts, eye, focal)?;
    let limit = FAINTEST + magnified(focal);
    let mag = || facts.abs_mag + 5.0 * (facts.position.sub(eye).norm().max(0.01) as f32).log10() - 5.0;
    let score = match landmark.kind {
        Kind::SolarSystem => return Some(-100.0),
        Kind::GalacticCenter => return Some(0.0),
        // The names of stars are drawn on their own. This is for the time before they are loaded.
        Kind::Star => 2.0,
        Kind::OpenCluster | Kind::GlobularCluster if size >= 1.0 && size < 0.5 * height => mag() + facts.obscure,
        Kind::Galaxy if size >= 4.0 && size < 0.5 * height && is_seen_right(landmark, facts, eye) => mag(),
        // How bright they are is not known, and the map does not show their gas.
        Kind::Nebula if landmark.priority > 0 && size >= 1.5 && size < 0.3 * height => 2.0,
        Kind::Nebula if size >= 4.0 && size < 0.3 * height => 6.0 - 2.5 * (size as f32 / 4.0).log10(),
        Kind::Constellation if size >= 25.0 && size < height && is_seen_right(landmark, facts, eye) => {
            4.5 - 2.5 * (size as f32 / 100.0).log10()
        }
        _ => return None,
    };
    (score <= limit).then_some(score)
}

/// The smallest cluster or nebula around a point.
pub fn around(landmarks: &[Landmark3D], point: Vec3) -> Option<&Landmark3D> {
    let is_around = |l: &Landmark3D, f: &Facts| {
        let is_place = matches!(l.kind, Kind::OpenCluster | Kind::GlobularCluster | Kind::Nebula);
        is_place && f.position.sub(point).norm() < l.radius_pc
    };
    let around = landmarks.iter().zip(facts()).filter(|(l, f)| is_around(l, f));
    around.map(|(l, _)| l).min_by(|a, b| a.radius_pc.total_cmp(&b.radius_pc))
}

fn plain(name: &str) -> String {
    spaced(&words(name))
}

/// Words with a space between letters and numbers: `m 13` for `M13`.
fn spaced(words: &[String]) -> String {
    let mut out = String::new();
    for c in words.join(" ").chars() {
        let before = out.chars().last().unwrap_or(' ');
        if (before.is_alphabetic() && c.is_ascii_digit()) || (before.is_ascii_digit() && c.is_alphabetic()) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// Landmarks by any of their names, the best ones first, and whether the whole name was typed. Stars are left out,
/// because they are found as stars.
pub fn search(typed: &str, landmarks: &[Landmark3D], most: usize) -> Vec<(usize, bool)> {
    let split = |r: Reading| {
        let words = spaced(&r.words).split(' ').filter(|w| !w.is_empty()).map(str::to_string).collect();
        Reading { words, ..r }
    };
    let readings: Vec<Reading> = names::readings(typed).into_iter().map(split).collect();
    let typed = &readings[0].words;
    if typed.is_empty() {
        return Vec::new();
    }
    let is_messier = typed[0] == "m" && typed.get(1).is_some_and(|w| w.starts_with(|c: char| c.is_ascii_digit()));
    let mut found: Vec<(u8, i32, usize)> = Vec::new();
    for (i, (l, f)) in landmarks.iter().zip(facts()).enumerate().filter(|(_, (l, _))| l.kind != Kind::Star) {
        // `M11` is not `Melotte 111`.
        let is_allowed = |name: &&String| !is_messier || name.starts_with("m ");
        let best = f.words(l).iter().filter(is_allowed).filter_map(|name| best_fit(&readings, name)).min();
        let Some(best) = best else { continue };
        // As bright as from Earth, with constellations and what the map has always listed first.
        let from_here = if l.priority > 0 || l.kind == Kind::Constellation {
            -10.0
        } else if f.abs_mag > 90.0 {
            6.0
        } else {
            f.abs_mag + 5.0 * (l.dist_pc as f32).log10() - 5.0 + f.obscure
        };
        found.push((best, (from_here * 100.0) as i32, i));
    }
    found.sort_unstable();
    found.into_iter().take(most).map(|(fit, _, i)| (i, fit == 0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gaia3d::all_3d_landmarks;

    fn index(all: &[Landmark3D], name: &str) -> usize {
        let is_exact = all.iter().position(|l| l.name == name);
        is_exact.or_else(|| all.iter().position(|l| l.name.starts_with(name))).unwrap_or_else(|| panic!("no {name}"))
    }

    #[test]
    fn test_places_are_found_by_all_their_names() {
        let all = all_3d_landmarks();
        assert_eq!(all.len(), facts().len());
        for (typed, name) in [
            ("M13", "Hercules Cluster"), ("m 13", "Hercules Cluster"), ("NGC6205", "Hercules Cluster"), ("omega cen", "Omega Centauri"),
            ("ω Centauri", "Omega Centauri"), ("47 tuc", "47 Tucanae"), ("m1", "Crab"), ("M11", "Wild Duck"), ("melotte 22", "Pleiades"),
            ("m45", "Pleiades"), ("Orion", "Orion"), ("uma", "Ursa Major"), ("cepheus", "Cepheus"), ("bootes", "Boötes"), ("m31", "Andromeda Galaxy"),
            ("andromeda", "Andromeda"), ("lmc", "Large Magellanic"), ("horsehead", "Horsehead"), ("m42", "Orion Nebula"), ("sgr a*", "Galactic Center"),
            ("theia 1643", "NGC 6193"), ("stephan's quintet", "Stephan's Quintet"), ("hyades", "Hyades"), ("m24", "Sagittarius Star Cloud"),
            // In any language, whichever is chosen.
            ("орион", "Orion"), ("большая медведица", "Ursa Major"), ("仙王座", "Cepheus"), ("галактика андромеды", "Andromeda Galaxy"),
            ("туманность орёл", "Eagle Nebula"), ("омега центавра", "Omega Centauri"), ("nébuleuse du crabe", "Crab"), ("плеяды", "Pleiades"),
            ("蟹状星云", "Crab"), ("большое магелланово", "Large Magellanic"),
        ] {
            let found = search(typed, &all, 5);
            let names: Vec<_> = found.iter().map(|(i, _)| all[*i].name).collect();
            assert!(names.first().is_some_and(|n| n.starts_with(name)), "{typed}: {names:?}");
        }
        assert!(search("m11", &all, 5).iter().all(|(i, _)| all[*i].name.contains("M11")), "not Melotte 111");
        assert!(search("", &all, 5).is_empty() && search("no such place", &all, 5).is_empty());
        for m in (1..=110).filter(|m| ![40, 73].contains(m)) {
            assert!(search(&format!("M{m}"), &all, 1).first().is_some_and(|f| f.1), "M{m} is missing");
        }
    }

    #[test]
    fn test_the_list_is_sound() {
        let all = all_3d_landmarks();
        let mut names = std::collections::HashSet::new();
        for (l, f) in all.iter().zip(facts()) {
            assert!(names.insert((l.name, l.kind == Kind::Constellation)), "{} is there twice", l.name);
            assert!(f.position.norm().is_finite() && (l.radius_pc > 0.0) && l.radius_pc.is_finite(), "{l:?}");
        }
        assert_eq!(all.iter().filter(|l| l.kind == Kind::Constellation).count(), 88);
        // Those that are the same in Russian would be a mistake, because the letters are other ones.
        for l in all.iter().filter(|l| l.kind == Kind::Constellation) {
            assert_ne!(crate::i18n::t_in(crate::i18n::Lang::Ru, l.name), l.name, "no translation of {}", l.name);
        }
        // Each line of the list for something in `gaia3d.rs` belongs to one of its landmarks.
        for line in lines().filter(|l| l.kind == "=") {
            assert!(all.iter().any(|l| l.id == line.name && l.priority > 0), "{}", line.name);
        }
    }

    #[test]
    fn test_labels_follow_the_camera() {
        let all = all_3d_landmarks();
        let see = |name: &str, eye: Vec3| {
            let i = index(&all, name);
            prominence(&all[i], &facts()[i], eye, 1000.0, 900.0)
        };
        let (earth, at) = (Vec3::new(0.0, 0.0, 0.0), |name: &str| facts()[index(&all, name)].position);
        for name in ["Pleiades", "Orion Nebula", "Hyades", "Omega Centauri", "Orion", "Andromeda Galaxy", "Andromeda", "Large Magellanic", "Double Cluster"] {
            assert!(see(name, earth).is_some(), "{name} from Earth");
        }
        // These are too faint or too small.
        for name in ["Palomar 1", "Whirlpool", "Cat's Eye Nebula", "Theia 38"] {
            assert!(see(name, earth).is_none(), "{name} from Earth");
        }
        // Something small gets a label nearby, but not from inside.
        let near = |name: &str, radii: f64| at(name).add(Vec3::new(0.0, 0.0, all[index(&all, name)].radius_pc * radii));
        for name in ["Palomar 1", "Cat's Eye Nebula", "Wild Duck", "Pleiades"] {
            assert!(see(name, near(name, 6.0)).is_some(), "{name} from nearby");
            assert!(see(name, near(name, 0.5)).is_none(), "{name} from inside");
        }
        assert!(around(&all, near("Wild Duck", 0.5)).is_some_and(|l| l.name.starts_with("Wild Duck")));
        assert!(around(&all, earth).is_none(), "{:?}", around(&all, earth));
        // Figures fall apart away from Earth, but Andromeda is far enough away to stay where it is.
        let away = Vec3::new(0.0, 60.0, 0.0);
        assert!(see("Orion", away).is_none() && see("Andromeda Galaxy", away).is_some());
        assert!(see("Orion", Vec3::new(0.02, 0.0, 0.0)).is_some());
    }
}
