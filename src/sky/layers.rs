//! Photos and surveys for the 2D sky, and where there are photos.
//!
//! Almost all of them come straight from the servers of CDS in Strasbourg as HiPS, which are pictures of the sky in
//! HEALPix cells. All used here say that they are public, and under which license. The images of the Roman telescope are
//! not there. `tools/photos/roman.py` packs them into a few files for our own storage, see `docs/sky-2d.md`.

use crate::catalog;
use crate::gaia3d::{Landmark3D, Landmark3DKind as Kind};
use crate::wcs::{format_dec_dms, format_ra_hms, galactic_to_icrs, icrs_to_galactic, radec_deg_to_vec, vec_to_radec_deg, TanWcs, Vec3};
use std::collections::{BTreeMap, BTreeSet};

const OUTLINES: &str = include_str!("outlines.tsv");
const COVERAGE: &str = include_str!("coverage.tsv");

/// Pictures of the sky, cut into cells.
pub struct Layer {
    /// As in `coverage.tsv` and in links.
    pub id: &'static str,
    pub name: &'static str,
    pub help: &'static str,
    /// Folder of the HiPS on its server, or in our own storage if it is only a name.
    pub url: &'static str,
    pub extension: &'static str,
    /// Its finest cells.
    pub max_order: u8,
    pub credit: &'static str,
    pub credit_url: &'static str,
    pub color: [u8; 3],
}

/// Photos of single places.
pub const PHOTOS: [Layer; 6] = [
    Layer {
        id: "rubin",
        name: "Rubin",
        help: "The first images of the Vera C. Rubin Observatory",
        url: "https://alasky.cds.unistra.fr/Rubin/CDS_P_Rubin_FirstLook",
        extension: "webp",
        max_order: 12,
        credit: "RubinObs/NOIRLab/SLAC/NSF/DOE/AURA",
        credit_url: "https://rubinobservatory.org/media/design-resources/use-policy",
        color: catalog::COLOR_RUBIN,
    },
    Layer {
        id: "euclid",
        name: "Euclid",
        help: "Early Release Observations of ESA's Euclid telescope",
        url: "https://alasky.cds.unistra.fr/Euclid/ERO/CDS_P_Euclid_ERO_color",
        extension: "png",
        max_order: 12,
        credit: "ESA/Euclid/Euclid Consortium/NASA",
        credit_url: "https://www.cosmos.esa.int/web/euclid/ero-credits",
        color: catalog::COLOR_EUCLID,
    },
    Layer {
        id: "hubble",
        name: "Hubble",
        help: "About a thousand places that the Hubble Space Telescope has published pictures of",
        url: "https://alasky.cds.unistra.fr/HST-outreach/CDS_P_HST_EPO",
        extension: "png",
        max_order: 14,
        credit: "NASA, ESA, STScI",
        credit_url: "https://esahubble.org/copyright/",
        color: catalog::COLOR_HUBBLE,
    },
    Layer {
        id: "webb",
        name: "Webb",
        help: "Published pictures of the James Webb Space Telescope, in infrared light",
        url: "https://alasky.cds.unistra.fr/JWST-outreach/CDS_P_JWST_EPO",
        extension: "png",
        max_order: 14,
        credit: "NASA, ESA, CSA, STScI",
        credit_url: "https://esawebb.org/copyright/",
        color: catalog::COLOR_JWST,
    },
    Layer {
        id: "andromeda",
        name: "Andromeda",
        help: "A third of the disk of the Andromeda Galaxy, star by star, by the Hubble Space Telescope",
        url: "https://alasky.cds.unistra.fr/PHAT/color",
        extension: "png",
        max_order: 14,
        credit: "PHAT team, NASA, ESA, STScI",
        credit_url: "https://archive.stsci.edu/prepds/phat/",
        color: catalog::COLOR_HUBBLE,
    },
    Layer {
        id: "eso",
        name: "ESO",
        help: "Published pictures of the European Southern Observatory. Some are very wide, and some show radio or infrared light",
        url: "https://alasky.cds.unistra.fr/ESO-outreach/CDS_P_ESO_EPO",
        extension: "png",
        max_order: 12,
        credit: "ESO (CC BY 4.0)",
        credit_url: "https://www.eso.org/public/outreach/copyright/",
        color: catalog::COLOR_ESO,
    },
];

