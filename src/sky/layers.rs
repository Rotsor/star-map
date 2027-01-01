//! Photos and surveys for the 2D sky, and where there are photos.
//!
//! Almost all of them come straight from the servers of CDS in Strasbourg as HiPS, which are pictures of the sky in
//! HEALPix cells. All used here say that they are public, and under which license. The images of the Roman telescope are
//! not there. `tools/photos/roman.py` packs them into a few files for our own storage, see `docs/sky-2d.md`.

use crate::catalog;
use crate::gaia3d::{Landmark3D, Landmark3DKind as Kind};
use crate::wcs::{icrs_to_galactic, radec_deg_to_vec, TanWcs, Vec3};

const COVERAGE: &str = include_str!("coverage.tsv");

/// Pictures of the sky, cut into cells.
pub struct Layer {
    /// As in `coverage.tsv` and in links.
    pub id: &'static str,
    pub name: &'static str,
    pub help: &'static str,
    /// Folder of the HiPS on its server.
    pub url: &'static str,
    pub extension: &'static str,
    /// Its finest cells.
    pub max_order: u8,
    pub credit: &'static str,
    pub credit_url: &'static str,
    pub color: [u8; 3],
}

/// Photos of single places.
pub const PHOTOS: [Layer; 4] = [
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
];

/// Number of the layer of the Roman telescope, which comes after [`PHOTOS`].
pub const ROMAN: usize = PHOTOS.len();

impl Layer {
    /// Whether there are places without it.
    pub fn has_gaps(&self) -> bool {
        !matches!(self.id, "dss2" | "2mass" | "wise")
    }
}

pub fn id_of(layer: usize) -> &'static str {
    PHOTOS.get(layer).map_or("roman", |l| l.id)
}

pub fn number_of(id: &str) -> Option<usize> {
    (0..=ROMAN).find(|i| id_of(*i) == id)
}

/// Pictures of the whole sky, or much of it, that can be shown instead of our own stars.
pub const SURVEYS: [Layer; 5] = [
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
}

impl Photo {
    /// How much it is worth a hint, as the logarithm of a size.
    pub fn weight(&self) -> f64 {
        let telescope = if self.layer == ROMAN { 2.0 } else { self.layer as f64 * 0.3 };
        self.radius.ln() + telescope + if self.name.is_some() { 1.0 } else { 0.0 }
    }

    pub fn telescope(&self) -> &'static str {
        PHOTOS.get(self.layer).map_or("Roman", |l| l.name)
    }
}

/// The place that a photo shows: one whose middle is well inside of it. A cluster far larger than the photo is just around it
/// or in front of it, which says nothing about its distance.
fn shown<'a>(landmarks: &'a [Landmark3D], directions: &[Vec3], direction: Vec3, radius: f64) -> Option<&'a Landmark3D> {
    let fits = |(l, d): (&'a Landmark3D, &Vec3)| {
        let is_place = matches!(l.kind, Kind::OpenCluster | Kind::GlobularCluster | Kind::Nebula | Kind::Galaxy | Kind::GalacticCenter);
        let size = if l.dist_pc > 0.0 { l.radius_pc / l.dist_pc } else { 0.0 };
        let apart = d.sub(direction).norm();
        (is_place && apart < 0.7 * radius.max(size) && size < 5.0 * radius).then_some((l, apart + 0.5 * (size - radius).abs()))
    };
    let found = landmarks.iter().zip(directions).filter_map(fits);
    found.min_by(|a, b| a.1.total_cmp(&b.1)).map(|(l, _)| l)
}

fn photo(landmarks: &[Landmark3D], directions: &[Vec3], layer: usize, direction: Vec3, radius: f64, name: Option<&'static str>) -> Photo {
    let place = shown(landmarks, directions, direction, radius);
    let distance = place.filter(|l| !l.kind.is_in_sky() && l.dist_pc > 0.0).map(|l| l.dist_pc);
    Photo { layer, direction, radius, name: name.or(place.map(|l| l.short_name)), distance }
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
        Some(photo(landmarks, &directions, layer, galactic(ra, dec), radius.to_radians(), None))
    }).collect()
}

/// An image of Roman. Which ones there are is in a list next to them, because there will be new ones. The list has their distances
/// as well: they are so large that dozens of clusters are in front of what they show.
pub fn roman_photo(wcs: &TanWcs, name: &'static str, distance: Option<f64>) -> Photo {
    Photo { layer: ROMAN, direction: icrs_to_galactic(wcs.center_vec()), radius: wcs.bounding_radius_rad(), name: Some(name), distance }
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
        // The Whirlpool Galaxy is too far to fly to.
        assert!(at("hubble", 202.47, 47.195).distance.is_none());
        let named = photos.iter().filter(|p| p.name.is_some()).count();
        println!("{named} of {} have a name", photos.len());
        assert!(named > 200, "{named}");
    }
}
