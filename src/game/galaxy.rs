//! The places to go to: real stars that are bright enough to see from Earth, at their measured places.
//! Only that each has a station is made up.

use super::stars::{self, Kind};
use crate::gaia3d::{bp_rp_to_rgb, Star3D, LAYER_CURATED};
use crate::wcs::Vec3;
use std::collections::HashMap;

/// Stars that are closer together than this are one system, in parsecs.
const TOGETHER_PC: f64 = 0.15;
/// The absolute magnitude of the Sun in Gaia's G band, and its color (Casagrande & VandenBerg 2018).
pub const SUN_ABS_MAG: f32 = 4.67;
pub const SUN_BP_RP: f32 = 0.82;

pub struct System {
    /// Its number in the catalog: of Gaia, or of Hipparcos. 0 for the Sun.
    pub id: u64,
    pub name: String,
    /// The brightest star as it is without dust in front of it. For how it looks from Earth, see `g_mag`.
    pub star: Star3D,
    /// In parsecs from the Sun, galactic.
    pub pos: Vec3,
    pub kind: Kind,
    /// From its spectrum, for stars that are too bright for Gaia to measure their color. Nothing else is known from the color then.
    pub spectrum: Option<&'static str>,
    /// How many stars of the list are here.
    pub stars: u32,
}

impl System {
    pub fn physics(&self) -> stars::Physics {
        let all = stars::physics(self.star.abs_mag, self.star.bp_rp);
        if self.spectrum.is_none() { all } else { stars::Physics { temperature: None, radius: None, habitable_au: None, ..all } }
    }

    pub fn is_sun(&self) -> bool {
        self.id == 0
    }

    /// Distance from the Sun, and its uncertainty, in parsecs.
    pub fn distance_pc(&self) -> f64 {
        self.pos.norm()
    }

    pub fn distance_error_pc(&self) -> f64 {
        // From the error of the parallax, which is for small ones only.
        if self.is_sun() { 0.0 } else { self.distance_pc().powi(2) * self.star.plx_err_mas.max(0.0) as f64 / 1000.0 }
    }
}

pub struct Galaxy {
    /// The Sun is the first one.
    pub systems: Vec<System>,
    /// By the numbers of all stars, not only the one that gave its number to the system.
    by_id: HashMap<u64, usize>,
    names_loaded: usize,
}

impl Galaxy {
    pub fn new() -> Self {
        let sun = Star3D {
            catalog_id: 0, x: 0.0, y: 0.0, z: 0.0, dist_pc: 0.0, plx_err_mas: 0.0, abs_mag: SUN_ABS_MAG, g_mag: -26.9,
            bp_rp: SUN_BP_RP, color_rgb: bp_rp_to_rgb(SUN_BP_RP), layer: LAYER_CURATED,
        };
        let system = |mut star: Star3D| {
            let known = stars::spectrum(star.catalog_id);
            if let Some((spectrum, _)) = known {
                // The dust was estimated with the wrong color, too.
                star = crate::bright_stars::find(star.catalog_id, false).copied().unwrap_or(star);
                star.bp_rp = crate::gaia3d::sptype_to_bp_rp(spectrum);
                star.color_rgb = bp_rp_to_rgb(star.bp_rp);
            }
            let kind = known.map_or_else(|| stars::kind(star.abs_mag, star.bp_rp), |k| k.1);
            System { id: star.catalog_id, name: String::new(), pos: star.pos(), kind, spectrum: known.map(|k| k.0), star, stars: 1 }
        };
        let mut all: Vec<Star3D> = crate::bright_stars::stars(true).to_vec();
        all.sort_by(|a, b| a.abs_mag.total_cmp(&b.abs_mag).then(a.catalog_id.cmp(&b.catalog_id)));
        let mut systems = vec![system(sun)];
        let mut by_id = HashMap::from([(0, 0)]);
        for star in all {
            // The error of the distance can tear pairs apart, but they are still in the same direction.
            let known = systems.iter().position(|s| s.pos.sub(star.pos()).norm() < TOGETHER_PC);
            by_id.insert(star.catalog_id, known.unwrap_or(systems.len()));
            match known {
                Some(i) => systems[i].stars += 1,
                None => systems.push(system(star)),
            }
        }
        let mut galaxy = Self { systems, by_id, names_loaded: usize::MAX };
        galaxy.refresh_names();
        galaxy
    }

    /// In browsers, names arrive later than stars.
    pub fn refresh_names(&mut self) {
        let loaded = crate::star_names::num_loaded();
        if loaded == self.names_loaded {
            return;
        }
        self.names_loaded = loaded;
        for s in &mut self.systems {
            s.name = if s.is_sun() {
                "Sun".to_string()
            } else {
                let known = crate::star_names::known(&s.star).map(|k| k.name).filter(|n| !n.is_empty());
                known.unwrap_or_else(|| {
                    let (_, short) = s.star.identity_and_copy_text();
                    short
                })
            };
        }
    }

    pub fn find(&self, id: u64) -> Option<usize> {
        self.by_id.get(&id).copied()
    }