/// Number of the layer of the Roman telescope, which comes after [`PHOTOS`].
pub const ROMAN: usize = PHOTOS.len();

impl Layer {
    pub fn is_ours(&self) -> bool {
        !self.url.contains("://")
    }

    /// Whether there are places without it.
    pub fn has_gaps(&self) -> bool {
        !matches!(self.id, "dss2" | "2mass" | "wise")
    }

    /// Arc seconds per pixel of the originals, if they are the same in all pictures. CDS enlarges them to finer cells.
    pub fn pixel_arcsec(&self) -> Option<f64> {
        match self.id {
            // The cameras of Rubin and of Euclid in visible light
            "rubin" => Some(0.2),
            "euclid" => Some(0.1),
            // Williams et al. 2014, for the camera ACS of Hubble
            "andromeda" => Some(0.05),
            _ => None,
        }
    }
}

pub fn id_of(layer: usize) -> &'static str {
    PHOTOS.get(layer).map_or("roman", |l| l.id)
}

/// Whether the pictures of a telescope lie on each other, and CDS only has them as one. Then no single one can be hidden.
pub fn is_merged(layer: usize) -> bool {
    matches!(id_of(layer), "hubble" | "webb")
}

pub fn number_of(id: &str) -> Option<usize> {
    (0..=ROMAN).find(|i| id_of(*i) == id)
}

/// Pictures of the whole sky, or much of it, that can be shown instead of our own stars.
pub const SURVEYS: [Layer; 7] = [
    Layer {
        id: "dss2",
        name: "DSS2",
        help: "Photographic plates of the whole sky, in visible light",
        url: "https://alasky.cds.unistra.fr/DSS/DSSColor",
        extension: "jpg",
        max_order: 9,
        credit: "Digitized Sky Survey, STScI/NASA, colored by CDS",
        credit_url: "https://archive.stsci.edu/dss/copyright.html",
        color: catalog::COLOR_GROUND,
    },
    Layer {
        id: "panstarrs",
        name: "Pan-STARRS",
        help: "Three quarters of the sky in visible light, in more detail. The far south is missing",
        url: "https://alasky.cds.unistra.fr/Pan-STARRS/DR1/color-z-zg-g",
        extension: "jpg",
        max_order: 11,
        credit: "PS1 Science Consortium",
        credit_url: "https://panstarrs.stsci.edu/",
        color: catalog::COLOR_GROUND,
    },
    Layer {
        id: "legacy",
        name: "DESI Legacy",
        help: "Three quarters of the sky outside the Milky Way, good for galaxies. Large ones in the north have wrong colors",
        url: "https://alasky.cds.unistra.fr/DESI-legacy-surveys/DR11/CDS_P_DESI-Legacy-Surveys_DR11_color",
        extension: "png",
        max_order: 11,
        credit: "Legacy Surveys / D. Lang (Perimeter Institute)",
        credit_url: "https://www.legacysurvey.org/acknowledgment/",
        color: catalog::COLOR_GROUND,
    },
    Layer {
        id: "decaps",
        name: "DECaPS",
        help: "The southern Milky Way with 3.3 billion stars",
        url: "https://alasky.cds.unistra.fr/DECaPS/DR2/CDS_P_DECaPS_DR2_color",
        extension: "png",
        max_order: 11,
        credit: "DECam Plane Survey / NOIRLab",
        credit_url: "http://decaps.skymaps.info/",
        color: catalog::COLOR_GROUND,
    },
    Layer {
        id: "nsns",
        name: "NSNS",
        help: "The northern sky with its glowing gas, such as Barnard's Loop. The far south is missing",
        url: "nsns-dr0.1-tc8",
        extension: "webp",
        max_order: 5,
        credit: "Northern Sky Narrowband Survey, S. Ziegenbalg (CC BY-NC-SA 4.0), compressed",
        credit_url: "https://www.simg.de/nebulae3/dr0_1/",
        color: catalog::COLOR_GROUND,
    },
    Layer {
        id: "2mass",
        name: "2MASS",
        help: "The whole sky in near infrared light, which shines through most dust",
        url: "https://alasky.cds.unistra.fr/2MASS/Color",
        extension: "jpg",
        max_order: 9,
        credit: "University of Massachusetts & IPAC/Caltech",
        credit_url: "https://www.ipac.caltech.edu/2mass/",
        color: catalog::COLOR_GROUND,
    },
    Layer {
        id: "wise",
        name: "WISE",
        help: "The whole sky in mid infrared light, where the dust itself glows",
        url: "https://alasky.cds.unistra.fr/AllWISE/RGB-W4-W2-W1",
        extension: "jpg",
        max_order: 8,
        credit: "IPAC/NASA",
        credit_url: "https://wise2.ipac.caltech.edu/docs/release/allsky/",
        color: catalog::COLOR_GROUND,
    },
];

/// One photo, or several that touch each other.
pub struct Photo {
    /// Number in [`PHOTOS`], or [`ROMAN`].
    pub layer: usize,
    /// Direction from the Sun in galactic coordinates, as all positions of the map.
    pub direction: Vec3,
    /// Of a circle around it, in radians.
    pub radius: f64,
    /// What it shows, if that is known.
    pub name: Option<&'static str>,
    /// In parsecs, if it is known and our stars reach that far.
    pub distance: Option<f64>,
    /// A piece of something far larger, which gets no mark.
    pub is_part: bool,
}

impl Photo {
    /// How much it is worth a hint, as the logarithm of a size.
    pub fn weight(&self) -> f64 {
        let telescope = match id_of(self.layer) {
            "roman" => 2.0,
            "webb" => 0.9,
            "hubble" | "andromeda" => 0.6,
            "euclid" => 0.3,
            // Many of them are wide, and must not push away those of space telescopes.
            "eso" => -1.5,
            _ => 0.0,
        };
        self.radius.ln() + telescope + if self.name.is_some() { 1.0 } else { 0.0 }
    }

    pub fn telescope(&self) -> &'static str {
        match PHOTOS.get(self.layer) {
            Some(l) if l.id == "andromeda" => "Hubble",
            Some(l) => l.name,
            None => "Roman",
        }
    }
}

/// Half a degree
const WIDE: f64 = 0.0087;

/// A single picture. Those of ESO, Hubble and Webb are as `tools/photos/outlines.py` has found them, and those of Roman as their list
/// says. Of the other telescopes, only a circle around each is known, so there it is a square.
pub struct Outline {
    pub layer: usize,
    /// Its name in the archive, which links have, or nothing if it [`is_merged`].
    pub id: &'static str,
    /// What it shows.
    pub title: &'static str,
    /// Direction from the Sun in galactic coordinates.
    pub middle: Vec3,
    /// Along its width and height, on a flat map around the middle.
    axes: [Vec3; 2],
    /// Half of its width and height there.
    half: [f64; 2],
    /// Arc seconds per pixel of the original.
    pub pixel: f64,
}

impl Outline {
    /// The direction to a place in it, with -1 to 1 across its width and height.
    pub fn point(&self, x: f64, y: f64) -> Vec3 {
        self.middle.add(self.axes[0].scale(x * self.half[0])).add(self.axes[1].scale(y * self.half[1])).normalize()
    }

    /// Its corners, one after the other around it, when it is larger by this part.
    pub fn corners(&self, more: f64) -> [Vec3; 4] {
        let m = 1.0 + more;
        [(-m, -m), (m, -m), (m, m), (-m, m)].map(|(x, y)| self.point(x, y))
    }

    pub fn contains(&self, direction: Vec3) -> bool {
        let ahead = direction.dot(self.middle);
        ahead > 0.0 && (0..2).all(|i| direction.dot(self.axes[i]).abs() <= self.half[i] * ahead)
    }

    /// Half of its shorter side, on the flat map.
    pub fn smaller_half(&self) -> f64 {
        self.half[0].min(self.half[1])
    }

    /// Of a circle around it, in radians.
    pub fn radius(&self) -> f64 {
        self.half[0].hypot(self.half[1]).atan()
    }
}