    /// Replace the numbers of stars in a saved game by those of their systems. With better distances, a star can turn out to belong
    /// to a brighter one, which then stands for both.
    pub fn update_ids(&self, saved: &mut serde_json::Value) {
        use serde_json::Value;
        match saved {
            Value::Array(all) => all.iter_mut().for_each(|v| self.update_ids(v)),
            Value::Object(all) => all.values_mut().for_each(|v| self.update_ids(v)),
            Value::Number(n) => {
                // Small numbers are other things, like money. The stars that Gaia lacks have small ones, too, but stay what they are.
                let id = n.as_u64().filter(|&id| id > u32::MAX as u64);
                if let Some(i) = id.and_then(|id| self.find(id)) {
                    *n = self.systems[i].id.into();
                }
            }
            _ => {}
        }
    }

    /// The first system with exactly this name, for facts and tests.
    #[cfg(test)]
    pub fn named(&self, name: &str) -> Option<usize> {
        self.systems.iter().position(|s| s.name == name)
    }

    /// In parsecs.
    pub fn distance(&self, a: usize, b: usize) -> f64 {
        self.systems[a].pos.sub(self.systems[b].pos).norm()
    }

    /// All systems within some parsecs of another one, the nearest first.
    pub fn within(&self, from: usize, range: f64) -> Vec<usize> {
        let mut all: Vec<(f64, usize)> =
            (0..self.systems.len()).filter(|&i| i != from).map(|i| (self.distance(from, i), i)).filter(|n| n.0 <= range).collect();
        all.sort_by(|a, b| a.0.total_cmp(&b.0));
        all.into_iter().map(|n| n.1).collect()
    }

    /// The way with the fewest jumps, and the shortest of these. Without the start, and with the destination.
    pub fn route(&self, from: usize, to: usize, range: f64) -> Option<Vec<usize>> {
        let mut best = vec![(u32::MAX, f64::INFINITY); self.systems.len()];
        let mut before = vec![usize::MAX; self.systems.len()];
        best[from] = (0, 0.0);
        let mut now = vec![from];
        while !now.is_empty() && best[to].0 == u32::MAX {
            let mut next = Vec::new();
            for &a in &now {
                for (b, s) in self.systems.iter().enumerate() {
                    let d = s.pos.sub(self.systems[a].pos).norm();
                    let new = (best[a].0 + 1, best[a].1 + d);
                    if d <= range && new < best[b] {
                        if best[b].0 == u32::MAX {
                            next.push(b);
                        }
                        (best[b], before[b]) = (new, a);
                    }
                }
            }
            now = next;
        }
        if best[to].0 == u32::MAX {
            return None;
        }
        let mut way = Vec::new();
        let mut at = to;
        while at != from {
            way.push(at);
            at = before[at];
        }
        way.reverse();
        Some(way)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn galaxy() -> Galaxy {
        crate::star_names::load_built_in();
        Galaxy::new()
    }

    #[test]
    fn test_known_stars_are_where_they_should_be() {
        let g = galaxy();
        assert!(g.systems[0].is_sun());
        let far = |name: &str| g.systems[g.named(name).unwrap_or_else(|| panic!("no {name}"))].distance_pc();
        assert!((far("Sirius") - 2.64).abs() < 0.05);
        assert!((far("Vega") - 7.68).abs() < 0.1);
        let near = g.within(0, 8.0);
        assert!(near.len() > 5 && near.windows(2).all(|w| g.distance(0, w[0]) <= g.distance(0, w[1])));
    }

    /// Gaia's colors would make Algol and Denebola yellow.
    #[test]
    fn test_the_brightest_stars_have_the_color_of_their_spectrum() {
        let g = galaxy();
        for (name, kind) in [("Algol", Kind::Blue), ("Denebola", Kind::White), ("Mirfak", Kind::Supergiant), ("Kochab", Kind::OrangeGiant)] {
            assert_eq!(g.systems[g.named(name).unwrap()].kind, kind, "{name}");
        }
        for s in &g.systems[1..] {
            let doubtful = stars::is_color_doubtful(s.star.g_mag, s.star.layer != LAYER_CURATED);
            assert_eq!(doubtful, s.spectrum.is_some(), "{}", s.name);
        }
    }

    #[test]
    fn test_all_stars_lead_to_their_system() {
        let g = galaxy();
        assert!(g.systems.iter().enumerate().all(|(i, s)| g.find(s.id) == Some(i)));
        for s in crate::bright_stars::stars(true) {
            let i = g.find(s.catalog_id).unwrap();
            assert!(g.systems[i].pos.sub(s.pos()).norm() < TOGETHER_PC, "{}", s.catalog_id);
        }
    }

    #[test]
    fn test_routes_keep_to_the_range() {
        let g = galaxy();
        let to = g.named("Aldebaran").unwrap();
        let way = g.route(0, to, 12.0).unwrap();
        assert_eq!(way.last(), Some(&to));
        let mut at = 0;
        for next in way {
            assert!(g.distance(at, next) <= 12.0);
            at = next;
        }
        assert!(g.route(0, g.named("Rigel").unwrap(), 8.0).is_none());
        assert_eq!(g.route(0, 0, 8.0), Some(vec![]));
    }
}