/// What the pictures of Euclid and Rubin show, by right ascension and declination in degrees. Euclid's are all of its Early Release
/// Observations.
const TITLES: [(f64, f64, &str); 19] = [
    (5.07, 59.29, "IC 10"),
    (5.75, -49.27, "Abell 2764"),
    (49.66, 41.64, "Perseus Cluster"),
    (54.03, -35.27, "Fornax Cluster"),
    (56.75, 68.06, "IC 342"),
    (64.04, -55.77, "Dorado Group"),
    (65.00, 28.02, "Taurus Molecular Cloud"),
    (82.89, 12.34, "Barnard 30"),
    (85.16, -2.57, "Horsehead Nebula"),
    (86.68, 0.00, "Messier 78"),
    (114.25, 65.60, "NGC 2403"),
    (124.76, 70.72, "Holmberg II"),
    (254.27, -4.09, "Messier 10 (NGC 6254)"),
    (265.15, -53.68, "NGC 6397"),
    (287.43, -63.85, "NGC 6744"),
    (296.25, -14.82, "NGC 6822"),
    (328.41, 17.70, "Abell 2390"),
    (186.29, 6.90, "Virgo Cluster"),
    (271.70, -23.76, "Trifid and Lagoon Nebulae"),
];

/// Those of telescopes without outlines: a square around each photo.
pub fn squares(photos: &[Photo]) -> Vec<Outline> {
    let square = |p: &Photo| {
        let middle = p.direction;
        let axes = icrs_to_galactic(Vec3::new(0.0, 0.0, 1.0)).cross(middle).normalize();
        let (ra, dec) = vec_to_radec_deg(galactic_to_icrs(middle));
        // These two live as long as the page, as all others.
        let id = format!("{}_{}", (ra * 10.0).round() as i64, (dec * 10.0).round() as i64).leak();
        let known = TITLES.iter().find(|(r, d, _)| radec_deg_to_vec(*r, *d).sub(radec_deg_to_vec(ra, dec)).norm() < 0.002);
        let title = known.map(|k| k.2).or(p.name).unwrap_or_else(|| format!("{}, {}", format_ra_hms(ra), format_dec_dms(dec)).leak());
        let pixel = PHOTOS[p.layer].pixel_arcsec().unwrap_or(0.1);
        Outline { layer: p.layer, id, title, middle, axes: [axes, middle.cross(axes)], half: [p.radius.tan(); 2], pixel }
    };
    let mut squares: Vec<Outline> = photos.iter().filter(|p| PHOTOS.get(p.layer).is_some_and(|l| l.pixel_arcsec().is_some())).map(square).collect();
    squares.sort_by_key(|o| o.title);
    squares
}

/// That of an image of Roman.
pub fn roman_outline(wcs: &TanWcs, id: &'static str, title: &'static str) -> Outline {
    let at = |u, v| icrs_to_galactic(wcs.uv_to_vec(u, v));
    let middle = at(0.5, 0.5);
    let sides = [at(1.0, 0.5), at(0.5, 0.0)].map(|side| side.scale(1.0 / side.dot(middle)).sub(middle));
    Outline { layer: ROMAN, id, title, middle, axes: sides.map(|s| s.normalize()), half: sides.map(|s| s.norm()), pixel: wcs.pixel_scale_arcsec() }
}

/// Single pictures that are not shown, although their telescope may be.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Hidden(BTreeMap<usize, BTreeSet<String>>);

impl Hidden {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether any picture of this layer is hidden.
    pub fn any_of(&self, layer: usize) -> bool {
        self.0.contains_key(&layer)
    }

    pub fn has(&self, layer: usize, id: &str) -> bool {
        self.0.get(&layer).is_some_and(|ids| ids.contains(id))
    }

    pub fn set(&mut self, layer: usize, id: &str, is_hidden: bool) {
        let ids = self.0.entry(layer).or_default();
        if is_hidden {
            ids.insert(id.to_string());
        } else {
            ids.remove(id);
        }
        if ids.is_empty() {
            self.0.remove(&layer);
        }
    }

    /// For links: the names of the hidden pictures of each telescope, or after a `!` those of all others, if these are fewer.
    pub fn text(&self, all: &[Outline]) -> String {
        let of = |(layer, ids): (&usize, &BTreeSet<String>)| {
            let shown: Vec<&str> = all.iter().filter(|o| o.layer == *layer && !ids.contains(o.id)).map(|o| o.id).collect();
            // More pictures of Roman can appear, and their list may arrive after the link was read.
            let names = if *layer != ROMAN && shown.len() < ids.len() {
                format!("!{}", shown.join("."))
            } else {
                ids.iter().map(String::as_str).collect::<Vec<_>>().join(".")
            };
            format!("{}:{names}", id_of(*layer))
        };
        self.0.iter().map(of).collect::<Vec<_>>().join(",")
    }

    pub fn read(text: &str, all: &[Outline]) -> Self {
        let mut hidden = Self::default();
        for (layer, names) in text.split(',').filter_map(|part| part.split_once(':')).filter_map(|(id, names)| Some((number_of(id).filter(|l| !is_merged(*l))?, names))) {
            match names.strip_prefix('!') {
                Some(shown) => {
                    let shown: BTreeSet<&str> = shown.split('.').collect();
                    all.iter().filter(|o| o.layer == layer && !shown.contains(o.id)).for_each(|o| hidden.set(layer, o.id, true));
                }
                None => names.split('.').filter(|n| !n.is_empty()).for_each(|n| hidden.set(layer, n, true)),
            }
        }
        hidden
    }
}

pub fn all_outlines() -> Vec<Outline> {
    OUTLINES.lines().filter_map(|line| {
        let parts: Vec<&'static str> = line.split('\t').collect();
        let (&telescope, rest) = parts.split_first()?;
        let (numbers, names) = rest.split_at_checked(6)?;
        let numbers: Vec<f64> = numbers.iter().filter_map(|n| n.parse().ok()).collect();
        let &[ra, dec, width, height, turn, pixel] = &numbers[..] else { return None };
        let (id, title) = if let &[id, title] = names { (id, title) } else { ("", "") };
        let middle = radec_deg_to_vec(ra, dec);
        let east = radec_deg_to_vec(ra + 90.0, 0.0);
        let north = middle.cross(east);
        let (sin, cos) = turn.to_radians().sin_cos();
        let axes = [east.scale(cos).add(north.scale(sin)), north.scale(cos).sub(east.scale(sin))].map(icrs_to_galactic);
        // The size on the flat map is in degrees of a small angle, so without a tangent.
        let half = [width, height].map(|v| 0.5 * v.to_radians());
        Some(Outline { layer: number_of(telescope)?, id, title, middle: icrs_to_galactic(middle), axes, half, pixel })
    }).collect()
}

/// The place that a photo shows: one whose middle is well inside of it. A cluster far larger than the photo is just around it
/// or in front of it, which says nothing about its distance. Neither does a tiny one somewhere in a wide photo,
/// or an open cluster there, because there are some everywhere, unless it is famous.
fn shown<'a>(landmarks: &'a [Landmark3D], directions: &[Vec3], direction: Vec3, radius: f64) -> Option<&'a Landmark3D> {
    let fits = |(l, d): (&'a Landmark3D, &Vec3)| {
        let is_place = matches!(l.kind, Kind::OpenCluster | Kind::GlobularCluster | Kind::Nebula | Kind::Galaxy | Kind::GalacticCenter);
        let size = if l.dist_pc > 0.0 { l.radius_pc / l.dist_pc } else { 0.0 };
        let apart = d.sub(direction).norm();
        let is_famous = l.priority > 0 || l.short_name.strip_prefix('M').is_some_and(|n| n.starts_with(|c: char| c.is_ascii_digit()));
        let is_by_chance = radius > WIDE && !is_famous && (size < 0.2 * radius || l.kind == Kind::OpenCluster);
        (is_place && !is_by_chance && apart < 0.7 * radius.max(size) && size < 5.0 * radius).then_some((l, apart + 0.5 * (size - radius).abs()))
    };
    let found = landmarks.iter().zip(directions).filter_map(fits);
    found.min_by(|a, b| a.1.total_cmp(&b.1)).map(|(l, _)| l)
}

fn photo(landmarks: &[Landmark3D], directions: &[Vec3], layer: usize, direction: Vec3, radius: f64, name: Option<&'static str>) -> Photo {
    let place = shown(landmarks, directions, direction, radius);
    let distance = place.filter(|l| !l.kind.is_in_sky() && l.dist_pc > 0.0).map(|l| l.dist_pc);
    Photo { layer, direction, radius, name: name.or(place.map(|l| l.short_name)), distance, is_part: false }
}

/// All photos but those of Roman, with what is known about the places that they show.
pub fn all_photos(landmarks: &[Landmark3D]) -> Vec<Photo> {
    let galactic = |ra, dec| icrs_to_galactic(radec_deg_to_vec(ra, dec));
    let directions: Vec<Vec3> = landmarks.iter().map(|l| galactic(l.ra_deg, l.dec_deg)).collect();
    COVERAGE.lines().filter_map(|line| {
        let mut parts = line.split('\t');
        let id = parts.next()?;
        let layer = PHOTOS.iter().position(|l| l.id == id)?;
        let mut number = || parts.next()?.parse::<f64>().ok();
        let (ra, dec, radius) = (number()?, number()?, number()?);
        let (direction, radius) = (galactic(ra, dec), radius.to_radians());
        if parts.next().is_some() {
            return Some(Photo { layer, direction, radius, name: None, distance: None, is_part: true });
        }
        Some(photo(landmarks, &directions, layer, direction, radius, None))
    }).collect()
}

/// An image of Roman. Which ones there are is in a list next to them, because there will be new ones. The list has their distances
/// as well: they are so large that dozens of clusters are in front of what they show.
pub fn roman_photo(wcs: &TanWcs, name: &'static str, distance: Option<f64>) -> Photo {
    Photo { layer: ROMAN, direction: icrs_to_galactic(wcs.center_vec()), radius: wcs.bounding_radius_rad(), name: Some(name), distance, is_part: false }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_the_list_of_roman_agrees_with_the_catalog_and_the_landmarks() {
        let list: serde_json::Value = serde_json::from_str(include_str!("../../tools/photos/roman-images.json")).unwrap();
        let list = list.as_array().unwrap();
        for target in catalog::roman_first_images() {
            let image = list.iter().find(|i| i["id"] == target.id).unwrap_or_else(|| panic!("no {}", target.id));
            for (key, value) in [("crpix1", target.wcs.crpix1), ("crpix2", target.wcs.crpix2), ("crval1_deg", target.wcs.crval1_deg), ("crval2_deg", target.wcs.crval2_deg)] {
                let listed = image["wcs"][key].as_f64().unwrap();
                assert!((listed - value).abs() < 1e-9, "{} {key}: {listed} {value}", target.id);
            }
        }
        let landmarks = crate::gaia3d::all_3d_landmarks();
        for image in list {
            let from = image["distance_from"].as_str();
            assert_eq!(from.is_some(), image["distance_pc"].as_f64().is_some(), "{}", image["id"]);
            if let Some(name) = from.and_then(|f| f.strip_prefix("landmark ")) {
                let landmark = landmarks.iter().find(|l| l.name == name).unwrap_or_else(|| panic!("no {name}"));
                assert_eq!(image["distance_pc"].as_f64(), Some(landmark.dist_pc), "{name}");
            }
        }
    }

    #[test]
    fn test_pictures_have_their_own_resolution() {
        let all = all_outlines();
        assert_eq!(all.len(), OUTLINES.lines().count());
        let at = |id: &str, ra, dec| {
            let place = icrs_to_galactic(radec_deg_to_vec(ra, dec));
            let here = all.iter().filter(|o| o.layer == number_of(id).unwrap() && o.contains(place));
            here.map(|o| o.pixel).collect::<Vec<f64>>()
        };
        // eso0934a, the wide one of the Milky Way, is the only one of ESO here.
        let wide = at("eso", 262.66, -26.48);
        assert!(wide.iter().all(|p| *p > 20.0) && !wide.is_empty(), "{wide:?}");
        // Hubble's Whirlpool and Pillars of Creation
        for (ra, dec) in [(202.47, 47.195), (274.70, -13.84)] {
            assert!(at("hubble", ra, dec).into_iter().fold(99.0, f64::min) < 0.07);
        }
        for o in &all {
            assert!(o.contains(o.middle) && o.contains(o.point(0.99, -0.99)) && !o.contains(o.point(1.01, 0.0)));
        }
    }

    #[test]
    fn test_every_picture_can_be_hidden_and_links_know_which() {
        let photos = all_photos(&crate::gaia3d::all_3d_landmarks());
        let mut all = all_outlines();
        all.extend(squares(&photos));
        let mut names = BTreeSet::new();
        for o in all.iter().filter(|o| !is_merged(o.layer)) {
            assert!(names.insert((o.layer, o.id)), "{} twice", o.id);
            assert!(!o.title.is_empty() && !o.id.is_empty() && o.id.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)), "{} {}", o.id, o.title);
        }
        for (i, layer) in PHOTOS.iter().enumerate() {
            assert!(all.iter().any(|o| o.layer == i), "{}", layer.name);
        }
        let at_places: Vec<&str> = squares(&photos).iter().map(|o| o.title).filter(|t| t.contains('°')).collect();
        assert!(at_places.is_empty() && TITLES.iter().all(|(.., title)| all.iter().any(|o| o.title == *title)), "{at_places:?}");
        for p in photos.iter().filter(|p| PHOTOS[p.layer].id == "euclid") {
            assert!(all.iter().any(|o| o.layer == p.layer && o.contains(p.direction)));
        }
        let (euclid, eso) = (number_of("euclid").unwrap(), number_of("eso").unwrap());
        let mut hidden = Hidden::default();
        assert!(hidden.is_empty() && hidden.text(&all).is_empty() && Hidden::read("", &all) == hidden);
        hidden.set(eso, "eso0934a", true);
        hidden.set(ROMAN, "orion_nebula", true);
        all.iter().filter(|o| o.layer == euclid).skip(2).for_each(|o| hidden.set(euclid, o.id, true));
        let text = hidden.text(&all);
        assert!(text.contains("eso:eso0934a") && text.contains("roman:orion_nebula") && text.contains("euclid:!") && text.len() < 100, "{text}");
        assert_eq!(Hidden::read(&text, &all), hidden);
        // None at all
        all.iter().filter(|o| o.layer == euclid).for_each(|o| hidden.set(euclid, o.id, true));
        assert!(Hidden::read("hubble:heic1501a,nothing:a,eso:", &all).is_empty());
        assert_eq!(Hidden::read(&hidden.text(&all), &all), hidden);
        hidden.set(ROMAN, "orion_nebula", false);
        assert!(!hidden.any_of(ROMAN) && hidden.has(eso, "eso0934a"));
    }

    #[test]
    fn test_famous_photos_are_known_with_their_distances() {
        let landmarks = crate::gaia3d::all_3d_landmarks();
        let photos = all_photos(&landmarks);
        assert_eq!(photos.len(), COVERAGE.lines().count());
        let at = |layer: &str, ra, dec| {
            let d = icrs_to_galactic(radec_deg_to_vec(ra, dec));
            let layer = PHOTOS.iter().position(|l| l.id == layer);
            let here = photos.iter().filter(|p| layer.is_none_or(|l| l == p.layer) && p.direction.sub(d).norm() < p.radius);
            here.min_by(|a, b| a.radius.total_cmp(&b.radius)).unwrap_or_else(|| panic!("no photo at {ra} {dec}"))
        };
        // The Orion Nebula, the Pillars of Creation and the Ring Nebula.
        for (layer, ra, dec, near, far) in [
            ("hubble", 83.82, -5.39, 350.0, 450.0),
            ("webb", 274.70, -13.84, 1_500.0, 2_200.0),
            ("hubble", 283.396, 33.029, 600.0, 900.0),
        ] {
            let photo = at(layer, ra, dec);
            let distance = photo.distance.unwrap_or_else(|| panic!("no distance at {ra} {dec}: {:?}", photo.name));
            assert!((near..far).contains(&distance), "{:?}: {distance}", photo.name);
        }
        // What is in the middle of wide photos must not get the distance of any small cluster in them.
        for p in photos.iter().filter(|p| p.radius > WIDE) {
            println!("{} {:.1}°: {:?} {:?}", p.telescope(), p.radius.to_degrees(), p.name, p.distance);
            assert!(!p.name.is_some_and(|n| ["HSC ", "UBC ", "Theia ", "OCSN "].iter().any(|c| n.starts_with(c))), "{:?}", p.name);
        }
        assert_eq!(at("andromeda", 11.17, 41.77).name, Some("Andromeda Galaxy (M31)"));
        assert_eq!(at("euclid", 86.69, 0.08).name, Some("M78"));
        // ESO's pictures around the center of the Milky Way touch each other. Only places in them are marked.
        assert!(at("eso", 270.675, -22.972).name.is_some_and(|n| n.contains("Trifid")));
        assert!(photos.iter().all(|p| p.radius < 0.09) && photos.iter().filter(|p| p.is_part).count() > 50);
        // The Whirlpool Galaxy is too far to fly to.
        assert!(at("hubble", 202.47, 47.195).distance.is_none());
        let named = photos.iter().filter(|p| p.name.is_some()).count();
        println!("{named} of {} have a name", photos.len());
        assert!(named > 200, "{named}");
    }
}
