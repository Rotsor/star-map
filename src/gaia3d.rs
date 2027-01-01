use crate::constellations::Constellation;
use crate::dr4_store::distance_range;
use crate::night_sky::StarGlow;
#[cfg(target_arch = "wasm32")]
pub use crate::web::{
    draw_realistic_error_bars, render_night_sky, render_star_sprites, Gaia3DState, StarHit,
};
use crate::wcs::{galactic_to_icrs, icrs_to_galactic, radec_deg_to_vec, Vec3};
use std::collections::HashMap;
use std::f64::consts::PI;
use std::sync::Arc;

desktop! {
use crate::dr4_catalog::{CoveredRegion, Dr4Catalog, ReleaseEntry};
use crate::dr4_server::Downloads;
use crate::dr4_source::{Dr4Source, OpenDr4};
use crate::constellations::all_constellations;
use crate::controls::Controls;
use crate::dr4_store::{Dr4Cube, Dr4Distances, NUM_DR4_TIERS};
use crate::esa_tap::{execution_slots, run_async_query, TapFormat};
use crate::gaia_box_jobs::{fetch_boxes, plan_box_jobs, BoxJob, BoxResult, Patch};
use crate::gaia_boxes::{
    box_tier, BoxIndex, BoxKey, BoxMap, BASE_CATALOG_G, NEARBY_SHELLS, NUM_BOX_SHELLS, NUM_BOX_TIERS,
};
use crate::gaia_hpx::{hpx_dxdy_to_galactic, HpxFrustum3D};
use crate::star_bricks::{
    BaseStars, BrickKey, BrickLoader, BrickSource, BrickStore, LoadError, LoadRequest, StarBrick,
    MAX_STARS_IN_RAM,
};
use crate::desktop_gpu::DesktopStarGpu;
use crate::star_render::{
    draw_realistic_error_bars, render_night_sky, render_star_sprites, StarCounter, StarHit,
};
use anyhow::{anyhow, Result};
use science::hipparcos;
use crossbeam_channel::{unbounded, Receiver, Sender};
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
}

/// Data Viz stars centered up to this many points outside the viewport are drawn, as they can reach in.
pub const SPRITE_PAD: f32 = 28.0;
pub const PC_TO_LY: f64 = 3.261563777;
const CACHE_MAGIC: &[u8; 4] = b"G3D3";
const STAR_RECORD_BYTES: usize = 41;

const IRSA_TAP_URL: &str = "https://irsa.ipac.caltech.edu/TAP/sync";
pub(crate) const ESA_TAP_URL: &str = "https://gea.esac.esa.int/tap-server/tap/sync";
pub(crate) const ESA_TAP_ASYNC_URL: &str = "https://gea.esac.esa.int/tap-server/tap/async";
const ESA_LOGIN_URL: &str = "https://gea.esac.esa.int/tap-server/login";
const ESA_LOGOUT_URL: &str = "https://gea.esac.esa.int/tap-server/logout";
const GAVO_TAP_URL: &str = "https://dc.g-vo.org/tap/sync";

/// Precomputed bright Hipparcos star missing from Gaia DR3, ready for 2D Gaia sky-map patching.
#[derive(Debug, Clone, Copy)]
pub struct BrightStar2D {
    pub icrs_unit: Vec3,
    pub v_mag: f32,
    pub color_rgb: [u8; 3],
}

/// Source layer tag for a 3D star.
pub const LAYER_ALLSKY: u8 = 0;
pub const LAYER_LOCAL: u8 = 1;
pub const LAYER_CURATED: u8 = 3;
pub const LAYER_CELL: u8 = 4;
/// Stars from Gaia DR4, and those of them within 67 pc.
pub const LAYER_DR4: u8 = 5;
pub const LAYER_DR4_NEARBY: u8 = 6;
/// Another star is shown instead of this one of DR4, see `src/bright_stars.rs`.
pub const LAYER_REPLACED: u8 = 7;
/// Stand in for the parallax error of stars whose distance is not from a parallax.
pub const DISTANCE_FROM_SPECTRUM: f32 = -1.0;
pub const DISTANCE_GUESSED: f32 = -2.0;
/// How much longer stars that [`Star3D::fades_late`] stay visible in Data Viz mode, in magnitudes.
pub const NEARBY_EXTRA_MAG: f32 = 0.6;

/// Single 3D star in heliocentric Galactic Cartesian coordinates (parsecs).
/// `+X` points toward the Galactic Center (l=0°, b=0°),
/// `+Y` points along Galactic rotation (l=90°, b=0°),
/// `+Z` points toward the North Galactic Pole (b=+90°).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Star3D {
    /// Official Gaia DR3 64-bit `source_id` (when `layer != LAYER_CURATED`) or Hipparcos `HIP` number (when `layer == LAYER_CURATED`).
    pub catalog_id: u64,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub dist_pc: f32,
    /// Gaia parallax 1-sigma uncertainty in milliarcseconds (mas), or [`DISTANCE_FROM_SPECTRUM`] or
    /// [`DISTANCE_GUESSED`] if the distance is not from a parallax.
    pub plx_err_mas: f32,
    pub abs_mag: f32,
    pub g_mag: f32,
    pub bp_rp: f32,
    pub color_rgb: [u8; 3],
    pub layer: u8,
}

impl Star3D {
    #[allow(clippy::too_many_arguments)]
    pub fn from_icrs(
        catalog_id: u64,
        ra_deg: f64,
        dec_deg: f64,
        dist_pc: f64,
        plx_err_mas: f32,
        g_mag: f32,
        bp_rp: f32,
        layer: u8,
    ) -> Self {
        let g = icrs_to_galactic(radec_deg_to_vec(ra_deg, dec_deg));
        let d = dist_pc.max(0.01);
        let abs_mag = g_mag - 5.0 * (d as f32).log10() + 5.0;
        let clean_bprp = if bp_rp.is_finite() { bp_rp } else { science::star::UNKNOWN_BP_RP };
        let clean_err = if plx_err_mas.is_finite() && plx_err_mas >= 0.0 {
            plx_err_mas
        } else {
            0.0
        };
        Self {
            catalog_id,
            x: (g.x * d) as f32,
            y: (g.y * d) as f32,
            z: (g.z * d) as f32,
            dist_pc: d as f32,
            plx_err_mas: clean_err,
            abs_mag,
            g_mag,
            bp_rp: clean_bprp,
            color_rgb: bp_rp_to_rgb(clean_bprp),
            layer,
        }
    }

    /// Official catalog designation (`"HIP 32349"` or `"Gaia DR3 40399..."`).
    pub fn catalog_designation(&self) -> String {
        if self.catalog_id == 0 {
            if self.layer == LAYER_CURATED {
                "Hipparcos Star".to_string()
            } else {
                format!("Gaia {} Star", self.release())
            }
        } else if self.layer == LAYER_CURATED {
            format!("HIP {}", self.catalog_id)
        } else {
            format!("Gaia {} {}", self.release(), self.catalog_id)
        }
    }

    /// The data release that a Gaia star is from. The same ID can mean another star in each.
    fn release(&self) -> &'static str {
        if matches!(self.layer, LAYER_DR4 | LAYER_DR4_NEARBY) {
            "DR4"
        } else {
            "DR3"
        }
    }

    /// In Data Viz mode, stars of the base catalogs and within 67 pc stay visible [`NEARBY_EXTRA_MAG`]
    /// longer than others.
    #[inline]
    pub fn fades_late(&self) -> bool {
        !matches!(self.layer, LAYER_CELL | LAYER_DR4)
    }

    /// Human-readable display identity and concise copyable text:
    /// e.g. `("Sirius (α CMa • HIP 32349)", "Sirius (HIP 32349)")` or `("Gaia DR3 4039...", "Gaia DR3 4039...")`.
    pub fn identity_and_copy_text(&self) -> (String, String) {
        let cat = self.catalog_designation();
        if let Some(crate::star_names::Known { name, others }) = crate::star_names::known(self) {
            let all: Vec<&str> = others.iter().map(String::as_str).chain([&cat[..]]).collect();
            return (format!("{name} ({})", all.join(" • ")), format!("{name} ({cat})"));
        }
        // Until the names are loaded, and for DR3.
        if let Some((name, bayer)) = lookup_star_common_name(self) {
            let disp = if bayer.is_empty() {
                format!("{} ({})", name, cat)
            } else {
                format!("{} ({} • {})", name, bayer, cat)
            };
            let copy = format!("{} ({})", name, cat);
            (disp, copy)
        } else {
            (cat.clone(), cat)
        }
    }

    /// Parallax in milliarcseconds (`1000 / dist_pc`).
    #[inline]
    pub fn parallax_mas(&self) -> f32 {
        1000.0 / self.dist_pc.max(0.01)
    }

    /// Relative parallax uncertainty (`sigma_plx / plx`, e.g. `0.02` = 2%).
    #[inline]
    pub fn parallax_rel_err(&self) -> f32 {
        if self.plx_err_mas < 0.0 {
            // Its parallax is too uncertain to use, so any limit on the error excludes the star.
            return 1.0;
        }
        if self.plx_err_mas == 0.0 {
            return 0.0;
        }
        (self.plx_err_mas / self.parallax_mas()).clamp(0.0, 1.0)
    }

    /// Asymmetric radial distance bounds `(d_near_pc, d_far_pc)` at `±sigma * parallax_error`
    /// along the Solar System -> Star line of sight.
    #[inline]
    pub fn dist_bounds_sigma(&self, sigma: f32) -> (f32, f32) {
        if self.plx_err_mas <= 1e-6 || sigma <= 0.0 {
            return (self.dist_pc, self.dist_pc);
        }
        let plx = self.parallax_mas();
        let dp = self.plx_err_mas * sigma;
        let d_near = 1000.0 / (plx + dp);
        // Clamp denominator gently when sigma*err approaches plx (e.g. 3σ on noisy distant star)
        let plx_low = (plx - dp).max(plx * 0.25).max(0.05);
        let d_far = 1000.0 / plx_low;
        (d_near, d_far)
    }

    #[allow(dead_code)]
    #[inline]
    pub fn pos(&self) -> Vec3 {
        Vec3::new(self.x as f64, self.y as f64, self.z as f64)
    }
}

/// Convert Gaia `BP - RP` color index into an accurate, visually rich stellar RGB color.
pub fn bp_rp_to_rgb(bp_rp: f32) -> [u8; 3] {
    // Control stops: (bp_rp, R, G, B)
    const STOPS: &[(f32, [f32; 3])] = &[
        (-0.50, [145.0, 188.0, 255.0]), // O / early B scorching blue
        (0.00, [198.0, 222.0, 255.0]),  // A0 Vega blue-white
        (0.45, [242.0, 246.0, 255.0]),  // F5 pure white
        (0.82, [255.0, 240.0, 214.0]),  // G2 Sun warm white
        (1.30, [255.0, 206.0, 146.0]),  // K2 golden orange
        (2.00, [255.0, 158.0, 96.0]),   // K7/M0 orange-red
        (3.40, [255.0, 112.0, 72.0]),   // M4+ deep red dwarf
    ];
    let c = bp_rp.clamp(STOPS[0].0, STOPS[STOPS.len() - 1].0);
    for w in STOPS.windows(2) {
        let (x0, c0) = w[0];
        let (x1, c1) = w[1];
        if c <= x1 {
            let t = ((c - x0) / (x1 - x0)).clamp(0.0, 1.0);
            return [
                (c0[0] + (c1[0] - c0[0]) * t).round().clamp(0.0, 255.0) as u8,
                (c0[1] + (c1[1] - c0[1]) * t).round().clamp(0.0, 255.0) as u8,
                (c0[2] + (c1[2] - c0[2]) * t).round().clamp(0.0, 255.0) as u8,
            ];
        }
    }
    [255, 240, 214]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Landmark3DKind {
    SolarSystem,
    OpenCluster,
    GlobularCluster,
    Nebula,
    Star,
    GalacticCenter,
    /// Galaxies and constellations are spots in the sky, see [`Self::is_in_sky`].
    Galaxy,
    Constellation,
}

impl Landmark3DKind {
    pub fn color(self) -> egui::Color32 {
        match self {
            Landmark3DKind::SolarSystem => egui::Color32::from_rgb(255, 214, 92),
            Landmark3DKind::OpenCluster => egui::Color32::from_rgb(105, 224, 255),
            Landmark3DKind::GlobularCluster => egui::Color32::from_rgb(255, 196, 120),
            Landmark3DKind::Nebula => egui::Color32::from_rgb(255, 148, 212),
            Landmark3DKind::Galaxy => egui::Color32::from_rgb(196, 170, 255),
            Landmark3DKind::Constellation => egui::Color32::from_rgb(135, 182, 242),
            Landmark3DKind::Star => egui::Color32::from_rgb(235, 232, 198),
            Landmark3DKind::GalacticCenter => egui::Color32::from_rgb(255, 130, 115),
        }
    }

    pub fn glyph(self) -> &'static str {
        match self {
            Landmark3DKind::SolarSystem => "☀",
            Landmark3DKind::OpenCluster => "★",
            Landmark3DKind::GlobularCluster => "✱",
            Landmark3DKind::Nebula => "☁",
            Landmark3DKind::Galaxy => "🌀",
            Landmark3DKind::Constellation => "☆",
            Landmark3DKind::Star => "★",
            Landmark3DKind::GalacticCenter => "◎",
        }
    }

    /// Whether it only is a direction for this map: going there means looking there from Earth.
    pub fn is_in_sky(self) -> bool {
        matches!(self, Landmark3DKind::Galaxy | Landmark3DKind::Constellation)
    }
}

/// How far the camera is from the Sun in the view from Earth.
pub const EARTH_VIEW_PC: f64 = 0.02;

#[derive(Debug, Clone)]
pub struct Landmark3D {
    pub id: &'static str,
    pub name: &'static str,
    pub short_name: &'static str,
    pub kind: Landmark3DKind,
    pub ra_deg: f64,
    pub dec_deg: f64,
    pub dist_pc: f64,
    /// Characteristic physical radius in parsecs (used for cluster halo / fly-to framing).
    pub radius_pc: f64,
    /// Higher priority wins when labels compete for screen space.
    pub priority: u8,
}

impl Landmark3D {
    pub fn pos_pc(&self) -> Vec3 {
        if self.dist_pc <= 1e-6 {
            return Vec3::new(0.0, 0.0, 0.0);
        }
        let g = icrs_to_galactic(radec_deg_to_vec(self.ra_deg, self.dec_deg));
        g.scale(self.dist_pc)
    }

    pub fn ideal_cam_distance(&self) -> f64 {
        match self.kind {
            Landmark3DKind::SolarSystem => 180.0,
            Landmark3DKind::OpenCluster | Landmark3DKind::GlobularCluster => (self.radius_pc * 5.2).clamp(25.0, 140.0),
            Landmark3DKind::Nebula => (self.radius_pc * 5.5).clamp(35.0, 220.0),
            Landmark3DKind::Star => (self.dist_pc * 0.35).clamp(12.0, 90.0),
            Landmark3DKind::GalacticCenter => 1800.0,
            Landmark3DKind::Galaxy | Landmark3DKind::Constellation => EARTH_VIEW_PC,
        }
    }
}

/// Curated, non-noisy set of 3D Milky Way landmarks (Solar System, M7, major nearby clusters & reference stars).
///
/// From Gaia DR4, with parallaxes corrected for their bias, like the stars on the map:
/// - Clusters are at the middle of the stars that move together, at their mean parallax.
/// - Nebulae keep the place of their gas, with the distance of the cluster in them or of their central star.
/// - Barnard's Star and Polaris are single stars. The other ones are too bright for Gaia, so they are where
///   Hipparcos saw them, as on the map.
/// - The Galactic Center is too far for a parallax. Its distance follows from the orbits of stars around it.
pub fn all_3d_landmarks() -> Vec<Landmark3D> {
    let mut all = chosen_landmarks();
    all.extend(crate::places::landmarks());
    all
}

/// Those that the panel lists.
fn chosen_landmarks() -> Vec<Landmark3D> {
    vec![
        Landmark3D {
            id: "solar_system",
            name: "Solar System (Sun)",
            short_name: "Solar System",
            kind: Landmark3DKind::SolarSystem,
            ra_deg: 0.0,
            dec_deg: 0.0,
            dist_pc: 0.0,
            radius_pc: 0.5,
            priority: 100,
        },
        Landmark3D {
            id: "m7",
            name: "M7 — Ptolemy's Cluster (NGC 6475)",
            short_name: "M7 (Ptolemy's Cluster)",
            kind: Landmark3DKind::OpenCluster,
            ra_deg: 268.491,
            dec_deg: -34.847,
            dist_pc: 276.2,
            radius_pc: 11.0,
            priority: 99,
        },
        Landmark3D {
            id: "pleiades",
            name: "Pleiades (M45)",
            short_name: "Pleiades (M45)",
            kind: Landmark3DKind::OpenCluster,
            ra_deg: 56.677,
            dec_deg: 24.154,
            dist_pc: 135.3,
            radius_pc: 6.5,
            priority: 90,
        },
        Landmark3D {
            id: "hyades",
            name: "Hyades Cluster",
            short_name: "Hyades",
            kind: Landmark3DKind::OpenCluster,
            ra_deg: 66.79,
            dec_deg: 16.78,
            dist_pc: 46.4,
            radius_pc: 5.5,
            priority: 87,
        },
        Landmark3D {
            id: "m6",
            name: "M6 — Butterfly Cluster (NGC 6405)",
            short_name: "M6 (Butterfly)",
            kind: Landmark3DKind::OpenCluster,
            ra_deg: 265.104,
            dec_deg: -32.222,
            dist_pc: 450.6,
            radius_pc: 7.0,
            priority: 86,
        },
        Landmark3D {
            id: "orion_m42",
            name: "Orion Nebula (M42)",
            short_name: "Orion (M42)",
            kind: Landmark3DKind::Nebula,
            ra_deg: 83.822,
            dec_deg: -5.391,
            dist_pc: 390.2,
            radius_pc: 12.0,
            priority: 88,
        },
        Landmark3D {
            id: "beehive_m44",
            name: "Beehive Cluster (M44 / Praesepe)",
            short_name: "Beehive (M44)",
            kind: Landmark3DKind::OpenCluster,
            ra_deg: 129.94,
            dec_deg: 19.648,
            dist_pc: 184.0,
            radius_pc: 5.5,
            priority: 82,
        },
        Landmark3D {
            id: "antares",
            name: "Antares (α Scorpii)",
            short_name: "Antares",
            kind: Landmark3DKind::Star,
            ra_deg: 247.352,
            dec_deg: -26.432,
            dist_pc: 170.0,
            radius_pc: 3.0,
            priority: 76,
        },
        Landmark3D {
            id: "sirius",
            name: "Sirius (α Canis Majoris)",
            short_name: "Sirius",
            kind: Landmark3DKind::Star,
            ra_deg: 101.287,
            dec_deg: -16.716,
            dist_pc: 2.64,
            radius_pc: 0.4,
            priority: 74,
        },
        Landmark3D {
            id: "alpha_cen",
            name: "Alpha Centauri",
            short_name: "α Centauri",
            kind: Landmark3DKind::Star,
            ra_deg: 219.902,
            dec_deg: -60.834,
            dist_pc: 1.325,
            radius_pc: 0.3,
            priority: 72,
        },
        Landmark3D {
            id: "vega",
            name: "Vega (α Lyrae)",
            short_name: "Vega",
            kind: Landmark3DKind::Star,
            ra_deg: 279.235,
            dec_deg: 38.784,
            dist_pc: 7.68,
            radius_pc: 0.5,
            priority: 66,
        },
        Landmark3D {
            id: "arcturus",
            name: "Arcturus (α Boötis)",
            short_name: "Arcturus",
            kind: Landmark3DKind::Star,
            ra_deg: 213.915,
            dec_deg: 19.182,
            dist_pc: 11.26,
            radius_pc: 0.6,
            priority: 64,
        },
        Landmark3D {
            id: "betelgeuse",
            name: "Betelgeuse (α Orionis)",
            short_name: "Betelgeuse",
            kind: Landmark3DKind::Star,
            ra_deg: 88.793,
            dec_deg: 7.407,
            dist_pc: 152.7,
            radius_pc: 3.0,
            priority: 69,
        },
        Landmark3D {
            id: "rigel",
            name: "Rigel (β Orionis)",
            short_name: "Rigel",
            kind: Landmark3DKind::Star,
            ra_deg: 78.634,
            dec_deg: -8.202,
            dist_pc: 264.0,
            radius_pc: 3.0,
            priority: 65,
        },
        Landmark3D {
            id: "lagoon_m8",
            name: "Lagoon Nebula (M8)",
            short_name: "Lagoon (M8)",
            kind: Landmark3DKind::Nebula,
            ra_deg: 270.904,
            dec_deg: -24.387,
            dist_pc: 1238.0,
            radius_pc: 25.0,
            priority: 77,
        },
        Landmark3D {
            id: "carina_ngc3372",
            name: "Carina Nebula (NGC 3372)",
            short_name: "Carina Nebula",
            kind: Landmark3DKind::Nebula,
            ra_deg: 161.265,
            dec_deg: -59.684,
            dist_pc: 2387.0,
            radius_pc: 35.0,
            priority: 75,
        },
        Landmark3D {
            id: "coma_mel111",
            name: "Coma Star Cluster (Mel 111)",
            short_name: "Coma Cluster",
            kind: Landmark3DKind::OpenCluster,
            ra_deg: 186.709,
            dec_deg: 25.806,
            dist_pc: 85.5,
            radius_pc: 6.5,
            priority: 81,
        },
        Landmark3D {
            id: "ic2602",
            name: "Southern Pleiades (IC 2602)",
            short_name: "S. Pleiades",
            kind: Landmark3DKind::OpenCluster,
            ra_deg: 160.371,
            dec_deg: -64.425,
            dist_pc: 150.7,
            radius_pc: 6.0,
            priority: 80,
        },
        Landmark3D {
            id: "alpha_persei",
            name: "Alpha Persei Cluster (Mel 20)",
            short_name: "α Persei Cluster",
            kind: Landmark3DKind::OpenCluster,
            ra_deg: 51.451,
            dec_deg: 49.029,
            dist_pc: 174.3,
            radius_pc: 8.5,
            priority: 79,
        },
        Landmark3D {
            id: "ngc2516",
            name: "Southern Beehive (NGC 2516)",
            short_name: "NGC 2516",
            kind: Landmark3DKind::OpenCluster,
            ra_deg: 119.472,
            dec_deg: -60.751,
            dist_pc: 408.4,
            radius_pc: 8.0,
            priority: 76,
        },
        Landmark3D {
            id: "double_cluster",
            name: "Double Cluster (h & χ Persei)",
            short_name: "Double Cluster",
            kind: Landmark3DKind::OpenCluster,
            ra_deg: 35.13,
            dec_deg: 57.14,
            dist_pc: 2258.0,
            radius_pc: 22.0,
            priority: 74,
        },
        Landmark3D {
            id: "helix_nebula",
            name: "Helix Nebula (NGC 7293)",
            short_name: "Helix Nebula",
            kind: Landmark3DKind::Nebula,
            ra_deg: 337.411,
            dec_deg: -20.837,
            dist_pc: 199.6,
            radius_pc: 1.5,
            priority: 73,
        },
        Landmark3D {
            id: "ring_nebula",
            name: "Ring Nebula (M57)",
            short_name: "Ring (M57)",
            kind: Landmark3DKind::Nebula,
            ra_deg: 283.396,
            dec_deg: 33.029,
            dist_pc: 787.5,
            radius_pc: 2.0,
            priority: 70,
        },
        Landmark3D {
            id: "north_america_neb",
            name: "North America Nebula (NGC 7000)",
            short_name: "N. America Neb.",
            kind: Landmark3DKind::Nebula,
            ra_deg: 314.70,
            dec_deg: 44.33,
            dist_pc: 796.5,
            radius_pc: 22.0,
            priority: 72,
        },
        Landmark3D {
            id: "rosette_nebula",
            name: "Rosette Nebula (NGC 2244)",
            short_name: "Rosette Nebula",
            kind: Landmark3DKind::Nebula,
            ra_deg: 97.98,
            dec_deg: 4.94,
            dist_pc: 1419.0,
            radius_pc: 20.0,
            priority: 71,
        },
        Landmark3D {
            id: "barnards_star",
            name: "Barnard's Star",
            short_name: "Barnard's Star",
            kind: Landmark3DKind::Star,
            ra_deg: 269.448,
            dec_deg: 4.744,
            dist_pc: 1.828,
            radius_pc: 0.25,
            priority: 62,
        },
        Landmark3D {
            id: "procyon",
            name: "Procyon (α Canis Minoris)",
            short_name: "Procyon",
            kind: Landmark3DKind::Star,
            ra_deg: 114.825,
            dec_deg: 5.225,
            dist_pc: 3.51,
            radius_pc: 0.4,
            priority: 61,
        },
        Landmark3D {
            id: "altair",
            name: "Altair (α Aquilae)",
            short_name: "Altair",
            kind: Landmark3DKind::Star,
            ra_deg: 297.696,
            dec_deg: 8.868,
            dist_pc: 5.13,
            radius_pc: 0.4,
            priority: 60,
        },
        Landmark3D {
            id: "aldebaran",
            name: "Aldebaran (α Tauri)",
            short_name: "Aldebaran",
            kind: Landmark3DKind::Star,
            ra_deg: 68.980,
            dec_deg: 16.509,
            dist_pc: 20.4,
            radius_pc: 0.8,
            priority: 63,
        },
        Landmark3D {
            id: "canopus",
            name: "Canopus (α Carinae)",
            short_name: "Canopus",
            kind: Landmark3DKind::Star,
            ra_deg: 95.988,
            dec_deg: -52.696,
            dist_pc: 95.0,
            radius_pc: 2.0,
            priority: 67,
        },
        Landmark3D {
            id: "polaris",
            name: "Polaris (α Ursae Minoris)",
            short_name: "Polaris",
            kind: Landmark3DKind::Star,
            ra_deg: 37.962,
            dec_deg: 89.264,
            dist_pc: 109.7,
            radius_pc: 2.5,
            priority: 68,
        },
        Landmark3D {
            id: "deneb",
            name: "Deneb (α Cygni)",
            short_name: "Deneb",
            kind: Landmark3DKind::Star,
            ra_deg: 310.358,
            dec_deg: 45.280,
            dist_pc: 432.9,
            radius_pc: 6.0,
            priority: 66,
        },
        Landmark3D {
            id: "galactic_center",
            name: "Galactic Center (Sgr A*)",
            short_name: "Galactic Center",
            kind: Landmark3DKind::GalacticCenter,
            ra_deg: 266.417,
            dec_deg: -29.008,
            dist_pc: 8178.0,
            radius_pc: 120.0,
            priority: 83,
        },
    ]
}

/// Bright stars: `(ra_deg, dec_deg, max_mag, name, bayer)`. These name stars of DR3, and those of DR4 until
/// [`crate::star_names`] is loaded, which has many more.
pub const NAMED: &[(f64, f64, f32, &str, &str)] = &[
    (101.287, -16.716, 1.5, "Sirius", "α CMa"),
    (95.988, -52.696, 1.5, "Canopus", "α Car"),
    (219.902, -60.834, 2.0, "Alpha Centauri", "α Cen"),
    (213.915, 19.182, 1.5, "Arcturus", "α Boo"),
    (279.235, 38.784, 1.5, "Vega", "α Lyr"),
    (79.172, 45.998, 1.5, "Capella", "α Aur"),
    (78.634, -8.202, 1.5, "Rigel", "β Ori"),
    (114.825, 5.225, 2.0, "Procyon", "α CMi"),
    (24.429, -57.237, 2.0, "Achernar", "α Eri"),
    (88.793, 7.407, 2.0, "Betelgeuse", "α Ori"),
    (210.956, -60.373, 2.0, "Hadar", "β Cen"),
    (297.696, 8.868, 2.0, "Altair", "α Aql"),
    (186.650, -63.099, 2.5, "Acrux", "α Cru"),
    (68.980, 16.509, 2.5, "Aldebaran", "α Tau"),
    (247.352, -26.432, 2.5, "Antares", "α Sco"),
    (201.298, -11.161, 2.5, "Spica", "α Vir"),
    (116.329, 28.026, 2.5, "Pollux", "β Gem"),
    (344.413, -29.622, 2.5, "Fomalhaut", "α PsA"),
    (310.358, 45.280, 2.5, "Deneb", "α Cyg"),
    (191.930, -59.689, 2.5, "Mimosa", "β Cru"),
    (152.093, 11.967, 2.5, "Regulus", "α Leo"),
    (104.656, -28.972, 3.0, "Adhara", "ε CMa"),
    (113.649, 31.888, 3.0, "Castor", "α Gem"),
    (187.791, -57.113, 3.0, "Gacrux", "γ Cru"),
    (263.402, -37.104, 3.0, "Shaula", "λ Sco"),
    (81.283, 6.350, 3.0, "Bellatrix", "γ Ori"),
    (81.573, 28.607, 3.0, "Elnath", "β Tau"),
    (138.300, -69.717, 3.0, "Miaplacidus", "β Car"),
    (84.053, -1.202, 3.0, "Alnilam", "ε Ori"),
    (332.058, -46.961, 3.0, "Alnair", "α Gru"),
    (85.190, -1.943, 3.0, "Alnitak", "ζ Ori"),
    (193.507, 55.960, 3.0, "Alioth", "ε UMa"),
    (165.932, 61.751, 3.0, "Dubhe", "α UMa"),
    (51.081, 49.861, 3.0, "Mirfak", "α Per"),
    (107.098, -26.393, 3.0, "Wezen", "δ CMa"),
    (264.330, -42.998, 3.0, "Sargas", "θ Sco"),
    (276.043, -34.385, 3.0, "Kaus Australis", "ε Sgr"),
    (125.629, -59.510, 3.0, "Avior", "ε Car"),
    (206.885, 49.313, 3.0, "Alkaid", "η UMa"),
    (89.882, 44.947, 3.0, "Menkalinan", "β Aur"),
    (252.166, -69.028, 3.0, "Atria", "α TrA"),
    (99.428, 16.399, 3.0, "Alhena", "γ Gem"),
    (306.412, -56.735, 3.0, "Peacock", "α Pav"),
    (131.176, -54.709, 3.0, "Alsephina", "δ Vel"),
    (95.675, -17.956, 3.2, "Mirzam", "β CMa"),
    (141.897, -8.659, 3.2, "Alphard", "α Hya"),
    (37.954, 89.264, 3.2, "Polaris", "α UMi"),
    (31.793, 23.462, 3.2, "Hamal", "α Ari"),
    (154.993, 19.841, 3.2, "Algieba", "γ Leo"),
    (10.897, -17.987, 3.2, "Diphda", "β Cet"),
    (283.816, -26.297, 3.2, "Nunki", "σ Sgr"),
    (211.671, -36.370, 3.2, "Menkent", "θ Cen"),
    (17.433, 35.621, 3.2, "Mirach", "β And"),
    (2.097, 29.091, 3.2, "Alpheratz", "α And"),
    (86.939, -9.670, 3.2, "Saiph", "κ Ori"),
    (222.676, 74.156, 3.2, "Kochab", "β UMi"),
    (263.734, 12.560, 3.2, "Rasalhague", "α Oph"),
    (47.042, 40.956, 3.5, "Algol", "β Per"),
    (30.975, 42.330, 3.5, "Almach", "γ And"),
    (177.265, 14.572, 3.5, "Denebola", "β Leo"),
    (10.127, 56.537, 3.5, "Schedar", "α Cas"),
    (2.295, 59.150, 3.5, "Caph", "β Cas"),
    (14.177, 60.717, 3.5, "Tsih (Gamma Cas)", "γ Cas"),
    (21.454, 60.235, 3.8, "Ruchbah", "δ Cas"),
    (28.599, 63.670, 4.5, "Segin", "ε Cas"),
    (165.460, 56.382, 3.5, "Merak", "β UMa"),
    (178.458, 53.695, 3.5, "Phecda", "γ UMa"),
    (183.857, 57.033, 4.5, "Megrez", "δ UMa"),
    (200.981, 54.925, 3.5, "Mizar", "ζ UMa"),
    (83.002, -0.299, 3.5, "Mintaka", "δ Ori"),
    (83.784, 9.934, 4.5, "Meissa", "λ Ori"),
    (305.557, 40.257, 3.5, "Sadr", "γ Cyg"),
    (292.680, 27.960, 4.2, "Albireo", "β Cyg"),
    (311.553, 33.970, 3.8, "Gienah Cygni", "ε Cyg"),
    (296.244, 45.131, 4.0, "Fawaris", "δ Cyg"),
    (241.359, -19.805, 3.8, "Acrab (Graffias)", "β Sco"),
    (240.083, -22.622, 3.5, "Dschubba", "δ Sco"),
    (262.691, -37.296, 3.8, "Lesath", "υ Sco"),
    (252.541, -34.293, 3.5, "Larawag", "ε Sco"),
    (275.249, -29.828, 3.8, "Kaus Media", "δ Sgr"),
    (276.993, -25.422, 3.8, "Kaus Borealis", "λ Sgr"),
    (271.452, -30.424, 4.0, "Alnasl", "γ Sgr"),
    (285.653, -29.880, 3.8, "Ascella", "ζ Sgr"),
    (346.190, 15.205, 3.8, "Markab", "α Peg"),
    (345.944, 28.083, 3.8, "Scheat", "β Peg"),
    (3.309, 15.184, 3.8, "Algenib", "γ Peg"),
    (326.046, 9.875, 3.8, "Enif", "ε Peg"),
    (168.527, 20.524, 3.8, "Zosma", "δ Leo"),
    (168.560, 15.430, 4.5, "Chertan", "θ Leo"),
    (296.565, 10.613, 4.0, "Tarazed", "γ Aql"),
    (298.828, 6.407, 4.8, "Alshain", "β Aql"),
    (282.520, 33.363, 4.5, "Sheliak", "β Lyr"),
    (284.736, 32.690, 4.5, "Sulafat", "γ Lyr"),
    (110.031, 21.982, 4.5, "Wasat", "δ Gem"),
    (100.983, 25.131, 4.2, "Mebsuta", "ε Gem"),
    (95.740, 22.514, 4.2, "Tejat", "μ Gem"),
    (183.786, -58.749, 4.0, "Imai", "δ Cru"),
    (139.273, -59.275, 3.5, "Aspidiske", "ι Car"),
    (190.379, -48.960, 3.5, "Muhlifain", "γ Cen"),
    (230.182, 71.834, 4.2, "Pherkad", "γ UMi"),
    (263.054, 86.586, 5.2, "Yildun", "δ UMi"),
    (111.024, -29.303, 3.8, "Aludra", "η CMa"),
    (84.411, 21.143, 4.0, "Tianguan", "ζ Tau"),
    (67.154, 19.180, 4.5, "Ain", "ε Tau"),
    (64.948, 15.628, 4.8, "Prima Hyadum", "γ Tau"),
    (56.871, 24.105, 4.0, "Alcyone (Pleiades)", "η Tau"),
    // It moves by 10 arcseconds a year. This is its place in Gaia DR4.
    (269.448, 4.744, 10.5, "Barnard's Star", ""),
];

/// Match bright / famous stars against an embedded IAU Proper Name + Bayer designation table
/// (works seamlessly for both Hipparcos and Gaia stars via J2000 ICRS direction).
pub fn lookup_star_common_name(star: &Star3D) -> Option<(&'static str, &'static str)> {
    if star.dist_pc <= 0.05 {
        return None;
    }
    let inv = 1.0 / star.dist_pc;
    let icrs = galactic_to_icrs(Vec3::new(
        (star.x * inv) as f64,
        (star.y * inv) as f64,
        (star.z * inv) as f64,
    ))
    .normalize();
    // 0.045 deg (~160") catches high-proper-motion stars across J1991.25 -> J2017.5
    let cos_tol = 0.045_f64.to_radians().cos();
    let mut best: Option<(f64, (&'static str, &'static str))> = None;
    for &(ra, dec, max_mag, name, bayer) in NAMED {
        if star.g_mag > max_mag {
            continue;
        }
        let u = radec_deg_to_vec(ra, dec);
        let dot = icrs.dot(u);
        if dot >= cos_tol && best.map_or(true, |(bd, _)| dot > bd) {
            best = Some((dot, (name, bayer)));
        }
    }
    best.map(|(_, pair)| pair)
}

/// Curated bright stars (G < 3.0) fallback used only while Hipparcos catalog loads.
pub fn curated_bright_stars() -> Vec<Star3D> {
    // (hipno, ra_deg, dec_deg, dist_pc, plx_err_mas, g_mag, bp_rp)
    const BRIGHT: &[(u64, f64, f64, f64, f32, f32, f32)] = &[
        (32349, 101.287, -16.716, 2.64, 1.34, -1.46, 0.00),   // Sirius
        (30438, 95.988, -52.696, 95.0, 0.56, -0.74, 0.25),    // Canopus
        (71683, 219.902, -60.834, 1.34, 1.30, -0.01, 0.85),   // Alpha Centauri A
        (69673, 213.915, 19.182, 11.26, 0.54, -0.05, 1.45),   // Arcturus
        (91262, 279.235, 38.784, 7.68, 0.36, 0.03, 0.00),     // Vega
        (24608, 79.172, 45.998, 13.12, 0.46, 0.08, 0.98),     // Capella
        (24436, 78.634, -8.202, 264.0, 0.34, 0.13, -0.03),    // Rigel
        (37279, 114.825, 5.225, 3.51, 0.85, 0.34, 0.55),      // Procyon
        (7588, 24.429, -57.237, 42.8, 0.57, 0.46, -0.18),     // Achernar
        (27989, 88.793, 7.407, 168.0, 0.76, 0.50, 2.15),      // Betelgeuse
        (68702, 210.956, -60.373, 120.0, 0.51, 0.61, -0.25),  // Hadar
        (97649, 297.696, 8.868, 5.13, 0.53, 0.76, 0.28),      // Altair
        (60718, 186.650, -63.099, 98.0, 0.67, 0.76, -0.26),   // Acrux
        (21421, 68.980, 16.509, 20.4, 0.80, 0.86, 1.85),      // Aldebaran
        (80763, 247.352, -26.432, 170.0, 0.64, 0.96, 2.18),   // Antares
        (65474, 201.298, -11.161, 77.0, 0.86, 0.97, -0.26),   // Spica
        (37826, 116.329, 28.026, 10.36, 0.27, 1.14, 1.18),    // Pollux
        (113368, 344.413, -29.622, 7.70, 0.48, 1.16, 0.10),   // Fomalhaut
        (102098, 310.358, 45.280, 802.0, 0.20, 1.25, 0.12),   // Deneb
        (62434, 191.930, -59.689, 85.0, 0.55, 1.25, -0.25),   // Mimosa
        (49669, 152.093, 11.967, 24.3, 0.35, 1.35, -0.12),    // Regulus
        (85927, 263.402, -37.104, 175.0, 0.65, 1.62, -0.24),  // Shaula
        (86228, 264.330, -42.998, 92.0, 0.42, 1.86, 0.52),    // Sargas
        (90185, 276.043, -34.385, 44.0, 0.45, 1.85, -0.02),   // Kaus Australis
        (11767, 37.954, 89.264, 133.0, 0.11, 1.98, 0.76),     // Polaris
        (25336, 81.283, 6.350, 77.0, 0.50, 1.64, -0.24),      // Bellatrix
        (26311, 84.053, -1.202, 610.0, 0.25, 1.69, -0.20),    // Alnilam
        (26727, 85.190, -1.943, 387.0, 0.40, 1.77, -0.22),    // Alnitak
    ];
    BRIGHT
        .iter()
        .map(|&(hip, ra, dec, d, err, g, bprp)| {
            Star3D::from_icrs(hip, ra, dec, d, err, g, bprp, LAYER_CURATED)
        })
        .collect()
}

/// Map an MK spectral type string (e.g. `"B8Ia"`, `"A0Vvar"`, `"G2V"`, `"K2IIIp"`, `"M1-2Ia-ab"`)
/// to an approximate Gaia `BP - RP` color index for Hipparcos bright-star rendering.
pub fn sptype_to_bp_rp(sptype: &str) -> f32 {
    let s = sptype.trim().trim_matches('"');
    let mut chars = s.chars().peekable();
    // Skip any leading prefix like 'd', 'g', 's', 'w', 'p'
    while let Some(&c) = chars.peek() {
        if matches!(c, 'O' | 'B' | 'A' | 'F' | 'G' | 'K' | 'M' | 'C' | 'S' | 'W') {
            break;
        }
        chars.next();
    }
    let Some(cls) = chars.next() else {
        return 0.65;
    };
    // Parse optional numeric subtype (0..9.5), default 5.0
    let mut num_str = String::new();
    while let Some(&c) = chars.peek() {
        if c.is_ascii_digit() || (c == '.' && !num_str.contains('.')) {
            num_str.push(c);
            chars.next();
        } else {
            break;
        }
    }
    let sub = num_str.parse::<f32>().unwrap_or(4.0).clamp(0.0, 9.5) / 10.0;
    let rest = s.to_ascii_uppercase();
    let is_giant = rest.contains("III") || rest.contains("II") || rest.contains("IA") || rest.contains("IB");

    let base = match cls {
        'O' | 'W' => -0.46 + 0.10 * sub,
        'B' => -0.38 + 0.36 * sub,
        'A' => -0.02 + 0.38 * sub,
        'F' => 0.36 + 0.38 * sub,
        'G' => 0.74 + 0.30 * sub + if is_giant { 0.14 } else { 0.0 },
        'K' => 1.04 + 0.78 * sub + if is_giant { 0.18 } else { 0.0 },
        'M' => 1.85 + 1.65 * sub,
        'C' | 'S' => 2.60,
        _ => 0.65,
    };
    base.clamp(-0.5, 3.6)
}

desktop! {
// =========================================================================
// BINARY CACHE (`G3D3`, includes Gaia source_id / HIP ID & parallax_error)
// =========================================================================

pub fn save_stars_cache(path: &Path, stars: &[Star3D]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut buf = Vec::with_capacity(8 + stars.len() * STAR_RECORD_BYTES);
    buf.extend_from_slice(CACHE_MAGIC);
    buf.extend_from_slice(&(stars.len() as u32).to_le_bytes());
    for s in stars {
        buf.extend_from_slice(&s.catalog_id.to_le_bytes());
        buf.extend_from_slice(&s.x.to_le_bytes());
        buf.extend_from_slice(&s.y.to_le_bytes());
        buf.extend_from_slice(&s.z.to_le_bytes());
        buf.extend_from_slice(&s.dist_pc.to_le_bytes());
        buf.extend_from_slice(&s.plx_err_mas.to_le_bytes());
        buf.extend_from_slice(&s.abs_mag.to_le_bytes());
        buf.extend_from_slice(&s.g_mag.to_le_bytes());
        buf.extend_from_slice(&s.bp_rp.to_le_bytes());
        buf.push(s.layer);
    }
    static NEXT_TMP: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_extension(format!(
        "{}-{}.tmp",
        std::process::id(),
        NEXT_TMP.fetch_add(1, Ordering::Relaxed)
    ));
    fs::write(&tmp, &buf)?;
    let _ = fs::rename(&tmp, path).or_else(|_| {
        fs::copy(&tmp, path)?;
        let _ = fs::remove_file(&tmp);
        Ok::<(), std::io::Error>(())
    });
    Ok(())
}

pub fn load_stars_cache(path: &Path) -> Result<Vec<Star3D>> {
    let bytes = fs::read(path)?;
    if bytes.len() < 8 || &bytes[0..4] != CACHE_MAGIC {
        return Err(anyhow!("Outdated or invalid Gaia3D cache header in {:?}", path));
    }
    let count = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let expected = 8 + count * STAR_RECORD_BYTES;
    if bytes.len() != expected {
        return Err(anyhow!(
            "Truncated Gaia3D cache {:?}: {} != {}",
            path,
            bytes.len(),
            expected
        ));
    }
    let mut out = Vec::with_capacity(count);
    let mut off = 8;
    for _ in 0..count {
        let f = |o: usize| f32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
        let catalog_id = u64::from_le_bytes([
            bytes[off],
            bytes[off + 1],
            bytes[off + 2],
            bytes[off + 3],
            bytes[off + 4],
            bytes[off + 5],
            bytes[off + 6],
            bytes[off + 7],
        ]);
        let x = f(off + 8);
        let y = f(off + 12);
        let z = f(off + 16);
        let dist_pc = f(off + 20);
        let plx_err_mas = f(off + 24);
        let abs_mag = f(off + 28);
        let g_mag = f(off + 32);
        let bp_rp = f(off + 36);
        let layer = bytes[off + 40];
        off += STAR_RECORD_BYTES;
        out.push(Star3D {
            catalog_id,
            x,
            y,
            z,
            dist_pc,
            plx_err_mas,
            abs_mag,
            g_mag,
            bp_rp,
            color_rgb: bp_rp_to_rgb(bp_rp),
            layer,
        });
    }
    Ok(out)
}

pub(crate) fn parse_gaia_csv(csv: &str, layer: u8) -> Vec<Star3D> {
    let mut out = Vec::new();
    let mut lines = csv.lines();
    let Some(_header) = lines.next() else {
        return out;
    };
    for line in lines {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut cols = line.split(',');
        let catalog_id = cols
            .next()
            .and_then(|s| s.trim().trim_matches('"').parse::<u64>().ok())
            .unwrap_or(0);
        let Some(ra) = cols.next().and_then(|s| s.trim().parse::<f64>().ok()) else {
            continue;
        };
        let Some(dec) = cols.next().and_then(|s| s.trim().parse::<f64>().ok()) else {
            continue;
        };
        let Some(plx) = cols.next().and_then(|s| s.trim().parse::<f64>().ok()) else {
            continue;
        };
        let plx_err = cols
            .next()
            .and_then(|s| s.trim().parse::<f32>().ok())
            .unwrap_or(0.0);
        let Some(g_mag) = cols.next().and_then(|s| s.trim().parse::<f32>().ok()) else {
            continue;
        };
        let bp_rp = cols
            .next()
            .and_then(|s| s.trim().parse::<f32>().ok())
            .unwrap_or(science::star::UNKNOWN_BP_RP);
        if !plx.is_finite() || plx <= 0.05 || !ra.is_finite() || !dec.is_finite() {
            continue;
        }
        let dist_pc = 1000.0 / plx;
        if dist_pc > 15000.0 {
            continue;
        }
        out.push(Star3D::from_icrs(
            catalog_id, ra, dec, dist_pc, plx_err, g_mag, bp_rp, layer,
        ));
    }
    out
}

fn run_tap_query(client: &reqwest::blocking::Client, url: &str, adql: &str) -> Result<String> {
    run_tap_query_maxrec(client, url, adql, 100_000)
}

pub(crate) fn run_tap_query_maxrec(
    client: &reqwest::blocking::Client,
    url: &str,
    adql: &str,
    maxrec: usize,
) -> Result<String> {
    let maxrec_s = maxrec.to_string();
    let resp = client
        .post(url)
        .form(&[
            ("REQUEST", "doQuery"),
            ("LANG", "ADQL"),
            ("FORMAT", "csv"),
            ("MAXREC", maxrec_s.as_str()),
            ("QUERY", adql),
        ])
        .send()?;
    if !resp.status().is_success() {
        return Err(anyhow!("TAP {} returned HTTP {}", url, resp.status()));
    }
    let body = resp.text()?;
    let head = body.lines().next().unwrap_or("").to_ascii_lowercase();
    if !head.contains("ra") || !head.contains("dec") {
        let snippet: String = body.chars().take(160).collect();
        return Err(anyhow!("Unexpected TAP response: {}", snippet));
    }
    Ok(body)
}

#[derive(Default)]
struct EsaAuthState {
    username: Option<String>,
    password: Option<String>,
    jsession_cookie: Option<String>,
}

static ESA_AUTH: OnceLock<Mutex<EsaAuthState>> = OnceLock::new();

fn esa_auth_lock() -> &'static Mutex<EsaAuthState> {
    ESA_AUTH.get_or_init(|| Mutex::new(EsaAuthState::default()))
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedEsaCreds {
    username: String,
    password: String,
}

fn esa_creds_path(cache_dir: &Path) -> PathBuf {
    cache_dir.join("esa_credentials.json")
}

/// Perform HTTP login against `https://gea.esac.esa.int/tap-server/login` and return `JSESSIONID=...`.
fn perform_esa_login(username: &str, password: &str) -> Result<String> {
    let client = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(25))
        .user_agent("RomanStarMapExplorer/0.2")
        .build()?;
    let resp = client
        .post(ESA_LOGIN_URL)
        .form(&[("username", username), ("password", password)])
        .send()?;
    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(anyhow!("ESA login rejected (HTTP {}): check username/password", status));
    }
    if !status.is_success() && !status.is_redirection() {
        return Err(anyhow!("ESA login failed (HTTP {})", status));
    }
    for val in resp.headers().get_all(reqwest::header::SET_COOKIE) {
        if let Ok(s) = val.to_str() {
            for part in s.split(';') {
                let p = part.trim();
                if p.starts_with("JSESSIONID=") && p.len() > "JSESSIONID=".len() {
                    return Ok(p.to_string());
                }
            }
        }
    }
    Err(anyhow!("ESA login returned HTTP {} without JSESSIONID cookie (invalid credentials?)", status))
}

/// Load ESA Gaia credentials (without blocking startup on network) from env vars
/// (`ESA_GAIA_USER` + `ESA_GAIA_PASS`) or gitignored `data/gaia3d/esa_credentials.json`.
pub fn init_esa_auth_from_env_or_disk(cache_dir: &Path) {
    let mut guard = esa_auth_lock().lock().unwrap();
    if guard.username.is_some() {
        return;
    }
    if let (Ok(u), Ok(p)) = (std::env::var("ESA_GAIA_USER"), std::env::var("ESA_GAIA_PASS")) {
        if !u.trim().is_empty() && !p.is_empty() {
            guard.username = Some(u.trim().to_string());
            guard.password = Some(p);
            return;
        }
    }
    let path = esa_creds_path(cache_dir);
    if let Ok(txt) = fs::read_to_string(&path) {
        if let Ok(creds) = serde_json::from_str::<SavedEsaCreds>(&txt) {
            if !creds.username.trim().is_empty() && !creds.password.is_empty() {
                guard.username = Some(creds.username.trim().to_string());
                guard.password = Some(creds.password);
            }
        }
    }
}

/// Sign in to an ESA Gaia Archive account, verify the `JSESSIONID` cookie live, and optionally save
/// credentials to gitignored `data/gaia3d/esa_credentials.json`.
pub fn esa_login_and_save(
    cache_dir: &Path,
    username: &str,
    password: &str,
    remember: bool,
) -> Result<String> {
    let user = username.trim().to_string();
    if user.is_empty() || password.is_empty() {
        return Err(anyhow!("Enter both ESA username and password"));
    }
    let cookie = perform_esa_login(&user, password)?;
    {
        let mut guard = esa_auth_lock().lock().unwrap();
        guard.username = Some(user.clone());
        guard.password = Some(password.to_string());
        guard.jsession_cookie = Some(cookie);
    }
    if remember {
        let path = esa_creds_path(cache_dir);
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let payload = serde_json::to_string_pretty(&SavedEsaCreds {
            username: user.clone(),
            password: password.to_string(),
        })?;
        let _ = fs::write(&path, payload);
    }
    Ok(user)
}

/// Sign out of ESA Gaia Archive and remove any locally stored `esa_credentials.json`.
pub fn esa_logout(cache_dir: &Path) {
    let cookie = {
        let mut guard = esa_auth_lock().lock().unwrap();
        guard.username = None;
        guard.password = None;
        guard.jsession_cookie.take()
    };
    let _ = fs::remove_file(esa_creds_path(cache_dir));
    if let Some(c) = cookie {
        std::thread::spawn(move || {
            if let Ok(client) = reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
            {
                let _ = client
                    .post(ESA_LOGOUT_URL)
                    .header(reqwest::header::COOKIE, c)
                    .send();
            }
        });
    }
}

/// Currently configured ESA Gaia Archive username (if signed in or configured via env/disk).
pub fn esa_signed_in_user() -> Option<String> {
    esa_auth_lock().lock().unwrap().username.clone()
}

pub(crate) fn get_esa_session_cookie(force_relogin: bool) -> Option<String> {
    let (user, pass, existing) = {
        let guard = esa_auth_lock().lock().unwrap();
        (
            guard.username.clone(),
            guard.password.clone(),
            guard.jsession_cookie.clone(),
        )
    };
    if !force_relogin {
        if let Some(c) = existing {
            return Some(c);
        }
    }
    let (u, p) = (user?, pass?);
    if let Ok(cookie) = perform_esa_login(&u, &p) {
        let mut guard = esa_auth_lock().lock().unwrap();
        guard.jsession_cookie = Some(cookie.clone());
        return Some(cookie);
    }
    None
}

static TAP_LOG_PATH: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

fn tap_log_lock() -> &'static Mutex<Option<PathBuf>> {
    TAP_LOG_PATH.get_or_init(|| Mutex::new(None))
}

pub fn init_tap_query_log(cache_dir: &Path) {
    let mut g = tap_log_lock().lock().unwrap();
    *g = Some(cache_dir.join("tap_query.log"));
}

/// Per-phase timings of one ESA `TAP/async` job, as written to `tap_query.log`.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct TapTimings {
    pub total_s: f64,
    pub submit_s: f64,
    /// Waiting for one of our execution slots.
    pub slot_s: f64,
    pub queued_s: f64,
    pub exec_s: f64,
    pub dl_s: f64,
    pub polls: usize,
    pub rows: usize,
    pub bytes: usize,
}

pub(crate) fn append_tap_query_log(
    label: &str,
    status: &str,
    auth: &str,
    t: &TapTimings,
    adql: &str,
) {
    let path_opt = tap_log_lock().lock().unwrap().clone();
    let Some(path) = path_opt else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let secs_today = epoch % 86_400;
    let hh = secs_today / 3600;
    let mm = (secs_today % 3600) / 60;
    let ss = secs_today % 60;
    let clean_status = status.replace('\n', " ").replace('\r', " ");
    let clean_sql = adql.replace('\n', " ").replace('\r', " ");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(
            f,
            "{:02}:{:02}:{:02}Z (t={}) | label=\"{}\" | status={} | auth={} | total={:.2}s (submit={:.2}s slot={:.2}s queued={:.2}s exec={:.2}s dl={:.2}s polls={}) | rows={} | bytes={} | sql=\"{}\"",
            hh,
            mm,
            ss,
            epoch,
            label,
            clean_status,
            auth,
            t.total_s,
            t.submit_s,
            t.slot_s,
            t.queued_s,
            t.exec_s,
            t.dl_s,
            t.polls,
            t.rows,
            t.bytes,
            clean_sql
        );
    }
}

/// Run an ESA Gaia DR3 query via `TAP/async` with polite retries, returning the validated body and row count.
/// Errors for which `is_final` holds are returned at once.
pub(crate) fn run_esa_tap_async_with_retries_unless(
    label: &str,
    adql: &str,
    maxrec: usize,
    format: TapFormat,
    is_final: fn(&anyhow::Error) -> bool,
) -> Result<(Vec<u8>, usize)> {
    let run = || run_async_query(label, adql, maxrec, format, Duration::from_secs(240));
    let mut last = run();
    for wait_ms in [2_500u64, 6_000] {
        if last.as_ref().map_or_else(is_final, |_| true) {
            break;
        }
        std::thread::sleep(Duration::from_millis(wait_ms));
        last = run();
    }
    last
}

fn parse_hipparcos_gavo_csv(csv: &str) -> Vec<Star3D> {
    let mut out = Vec::new();
    let mut lines = csv.lines();
    let Some(_header) = lines.next() else {
        return out;
    };
    for line in lines {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut cols = line.split(',');
        let hipno = cols
            .next()
            .and_then(|s| s.trim().trim_matches('"').parse::<u64>().ok())
            .unwrap_or(0);
        let Some(ra) = cols.next().and_then(|s| s.trim().parse::<f64>().ok()) else {
            continue;
        };
        let Some(dec) = cols.next().and_then(|s| s.trim().parse::<f64>().ok()) else {
            continue;
        };
        // GAVO DaCHS `hipparcos.main` stores parallax & e_parallax in DEGREES (1 mas = 1/3,600,000 deg)
        let plx_deg = cols.next().and_then(|s| s.trim().parse::<f64>().ok()).unwrap_or(0.0);
        let e_plx_deg = cols.next().and_then(|s| s.trim().parse::<f64>().ok()).unwrap_or(0.0);
        let Some(vmag) = cols.next().and_then(|s| s.trim().parse::<f32>().ok()) else {
            continue;
        };
        // Also in degrees, per year.
        let mut motion = || cols.next().and_then(|s| s.trim().parse::<f64>().ok()).unwrap_or(0.0);
        let (ra, dec) = hipparcos::at_gaias_date(ra, dec, motion(), motion());
        let sptype = cols.next().unwrap_or("");
        if !ra.is_finite() || !dec.is_finite() || !vmag.is_finite() {
            continue;
        }
        let e_plx_mas = (e_plx_deg * 3_600_000.0).max(0.0) as f32;
        let dist_pc = hipparcos::distance_pc(plx_deg * 3_600_000.0);
        let bp_rp = sptype_to_bp_rp(sptype);
        out.push(Star3D::from_icrs(
            hipno,
            ra,
            dec,
            dist_pc,
            e_plx_mas,
            vmag,
            bp_rp,
            LAYER_CURATED,
        ));
    }
    out
}

fn parse_hipparcos_esa_csv(csv: &str) -> Vec<Star3D> {
    let mut out = Vec::new();
    let mut lines = csv.lines();
    let Some(_header) = lines.next() else {
        return out;
    };
    for line in lines {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut cols = line.split(',');
        let hipno = cols
            .next()
            .and_then(|s| s.trim().trim_matches('"').parse::<u64>().ok())
            .unwrap_or(0);
        let Some(ra) = cols.next().and_then(|s| s.trim().parse::<f64>().ok()) else {
            continue;
        };
        let Some(dec) = cols.next().and_then(|s| s.trim().parse::<f64>().ok()) else {
            continue;
        };
        let plx_mas = cols.next().and_then(|s| s.trim().parse::<f64>().ok()).unwrap_or(0.0);
        let e_plx_mas = cols.next().and_then(|s| s.trim().parse::<f32>().ok()).unwrap_or(0.0).max(0.0);
        let Some(hpmag) = cols.next().and_then(|s| s.trim().parse::<f32>().ok()) else {
            continue;
        };
        let bv = cols.next().and_then(|s| s.trim().parse::<f32>().ok()).unwrap_or(0.65);
        let mut motion = || cols.next().and_then(|s| s.trim().parse::<f64>().ok()).unwrap_or(0.0) / 3_600_000.0;
        let (ra, dec) = hipparcos::at_gaias_date(ra, dec, motion(), motion());
        if !ra.is_finite() || !dec.is_finite() || !hpmag.is_finite() {
            continue;
        }
        let dist_pc = hipparcos::distance_pc(plx_mas);
        let bp_rp = (bv * 1.28).clamp(-0.5, 3.6);
        out.push(Star3D::from_icrs(
            hipno,
            ra,
            dec,
            dist_pc,
            e_plx_mas,
            hpmag,
            bp_rp,
            LAYER_CURATED,
        ));
    }
    out
}

#[derive(Debug, Clone)]
pub enum CatalogJobKind {
    AllSkyBright,
    HipparcosBright,
}

impl CatalogJobKind {
    pub fn cache_filename(&self) -> String {
        match self {
            CatalogJobKind::AllSkyBright => "allsky_g82.bin".to_string(),
            CatalogJobKind::HipparcosBright => "hipparcos_2017_v5.bin".to_string(),
        }
    }

    pub fn display_label(&self) -> String {
        match self {
            CatalogJobKind::AllSkyBright => "All-Sky Gaia DR3 (G < 8.2)".to_string(),
            CatalogJobKind::HipparcosBright => "Hipparcos Bright Stars (V < 8.0)".to_string(),
        }
    }

    pub fn layer_tag(&self) -> u8 {
        match self {
            CatalogJobKind::AllSkyBright => LAYER_ALLSKY,
            CatalogJobKind::HipparcosBright => LAYER_CURATED,
        }
    }
}

/// Fetch a Gaia DR3 or Hipparcos dataset synchronously (with binary cache + TAP fallback).
pub fn fetch_or_load_gaia3d_job(cache_dir: &Path, job: &CatalogJobKind) -> Result<Vec<Star3D>> {
    let cache_path = cache_dir.join(job.cache_filename());
    if cache_path.exists() {
        if let Ok(stars) = load_stars_cache(&cache_path) {
            if !stars.is_empty() {
                return Ok(stars);
            }
        }
    }

    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(75))
        .user_agent("RomanStarMapExplorer/0.2")
        .build()?;

    if matches!(job, CatalogJobKind::HipparcosBright) {
        let faintest = hipparcos::ALONE_V;
        let q_gavo = format!("SELECT hipno, ra, dec, parallax, e_parallax, vmag, pmra, pmde, sptype FROM hipparcos.main WHERE vmag < {faintest:?}");
        let q_esa = format!("SELECT hip, ra, dec, plx, e_plx, hp_mag, b_v, pm_ra, pm_de FROM public.hipparcos_newreduction WHERE hp_mag < {faintest:?}");
        let stars = match run_tap_query(&client, GAVO_TAP_URL, &q_gavo) {
            Ok(csv) => parse_hipparcos_gavo_csv(&csv),
            Err(_) => {
                match run_tap_query(&client, ESA_TAP_URL, &q_esa) {
                    Ok(csv) => parse_hipparcos_esa_csv(&csv),
                    // From older versions of the app, with stars down to magnitude 5, at their places in 1991. A few are shown twice then.
                    Err(e) => return load_stars_cache(&cache_dir.join("hipparcos_bright.bin")).map_err(|_| e),
                }
            }
        };
        if stars.is_empty() {
            return Err(anyhow!("Hipparcos TAP returned 0 bright stars"));
        }
        let _ = save_stars_cache(&cache_path, &stars);
        return Ok(stars);
    }

    let csv = match job {
        CatalogJobKind::HipparcosBright => unreachable!(),
        CatalogJobKind::AllSkyBright => {
            // IRSA is fastest for global magnitude-limited queries (~8s for ~76k stars)
            let q_irsa = "SELECT source_id, ra, dec, parallax, parallax_error, phot_g_mean_mag, bp_rp FROM gaia_dr3_source WHERE phot_g_mean_mag < 8.2 AND parallax > 0.1 AND parallax_over_error > 5";
            let q_esa = "SELECT TOP 80000 source_id, ra, dec, parallax, parallax_error, phot_g_mean_mag, bp_rp FROM gaiadr3.gaia_source WHERE phot_g_mean_mag < 8.2 AND parallax > 0.1 AND parallax_over_error > 5";
            run_tap_query(&client, IRSA_TAP_URL, q_irsa)
                .or_else(|_| run_tap_query(&client, ESA_TAP_URL, q_esa))?
        }
    };

    let stars = parse_gaia_csv(&csv, job.layer_tag());
    if stars.is_empty() {
        return Err(anyhow!("TAP returned 0 valid Gaia DR3 stars for {}", job.display_label()));
    }
    let _ = save_stars_cache(&cache_path, &stars);
    Ok(stars)
}

/// CLI helper to pre-download all default 3D Gaia DR3 base catalogs (All-Sky, Hipparcos).
pub fn download_default_gaia3d_sync(data_root: &Path) -> Result<()> {
    let cache_dir = data_root.join("gaia3d");
    let jobs = vec![
        CatalogJobKind::AllSkyBright,
        CatalogJobKind::HipparcosBright,
    ];
    for job in &jobs {
        println!("==> Fetching 3D Gaia DR3 dataset: {}...", job.display_label());
        let stars = fetch_or_load_gaia3d_job(&cache_dir, job)?;
        println!(
            "    Cached {} real Gaia DR3 stars -> {:?}",
            stars.len(),
            cache_dir.join(job.cache_filename())
        );
    }
    Ok(())
}

} // desktop!

// =========================================================================
// 3D ORBIT CAMERA & ANIMATION
// =========================================================================

#[derive(Debug, Clone)]
pub struct Camera3D {
    /// 3D pivot point in Galactic Cartesian parsecs.
    pub target: Vec3,
    /// Orbit distance from pivot in parsecs.
    pub distance: f64,
    /// Azimuth around Galactic +Z (radians). `yaw = 0` places camera on -X looking toward +X (Galactic Center).
    pub yaw: f64,
    /// Elevation above Galactic plane (radians, clamped to -88°..+88°).
    pub pitch: f64,
    /// Vertical field of view (degrees).
    pub fov_deg: f64,
    /// Where right, up and forward are, instead of `yaw` and `pitch`. Only the game has it, because a ship can roll.
    pub attitude: Option<[Vec3; 3]>,
}

impl Default for Camera3D {
    fn default() -> Self {
        // Default directly to the Solar Neighborhood (Data Viz) preset centered on the Solar System!
        Self {
            target: Vec3::new(0.0, 0.0, 0.0),
            distance: 240.0,
            yaw: -0.78,
            pitch: 0.42,
            fov_deg: 50.0,
            attitude: None,
        }
    }
}

impl Camera3D {
    pub const MIN_DIST_PC: f64 = 0.01;
    pub const MAX_DIST_PC: f64 = 20_000.0;

    pub fn clamp(&mut self) {
        self.distance = self.distance.clamp(Self::MIN_DIST_PC, Self::MAX_DIST_PC);
        let lim = 88.5_f64.to_radians();
        self.pitch = self.pitch.clamp(-lim, lim);
    }

    /// Where the camera is, in parsecs from the Sun.
    pub fn eye(&self) -> Vec3 {
        self.basis().0
    }

    /// Forward unit vector from camera toward `target`.
    pub fn basis(&self) -> (Vec3, Vec3, Vec3, Vec3) {
        if let Some([right, up, forward]) = self.attitude {
            return (self.target.sub(forward.scale(self.distance)), right, up, forward);
        }
        let cp = self.pitch.cos();
        let sp = self.pitch.sin();
        let cy = self.yaw.cos();
        let sy = self.yaw.sin();
        // Offset from target to camera eye
        let eye_dir = Vec3::new(-cp * cy, -cp * sy, sp).normalize();
        let eye = self.target.add(eye_dir.scale(self.distance));
        let forward = eye_dir.scale(-1.0); // points from eye -> target
        let world_up = Vec3::new(0.0, 0.0, 1.0);
        let right = forward.cross(world_up).normalize();
        let up = right.cross(forward).normalize();
        (eye, right, up, forward)
    }

    /// All that decides what is in view, for comparisons.
    pub fn numbers(&self) -> [f64; 8] {
        let tilt = self.attitude.map_or(0.0, |[right, ..]| right.z);
        [self.target.x, self.target.y, self.target.z, self.distance, self.yaw, self.pitch, self.fov_deg, tilt]
    }

    pub fn build_view(&self, rect: egui::Rect) -> View3D {
        let (eye, right, up, forward) = self.basis();
        let half_h = (rect.height() as f64) * 0.5;
        let focal_px = half_h / (self.fov_deg.to_radians() * 0.5).tan();
        View3D {
            eye,
            right,
            up,
            forward,
            center: rect.center(),
            focal_px,
            rect,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View3D {
    pub eye: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    pub forward: Vec3,
    pub center: egui::Pos2,
    pub focal_px: f64,
    pub rect: egui::Rect,
}

/// The near, left, right, top and bottom planes of a view, as normals that point inwards and their offsets.
pub struct ViewFrustum {
    planes: [(Vec3, f64); 5],
}

impl ViewFrustum {
    /// False only if the box lies entirely behind one of the planes.
    #[inline]
    pub fn touches(&self, bounds: ((f64, f64), (f64, f64), (f64, f64))) -> bool {
        let ((x0, x1), (y0, y1), (z0, z1)) = bounds;
        self.planes.iter().all(|(n, offset)| {
            let px = if n.x >= 0.0 { x1 } else { x0 };
            let py = if n.y >= 0.0 { y1 } else { y0 };
            let pz = if n.z >= 0.0 { z1 } else { z0 };
            px * n.x + py * n.y + pz * n.z >= *offset
        })
    }
}

impl View3D {
    /// The view that stars move from in this frame, for motion blur. `None` if nothing moved, or if only the map
    /// itself did, because the window or a panel changed its size.
    pub fn moved_from(&self, previous: Option<View3D>) -> Option<View3D> {
        previous.filter(|p| p != self && p.rect == self.rect)
    }

    /// Project a Galactic Cartesian 3D point (parsecs) into screen coordinates and camera depth (pc).
    #[inline]
    pub fn project(&self, p: Vec3) -> Option<(egui::Pos2, f64)> {
        let rel = p.sub(self.eye);
        let z = rel.dot(self.forward);
        if z <= 0.05 {
            return None;
        }
        let inv_z = self.focal_px / z;
        let sx = self.center.x as f64 + rel.dot(self.right) * inv_z;
        let sy = self.center.y as f64 - rel.dot(self.up) * inv_z;
        if !sx.is_finite() || !sy.is_finite() {
            return None;
        }
        Some((egui::pos2(sx as f32, sy as f32), z))
    }

    #[inline]
    pub fn project_f32(&self, x: f32, y: f32, z: f32) -> Option<(f32, f32, f32)> {
        let rx = x as f64 - self.eye.x;
        let ry = y as f64 - self.eye.y;
        let rz = z as f64 - self.eye.z;
        let cz = rx * self.forward.x + ry * self.forward.y + rz * self.forward.z;
        if cz <= 0.05 {
            return None;
        }
        let inv_z = self.focal_px / cz;
        let cx = rx * self.right.x + ry * self.right.y + rz * self.right.z;
        let cy = rx * self.up.x + ry * self.up.y + rz * self.up.z;
        let sx = self.center.x + (cx * inv_z) as f32;
        let sy = self.center.y - (cy * inv_z) as f32;
        Some((sx, sy, cz as f32))
    }

    /// Apparent magnitude from the camera of a star at this position. It takes the true distance: the
    /// depth that [`Self::project_f32`] returns is smaller away from the center of the view.
    #[inline]
    pub fn app_mag(&self, abs_mag: f32, x: f32, y: f32, z: f32) -> f32 {
        let rx = x as f64 - self.eye.x;
        let ry = y as f64 - self.eye.y;
        let rz = z as f64 - self.eye.z;
        let dist = (rx * rx + ry * ry + rz * rz).sqrt() as f32;
        abs_mag + 5.0 * dist.max(0.05).log10() - 5.0
    }

    /// Exact 5-plane frustum-vs-AABB intersection test (near, left, right, top, bottom).
    /// Eliminates false positives on large 320–640 pc cubes whose circumsphere extended in front
    /// of the camera even when the entire cube sat behind the camera!
    #[cfg(test)]
    #[inline]
    pub fn aabb_in_frustum(&self, bounds: ((f64, f64), (f64, f64), (f64, f64))) -> bool {
        self.frustum_of(self.rect).touches(bounds)
    }

    /// The part of space that `area` on screen shows.
    pub fn frustum_of(&self, area: egui::Rect) -> ViewFrustum {
        let slope = |px: f32| px as f64 / self.focal_px;
        let (left, right) = (slope(area.left() - self.center.x), slope(area.right() - self.center.x));
        let (bottom, top) = (slope(self.center.y - area.bottom()), slope(self.center.y - area.top()));
        let (f, r, u) = (self.forward, self.right, self.up);
        let through_eye = |n: Vec3| (n, n.dot(self.eye));
        ViewFrustum {
            planes: [
                // Near plane: (p - eye) · f >= 0.05
                (f, f.dot(self.eye) + 0.05),
                through_eye(f.scale(right).sub(r)),
                through_eye(r.sub(f.scale(left))),
                through_eye(f.scale(top).sub(u)),
                through_eye(u.sub(f.scale(bottom))),
            ],
        }
    }

    /// Conservative 3D frustum-vs-sphere intersection test for spatial cell visibility culling.
    #[allow(dead_code)]
    #[inline]
    pub fn sphere_in_frustum(&self, center: Vec3, radius: f64) -> bool {
        let rel = center.sub(self.eye);
        let cz = rel.dot(self.forward);
        if cz + radius <= 0.05 {
            return false;
        }
        let tan_x = (self.rect.width() as f64 * 0.5) / self.focal_px;
        let tan_y = (self.rect.height() as f64 * 0.5) / self.focal_px;
        let sec_x = (1.0 + tan_x * tan_x).sqrt();
        let sec_y = (1.0 + tan_y * tan_y).sqrt();
        let cz_pos = cz.max(0.0);
        let cx = rel.dot(self.right).abs();
        let cy = rel.dot(self.up).abs();
        cx <= cz_pos * tan_x + radius * sec_x && cy <= cz_pos * tan_y + radius * sec_y
    }

    /// Project a 3D line segment `(a, b)` with exact camera near-plane clipping AND 2D Liang-Barsky
    /// viewport clipping so lines NEVER vanish when an endpoint star moves behind or far off-screen!
    pub fn project_segment(&self, a: Vec3, b: Vec3) -> Option<(egui::Pos2, egui::Pos2)> {
        const NEAR: f64 = 0.02;
        let ra = a.sub(self.eye);
        let rb = b.sub(self.eye);
        let mut ax = ra.dot(self.right);
        let mut ay = ra.dot(self.up);
        let mut az = ra.dot(self.forward);
        let mut bx = rb.dot(self.right);
        let mut by = rb.dot(self.up);
        let mut bz = rb.dot(self.forward);

        if az <= NEAR && bz <= NEAR {
            return None;
        }
        if az < NEAR {
            let t = (NEAR - az) / (bz - az);
            ax += (bx - ax) * t;
            ay += (by - ay) * t;
            az = NEAR;
        } else if bz < NEAR {
            let t = (NEAR - bz) / (az - bz);
            bx += (ax - bx) * t;
            by += (ay - by) * t;
            bz = NEAR;
        }

        let inv_a = self.focal_px / az;
        let inv_b = self.focal_px / bz;
        let x0 = self.center.x as f64 + ax * inv_a;
        let y0 = self.center.y as f64 - ay * inv_a;
        let x1 = self.center.x as f64 + bx * inv_b;
        let y1 = self.center.y as f64 - by * inv_b;
        clip_segment_f64(x0, y0, x1, y1, self.rect.expand(2.0))
    }
}

/// Exact Liang-Barsky 2D line-segment clipping in f64 (handles extreme off-screen perspective coords cleanly).
pub fn clip_segment_f64(
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    rect: egui::Rect,
) -> Option<(egui::Pos2, egui::Pos2)> {
    if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
        return None;
    }
    let dx = x1 - x0;
    let dy = y1 - y0;
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;

    let checks = [
        (-dx, x0 - rect.min.x as f64),
        (dx, rect.max.x as f64 - x0),
        (-dy, y0 - rect.min.y as f64),
        (dy, rect.max.y as f64 - y0),
    ];
    for (p, q) in checks {
        if p.abs() < 1e-12 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                if r > t0 {
                    t0 = r;
                }
            } else {
                if r < t0 {
                    return None;
                }
                if r < t1 {
                    t1 = r;
                }
            }
        }
    }
    if t0 > t1 {
        return None;
    }
    Some((
        egui::pos2((x0 + t0 * dx) as f32, (y0 + t0 * dy) as f32),
        egui::pos2((x0 + t1 * dx) as f32, (y0 + t1 * dy) as f32),
    ))
}

#[derive(Debug, Clone)]
pub struct Camera3DAnimation {
    pub start_target: Vec3,
    pub end_target: Vec3,
    pub start_log_dist: f64,
    pub end_log_dist: f64,
    pub start_yaw: f64,
    pub delta_yaw: f64,
    pub start_pitch: f64,
    pub end_pitch: f64,
    pub start_time: f64,
    pub duration: f64,
    /// Pulls back on the way until both ends are in view.
    path: Option<crate::zoom_path::ZoomPath>,
    /// The goal is in view from the start, and so it has to stay there.
    is_seen: bool,
}

impl Camera3DAnimation {
    pub fn new(
        cam: &Camera3D,
        end_target: Vec3,
        end_dist: f64,
        end_yaw: f64,
        end_pitch: f64,
        now: f64,
        duration: f64,
    ) -> Self {
        let mut dy = (end_yaw - cam.yaw) % (2.0 * PI);
        if dy > PI {
            dy -= 2.0 * PI;
        } else if dy < -PI {
            dy += 2.0 * PI;
        }
        Self {
            start_target: cam.target,
            end_target,
            start_log_dist: cam.distance.max(0.1).ln(),
            end_log_dist: end_dist.clamp(Camera3D::MIN_DIST_PC, Camera3D::MAX_DIST_PC).ln(),
            start_yaw: cam.yaw,
            delta_yaw: dy,
            start_pitch: cam.pitch,
            end_pitch,
            start_time: now,
            duration: duration.max(0.1),
            path: None,
            is_seen: false,
        }
    }

    /// Like [`Self::new`], but pull back on the way until both ends are in view, and take the time for that.
    pub fn with_context(cam: &Camera3D, end_target: Vec3, end_dist: f64, end_yaw: f64, end_pitch: f64, now: f64) -> Self {
        let mut flight = Self::new(cam, end_target, end_dist, end_yaw, end_pitch, now, 1.05);
        let apart = end_target.sub(cam.target).norm().clamp(0.1, 0.8 * Camera3D::MAX_DIST_PC);
        let rise = (apart.ln() - 0.5 * (flight.start_log_dist + flight.end_log_dist)).max(0.0);
        flight.duration = (1.05 + 0.6 * rise).min(4.0);
        let (eye, .., forward) = cam.basis();
        let way = end_target.sub(eye);
        let off = crate::zoom_path::dot(way, forward) / way.norm().max(1e-9);
        // Views are wider than high.
        flight.is_seen = off > (cam.fov_deg.to_radians() * 0.75).cos();
        flight.path = Some(crate::zoom_path::ZoomPath::new(apart, flight.start_log_dist.exp(), flight.end_log_dist.exp()));
        flight
    }

    pub fn apply(&self, cam: &mut Camera3D, now: f64) -> bool {
        let t = ((now - self.start_time) / self.duration).clamp(0.0, 1.0);
        // Smooth cubic ease-in-out
        let e = if t < 0.5 {
            4.0 * t * t * t
        } else {
            1.0 - (-2.0 * t + 2.0).powi(3) * 0.5
        };
        let (to_go, distance) = match &self.path {
            Some(path) => path.at(e),
            None => {
                // While it gets closer, the goal must not leave the view, so the way has to shrink as fast as the view does.
                let distance = (self.start_log_dist + (self.end_log_dist - self.start_log_dist) * e).exp();
                ((1.0 - e) * (distance / self.start_log_dist.exp()).min(1.0), distance)
            }
        };
        cam.target = self.end_target.sub(self.end_target.sub(self.start_target).scale(to_go));
        cam.distance = distance;
        cam.yaw = self.start_yaw + self.delta_yaw * e;
        cam.pitch = self.start_pitch + (self.end_pitch - self.start_pitch) * e;
        cam.clamp();
        if self.is_seen && t < 1.0 {
            self.keep_in_view(cam, e);
        }
        t < 1.0
    }

    /// Turn the camera where it is, if the goal would leave the view.
    fn keep_in_view(&self, cam: &mut Camera3D, e: f64) {
        use crate::zoom_path::{angles_to_see, closer, dot};
        let (eye, right, up, forward) = cam.basis();
        let way = self.end_target.sub(eye);
        let Some(way) = (way.norm() > 1e-9).then(|| way.normalize()) else { return };
        let most: f64 = 0.75 * (cam.fov_deg.to_radians() * 0.25).tan();
        // At the start, it is where it is.
        let begun = (e / 0.05).min(1.0);
        let seen = closer(Vec3::new(dot(way, right), dot(way, up), dot(way, forward)), |off: f64| {
            let held = off / (1.0 + (off / most).powi(4)).powf(0.25);
            off + (held - off) * begun * begun * (3.0 - 2.0 * begun)
        });
        (cam.yaw, cam.pitch) = angles_to_see(way, seen, cam.pitch);
        cam.target = eye;
        cam.target = eye.add(cam.basis().3.scale(cam.distance));
    }
}

// =========================================================================
// 3D SETTINGS, STATE & BACKGROUND MANAGER
// =========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorBarMode {
    Off,
    HoverOnly,
    AllVisible,
}

impl ErrorBarMode {
    pub fn label(self) -> &'static str {
        crate::i18n::t(match self {
            ErrorBarMode::Off => "Off",
            ErrorBarMode::HoverOnly => "Hover",
            ErrorBarMode::AllVisible => "All Visible",
        })
    }

    pub fn next(self) -> Self {
        match self {
            ErrorBarMode::HoverOnly => ErrorBarMode::AllVisible,
            ErrorBarMode::AllVisible => ErrorBarMode::Off,
            ErrorBarMode::Off => ErrorBarMode::HoverOnly,
        }
    }
}

/// How to mark stars that are visible from the camera but not downloaded yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingDataVizMode {
    /// Hide missing-data overlays completely (show only loaded stars).
    Off,
    /// Translucent 3D hatched/tinted shapes showing the exact bounds of what is not loaded.
    TranslucentCubes,
    /// Fill the entire unloaded cube with magnitude-calibrated `?` glyphs.
    WholeCubeQuestionMarks,
    /// Only fill the sub-regions of each cube where missing stars (`G >= 8.2`) would actually be visible.
    VisiblePartsQuestionMarks,
    /// Soft volumetric amber/cyan "fog of war" nebula clouds (zero text clutter).
    FogOfWar,
}

impl MissingDataVizMode {
    pub fn short_label(self) -> &'static str {
        crate::i18n::t(match self {
            Self::Off => "None",
            Self::TranslucentCubes => "Cubes",
            Self::WholeCubeQuestionMarks => "Whole ?",
            Self::VisiblePartsQuestionMarks => "Visible ?",
            Self::FogOfWar => "Fog",
        })
    }

    pub fn config_key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::TranslucentCubes => "cubes",
            Self::WholeCubeQuestionMarks => "whole_q",
            Self::VisiblePartsQuestionMarks => "visible_q",
            Self::FogOfWar => "fog",
        }
    }

    pub fn from_config_key(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "off" | "none" | "0" | "false" => Some(Self::Off),
            "cubes" | "cube" => Some(Self::TranslucentCubes),
            "whole_q" | "whole" | "1" | "true" => Some(Self::WholeCubeQuestionMarks),
            "visible_q" | "visible" => Some(Self::VisiblePartsQuestionMarks),
            "fog" | "mist" => Some(Self::FogOfWar),
            _ => None,
        }
    }
}

/// Bounds for the magnitude of the faintest dots, which follows the exposure between them.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MagLimit {
    /// Never go beyond this, for speed. It wins over `least`.
    pub most: Option<f32>,
    /// Go at least this far, also at a low exposure.
    pub least: Option<f32>,
}

/// The same at every exposure, or without bounds.
impl From<Option<f32>> for MagLimit {
    fn from(limit: Option<f32>) -> Self {
        Self { most: limit, least: limit }
    }
}

/// As in links: `auto`, `9.0` for the same at every exposure, `..9.0`, `7.0..` or `7.0..9.0`.
impl std::fmt::Display for MagLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (self.least, self.most) {
            (None, None) => write!(f, "auto"),
            (Some(least), Some(most)) if least == most => write!(f, "{most:.1}"),
            (least, most) => {
                let text = |m: Option<f32>| m.map_or(String::new(), |m| format!("{m:.1}"));
                write!(f, "{}..{}", text(least), text(most))
            }
        }
    }
}

impl MagLimit {
    /// The opposite of [`Self::to_string`]. What is no number is no bound.
    pub fn parse(text: &str) -> Self {
        let bound = |text: &str| {
            let limit = text.parse::<f32>().ok().filter(|m| m.is_finite())?;
            Some(limit.clamp(NO_DOTS, NIGHT_MAG_LIMITS.1))
        };
        match text.split_once("..") {
            Some((least, most)) => Self { most: bound(most), least: bound(least) },
            None => bound(text).into(),
        }
    }

    pub fn apply(&self, auto: f32) -> f32 {
        auto.max(self.least.unwrap_or(f32::NEG_INFINITY)).min(self.most.unwrap_or(f32::INFINITY))
    }
}

/// Range of [`Gaia3DSettings::night_mag_limit`]. Beyond the upper end, a view of the whole sky would need
/// more stars than fit into memory.
pub const NIGHT_MAG_LIMITS: (f32, f32) = (2.0, 14.7);
/// This as [`Gaia3DSettings::night_mag_limit`] draws no star as a dot, so that all light is in the haze.
pub const NO_DOTS: f32 = 1.5;
/// See [`Gaia3DSettings::night_haze_quality`].
pub const MAX_HAZE_QUALITY: f32 = 5.0;

/// Labels cover the stars behind them completely. A bright star has thousands of times the light of a white
/// pixel, so even the small part of it that comes through something translucent would spill over the label.
const LABEL_BACKGROUND: egui::Color32 = egui::Color32::from_rgb(8, 12, 22);

#[derive(Debug, Clone, PartialEq)]
pub struct Gaia3DSettings {
    /// Optional heliocentric Sun distance slice (`false` = no distance limit).
    pub use_dist_cutoff: bool,
    /// Minimum heliocentric distance from Solar System (parsecs) when `use_dist_cutoff` is enabled.
    pub min_dist_pc: f32,
    /// Maximum heliocentric distance from Solar System (parsecs) when `use_dist_cutoff` is enabled.
    pub max_dist_pc: f32,
    /// Optional spherical cutoff around current 3D orbit pivot (isolates a single cluster in 3D!).
    pub use_focus_cutoff: bool,
    pub focus_radius_pc: f32,
    /// Maximum allowed relative parallax error (%, e.g. 20.0 = SNR >= 5, 2.0 = SNR >= 50).
    pub max_plx_rel_err_pct: f32,
    /// How to render radial parallax uncertainty bars along the Solar System -> Star sightline.
    pub error_bar_mode: ErrorBarMode,
    /// Sigma multiplier for radial parallax error bars (1.0 = 1σ, 2.0 = 2σ, 3.0 = 3σ).
    pub error_bar_sigma: f32,
    /// Optional experiment: add independent Gaussian random offsets on the two axes perpendicular
    /// to the Sun->Star line with std = 1σ radial parallax uncertainty (tests if cluster stretchiness is purely parallax error!).
    /// Mark where Gaia's data ends with a faint `×`, see [`crate::data_end`].
    pub show_data_end: bool,
    pub transverse_jitter_experiment: bool,
    /// Multiplier for the transverse jitter experiment (1.0 = exact match to 1σ radial uncertainty).
    pub transverse_jitter_scale: f32,
    /// Deterministic PRNG seed for the transverse jitter realization (click Reseed to redraw).
    pub transverse_jitter_seed: u64,
    /// Show distances in light-years as primary unit instead of parsecs.
    pub use_light_years: bool,
    /// When true, uses physically grounded exponential flux (`10^-0.4m`) with a true limiting magnitude
    /// cutoff ([`Self::limiting_mag`]) and NO artificial floor lifting dim stars.
    pub realistic_photometry: bool,
    /// True photographic exposure in EV stops for Realistic Night-Sky mode (`0.0 EV` ≈ dark-sky naked eye `m_lim = 6.5`).
    pub exposure_ev: f32,
    /// Light that the lens of the 2D sky gains, in EV stops. It is no setting, but follows the zoom, see [`crate::sky`].
    pub lens_ev: f32,
    /// Bounds for the limiting magnitude of Realistic Night-Sky mode. The light of all fainter stars is in the haze,
    /// see [`Self::night_haze_quality`].
    pub night_mag_limit: MagLimit,
    /// What very bright stars show around them in Realistic Night-Sky mode.
    pub night_glow: StarGlow,
    /// Which eye [`StarGlow::Eye`] is about. Each number has another pattern.
    pub night_eye_seed: u32,
    /// Multiplier for the light in that glow (`0.0` = bare dots).
    pub night_glow_strength: f32,
    /// Distance from the star in points where its glow starts to fall off. Closer to the star, the glow
    /// is brighter there, and equally bright further out. See [`crate::night_sky::GLOW_STARTS`].
    pub night_glow_start: f32,
    /// Draw stars as large as on a screen with pixels of this many points, or `0.0` for as sharp as this
    /// screen can. Only their dots: glow and spikes stay sharp. See [`crate::night_sky::STAR_BLURS`].
    pub night_star_blur: f32,
    /// Shutter fraction for camera motion blur (`0.0` = off, `0.5` = 180° shutter, `1.0` = 360° full frame).
    /// Draws moving stars as flux-conserving Gaussian line segments from the previous frame to this one.
    pub night_motion_blur: f32,
    /// Optional frame rate cap (`0.0` = unlimited) for previewing motion blur at lower framerates (e.g. 30, 24, 15 fps).
    pub fps_limit: f32,
    /// Redraw continuously every frame even when idle (bypassing idle & GPU frame caches) to measure real frame times.
    pub continuous_redraw: bool,
    /// Lower what takes the most time while the map is slow, see [`crate::strain`].
    pub tunes_itself: bool,
    /// Show the color of a star all over its glow. Otherwise the dim parts are gray, like all dim light.
    pub night_star_colors: bool,
    /// How the finished image of the night sky gets its shades on the screen.
    pub night_tone: crate::night_sky::Tone,
    /// Let light that spills over do so on labels and menus too, as if it did that in the eye. What they
    /// cover does not spill.
    pub night_lights_menus: bool,
    /// Opt-in (web): replace the pointer with a CSS cursor of known shape so stars behind it do not spill light.
    pub night_cursor_occludes: bool,
    /// Night-Sky image pixels per screen pixel in each direction. Below 1 is faster but blurred.
    pub night_resolution: f32,
    /// Let stars fade out within half a magnitude of the limit on both sides, instead of ending there.
    pub night_fade: bool,
    /// How finely the light of all stars that are too faint for a dot is drawn, from 0 (not at all) to
    /// [`MAX_HAZE_QUALITY`]. Each step allows blobs of half the size.
    pub night_haze_quality: f32,
    pub brightness: f32,
    pub star_size: f32,
    /// Keep the stars in video memory and project them in a shader. `false` is the slower but
    /// more conservative CPU path, in case a graphics driver has trouble with it.
    pub project_stars_on_gpu: bool,
    /// Apparent magnitude visibility cutoff from the 3D camera in Data Viz mode (drives both rendering & 3D cell streaming).
    pub viz_mag_limit: f32,
    pub show_landmarks: bool,
    pub show_constellations: bool,
    pub show_galactic_grid: bool,
    /// Where the limits by distance are, while there are any.
    pub show_cutoff_rings: bool,
    /// The text in the top left corner. Only films go without it.
    pub show_hud: bool,
    /// Visual style for marking places whose stars are not loaded yet.
    pub missing_viz_mode: MissingDataVizMode,
    /// Opacity multiplier for the missing-data visualization overlay (`0.2..=2.0`, default `1.0`).
    pub missing_viz_opacity: f32,
    /// Draw a debug overlay of the active haze blobs chosen by the GPU (desktop Night-Sky mode).
    pub debug_haze_blocks: bool,
    /// Freeze the currently loaded star chunks and chosen haze blobs so you can fly around inspecting them.
    pub freeze_selection: bool,
    /// Show the floating help card explaining the haze debug legend, terminology, and rendering algorithm.
    pub show_haze_debug_help: bool,
}

impl Default for Gaia3DSettings {
    fn default() -> Self {
        Self {
            use_dist_cutoff: false,
            min_dist_pc: 0.0,
            max_dist_pc: 500.0,
            use_focus_cutoff: false,
            focus_radius_pc: 40.0,
            max_plx_rel_err_pct: 20.0,
            error_bar_mode: ErrorBarMode::Off,
            error_bar_sigma: 1.0,
            show_data_end: true,
            transverse_jitter_experiment: false,
            transverse_jitter_scale: 1.0,
            transverse_jitter_seed: 1,
            // More people know them.
            use_light_years: true,
            realistic_photometry: false,
            exposure_ev: 0.0,
            lens_ev: 0.0,
            night_mag_limit: MagLimit::default(),
            night_glow: StarGlow::Eye,
            night_eye_seed: 1,
            night_glow_strength: 1.0,
            night_glow_start: crate::night_sky::GLOW_STARTS.1,
            night_star_blur: 0.0,
            night_motion_blur: 0.0,
            fps_limit: 0.0,
            continuous_redraw: false,
            tunes_itself: false,
            night_star_colors: true,
            night_tone: crate::night_sky::Tone::USUAL,
            night_lights_menus: true,
            night_cursor_occludes: false,
            night_resolution: 1.0,
            night_fade: false,
            night_haze_quality: 2.0,
            brightness: 1.05,
            star_size: 1.0,
            project_stars_on_gpu: true,
            viz_mag_limit: 11.0,
            show_landmarks: true,
            show_constellations: false,
            show_galactic_grid: true,
            show_cutoff_rings: true,
            show_hud: true,
            missing_viz_mode: MissingDataVizMode::VisiblePartsQuestionMarks,
            missing_viz_opacity: 1.0,
            debug_haze_blocks: false,
            freeze_selection: false,
            show_haze_debug_help: false,
        }
    }
}

impl Gaia3DSettings {
    /// The frame rate limit at the moment, or 0. Data Viz mode has no motion blur to preview, and does not show the
    /// setting, so it would be slow for no visible reason there.
    pub fn fps_cap(&self) -> f32 {
        if self.realistic_photometry { self.fps_limit } else { 0.0 }
    }

    /// Whether the light of the night sky has to wait for labels and menus.
    pub fn spills_over_menus(&self) -> bool {
        self.night_lights_menus && self.night_tone.spill > 0.0
    }

    /// Limit on the relative parallax error. The top end of the slider means no limit.
    #[inline]
    pub fn plx_err_limit_pct(&self) -> Option<f32> {
        (self.max_plx_rel_err_pct < 19.95).then_some(self.max_plx_rel_err_pct)
    }

    #[inline]
    pub fn star_passes_cutoff(&self, star: &Star3D, pivot: Vec3) -> bool {
        if star.layer == LAYER_REPLACED {
            return false;
        }
        if self.use_dist_cutoff && (star.dist_pc < self.min_dist_pc || star.dist_pc > self.max_dist_pc) {
            return false;
        }
        if let Some(limit) = self.plx_err_limit_pct() {
            if star.parallax_rel_err() * 100.0 > limit {
                return false;
            }
        }
        if self.use_focus_cutoff {
            let dx = star.x - pivot.x as f32;
            let dy = star.y - pivot.y as f32;
            let dz = star.z - pivot.z as f32;
            let r2 = self.focus_radius_pc * self.focus_radius_pc;
            if dx * dx + dy * dy + dz * dz > r2 {
                return false;
            }
        }
        true
    }

    /// Limiting magnitude in Realistic Night-Sky mode. By default that of the naked eye or camera at
    /// the current exposure (`+1 EV` = `+0.753 mag`).
    #[inline]
    pub fn limiting_mag(&self) -> f32 {
        self.usual_limiting_mag() + self.lens_ev * 0.752575
    }

    /// The same without the lens of the 2D sky. That shows fainter stars, but not more of them, because the view gets
    /// smaller at the same rate.
    pub fn usual_limiting_mag(&self) -> f32 {
        self.night_mag_limit.apply(6.5 + self.exposure_ev * 0.752575)
    }

    /// The exposure of the image, with the light that the lens gains.
    pub fn image_ev(&self) -> f32 {
        self.exposure_ev + self.lens_ev
    }

    /// Where no star is visible any more in Realistic Night-Sky mode.
    #[inline]
    pub fn faintest_night_mag(&self) -> f32 {
        if self.has_no_dots() {
            -100.0
        } else {
            self.limiting_mag() + if self.night_fade { 0.5 } else { 0.0 }
        }
    }

    /// From [`Self::faintest_night_mag`] to stars this share of a magnitude brighter, they fade in. See
    /// `night_sky::exposed_flux`. Without the fade, it is far less than the steps of magnitudes.
    #[inline]
    pub fn night_fade_steepness(&self) -> f32 {
        if self.night_fade { 1.0 } else { 1e6 }
    }

    pub fn has_no_dots(&self) -> bool {
        self.night_mag_limit.most.is_some_and(|m| m < NIGHT_MAG_LIMITS.0)
    }

    /// Faintest apparent magnitude streamed for the current mode. Deliberately more generous than the
    /// fade-out of stars and `?` glyphs, so both reach zero opacity before leaving the visible set.
    pub fn streaming_mag_limit(&self) -> f64 {
        if self.realistic_photometry {
            self.faintest_night_mag() as f64
        } else {
            self.viz_mag_limit as f64 + 0.70
        }
    }

    pub fn format_dist(&self, pc: f64) -> String {
        if self.use_light_years {
            let ly = pc * PC_TO_LY;
            let unit = crate::i18n::t("ly");
            if ly >= 100.0 {
                format!("{:.0} {unit}", ly)
            } else {
                format!("{:.1} {unit}", ly)
            }
        } else {
            let unit = crate::i18n::t("pc");
            if pc >= 100.0 {
                format!("{:.0} {unit}", pc)
            } else {
                format!("{:.1} {unit}", pc)
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct FetchResult {
    key: String,
    label: String,
    result: Result<Vec<Star3D>, String>,
}

#[derive(Debug, Default)]
pub struct Gaia3DFrameStats {
    /// Marks where Gaia's data ends.
    pub data_end_marks: usize,
    pub stars_total: usize,
    pub stars_drawn: usize,
    pub landmarks_drawn: usize,
    pub unloaded_blocks_visible: usize,
    pub hovered_star: Option<Star3D>,
    pub clickable_landmarks: Vec<(usize, egui::Rect)>,
    /// Stars with a label.
    pub clickable_stars: Vec<(Star3D, egui::Rect)>,
}

/// Rolling 1-second frame timing statistics: true harmonic FPS (`1000 / mean(dt_ms)`),
/// worst frame spike, 95th-percentile frame time, and CPU `update()` time.
#[derive(Debug, Clone, Default)]
pub struct FramePerf {
    /// `(timestamp_s, dt_ms, cpu_ms, map_ms)` samples within the last 1.0 s window (`dt_ms == 0` for idle wakeup).
    samples: std::collections::VecDeque<(f64, f32, f32, f32)>,
    pub avg_fps: f32,
    pub avg_ms: f32,
    pub worst_ms: f32,
    pub p95_ms: f32,
    pub avg_cpu_ms: f32,
    pub worst_cpu_ms: f32,
    /// The part of `cpu_ms` that the 3D map takes itself, without the panels around it. Set before [`Self::record`].
    pub map_ms: f32,
    pub avg_map_ms: f32,
    pub worst_map_ms: f32,
    /// When whole frames were done, and their milliseconds.
    whole: std::collections::VecDeque<(f64, crate::whole_frame::Whole)>,
    pub avg_whole_ms: f32,
    pub worst_whole_ms: f32,
    pub avg_waited_ms: f32,
    pub frames_1s: usize,
}

impl FramePerf {
    /// The last frame that was no pause: when it was recorded, and how many milliseconds it took.
    pub fn last(&self) -> Option<(f64, f32)> {
        self.samples.back().map(|s| (s.0, s.1)).filter(|s| s.1 > 0.0)
    }

    /// Times of whole frames, see [`crate::whole_frame`]. Returns the slowest one that has a pause after it, if it is
    /// slow: no time between frames tells about it. Fast ones say nothing about frames per second.
    /// The wait for earlier frames does not count, because those were fast enough or are counted themselves.
    pub fn note_whole(&mut self, now_s: f64, frames: &[crate::whole_frame::Whole]) -> Option<f32> {
        self.whole.extend(frames.iter().map(|f| (now_s, *f)));
        while self.whole.len() > 1 && now_s - self.whole[0].0 > 1.0 {
            self.whole.pop_front();
        }
        let average = |of: fn(&crate::whole_frame::Whole) -> f32| self.whole.iter().map(|w| of(&w.1)).sum::<f32>() / self.whole.len().max(1) as f32;
        (self.avg_whole_ms, self.avg_waited_ms) = (average(|w| w.ms), average(|w| w.waited_ms));
        self.worst_whole_ms = self.whole.iter().map(|w| w.1.ms).fold(0.0, f32::max);
        let own = frames.iter().filter(|f| f.is_alone).map(|f| f.ms - f.waited_ms);
        own.filter(|ms| *ms > crate::strain::JERKY_MS).max_by(f32::total_cmp)
    }

    pub fn record(&mut self, now_s: f64, dt_ms: Option<f32>, cpu_ms: f32) {
        self.samples.push_back((now_s, dt_ms.unwrap_or(0.0), cpu_ms.max(0.0), std::mem::take(&mut self.map_ms)));
        while self.samples.len() > 1 && now_s - self.samples[0].0 > 1.0 {
            self.samples.pop_front();
        }
        // Cap in case of weird clock bursts.
        while self.samples.len() > 1000 {
            self.samples.pop_front();
        }

        let mut dts: Vec<f32> = self.samples.iter().filter_map(|&(_, dt, ..)| (dt > 0.0).then_some(dt)).collect();
        self.frames_1s = self.samples.len();
        let cpu_sum: f32 = self.samples.iter().map(|s| s.2).sum();
        self.avg_map_ms = self.samples.iter().map(|s| s.3).sum::<f32>() / self.samples.len().max(1) as f32;
        self.worst_map_ms = self.samples.iter().map(|s| s.3).fold(0.0, f32::max);
        self.avg_cpu_ms = if self.samples.is_empty() { 0.0 } else { cpu_sum / self.samples.len() as f32 };
        self.worst_cpu_ms = self.samples.iter().map(|s| s.2).fold(0.0_f32, f32::max);

        if !dts.is_empty() {
            let sum: f32 = dts.iter().sum();
            self.avg_ms = sum / dts.len() as f32;
            self.avg_fps = if self.avg_ms > 0.01 { 1000.0 / self.avg_ms } else { 0.0 };
            dts.sort_by(|a, b| a.total_cmp(b));
            self.worst_ms = *dts.last().unwrap_or(&0.0);
            let p95_idx = ((dts.len() as f32 * 0.95).ceil() as usize).saturating_sub(1).min(dts.len() - 1);
            self.p95_ms = dts[p95_idx];
        }
    }
}

/// Where the stars of the 3D map come from. The panel switches between them live.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheBackend3D {
    /// Gaia DR4 from the files that `prototypes/dr4-store` makes, on a server or in a folder. The default.
    Dr4,
    /// Gaia DR3, downloaded from ESA's archive into the boxes of [`crate::gaia_boxes`].
    Dr3,
}

impl CacheBackend3D {
    pub fn cli_name(self) -> &'static str {
        match self {
            CacheBackend3D::Dr4 => "dr4",
            CacheBackend3D::Dr3 => "dr3",
        }
    }

    pub fn from_cli_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "dr4" => Some(CacheBackend3D::Dr4),
            // `hpx` was its name before, and views copied from the retired caches showed DR3 too.
            "dr3" | "hpx" | "tiered" | "legacy" => Some(CacheBackend3D::Dr3),
            _ => None,
        }
    }
}

/// Load-order handicap (in magnitudes) for chunks away from the view center or behind the camera.
pub fn view_penalty(view: &View3D, center: Vec3) -> f64 {
    let rel = center.sub(view.eye);
    let d_eye = rel.norm();
    let fwd_cos = if d_eye > 1e-3 { rel.dot(view.forward) / d_eye } else { 1.0 };
    let behind = if fwd_cos < 0.0 { 4.0 } else { 0.0 };
    (1.0 - fwd_cos.clamp(0.0, 1.0)) * 2.5 + behind
}

desktop! {
/// Seconds until the next attempt to open the DR4 files on a server that does not answer.
const DR4_RETRY_S: f64 = 10.0;
/// How long the old stars may stay after a switch between stars with and without dust.
const MAX_SWITCH_S: f64 = 3.0;
/// Most disk loads handed to the background loader at once. More follow as these finish.
const MAX_LOAD_REQUESTS: usize = 256;

/// Everything the set of visible bricks depends on. While it is unchanged, nothing is recomputed.
#[derive(Clone, Copy, PartialEq)]
struct StreamSignature {
    epoch: u64,
    backend: CacheBackend3D,
    online: bool,
    camera: [f64; 8],
    viewport: egui::Vec2,
    night: bool,
    mag_limit: f64,
    dist_cutoff: Option<(f32, f32)>,
    focus_radius: Option<f32>,
}

/// Inputs of the cached [`Gaia3DState::count_stars_in_cutoff`] result.
#[derive(Clone, Copy, PartialEq)]
struct CutoffSignature {
    epoch: u64,
    backend: CacheBackend3D,
    max_plx_rel_err_pct: f32,
    dist_cutoff: Option<(f32, f32)>,
    focus: Option<(f32, [f64; 3])>,
}

struct Dr4OpenOutcome {
    catalog: Option<Dr4Catalog>,
    active_release: Option<String>,
    resolved_source: Dr4Source,
    open: Result<Option<OpenDr4>, String>,
}

/// Gaia DR4 and what is known about it.
pub struct Dr4State {
    /// Root folder or URL chosen by the user (`--dr4-source` or `From:`).
    pub root_source: Dr4Source,
    /// Concrete release folder or URL currently open (same as `root_source` when no `catalog.json`).
    pub source: Dr4Source,
    /// Optional versioned catalog loaded from `<root_source>/catalog.json`.
    pub catalog: Option<Dr4Catalog>,
    /// Active release ID inside `catalog`.
    pub active_release: Option<String>,
    /// What a link asks for, until it is known which releases there are.
    wanted_release: Option<String>,
    /// Previously viewed release ID inside `catalog` for one-click A/B blinking.
    pub prev_release: Option<String>,
    /// Draw the 3D cone boundary of partial/patched releases when active.
    pub show_coverage_bounds: bool,
    pub open: Option<Arc<OpenDr4>>,
    pub distances: Dr4Distances,
    /// What the user chose. The files for it may still have to be opened.
    wants_no_dust: bool,
    /// See [`Self::is_without_dust`].
    without_dust: bool,
    /// The source has no files of its own for views without dust. The others work too, but more slowly.
    lacks_dust_free: bool,
    /// The pinned star was loaded with the other choice.
    has_old_pinned_star: bool,
    pub error: Option<String>,
    /// Stars looked at so far, while the index is read or made.
    pub opening: Option<Arc<AtomicU64>>,
    /// Whether that is for the files for views without dust.
    opens_dust_free: bool,
    /// Only what the last call of `open_dr4` finds counts.
    attempt: u64,
    /// When to try again to reach a server.
    retry_at: f64,
    /// When the old stars have to go after a switch between stars with and without dust.
    old_stars_until: Option<f64>,
    /// Whether anything may be requested from a server.
    online: Arc<AtomicBool>,
    /// Visible cubes that are not downloaded yet, and whether they are on their way.
    unloaded_visible: Vec<(Dr4Cube, bool)>,
    /// Nothing if there are no files for views without dust.
    tx: Sender<(u64, Dr4OpenOutcome)>,
    rx: Receiver<(u64, Dr4OpenOutcome)>,
}

impl Dr4State {
    fn new(source: Dr4Source) -> Self {
        let (tx, rx) = unbounded();
        // Rough guesses add hardly any stars to most views, but take long to load and can mislead.
        let distances = Dr4Distances::Spectrum;
        Self {
            root_source: source.clone(),
            source,
            catalog: None,
            active_release: None,
            wanted_release: None,
            prev_release: None,
            show_coverage_bounds: true,
            open: None,
            distances,
            wants_no_dust: false,
            without_dust: false,
            lacks_dust_free: false,
            has_old_pinned_star: false,
            error: None,
            opening: None,
            opens_dust_free: false,
            attempt: 0,
            retry_at: 0.0,
            old_stars_until: None,
            online: Arc::default(),
            unloaded_visible: Vec::new(),
            tx,
            rx,
        }
    }

    /// The version of the stars, by its name in the catalog, or "" without a catalog.
    pub fn release(&self) -> &str {
        self.active_release.as_deref().unwrap_or("")
    }

    /// Where the distances of this version are from.
    pub fn recipe(&self) -> &str {
        self.active_release_entry().map_or("", |r| &r.recipe.distvel_mode)
    }

    pub fn active_release_entry(&self) -> Option<&ReleaseEntry> {
        let id = self.active_release.as_deref()?;
        self.catalog.as_ref()?.release(id)
    }

    /// Release to jump to on a quick A/B swap: the previously viewed release, or another release in the catalog.
    pub fn swap_candidate(&self) -> Option<&ReleaseEntry> {
        let cat = self.catalog.as_ref()?;
        let cur = self.active_release.as_deref()?;
        if let Some(prev) = self.prev_release.as_deref() {
            if prev != cur {
                if let Some(entry) = cat.release(prev) {
                    return Some(entry);
                }
            }
        }
        if cat.default != cur {
            if let Some(entry) = cat.release(&cat.default) {
                return Some(entry);
            }
        }
        cat.releases.iter().rev().find(|r| r.id != cur)
    }

    /// Whether anything may be requested from a server, for others that do so.
    pub fn online(&self) -> &Arc<AtomicBool> {
        &self.online
    }

    fn downloads(&self) -> Option<&Downloads> {
        self.open.as_ref()?.reader.downloads()
    }

    /// Whether the dust in front of stars can be taken away. The older packed files lack an index for that.
    pub fn knows_dust(&self) -> bool {
        self.open.as_ref().is_some_and(|open| open.index.knows_dust())
    }

    /// Whether the user wants the dust away, and that is possible.
    pub fn wants_no_dust(&self) -> bool {
        self.wants_no_dust && self.knows_dust()
    }

    /// Whether stars are shown as they would look without the dust in front of them. This follows
    /// [`Self::wants_no_dust`] when the files for it are open.
    pub fn is_without_dust(&self) -> bool {
        self.without_dust
    }

    /// What to show while the index is read or made.
    fn opening_text(&self) -> Option<String> {
        let millions = self.opening.as_ref()?.load(Ordering::Relaxed) / 1_000_000;
        if self.open.is_some() {
            let key = if self.opens_dust_free {
                "Opening the stars without dust..."
            } else {
                "Opening the stars with dust..."
            };
            return Some(crate::i18n::t(key).to_string());
        }
        Some(crate::i18n::tf1(
            "Opening Gaia DR4: looked at {0} million stars...",
            millions,
        ))
    }

    /// What is wrong with the source, if anything.
    pub fn problem(&self) -> Option<String> {
        self.error.clone().or_else(|| self.downloads()?.error())
    }
}

pub struct Gaia3DState {
    pub cache_dir: PathBuf,
    pub dr4: Dr4State,
    pub cache_backend: CacheBackend3D,
    pub camera: Camera3D,
    pub animation: Option<Camera3DAnimation>,
    pub settings: Gaia3DSettings,
    pub landmarks: Vec<Landmark3D>,
    pub constellations: Vec<Constellation>,
    /// Which stars [`Self::follow_stars`] has followed.
    pub followed_stars: Option<[u64; 3]>,
    pub selected_landmark: Option<usize>,
    /// The place that is shown with its story.
    pub visit: Option<crate::visits::Visit>,
    /// Star pinned by clicking in 3D view (for easy inspection & clipboard copy).
    pub selected_star: Option<Star3D>,
    pub search: crate::star_search::Search,
    pub controls: Controls,

    /// Base catalogs keyed by dataset ID (`"curated"`, `"hipparcos"`, `"allsky"`).
    pub datasets: HashMap<String, Vec<Star3D>>,
    /// Deduplicated base catalog stars, drawn in every view. Spatial chunks live in `bricks`.
    pub stars: Arc<StarBrick>,
    /// Bright Hipparcos stars (V < 5.0) verified missing from Gaia DR3, ready for 2D Gaia sky-map patching.
    pub missing_bright_2d: Vec<BrightStar2D>,
    /// Count of deduplicated Hipparcos bright stars actively patching Gaia DR3 saturation holes.
    pub hipparcos_patched_count: usize,
    pub loading_keys: HashSet<String>,
    pub failed_messages: HashMap<String, String>,
    pub initialized: bool,
    bright_patch_requested: bool,

    pub offline_mode: bool,
    last_cam_sig: (f64, f64, f64, f64, f64, f64),
    last_cam_move_time: f64,
    /// Sky-column queries still needed for the current view, most important first.
    pub hpx_queue: Vec<BoxJob>,
    /// Column queries being fetched, including those waiting for an execution slot.
    pub hpx_jobs_in_flight: HashSet<BoxJob>,
    hpx_failed_until: HashMap<Patch, f64>,
    /// Boxes in `data/gaia3d/hpx_deep/`.
    pub box_index: BoxIndex,
    /// Visible boxes whose data is not on disk yet (`(box, is_currently_fetching)`).
    pub direct_hpx_unloaded_visible: Vec<(BoxKey, bool)>,

    /// Spatial chunks held in memory, for all backends.
    pub bricks: BrickStore,
    loader: BrickLoader,
    /// Visible chunks that are on disk and still being read.
    pub disk_loads_pending: usize,
    /// Bumped whenever cached files, loaded bricks or running jobs change.
    stream_epoch: u64,
    stream_sig: Option<StreamSignature>,
    /// Chunk geometry is a pure function of its key and costly to derive.
    frustums: BoxMap<Option<HpxFrustum3D>>,
    cutoff_count: Option<(CutoffSignature, usize)>,

    pub last_stats: Gaia3DFrameStats,
    /// Camera view from the previous rendered frame, for analytic line motion blur.
    pub prev_view: Option<View3D>,
    /// Adaptive frame-time guard so motion blur scales down or skips on slow GPUs / stalls.
    pub motion_blur_throttle: crate::night_sky::MotionBlurThrottle,
    /// Smoothed measured frames per second (updated by the app loop).
    pub measured_fps: f32,
    /// Rolling 1-second frame timing stats (harmonic FPS, worst frame, p95, CPU update time).
    pub frame_perf: FramePerf,
    pub strain: crate::strain::Strain,

    star_sprite: Option<egui::TextureHandle>,
    /// Shared `wgpu` star renderer (DX12 / Vulkan / Metal) using the same WGSL pipeline as web.
    pub star_gpu: Option<DesktopStarGpu>,
    pub star_counter: StarCounter,
    /// Frozen camera frustum captured when `settings.freeze_selection` is turned on.
    pub frozen_camera: Option<FrozenCamera>,
    /// The haze of the Milky Way, see [`Self::enable_haze`].
    pub haze: Option<crate::haze::desktop::Haze>,
    pub(crate) night_texture: Option<egui::TextureHandle>,
    /// The perfect view that is being made.
    #[cfg(not(target_arch = "wasm32"))]
    pub perfect_view: Option<crate::perfect_view::Job>,
    /// The download of all stars for perfect views.
    #[cfg(not(target_arch = "wasm32"))]
    pub all_stars: crate::all_stars::AllStars,
    tx: Sender<FetchResult>,
    rx: Receiver<FetchResult>,
    hpx_tx: Sender<(BoxJob, BoxResult)>,
    hpx_rx: Receiver<(BoxJob, BoxResult)>,
    egui_ctx: Option<egui::Context>,
}

impl Gaia3DState {
    pub fn new(data_root: &Path, egui_ctx: Option<egui::Context>) -> Self {
        let (tx, rx) = unbounded();
        let (hpx_tx, hpx_rx) = unbounded();
        let landmarks = all_3d_landmarks();
        let constellations = all_constellations();
        let sun_idx = landmarks.iter().position(|l| l.id == "solar_system");
        let mut datasets = HashMap::new();
        datasets.insert("curated".to_string(), curated_bright_stars());

        let cache_dir = data_root.join("gaia3d");
        init_esa_auth_from_env_or_disk(&cache_dir);
        init_tap_query_log(&cache_dir);
        let box_index = BoxIndex::scan(&cache_dir);
        let mut s = Self {
            cache_dir,
            dr4: Dr4State::new(Dr4Source::chosen(data_root)),
            cache_backend: CacheBackend3D::Dr4,
            camera: Camera3D::default(),
            animation: None,
            settings: Gaia3DSettings::default(),
            landmarks,
            constellations,
            followed_stars: None,
            selected_landmark: sun_idx,
            visit: None,
            selected_star: None,
            search: Default::default(),
            controls: Controls::default(),
            datasets,
            stars: Arc::new(StarBrick::new(Vec::new())),
            missing_bright_2d: Vec::new(),
            hipparcos_patched_count: 0,
            loading_keys: HashSet::new(),
            failed_messages: HashMap::new(),
            initialized: false,
            bright_patch_requested: false,
            offline_mode: false,
            last_cam_sig: (f64::NAN, 0.0, 0.0, 0.0, 0.0, 0.0),
            last_cam_move_time: -10.0,
            hpx_queue: Vec::new(),
            hpx_jobs_in_flight: HashSet::new(),
            hpx_failed_until: HashMap::new(),
            box_index,
            direct_hpx_unloaded_visible: Vec::new(),
            bricks: BrickStore::default(),
            loader: BrickLoader::new(egui_ctx.clone()),
            disk_loads_pending: 0,
            stream_epoch: 0,
            stream_sig: None,
            frustums: BoxMap::default(),
            cutoff_count: None,
            last_stats: Gaia3DFrameStats::default(),
            prev_view: None,
            motion_blur_throttle: crate::night_sky::MotionBlurThrottle::default(),
            measured_fps: 0.0,
            frame_perf: FramePerf::default(),
            strain: Default::default(),
            star_sprite: None,
            star_gpu: None,
            star_counter: StarCounter::default(),
            frozen_camera: None,
            haze: None,
            night_texture: None,
            #[cfg(not(target_arch = "wasm32"))]
            perfect_view: None,
            #[cfg(not(target_arch = "wasm32"))]
            all_stars: Default::default(),
            tx,
            rx,
            hpx_tx,
            hpx_rx,
            egui_ctx,
        };
        s.rebuild_base_stars();
        s
    }

    /// Set up the `wgpu` GPU star pipeline if this window has a `wgpu` render state.
    pub fn enable_gpu_stars(&mut self, cc: &eframe::CreationContext<'_>) {
        match DesktopStarGpu::new(cc) {
            Some(gpu) => self.star_gpu = Some(gpu),
            None => eprintln!("Drawing stars without the fast GPU path: there is no graphics card for it"),
        }
    }

    /// Why stars are projected on the CPU in the current mode, or `None` if the GPU does it.
    pub fn cpu_projection_reason(&self) -> Option<String> {
        if !self.settings.project_stars_on_gpu {
            return Some(crate::i18n::t("turned off").to_string());
        }
        let Some(gpu) = &self.star_gpu else {
            let is_wanted = !crate::cpu_stars_requested();
            return Some(crate::i18n::t(if is_wanted { "wgpu is not available" } else { "turned off" }).to_string());
        };
        gpu.failure()
    }

    /// After an error on the graphics card, which stars and haze share, go on without the haze first. It is the smaller
    /// loss, and frees much video memory if there was too little. Stars only move to the CPU if that does not help.
    pub fn recover_gpu(&mut self) {
        let Some(gpu) = &mut self.star_gpu else { return };
        let Some(error) = gpu.failure() else { return };
        if self.haze.as_mut().is_some_and(|haze| haze.give_up(&error)) {
            gpu.retry();
        }
    }

    /// Choose where stars are projected. Choosing the GPU again retries after a failure.
    pub fn set_project_stars_on_gpu(&mut self, on_gpu: bool) {
        self.settings.project_stars_on_gpu = on_gpu;
        if let Some(gpu) = self.star_gpu.as_mut().filter(|gpu| on_gpu && gpu.failure().is_some()) {
            gpu.retry();
        }
    }

    /// Spill night-sky light over labels and menus after everything in the frame has been painted.
    pub fn light_up(&mut self, ctx: &egui::Context) {
        if let Some(gpu) = &mut self.star_gpu {
            gpu.light_up(ctx);
        }
    }

    /// Clear any pending menu-spill state when not drawing the 3D viewport.
    pub fn clear_over_menus(&mut self) {
        if let Some(gpu) = &mut self.star_gpu {
            gpu.clear_over_menus();
        }
    }

    /// Lightweight startup loader for 2D Gaia bright-star patching (`allsky` + `hipparcos`).
    /// Instant (<5 ms) when binary caches already exist on disk!
    pub fn ensure_bright_patch_loaded(&mut self) {
        if self.bright_patch_requested {
            return;
        }
        self.bright_patch_requested = true;
        self.request_job("allsky", CatalogJobKind::AllSkyBright);
        self.request_job("hipparcos", CatalogJobKind::HipparcosBright);
    }

    /// Ensure the default real Gaia DR3 + Hipparcos 3D base datasets are loaded from disk cache or streamed.
    pub fn ensure_default_loaded(&mut self) {
        if self.initialized {
            return;
        }
        self.initialized = true;
        self.bright_patch_requested = true;
        self.request_job("allsky", CatalogJobKind::AllSkyBright);
        self.request_job("hipparcos", CatalogJobKind::HipparcosBright);
        self.prepare_backend();
    }

    /// Open what only the current backend needs.
    fn prepare_backend(&mut self) {
        let is_ready = self.dr4.open.is_some() || self.dr4.opening.is_some();
        if self.cache_backend == CacheBackend3D::Dr4 && !is_ready {
            self.open_dr4();
        }
    }

    /// Open the DR4 stars in the background. If they have no index yet, it is made first, which takes a few
    /// seconds for each billion stars.
    fn open_dr4(&mut self) {
        self.open_dr4_files(None);
    }

    /// Open the usual files, or those for views without dust, which have to have this many stars. Until that
    /// is done, the stars that are shown stay.
    fn open_dr4_files(&mut self, dust_free: Option<u64>) {
        // Frozen stars would never be replaced by the new ones.
        self.settings.freeze_selection = false;
        // What is still missing for the old view is no longer worth a download.
        if let Some(downloads) = self.dr4.downloads() {
            downloads.set_wanted(&[]);
        }
        self.dr4.opens_dust_free = dust_free.is_some();
        let progress = Arc::new(AtomicU64::new(0));
        self.dr4.opening = Some(progress.clone());
        self.dr4.error = None;
        self.dr4.attempt += 1;
        self.dr4.online.store(self.is_online(), Ordering::SeqCst);
        let online = self.dr4.online.clone();
        let cur_source = self.dr4.source.clone();
        let known_catalog = self.dr4.catalog.clone();
        let preferred_release = self.dr4.wanted_release.clone().or(self.dr4.active_release.clone());
        let attempt = self.dr4.attempt;
        let (cache_dir, tx) = (self.cache_dir.clone(), self.dr4.tx.clone());
        let ctx = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let outcome = match dust_free {
                None => {
                    if let Some(cat) = known_catalog {
                        let open = OpenDr4::open(&cur_source, &cache_dir, &progress, online, ctx.clone())
                            .map(Some)
                            .map_err(|e| format!("{e:#}"));
                        Dr4OpenOutcome {
                            catalog: Some(cat),
                            active_release: preferred_release,
                            resolved_source: cur_source,
                            open,
                        }
                    } else {
                        let found = match &cur_source {
                            // Local folder: cheap stat for `catalog.json` first (even if root also has `dust/`).
                            Dr4Source::Folder(_) => Dr4Catalog::load(&cur_source, false, &cache_dir),
                            // A server can have one next to the files of the usual version. The map works without it.
                            _ => Ok(Dr4Catalog::load(&cur_source, online.load(Ordering::SeqCst), &cache_dir).unwrap_or_default()),
                        };
                        match found {
                            Ok(catalog) => {
                                let id = catalog.as_ref().map(|c| c.pick_release_id(preferred_release.as_deref()).to_string());
                                let resolved = catalog.as_ref().and_then(|c| c.resolve(&cur_source, id.as_deref()?));
                                let resolved = resolved.unwrap_or(cur_source);
                                let open = OpenDr4::open(&resolved, &cache_dir, &progress, online, ctx.clone())
                                    .map(Some)
                                    .map_err(|e| format!("{e:#}"));
                                Dr4OpenOutcome { catalog, active_release: id, resolved_source: resolved, open }
                            }
                            Err(e) => Dr4OpenOutcome {
                                catalog: None,
                                active_release: None,
                                resolved_source: cur_source,
                                open: Err(format!("{e:#}")),
                            },
                        }
                    }
                }
                Some(stars) => {
                    let open = OpenDr4::open_dust_free(&cur_source, stars, &cache_dir, online, ctx.clone())
                        .map_err(|e| format!("{e:#}"));
                    Dr4OpenOutcome {
                        catalog: known_catalog,
                        active_release: preferred_release,
                        resolved_source: cur_source,
                        open,
                    }
                }
            };
            let _ = tx.send((attempt, outcome));
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
    }

    /// Read stars from the download for perfect views, which is complete now.
    pub fn use_all_stars(&self) {
        if let Some(downloads) = self.dr4.downloads() {
            downloads.use_all_stars(&self.cache_dir);
        }
    }

    /// For benchmarks and checks: wait until the index of the DR4 stars is read.
    pub fn wait_for_dr4(&mut self) {
        while self.dr4.opening.is_some() {
            std::thread::sleep(Duration::from_millis(5));
            self.poll_background(0.0);
        }
    }

    /// Read DR4 from somewhere else, or open the same place again.
    pub fn set_dr4_source(&mut self, source: Dr4Source) {
        self.dr4.root_source = source.clone();
        self.dr4.source = source;
        self.dr4.catalog = None;
        self.dr4.active_release = None;
        self.dr4.prev_release = None;
        self.dr4.open = None;
        self.dr4.lacks_dust_free = false;
        self.rebuild_base_stars();
        self.open_dr4();
    }

    /// Show the version of the stars with this name, as soon as it is known whether there is one.
    pub fn choose_dr4_release(&mut self, id: &str) {
        if self.dr4.catalog.is_some() {
            self.select_dr4_release(id);
        } else if !id.is_empty() {
            self.dr4.wanted_release = Some(id.to_string());
        }
    }

    /// Switch to another release inside the currently loaded `catalog.json`, keeping the previous
    /// release visible until the new chunks load.
    pub fn select_dr4_release(&mut self, id: &str) {
        if self.dr4.active_release.as_deref() == Some(id) {
            return;
        }
        let Some(resolved) = self
            .dr4
            .catalog
            .as_ref()
            .and_then(|c| c.resolve(&self.dr4.root_source, id))
        else {
            return;
        };
        self.dr4.prev_release = self.dr4.active_release.clone();
        self.dr4.active_release = Some(id.to_string());
        self.dr4.source = resolved;
        self.dr4.lacks_dust_free = false;
        self.dr4.has_old_pinned_star = true;
        self.open_dr4();
    }

    /// Quick A/B swap between the current release and the previous (or default/latest) release.
    pub fn swap_dr4_release(&mut self) {
        if let Some(id) = self.dr4.swap_candidate().map(|r| r.id.clone()) {
            self.select_dr4_release(&id);
        }
    }

    /// Fly the 3D camera to a 3/4 side view along a Galactic direction `(l_deg, b_deg)`,
    /// so radial distance differences along the cone are immediately visible.
    pub fn fly_to_galactic_region(&mut self, l_deg: f64, b_deg: f64, now: f64) {
        let l = l_deg.to_radians();
        let b = b_deg.to_radians();
        let (sl, cl) = l.sin_cos();
        let (sb, cb) = b.sin_cos();
        let dir = Vec3::new(cb * cl, cb * sl, sb);
        let target = dir.scale(2_500.0);
        self.animation = Some(Camera3DAnimation::new(
            &self.camera,
            target,
            4_500.0,
            l - 0.85,
            0.22,
            now,
            1.0,
        ));
    }

    pub fn set_dr4_distances(&mut self, distances: Dr4Distances) {
        if self.dr4.distances != distances {
            self.dr4.distances = distances;
            self.rebuild_base_stars();
        }
    }

    pub fn set_without_dust(&mut self, without_dust: bool) {
        if self.dr4.wants_no_dust != without_dust {
            self.dr4.wants_no_dust = without_dust;
            // Look again each time whether there are files for it.
            self.dr4.lacks_dust_free = false;
            if self.dr4.open.is_some() {
                self.dr4.error = None;
            }
            self.follow_dust_choice();
        }
    }

    /// Open the files that suit the user's choice, or use it at once if they are open.
    fn follow_dust_choice(&mut self) {
        let Some(open) = self.dr4.open.as_ref().filter(|open| open.index.knows_dust()) else {
            return;
        };
        let dust_free = self.dr4.wants_no_dust && !self.dr4.lacks_dust_free;
        if open.index.is_dust_free() != dust_free {
            if self.dr4.opening.is_none() || self.dr4.opens_dust_free != dust_free {
                let stars = open.index.num_stars(Dr4Distances::All);
                self.open_dr4_files(dust_free.then_some(stars));
            }
            return;
        }
        if self.dr4.opening.take().is_some() {
            // The user has changed their mind.
            self.dr4.attempt += 1;
            self.stream_epoch += 1;
        }
        if self.dr4.without_dust != self.dr4.wants_no_dust {
            self.dr4.without_dust = self.dr4.wants_no_dust;
            self.dr4.has_old_pinned_star = true;
            self.rebuild_stars_later();
        }
    }

    /// Load all stars again, and show the old ones until that is done.
    fn rebuild_stars_later(&mut self) {
        let bricks = std::mem::take(&mut self.bricks);
        self.rebuild_base_stars();
        self.bricks = bricks.start_over();
        self.dr4.old_stars_until = None;
    }

    fn drop_old_stars(&mut self, now: f64) {
        if self.bricks.has_old() {
            let until = *self.dr4.old_stars_until.get_or_insert(now + MAX_SWITCH_S);
            let is_complete = self.disk_loads_pending == 0 && self.dr4.unloaded_visible.is_empty();
            if is_complete || now >= until {
                self.bricks.drop_old();
            } else {
                self.repaint_after(until - now + 0.01);
            }
        }
    }

    pub fn retry_failed(&mut self) {
        self.failed_messages.clear();
        self.hpx_failed_until.clear();
        self.initialized = false;
        self.ensure_default_loaded();
    }

    /// Switch between the releases of Gaia.
    pub fn set_cache_backend(&mut self, backend: CacheBackend3D) {
        if self.cache_backend == backend {
            return;
        }
        self.cache_backend = backend;
        self.last_cam_sig.0 = f64::NAN;
        if self.initialized {
            self.prepare_backend();
        }
        self.rebuild_base_stars();
        if let Some(ctx) = &self.egui_ctx {
            ctx.request_repaint();
        }
    }

    /// Boxes or cubes on disk for the current backend.
    pub fn disk_cached_cells_count(&self) -> usize {
        match self.cache_backend {
            CacheBackend3D::Dr3 => self.box_index.len(),
            CacheBackend3D::Dr4 => match self.dr4.downloads() {
                Some(downloads) => downloads.num_downloaded(),
                None => self.dr4.open.as_ref().map_or(0, |o| o.index.num_leaves()),
            },
        }
    }

    pub fn active_ram_loaded_count(&self) -> usize {
        self.bricks.brick_count(self.cache_backend)
    }

    pub fn ram_loaded_per_tier(&self) -> [usize; NUM_DR4_TIERS as usize] {
        self.bricks.bricks_per_tier(self.cache_backend)
    }

    /// Every star in memory that belongs to the current view mode: base catalogs plus loaded chunks.
    #[cfg(test)]
    pub fn loaded_stars(&self) -> impl Iterator<Item = &Star3D> {
        self.stars
            .stars
            .iter()
            .chain(self.bricks.bricks(self.cache_backend).flat_map(|b| b.stars.iter()))
    }

    pub fn loaded_star_count(&self) -> usize {
        self.stars.stars.len() + self.bricks.star_count(self.cache_backend)
    }

    /// Loaded stars that pass the user's cutoff settings, recounted only when either changes.
    pub fn count_stars_in_cutoff(&mut self) -> usize {
        let settings = &self.settings;
        let pivot = self.camera.target;
        let sig = CutoffSignature {
            epoch: self.stream_epoch,
            backend: self.cache_backend,
            max_plx_rel_err_pct: settings.max_plx_rel_err_pct,
            dist_cutoff: settings
                .use_dist_cutoff
                .then_some((settings.min_dist_pc, settings.max_dist_pc)),
            focus: settings
                .use_focus_cutoff
                .then_some((settings.focus_radius_pc, [pivot.x, pivot.y, pivot.z])),
        };
        if let Some((_, count)) = self.cutoff_count.filter(|(s, _)| *s == sig) {
            return count;
        }
        let unrestricted = sig.dist_cutoff.is_none()
            && sig.focus.is_none()
            && settings.plx_err_limit_pct().is_none();
        let count = if unrestricted {
            self.loaded_star_count()
        } else {
            use rayon::prelude::*;
            let count_in = |stars: &[Star3D]| {
                stars.iter().filter(|s| settings.star_passes_cutoff(s, pivot)).count()
            };
            let bricks: Vec<_> = self
                .bricks
                .bricks(self.cache_backend)
                .filter(|b| b.may_pass_cutoff(settings, pivot))
                .collect();
            count_in(&self.stars.stars) + bricks.par_iter().map(|b| count_in(&b.stars)).sum::<usize>()
        };
        self.cutoff_count = Some((sig, count));
        count
    }

    pub fn active_unloaded_count(&self) -> usize {
        match self.cache_backend {
            CacheBackend3D::Dr3 => self.direct_hpx_unloaded_visible.len(),
            CacheBackend3D::Dr4 => self.dr4.unloaded_visible.len(),
        }
    }

    pub fn active_streaming_unloaded_count(&self) -> usize {
        match self.cache_backend {
            CacheBackend3D::Dr3 => self
                .direct_hpx_unloaded_visible
                .iter()
                .filter(|(_, inf)| *inf)
                .count(),
            CacheBackend3D::Dr4 => {
                self.dr4.unloaded_visible.iter().filter(|(_, inf)| *inf).count()
            }
        }
    }

    pub fn active_queue_len(&self) -> usize {
        match self.cache_backend {
            CacheBackend3D::Dr3 => self.hpx_queue.len(),
            CacheBackend3D::Dr4 if !self.is_online() => 0,
            CacheBackend3D::Dr4 => self.dr4.downloads().map_or(0, |d| d.counts().1),
        }
    }

    /// Active network fetch jobs currently running for the selected backend.
    pub fn active_tiered_jobs_count(&self) -> usize {
        match self.cache_backend {
            CacheBackend3D::Dr3 => self.hpx_jobs_in_flight.len(),
            CacheBackend3D::Dr4 => self.dr4.downloads().map_or(0, |d| d.counts().0),
        }
    }

    /// Total cubes/chunks covered by all in-flight jobs of the selected backend.
    pub fn in_flight_leaf_cells(&self) -> usize {
        match self.cache_backend {
            CacheBackend3D::Dr3 => self.hpx_jobs_in_flight.len(),
            CacheBackend3D::Dr4 => self.active_streaming_unloaded_count(),
        }
    }

    /// Whether the current settings allow to download stars.
    fn is_online(&self) -> bool {
        !self.offline_mode
    }

    /// Desktop enforces `fps_limit` via frame pacing in `src/app.rs`, so no viewport hold is needed.
    #[inline]
    pub fn begin_viewport_frame(&mut self, _ctx: &egui::Context, _rect: egui::Rect, _now: f64) -> Option<Camera3D> {
        None
    }

    #[inline]
    pub fn end_viewport_frame(&mut self, _ctx: &egui::Context, _held: Option<Camera3D>, _now: f64) {}

    pub fn set_offline_mode(&mut self, offline: bool) {
        self.offline_mode = offline;
        self.dr4.online.store(self.is_online(), Ordering::SeqCst);
        if offline {
            self.hpx_queue.clear();
        }
    }

    fn launch_fetch(&mut self, job: BoxJob) {
        if self.offline_mode {
            return;
        }
        self.hpx_jobs_in_flight.insert(job);
        self.failed_messages.remove(&job.display_label());
        let cache_dir = self.cache_dir.clone();
        let tx = self.hpx_tx.clone();
        let ctx = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send((job, fetch_boxes(&cache_dir, job)));
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
    }

    fn repaint_after(&self, seconds: f64) {
        if let Some(ctx) = &self.egui_ctx {
            ctx.request_repaint_after(Duration::from_secs_f64(seconds.max(0.0)));
        }
    }

    /// Track camera motion. Returns true while the camera is moving, when no new queries start.
    fn note_camera_motion(&mut self, now: f64) -> bool {
        let c = &self.camera;
        let sig = (c.target.x, c.target.y, c.target.z, c.distance, c.yaw, c.pitch);
        let last = self.last_cam_sig;
        let moved = last.0.is_nan()
            || (sig.0 - last.0).abs() > 0.25
            || (sig.1 - last.1).abs() > 0.25
            || (sig.2 - last.2).abs() > 0.25
            || (sig.3 - last.3).abs() > 0.25
            || (sig.4 - last.4).abs() > 0.005
            || (sig.5 - last.5).abs() > 0.005;
        if moved || self.animation.is_some() {
            self.last_cam_sig = sig;
            self.last_cam_move_time = now;
        }
        moved || self.animation.is_some()
    }

    /// Per-frame streaming for the selected cache backend: find the visible chunks that are not in
    /// memory, load the ones on disk in the background, and fetch the rest from ESA.
    pub fn update_visible_cell_streaming(&mut self, rect: egui::Rect, now: f64) {
        self.bricks.begin_frame();
        if !self.initialized {
            self.clear_visible_state();
            return;
        }
        // The switch for it is only there in the night sky.
        self.settings.freeze_selection &= self.settings.realistic_photometry;
        if self.settings.freeze_selection {
            if self.frozen_camera.is_none() {
                let view = self.camera.build_view(rect);
                let half_tan_x = (rect.width() as f64 * 0.5) / view.focal_px;
                let half_tan_y = (rect.height() as f64 * 0.5) / view.focal_px;
                self.frozen_camera = Some(FrozenCamera {
                    eye: view.eye,
                    forward: view.forward,
                    right: view.right,
                    up: view.up,
                    half_tan_x,
                    half_tan_y,
                    bricks_count: self.active_ram_loaded_count(),
                    stars_count: self.loaded_star_count(),
                });
            }
            return;
        } else if self.frozen_camera.take().is_some() {
            self.stream_epoch += 1;
        }
        let moving = self.note_camera_motion(now);
        let online = self.is_online();
        self.dr4.online.store(online, Ordering::SeqCst);
        if self.cache_backend == CacheBackend3D::Dr4 && online {
            self.reopen_dr4_if_needed(now);
        }
        let c = &self.camera;
        let s = &self.settings;
        let sig = StreamSignature {
            epoch: self.stream_epoch,
            backend: self.cache_backend,
            online,
            camera: c.numbers(),
            viewport: rect.size(),
            night: s.realistic_photometry,
            mag_limit: s.streaming_mag_limit(),
            dist_cutoff: s.use_dist_cutoff.then_some((s.min_dist_pc, s.max_dist_pc)),
            focus_radius: s.use_focus_cutoff.then_some(s.focus_radius_pc),
        };
        // What is shown stays until the files for another choice are open.
        let is_switching = sig.backend == CacheBackend3D::Dr4
            && self.dr4.open.is_some()
            && self.dr4.opening.is_some();
        if self.stream_sig != Some(sig) && !is_switching {
            self.stream_sig = Some(sig);
            self.clear_visible_state();
            let view = self.camera.build_view(rect);
            match self.cache_backend {
                CacheBackend3D::Dr3 => self.refresh_direct_hpx(&view, sig.mag_limit),
                CacheBackend3D::Dr4 => self.refresh_dr4(&view, sig.mag_limit),
            }
            self.bricks.evict_beyond(MAX_STARS_IN_RAM);
        }
        if !is_switching {
            self.drop_old_stars(now);
        }
        if !online {
            self.hpx_queue.clear();
            return;
        }
        if self.hpx_queue.is_empty() {
            return;
        }
        // Wait until the camera rests, so flying past something does not queue queries for it.
        const SETTLE_S: f64 = 0.35;
        let idle_s = now - self.last_cam_move_time;
        if moving || idle_s < SETTLE_S {
            self.repaint_after(SETTLE_S - idle_s + 0.01);
            return;
        }
        self.launch_queued_fetches(now);
    }

    fn clear_visible_state(&mut self) {
        self.hpx_queue.clear();
        self.direct_hpx_unloaded_visible.clear();
        self.dr4.unloaded_visible.clear();
        self.disk_loads_pending = 0;
    }

    fn launch_queued_fetches(&mut self, now: f64) {
        // Besides the executing queries, some download and some stand by for the next free slot.
        let max_jobs = 2 * execution_slots();
        let mut next_retry = f64::INFINITY;
        let mut launched = false;
        for job in self.hpx_queue.clone() {
            if self.hpx_jobs_in_flight.len() >= max_jobs {
                break;
            }
            if self.hpx_jobs_in_flight.iter().any(|j| j.patch == job.patch) {
                continue;
            }
            if let Some(&until) = self.hpx_failed_until.get(&job.patch).filter(|&&u| now < u) {
                next_retry = next_retry.min(until);
                continue;
            }
            self.hpx_queue.retain(|&q| q != job);
            self.launch_fetch(job);
            launched = true;
        }
        if launched {
            // Re-list next frame, to show the new jobs' chunks as downloading.
            self.stream_epoch += 1;
            self.repaint_after(0.0);
        } else if next_retry.is_finite() {
            self.repaint_after(next_retry - now + 0.01);
        }
    }

    /// Hand the visible on-disk chunks to the background loader, most important first.
    fn request_loads(&mut self, loads: Vec<LoadRequest>, total: usize) {
        self.disk_loads_pending = total;
        self.loader.set_wanted(loads);
    }

    /// Cubes of the DR4 stars to load for a view, most important first. The first number says how important.
    pub fn dr4_cubes_in_view(&self, view: &View3D, vis_lim: f64) -> Vec<(f64, Dr4Cube)> {
        let Some(open) = &self.dr4.open else {
            return Vec::new();
        };
        let (settings, pivot) = (&self.settings, self.camera.target);
        let extra = if settings.realistic_photometry { 0.0 } else { NEARBY_EXTRA_MAG as f64 };
        let shown = view.frustum_of(view.rect.expand(SPRITE_PAD));
        let keep = |aabb| {
            let (near, far) = distance_range(aabb, Vec3::new(0.0, 0.0, 0.0));
            (!settings.use_dist_cutoff
                || (far >= settings.min_dist_pc as f64 && near <= settings.max_dist_pc as f64))
                && (!settings.use_focus_cutoff
                    || distance_range(aabb, pivot).0 <= settings.focus_radius_pc as f64)
        };
        let mut ranked = Vec::new();
        let limits = (vis_lim, vis_lim + extra);
        let (distances, without_dust) = (self.dr4.distances, self.dr4.is_without_dust());
        let found = |app_mag, cube, aabb| {
            let ((x0, x1), (y0, y1), (z0, z1)): crate::dr4_store::Aabb = aabb;
            let center = Vec3::new(x0 + x1, y0 + y1, z0 + z1).scale(0.5);
            ranked.push((app_mag + view_penalty(view, center), cube));
        };
        open.index.visible(view.eye, &shown, distances, without_dust, limits, keep, found);
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        ranked
    }

    /// A server may have been out of reach, or may have other files now.
    fn reopen_dr4_if_needed(&mut self, now: f64) {
        if self.dr4.opening.is_some() || !matches!(self.dr4.source, Dr4Source::Server(_)) {
            return;
        }
        if self.dr4.downloads().is_some_and(Downloads::has_other_version) {
            self.dr4.open = None;
            self.dr4.lacks_dust_free = false;
            self.rebuild_base_stars();
        }
        if self.dr4.open.is_none() {
            if now >= self.dr4.retry_at {
                self.open_dr4();
            } else {
                self.repaint_after(self.dr4.retry_at - now + 0.01);
            }
        } else if now >= self.dr4.retry_at {
            // Opening the files for the user's choice may have failed.
            self.follow_dust_choice();
        } else if self.dr4.wants_no_dust() != self.dr4.is_without_dust() {
            self.repaint_after(self.dr4.retry_at - now + 0.01);
        }
    }

    fn refresh_dr4(&mut self, view: &View3D, vis_lim: f64) {
        let Some(open) = self.dr4.open.clone() else {
            return;
        };
        let mut ranked = self.dr4_cubes_in_view(view, vis_lim);
        ranked.retain(|(_, cube)| !self.bricks.touch(&BrickKey::Dr4(*cube)));
        if let Some(downloads) = open.reader.downloads() {
            let mut missing = Vec::new();
            ranked.retain(|&(_, cube)| {
                let has = downloads.has(cube);
                if !has {
                    missing.push(cube);
                }
                has
            });
            let in_flight = downloads.set_wanted(&missing);
            self.dr4.unloaded_visible = missing.into_iter().zip(in_flight).collect();
        }
        let pending = ranked.len();
        let (distances, without_dust) = (self.dr4.distances, self.dr4.is_without_dust());
        let loads = ranked.into_iter().take(MAX_LOAD_REQUESTS).map(|(_, cube)| LoadRequest {
            key: BrickKey::Dr4(cube),
            source: BrickSource::Dr4 { dr4: open.clone(), distances, without_dust },
        });
        let loads = loads.collect();
        self.request_loads(loads, pending);
    }

    fn is_box_in_flight(&self, key: BoxKey) -> bool {
        self.hpx_jobs_in_flight.iter().any(|job| job.covers(key))
    }

    fn refresh_direct_hpx(&mut self, view: &View3D, vis_lim: f64) {
        let mut loads = Vec::new();
        let mut pending = 0;
        let mut missing = Vec::new();
        for (_, key) in self.rank_visible_boxes(view, vis_lim) {
            if !self.box_index.contains(key) {
                missing.push((key, self.is_box_in_flight(key)));
                continue;
            }
            pending += 1;
            if loads.len() < MAX_LOAD_REQUESTS {
                loads.push(LoadRequest {
                    key: BrickKey::Box(key),
                    source: BrickSource::File(key.path(&self.cache_dir)),
                });
            }
        }
        self.request_loads(loads, pending);
        let wanted: Vec<BoxKey> =
            missing.iter().filter(|(_, in_flight)| !in_flight).map(|(key, _)| *key).collect();
        self.hpx_queue = plan_box_jobs(&wanted);
        self.direct_hpx_unloaded_visible = missing;
    }

    /// Top-down hierarchical HEALPix frustum traversal returning every visible, magnitude-relevant
    /// box that is not in memory yet, most important first. Boxes already in memory are marked as seen.
    fn rank_visible_boxes(&mut self, view: &View3D, vis_lim: f64) -> Vec<(f64, BoxKey)> {
        let eye = view.eye;
        let pivot = self.camera.target;
        let r_eye = eye.norm();
        let r_piv = pivot.norm();
        let (min_d, max_d) = if self.settings.use_dist_cutoff {
            (self.settings.min_dist_pc as f64, self.settings.max_dist_pc as f64)
        } else {
            (0.0, f64::INFINITY)
        };
        let use_focus = self.settings.use_focus_cutoff;
        let focus_r = self.settings.focus_radius_pc as f64;

        // Sprites of stars just outside the picture reach into it.
        let shown = view.frustum_of(view.rect.expand(SPRITE_PAD));
        let nearby_lim = if self.settings.realistic_photometry {
            vis_lim
        } else {
            vis_lim + NEARBY_EXTRA_MAG as f64
        };

        let mut ranked: Vec<(f64, BoxKey)> = Vec::new();
        let mut stack: Vec<BoxKey> = Vec::with_capacity(64);
        for tier in 0..NUM_BOX_TIERS {
            for shell in 0..NUM_BOX_SHELLS {
                let vis_lim = if shell < NEARBY_SHELLS { nearby_lim } else { vis_lim };
                let phys_r = match box_tier(tier).mg_lo {
                    Some(m_lo) => 10.0_f64.powf((vis_lim - m_lo + 5.0) / 5.0),
                    None => f64::INFINITY,
                };
                if phys_r < 0.05 {
                    continue;
                }
                let root = BoxKey { tier, shell, order: 0, ipix: 0, part: 0 };
                let Some((d_near, d_far)) = root.radial_bounds() else {
                    continue;
                };
                if d_far < min_d || d_near > max_d {
                    continue;
                }
                let radial_gap = (r_eye - r_eye.clamp(d_near, d_far)).abs();
                if radial_gap > phys_r {
                    continue;
                }
                if use_focus && (r_piv - r_piv.clamp(d_near, d_far)).abs() > focus_r {
                    continue;
                }
                // Shell-level exact G >= 8.2 brightness bound (instantly skips every shell at Earth 0.0 EV!)
                let d_shell_min = radial_gap.max(0.05);
                let max_d_sun_shell = d_far.min(d_shell_min + r_eye).max(d_shell_min);
                let shell_m_g82 =
                    (BASE_CATALOG_G as f64) + 5.0 * (d_shell_min / max_d_sun_shell).log10();
                if shell_m_g82 >= vis_lim {
                    continue;
                }

                let patches = if root.covers_whole_sky() { 1 } else { 12 };
                stack.extend((0..patches).map(|ipix| BoxKey { ipix, ..root }));
                while let Some(node) = stack.pop() {
                    let frustum = self
                        .frustums
                        .entry(node)
                        .or_insert_with(|| HpxFrustum3D::from_box(node));
                    let Some(frustum) = frustum else {
                        continue;
                    };
                    if !shown.touches(frustum.aabb)
                        || (use_focus && frustum.min_dist_to_point(pivot) > focus_r)
                    {
                        continue;
                    }
                    let m_brightest = frustum.brightest_possible_app_mag_from(eye);
                    if m_brightest >= vis_lim {
                        continue;
                    }
                    let rank = m_brightest + view_penalty(view, frustum.center_pc());
                    if !self.box_index.contains(node) && self.box_index.must_descend(node) {
                        stack.extend(node.children());
                    } else if !self.bricks.touch(&BrickKey::Box(node)) {
                        ranked.push((rank, node));
                    }
                }
            }
        }
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        ranked
    }

    fn request_job(&mut self, key: &str, job: CatalogJobKind) {
        if self.datasets.contains_key(key) || self.loading_keys.contains(key) {
            return;
        }
        // Fast synchronous load if binary cache already exists on disk!
        let cache_path = self.cache_dir.join(job.cache_filename());
        if cache_path.exists() {
            if let Ok(stars) = load_stars_cache(&cache_path) {
                if !stars.is_empty() {
                    self.datasets.insert(key.to_string(), stars);
                    self.rebuild_base_stars();
                    return;
                }
            }
        }
        if self.offline_mode {
            return;
        }

        // Otherwise fetch asynchronously from IRSA/ESA Gaia DR3 TAP
        self.loading_keys.insert(key.to_string());
        self.failed_messages.remove(key);
        let key_s = key.to_string();
        let label = job.display_label();
        let cache_dir = self.cache_dir.clone();
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let res = fetch_or_load_gaia3d_job(&cache_dir, &job).map_err(|e| e.to_string());
            let _ = tx.send(FetchResult {
                key: key_s,
                label,
                result: res,
            });
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
    }

    pub fn poll_background(&mut self, now: f64) -> bool {
        let mut changed = false;
        while let Ok(msg) = self.rx.try_recv() {
            self.loading_keys.remove(&msg.key);
            match msg.result {
                Ok(stars) => {
                    self.failed_messages.remove(&msg.key);
                    self.datasets.insert(msg.key, stars);
                    changed = true;
                }
                Err(e) => {
                    self.failed_messages
                        .insert(msg.key, format!("{}: {}", msg.label, e));
                }
            }
        }
        while let Ok((job, result)) = self.hpx_rx.try_recv() {
            self.hpx_jobs_in_flight.remove(&job);
            self.stream_epoch += 1;
            for key in result.boxes {
                self.box_index.insert(key);
            }
            let lbl = job.display_label();
            match result.error {
                None => {
                    self.failed_messages.remove(&lbl);
                }
                Some(e) => {
                    self.hpx_failed_until.insert(job.patch, now + 45.0);
                    self.failed_messages.insert(lbl.clone(), format!("{}: {}", lbl, e));
                }
            }
        }
        if self.cache_backend == CacheBackend3D::Dr4 && self.dr4.open.is_some() {
            let places = crate::star_names::places_of(self.dr4.release(), self.dr4.recipe());
            crate::star_names::show_built_in_places(places);
        }
        if let Some(id) = self.dr4.wanted_release.take_if(|_| self.dr4.catalog.is_some()) {
            self.select_dr4_release(&id);
        }
        while let Ok((attempt, outcome)) = self.dr4.rx.try_recv() {
            if attempt != self.dr4.attempt {
                continue;
            }
            self.dr4.opening = None;
            self.dr4.catalog = outcome.catalog;
            self.dr4.active_release = outcome.active_release;
            self.dr4.source = outcome.resolved_source;
            match outcome.open {
                Ok(Some(open)) => {
                    let without_dust = open.index.is_dust_free();
                    self.dr4.has_old_pinned_star |= self.dr4.without_dust != without_dust;
                    self.dr4.without_dust = without_dust;
                    if self.dr4.open.replace(Arc::new(open)).is_some() {
                        self.rebuild_stars_later();
                    } else {
                        changed = true;
                    }
                    self.follow_dust_choice();
                }
                Ok(None) => {
                    self.dr4.lacks_dust_free = true;
                    self.follow_dust_choice();
                }
                Err(e) => {
                    self.dr4.error = Some(e);
                    // The stars that are shown stay, but may not be complete.
                    self.stream_epoch += 1;
                    // While paused, the reason is known. Then try as soon as downloads go on.
                    self.dr4.retry_at = if self.is_online() { now + DR4_RETRY_S } else { now };
                }
            }
        }
        if self.dr4.downloads().is_some_and(Downloads::take_changed) {
            self.stream_epoch += 1;
        }
        for loaded in self.loader.finished() {
            self.stream_epoch += 1;
            match loaded.bricks {
                Ok(bricks) => {
                    match loaded.key {
                        // A larger box fetched in the meantime already contains these stars.
                        BrickKey::Box(k) if !self.box_index.is_largest(k) => continue,
                        BrickKey::Box(k) => self.bricks.remove_boxes_within(k),
                        BrickKey::Dr4(_) => {}
                    }
                    if let Some(pinned) = self.selected_star.as_mut().filter(|_| self.dr4.has_old_pinned_star) {
                        let mut stars = bricks.iter().flat_map(|b| &b.stars);
                        if let Some(now) = stars.find(|s| s.catalog_id == pinned.catalog_id && s.layer != LAYER_REPLACED) {
                            *pinned = *now;
                            self.dr4.has_old_pinned_star = false;
                        }
                    }
                    self.bricks.insert(loaded.key, bricks);
                }
                // Asking again and again would not help.
                // They are downloaded again.
                Err(LoadError::Dr4(_)) if self.dr4.downloads().is_some() => {}
                Err(LoadError::Dr4(e)) => {
                    self.dr4.open = None;
                    self.dr4.error = Some(e);
                }
                Err(LoadError::File(unreadable)) => self.forget_cache_file(&unreadable),
            }
        }
        if changed {
            self.rebuild_base_stars();
        }
        changed
    }

    /// Drop an unreadable cache file from the index, so its data is fetched again.
    fn forget_cache_file(&mut self, path: &Path) {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return;
        };
        if let Some(key) = BoxKey::from_filename(name) {
            self.box_index.remove(key);
        }
    }

    /// Rebuild the deduplicated base star list from `datasets`. Spatial chunks reload afterwards,
    /// because the stars they must leave out have changed.
    pub fn rebuild_base_stars(&mut self) {
        let has_allsky = self.datasets.contains_key("allsky");
        let mut flat = Vec::new();
        let mut seen_gaia_ids: HashSet<u64> = HashSet::new();

        // All-Sky (G < 8.2) for the boxes of DR3, which leave these stars out. DR4 comes with all stars.
        let uses_allsky = self.cache_backend == CacheBackend3D::Dr3;
        if let Some(v) = self.datasets.get("allsky").filter(|_| uses_allsky) {
            for &s in v {
                if s.catalog_id == 0 || seen_gaia_ids.insert(s.catalog_id) {
                    flat.push(s);
                }
            }
        }
        self.loader.reset(BaseStars {
            gaia_ids: seen_gaia_ids,
            has_all_brighter_than: (has_allsky && uses_allsky).then_some(BASE_CATALOG_G),
        });
        self.bricks.clear();
        self.stream_epoch += 1;

        // The bright stars of DR4 come with the program.
        if self.cache_backend == CacheBackend3D::Dr4 {
            let bright = crate::bright_stars::stars(self.dr4.without_dust);
            flat.extend(bright);
            if let Some(pinned) = self.selected_star.as_mut().filter(|_| self.dr4.has_old_pinned_star) {
                if let Some(now) = bright.iter().find(|s| s.catalog_id == pinned.catalog_id) {
                    *pinned = *now;
                    self.dr4.has_old_pinned_star = false;
                }
            }
        }
        // DR3 lacks bright stars, which come from Hipparcos, or from a short list while that loads. The 2D map shows DR3 with
        // every backend.
        let from_hipparcos = self.datasets.get("hipparcos").or_else(|| self.datasets.get("curated"));
        // The unit vectors and magnitudes of the bright stars that DR3 has, in strips along the Galactic Z axis.
        let strip = |uz: f32| (((uz + 1.0) * 90.0).floor() as isize).clamp(0, 180) as usize;
        let mut strips: Vec<Vec<(Vec3, f32)>> = vec![Vec::new(); 181];
        for s in self.datasets.get("allsky").into_iter().flatten() {
            if (s.g_mag as f64) < hipparcos::BRIGHT_G && s.dist_pc > 0.05 {
                let u = s.pos().normalize();
                strips[strip(u.z as f32)].push((u, s.g_mag));
            }
        }
        // The cosine of such a small angle would be lost in single precision.
        let max_chord = (hipparcos::MATCH_DEG as f64).to_radians();
        let mut missing_2d = Vec::new();
        for hs in from_hipparcos.into_iter().flatten().filter(|s| s.dist_pc > 0.05 && s.g_mag < hipparcos::ALONE_V) {
            let u = hs.pos().normalize();
            let bin = strip(u.z as f32);
            let mut near = strips[bin.saturating_sub(1)..=(bin + 1).min(180)].iter().flatten();
            if near.any(|&(v, g)| hipparcos::could_be_same(g, hs.g_mag) && v.sub(u).norm() <= max_chord) {
                continue;
            }
            missing_2d.push(BrightStar2D { icrs_unit: galactic_to_icrs(u).normalize(), v_mag: hs.g_mag, color_rgb: hs.color_rgb });
            if uses_allsky {
                flat.push(*hs);
            }
        }

        // Draw fainter patched stars first, brightest stars (Sirius, Canopus, etc.) on top in 2D
        missing_2d.sort_by(|a, b| {
            b.v_mag
                .partial_cmp(&a.v_mag)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        self.hipparcos_patched_count = missing_2d.len();
        self.missing_bright_2d = missing_2d;
        self.stars = Arc::new(StarBrick::new(flat));
    }

}
} // desktop!

/// Flights and presets, the same on the desktop and on the web.
impl Gaia3DState {
    /// Keep the lines of constellations and the landmarks for stars at the stars that are shown.
    pub fn follow_stars(&mut self) {
        let dr4 = [0, crate::star_names::places_changed() as u64, crate::star_names::num_loaded() as u64];
        #[cfg(not(target_arch = "wasm32"))]
        let now = if self.cache_backend == CacheBackend3D::Dr4 { dr4 } else { [1, self.stars.id, 0] };
        #[cfg(target_arch = "wasm32")]
        let now = dr4;
        if self.followed_stars == Some(now) {
            return;
        }
        self.followed_stars = Some(now);
        #[cfg(not(target_arch = "wasm32"))]
        if now[0] == 1 {
            let stars = self.stars.clone();
            let stars = stars.stars.iter().map(|s| (s.pos(), s.g_mag));
            return crate::constellations::follow_stars(&mut self.constellations, &mut self.landmarks, stars);
        }
        let stars = crate::star_names::bright_and_named().into_iter();
        crate::constellations::follow_stars(&mut self.constellations, &mut self.landmarks, stars);
    }

    pub fn fly_to_landmark(&mut self, idx: usize, now: f64) {
        if let Some(lm) = self.landmarks.get(idx).cloned() {
            self.selected_landmark = Some(idx);
            let pos = lm.pos_pc();
            #[cfg(target_arch = "wasm32")]
            if self.sky.active {
                let radius = (lm.dist_pc > 0.0).then(|| lm.radius_pc / lm.dist_pc);
                let distance = (!lm.kind.is_in_sky()).then_some(lm.dist_pc);
                if lm.dist_pc > 0.0 {
                    self.sky.look_at(&self.camera, pos, distance, radius, now);
                }
                return;
            }
            if lm.kind.is_in_sky() {
                let eye = self.camera.eye();
                let is_right = crate::places::is_seen_right(&lm, &crate::places::facts()[idx], eye);
                self.look_from(if is_right { eye } else { Vec3::new(0.0, 0.0, 0.0) }, pos.normalize(), now);
                return;
            }
            let dist = lm.ideal_cam_distance();
            // Choose a graceful angled 3/4 view looking slightly down on the Galactic plane
            let yaw = if lm.id == "solar_system" {
                -0.78
            } else {
                // Position camera slightly sunward & to the side so you see depth + Solar System direction
                pos.y.atan2(pos.x) - 0.55
            };
            self.animation = Some(Camera3DAnimation::with_context(&self.camera, pos, dist, yaw, 0.38, now));
        }
    }

    /// Look in a direction, from Earth or a place elsewhere.
    pub fn look_from(&mut self, eye: Vec3, direction: Vec3, now: f64) {
        // In the Solar System, the camera keeps turning around the Sun.
        let (target, distance) = if eye.norm() < 1.0 {
            let distance = if self.camera.distance < 1.0 { self.camera.distance } else { EARTH_VIEW_PC };
            (Vec3::new(0.0, 0.0, 0.0), distance)
        } else {
            (eye.add(direction.scale(self.camera.distance)), self.camera.distance)
        };
        let (yaw, pitch) = (direction.y.atan2(direction.x), -direction.z.clamp(-1.0, 1.0).asin());
        self.animation = Some(Camera3DAnimation::new(&self.camera, target, distance, yaw, pitch, now, 1.05));
    }

    /// Solar System & Local Neighborhood — full Data Viz 3D star map centered on the Sun (no hard distance wall).
    pub fn apply_preset_solar_neighborhood(&mut self, now: f64) {
        if let Some(sun_idx) = self.landmarks.iter().position(|l| l.id == "solar_system") {
            self.selected_landmark = Some(sun_idx);
        }
        self.animation = Some(Camera3DAnimation::new(
            &self.camera,
            Vec3::new(0.0, 0.0, 0.0),
            240.0,
            -0.78,
            0.42,
            now,
            1.0,
        ));
        self.settings.realistic_photometry = false;
        self.settings.show_constellations = false;
        self.settings.show_galactic_grid = true;
        self.settings.show_landmarks = true;
        self.settings.use_dist_cutoff = false;
        self.settings.min_dist_pc = 0.0;
        self.settings.max_dist_pc = 500.0;
        self.settings.use_focus_cutoff = false;
    }

    /// View from Earth — placed at the Solar System (0.02 pc) with Realistic Night-Sky
    /// linear HDR photometry (+3 EV) and a clean unobstructed sky (toggle constellations with `[K]`).
    pub fn apply_preset_view_from_earth(&mut self, now: f64) {
        self.selected_landmark = None;
        self.animation = Some(Camera3DAnimation::new(
            &self.camera,
            Vec3::new(0.0, 0.0, 0.0),
            0.02,
            -0.07,
            0.08,
            now,
            1.0,
        ));
        self.settings.realistic_photometry = true;
        self.settings.exposure_ev = 3.0;
        self.settings.night_glow_strength = 1.0;
        self.settings.show_constellations = false;
        self.settings.show_galactic_grid = false;
        self.settings.show_landmarks = false;
        self.settings.use_dist_cutoff = false;
        self.settings.min_dist_pc = 0.0;
        self.settings.max_dist_pc = 5000.0;
        self.settings.use_focus_cutoff = false;
    }

    /// What the 3D map shows at first: the night sky from Earth, without flying there.
    pub fn start_on_earth(&mut self) {
        self.apply_preset_view_from_earth(0.0);
        if let Some(flight) = self.animation.take() {
            flight.apply(&mut self.camera, f64::INFINITY);
        }
    }

    /// Hide everything but the surroundings of the place in the middle of the view, or show it again.
    pub fn toggle_isolation(&mut self) {
        let s = &mut self.settings;
        s.use_focus_cutoff = !s.use_focus_cutoff;
        if !s.use_focus_cutoff {
            return;
        }
        s.use_dist_cutoff = false;
        let place = self.selected_landmark.map(|i| &self.landmarks[i]).filter(|l| {
            !l.kind.is_in_sky() && l.pos_pc().sub(self.camera.target).norm() < l.radius_pc.max(1.0)
        });
        // Clusters have stars far from their middle too.
        let radius = place.map_or(0.0, |l| 3.3 * l.radius_pc).max(0.3 * self.camera.distance);
        s.focus_radius_pc = (radius as f32).clamp(5.0, 600.0);
    }

    /// Build a crisp procedural 64x64 radial star PSF sprite texture once (shared by 3D & 2D bright patch).
    pub fn ensure_star_sprite(&mut self, ctx: &egui::Context) -> egui::TextureId {
        let tex = self.star_sprite.get_or_insert_with(|| {
            ctx.load_texture("gaia3d_star_psf", star_sprite_image(), egui::TextureOptions::LINEAR)
        });
        tex.id()
    }
}

/// Crisp procedural 64x64 radial star PSF: white and tintable, with smooth alpha.
pub fn star_sprite_image() -> egui::ColorImage {
    let n = 64usize;
    let mut pixels = vec![egui::Color32::TRANSPARENT; n * n];
    let half = (n as f32 - 1.0) * 0.5;
    for y in 0..n {
        for x in 0..n {
            let dx = (x as f32 - half) / half;
            let dy = (y as f32 - half) / half;
            let r2 = dx * dx + dy * dy;
            if r2 >= 1.0 {
                continue;
            }
            // Hot Airy-like core + soft Gaussian halo
            let core = (-r2 * 16.0).exp();
            let halo = (-r2 * 3.8).exp() * 0.42;
            let falloff = (1.0 - r2).powi(2);
            let intensity = ((core + halo) * falloff).clamp(0.0, 1.0);
            let a = (intensity * 255.0).round() as u8;
            // White tintable sprite with smooth alpha
            let v = (intensity.powf(0.55) * 255.0).round() as u8;
            pixels[y * n + x] = egui::Color32::from_rgba_unmultiplied(v, v, v, a);
        }
    }
    egui::ColorImage { size: [n, n], pixels }
}

// =========================================================================
// 3D GAIA STAR MAP RENDERER (60 FPS BATCHED QUAD MESH + CLEAN LANDMARKS)
// =========================================================================

/// Fast deterministic SplitMix64 hash -> two independent standard normal N(0, 1) draws via Box-Muller.
#[inline]
#[cfg(test)]
fn deterministic_gaussian_pair(index: u64, seed: u64) -> (f32, f32) {
    #[inline]
    fn splitmix64(mut x: u64) -> u64 {
        x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^ (x >> 31)
    }
    let h1 = splitmix64(index.wrapping_mul(0xD1B5_4A32_D192_ED03) ^ seed);
    let h2 = splitmix64(h1 ^ seed.wrapping_mul(0x94D0_49BB_1331_11EB));
    // Map to (0, 1) strictly away from 0 to avoid ln(0)
    let u1 = (((h1 >> 11) as f64 + 0.5) / ((1u64 << 53) as f64)).clamp(1e-12, 1.0 - 1e-12);
    let u2 = ((h2 >> 11) as f64) / ((1u64 << 53) as f64);
    let r = (-2.0 * u1.ln()).sqrt();
    let theta = 2.0 * PI * u2;
    ((r * theta.cos()) as f32, (r * theta.sin()) as f32)
}

/// Compute a 3D transverse displacement perpendicular to the Solar System -> Star radial vector,
/// using two independent Gaussian draws scaled by the star's 1σ radial parallax uncertainty.
#[inline]
#[cfg(test)]
pub fn transverse_jitter_offset(star: &Star3D, star_idx: usize, seed: u64, scale: f32) -> (f32, f32, f32) {
    if scale <= 0.0 || star.plx_err_mas <= 1e-6 || star.dist_pc <= 0.05 {
        return (0.0, 0.0, 0.0);
    }
    let (d_near, d_far) = star.dist_bounds_sigma(1.0);
    let sigma_r = 0.5 * (d_far - d_near) * scale;
    if sigma_r <= 1e-6 {
        return (0.0, 0.0, 0.0);
    }
    let inv_d = 1.0 / star.dist_pc;
    let rx = star.x * inv_d;
    let ry = star.y * inv_d;
    let rz = star.z * inv_d;

    // Orthonormal tangent basis (t1, t2) strictly perpendicular to radial unit vector r
    let (t1x, t1y, t1z) = if rz.abs() < 0.9 {
        // r x (0, 0, 1) = (ry, -rx, 0)
        let n = (ry * ry + rx * rx).sqrt().max(1e-6);
        (ry / n, -rx / n, 0.0)
    } else {
        // r x (1, 0, 0) = (0, rz, -ry)
        let n = (rz * rz + ry * ry).sqrt().max(1e-6);
        (0.0, rz / n, -ry / n)
    };
    // t2 = r x t1 (already unit length)
    let t2x = ry * t1z - rz * t1y;
    let t2y = rz * t1x - rx * t1z;
    let t2z = rx * t1y - ry * t1x;

    let (g1, g2) = deterministic_gaussian_pair(star_idx as u64, seed);
    let a = g1 * sigma_r;
    let b = g2 * sigma_r;
    (
        t1x * a + t2x * b,
        t1y * a + t2y * b,
        t1z * a + t2z * b,
    )
}

pub fn render_gaia_3d_viewport(
    ctx: &egui::Context,
    painter: &egui::Painter,
    rect: egui::Rect,
    state: &mut Gaia3DState,
    hover_pos: Option<egui::Pos2>,
) -> Gaia3DFrameStats {
    state.follow_stars();
    let mut stats = Gaia3DFrameStats {
        stars_total: state.loaded_star_count(),
        ..Default::default()
    };

    let cp = painter.with_clip_rect(rect);
    let view = state.camera.build_view(rect);
    let pivot = state.camera.target;

    let realistic = state.settings.realistic_photometry;
    let err_sigma = state.settings.error_bar_sigma;

    // In Realistic Night-Sky mode, render the exact linear f32 HDR starfield FIRST as the base sky,
    // then layer crisp HiDPI vectors (grid, constellations, error bars, landmarks, HUD) cleanly on top!
    let mut best_hover: Option<StarHit> = if realistic {
        render_night_sky(ctx, &cp, &view, state, hover_pos, &mut stats)
    } else {
        state.prev_view = None;
        painter.rect_filled(rect, 0.0, egui::Color32::from_rgb(5, 7, 13));
        None
    };

    #[cfg(target_arch = "wasm32")]
    if state.sky.is_shown() {
        // They are only right from the Sun. So while the camera flies there, they load, but for the view that it will have.
        let goal = state.sky.arriving_at().map(|c| (c.build_view(rect), c));
        let (view, camera) = goal.as_ref().map_or((&view, &state.camera), |(view, camera)| (view, *camera));
        state.sky.seen = crate::sky::draw::pictures(&cp, view, camera, &state.sky, &mut state.pictures);
        // During flights, no place stays where it is.
        if state.sky.is_moving() {
            state.sky.seen.waiting.clear();
        }
        let (mode, opacity) = (state.settings.missing_viz_mode, state.settings.missing_viz_opacity);
        crate::sky::draw::missing(&cp, &mut state.sky, mode, opacity, ctx.input(|i| i.time));
    }

    // 1. Subtle Galactic Plane (Z=0) reference rings & distance cutoff shell
    if state.settings.show_galactic_grid {
        draw_galactic_grid(&cp, &view, &state.settings);
    }
    if state.settings.show_cutoff_rings {
        draw_cutoff_shell_rings(&cp, &view, &state.settings, pivot);
    }
    // 1b. Optional 3D Constellation Stick Figures (respects distance cutoff; stretches into true 3D depth!)
    if state.settings.show_constellations && !state.settings.use_focus_cutoff {
        // The labels of landmarks name them too.
        draw_3d_constellations(&cp, &view, &state.constellations, &state.settings, !state.settings.show_landmarks);
    } else if let Some(landmark) = state.selected_landmark.map(|i| &state.landmarks[i]) {
        // The figure of the one that somebody went to.
        let is_it = |c: &&Constellation| landmark.kind == Landmark3DKind::Constellation && c.name == landmark.name;
        if let Some(c) = state.constellations.iter().find(is_it).filter(|_| state.settings.show_hud) {
            draw_3d_constellations(&cp, &view, std::slice::from_ref(c), &state.settings, false);
        }
    }

    // 2. How the place that somebody went to lies to the Sun. From Earth, that line has no length.
    if let Some(place) = state.selected_landmark.map(|i| &state.landmarks[i]).filter(|_| state.settings.show_hud) {
        if !place.kind.is_in_sky() && view.eye.norm() > 0.05 * place.dist_pc && place.dist_pc > 0.0 {
            draw_line_from_sun(&cp, &view, place.pos_pc(), place.kind.color());
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if state.cache_backend == CacheBackend3D::Dr4 && state.dr4.show_coverage_bounds {
        if let Some(entry) = state.dr4.active_release_entry() {
            let regions = entry.coverage.highlighted_regions();
            if !regions.is_empty() {
                draw_dr4_coverage_bounds(&cp, &view, regions, entry.coverage.is_partial());
            }
        }
    }

    // 3. Data-Viz star sprites, or radial error bars on top of the realistic sky.
    if realistic {
        draw_realistic_error_bars(&cp, &view, state);
        #[cfg(not(target_arch = "wasm32"))]
        if state.settings.debug_haze_blocks {
            draw_haze_debug_grid(&cp, &view, state, hover_pos);
        }
    } else {
        best_hover = render_star_sprites(ctx, &cp, &view, state, hover_pos, &mut stats);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(fc) = state.frozen_camera {
        draw_frozen_camera_overlay(&cp, &view, state, fc);
    }

    // 3b. Honest missing-data visualization inside unloaded visible cubes
    // (None / Translucent Hatched Cubes / Whole Cube '?' / Visible Parts '?' / Soft Fog of War).
    stats.unloaded_blocks_visible = state.active_unloaded_count();
    if state.settings.missing_viz_mode != MissingDataVizMode::Off
        && stats.unloaded_blocks_visible > 0
    {
        draw_unloaded_block_placeholders(ctx, &cp, &view, state, pivot);
    }
    stats.data_end_marks = crate::data_end::draw(&cp, &view, state);

    // 4. Clean, non-noisy 3D landmarks (Solar System, M7, major nearby clusters)
    // Without them, only the one that somebody went to.
    let is_selected = state.selected_landmark.is_some_and(|i| state.landmarks[i].kind != Landmark3DKind::SolarSystem);
    if state.settings.show_landmarks || state.visit.is_some() || (is_selected && state.settings.show_hud) {
        draw_3d_landmarks(&cp, &view, state, hover_pos, &mut stats);
    }
    #[cfg(target_arch = "wasm32")]
    if state.settings.show_hud {
        crate::sky::draw::marks(&cp, &view, &mut state.sky, hover_pos);
    }

    // 5. Highlight pinned star (gold reticle) & hovered star (cyan reticle + radial error bar)
    if let Some(sel) = state.selected_star {
        if let Some((sx, sy, _)) = view.project_f32(sel.x, sel.y, sel.z) {
            let gold = egui::Color32::from_rgba_unmultiplied(255, 214, 96, 225);
            cp.circle_stroke(egui::pos2(sx, sy), 9.5, egui::Stroke::new(1.3_f32, gold));
        }
    }
    if let Some(StarHit { star: st, offset: (ox, oy, oz), .. }) = best_hover {
        stats.hovered_star = Some(st);
        if state.settings.error_bar_mode != ErrorBarMode::Off && st.plx_err_mas > 1e-6 && st.dist_pc > 0.05 {
            let (d_near, d_far) = st.dist_bounds_sigma(err_sigma);
            let s_near = d_near / st.dist_pc;
            let s_far = d_far / st.dist_pc;
            if let (Some((nx, ny, _)), Some((fx, fy, _))) = (
                view.project_f32(st.x * s_near + ox, st.y * s_near + oy, st.z * s_near + oz),
                view.project_f32(st.x * s_far + ox, st.y * s_far + oy, st.z * s_far + oz),
            ) {
                let p_near = egui::pos2(nx, ny);
                let p_far = egui::pos2(fx, fy);
                let bar_col = egui::Color32::from_rgba_unmultiplied(125, 232, 255, 225);
                cp.line_segment([p_near, p_far], egui::Stroke::new(1.6_f32, bar_col));
                let dir = p_far - p_near;
                let len = dir.length();
                if len > 2.0 {
                    let perp = egui::vec2(-dir.y / len, dir.x / len) * 4.0;
                    cp.line_segment([p_near - perp, p_near + perp], egui::Stroke::new(1.3_f32, bar_col));
                    cp.line_segment([p_far - perp, p_far + perp], egui::Stroke::new(1.3_f32, bar_col));
                }
            }
        }
        if let Some((sx, sy, _)) = view.project_f32(st.x + ox, st.y + oy, st.z + oz) {
            cp.circle_stroke(
                egui::pos2(sx, sy),
                7.5,
                egui::Stroke::new(1.1_f32, egui::Color32::from_rgba_unmultiplied(180, 230, 255, 190)),
            );
        }
    }

    // 6. Subtle top-left HUD badge (Active cutoff summary + 3D controls hint)
    if state.settings.show_hud {
        draw_3d_hud(&cp, rect, state, &stats);
    }

    stats
}

fn draw_3d_ring(
    painter: &egui::Painter,
    view: &View3D,
    center: Vec3,
    radius: f64,
    segments: usize,
    stroke: egui::Stroke,
    plane_xz: bool,
) {
    let mut prev: Option<Vec3> = None;
    for i in 0..=segments {
        let a = (i as f64 / segments as f64) * 2.0 * PI;
        let p = if plane_xz {
            Vec3::new(
                center.x + radius * a.cos(),
                center.y,
                center.z + radius * a.sin(),
            )
        } else {
            Vec3::new(
                center.x + radius * a.cos(),
                center.y + radius * a.sin(),
                center.z,
            )
        };
        if let Some(p0) = prev {
            if let Some((s0, s1)) = view.project_segment(p0, p) {
                painter.line_segment([s0, s1], stroke);
            }
        }
        prev = Some(p);
    }
}

fn draw_3d_constellations(
    painter: &egui::Painter,
    view: &View3D,
    constellations: &[Constellation],
    settings: &Gaia3DSettings,
    with_names: bool,
) {
    let line_stroke = egui::Stroke::new(
        0.95_f32,
        egui::Color32::from_rgba_unmultiplied(115, 168, 240, 62),
    );
    let label_col = egui::Color32::from_rgba_unmultiplied(135, 182, 242, 125);
    let mut placed_labels: Vec<egui::Rect> = Vec::new();
    let use_cutoff = settings.use_dist_cutoff;
    let min_d = settings.min_dist_pc as f64;
    let max_d = settings.max_dist_pc as f64;

    for c in constellations {
        let mut edges_drawn = 0usize;
        for &(a, b) in c.edges {
            let (sa, sb) = (c.places[a], c.places[b]);
            // Only draw segments whose anchor stars pass the active heliocentric distance slice (when enabled)
            if use_cutoff && [sa, sb].iter().any(|s| !(min_d..=max_d).contains(&s.norm())) {
                continue;
            }
            if let Some((pa, pb)) = view.project_segment(sa, sb) {
                painter.line_segment([pa, pb], line_stroke);
                edges_drawn += 1;
            }
        }
        if with_names && edges_drawn > 0 && placed_labels.len() < 12 {
            if let Some((pt, _)) = view.project(c.galactic_centroid_pc()) {
                if view.rect.shrink(18.0).contains(pt) {
                    let galley = painter.layout_no_wrap(
                        crate::i18n::t(c.name).to_uppercase(),
                        egui::FontId::proportional(9.5),
                        label_col,
                    );
                    let r = egui::Rect::from_center_size(pt, galley.size());
                    let pad = r.expand2(egui::vec2(14.0, 10.0));
                    if !placed_labels.iter().any(|p| p.intersects(pad)) {
                        painter.galley(r.min, galley, label_col);
                        placed_labels.push(r);
                    }
                }
            }
        }
    }
}

fn draw_galactic_grid(painter: &egui::Painter, view: &View3D, settings: &Gaia3DSettings) {
    let origin = Vec3::new(0.0, 0.0, 0.0);
    // When distance slicing is off, dynamically scale Galactic rings to match camera zoom out to Galactic Center!
    let max_r = if settings.use_dist_cutoff {
        (settings.max_dist_pc as f64).max(100.0)
    } else {
        (view.eye.norm() * 2.2).clamp(400.0, 10_000.0)
    };
    let candidates: &[f64] = &[25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0, 8178.0];
    let ring_stroke = egui::Stroke::new(0.85_f32, egui::Color32::from_rgba_unmultiplied(68, 94, 138, 48));
    for &r in candidates {
        if r > max_r * 1.05 || r < max_r * 0.06 {
            continue;
        }
        draw_3d_ring(painter, view, origin, r, 96, ring_stroke, false);
        // Subtle distance tick label on the +Y side of the ring
        if let Some((pt, _)) = view.project(Vec3::new(0.0, r, 0.0)) {
            if view.rect.contains(pt) {
                painter.text(
                    pt + egui::vec2(4.0, -2.0),
                    egui::Align2::LEFT_BOTTOM,
                    settings.format_dist(r),
                    egui::FontId::monospace(9.5),
                    egui::Color32::from_rgba_unmultiplied(110, 140, 185, 115),
                );
            }
        }
    }

    // Subtle Galactic +X (toward Galactic Center) & +Y (rotation) axes through the Solar System
    let axis_len = max_r.min(1200.0).max(120.0);
    if let (Some((p0, _)), Some((px, _))) = (
        view.project(Vec3::new(-axis_len * 0.35, 0.0, 0.0)),
        view.project(Vec3::new(axis_len, 0.0, 0.0)),
    ) {
        painter.line_segment(
            [p0, px],
            egui::Stroke::new(0.9_f32, egui::Color32::from_rgba_unmultiplied(255, 150, 115, 55)),
        );
        if view.rect.shrink(16.0).contains(px) {
            painter.text(
                px + egui::vec2(5.0, 0.0),
                egui::Align2::LEFT_CENTER,
                crate::i18n::t("→ Galactic Center (+X)"),
                egui::FontId::proportional(10.0),
                egui::Color32::from_rgba_unmultiplied(255, 165, 135, 130),
            );
        }
    }
    if let (Some((p0, _)), Some((py, _))) = (
        view.project(Vec3::new(0.0, -axis_len * 0.35, 0.0)),
        view.project(Vec3::new(0.0, axis_len * 0.75, 0.0)),
    ) {
        painter.line_segment(
            [p0, py],
            egui::Stroke::new(0.85_f32, egui::Color32::from_rgba_unmultiplied(95, 155, 225, 48)),
        );
    }
}

#[inline]
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e3779b97f4a7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}

/// Nearly all DR4 stars are brighter.
const DR4_FAINTEST_G: f32 = 21.0;

#[inline]
fn hash_unit_f64(seed: u64) -> f64 {
    ((splitmix64(seed) >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
}

/// Draws many `?` glyphs from a handful of pre-laid-out ones.
///
/// egui never frees the glyph atlas entries of a font size once it has been used, so drawing with
/// continuously varying sizes makes text slower and uses more memory for as long as the app runs.
/// Half-pixel steps look the same and need about 20 sizes in total.
#[derive(Default)]
struct QuestionMarkStamp {
    by_half_px: HashMap<u32, Arc<egui::Galley>>,
}

impl QuestionMarkStamp {
    fn draw(&mut self, painter: &egui::Painter, pos: egui::Pos2, font_px: f32, col: egui::Color32) {
        let half_px = (font_px * 2.0).round() as u32;
        let galley = self.by_half_px.entry(half_px).or_insert_with(|| {
            let font = egui::FontId::monospace(half_px as f32 * 0.5);
            painter.layout_no_wrap("?".to_string(), font, egui::Color32::PLACEHOLDER)
        });
        let rect = egui::Align2::CENTER_CENTER.anchor_size(pos, galley.size());
        painter.galley_with_override_text_color(rect.min, galley.clone(), col);
    }
}

/// A cube of DR4 that is not loaded, for all ways to mark it.
#[derive(Clone, Copy)]
struct UnloadedBox {
    bounds: ((f64, f64), (f64, f64), (f64, f64)),
    center: Vec3,
    sides: Vec3,
    seed: u64,
    abs_mag: (f32, f32),
    brightest_app_mag: f64,
    in_flight: bool,
}

fn collect_unloaded_boxes(state: &Gaia3DState, eye: Vec3) -> Vec<UnloadedBox> {
    let Some(open) = state.dr4.open.as_ref().filter(|_| state.cache_backend == CacheBackend3D::Dr4) else {
        return Vec::new();
    };
    let unloaded = state.dr4.unloaded_visible.iter();
    let boxes = unloaded.filter_map(|&(cube, in_flight)| {
        // The web version only has chunk files.
        #[cfg(not(target_arch = "wasm32"))]
        let open = &open.index;
        let (distances, without_dust) = (state.dr4.distances, state.dr4.is_without_dust());
        let (bounds, (brightest, faintest)) = open.extent(cube, distances, without_dust)?;
        let ((x0, x1), (y0, y1), (z0, z1)) = bounds;
        Some(UnloadedBox {
            bounds,
            center: Vec3::new(x0 + x1, y0 + y1, z0 + z1).scale(0.5),
            sides: Vec3::new(x1 - x0, y1 - y0, z1 - z0),
            seed: splitmix64(splitmix64(cube.first) ^ cube.level as u64),
            abs_mag: (brightest as f32, faintest as f32),
            brightest_app_mag: brightest + 5.0 * distance_range(bounds, eye).0.max(0.05).log10() - 5.0,
            in_flight,
        })
    });
    boxes.collect()
}

/// Dispatch unloaded-block missing-data visualization according to `settings.missing_viz_mode`
/// and the active `cache_backend` (curved spherical frustums for DR3, cubes for DR4).
fn draw_unloaded_block_placeholders(
    ctx: &egui::Context,
    painter: &egui::Painter,
    view: &View3D,
    state: &mut Gaia3DState,
    pivot: Vec3,
) {
    #[cfg(not(target_arch = "wasm32"))]
    if state.cache_backend == CacheBackend3D::Dr3 {
        match state.settings.missing_viz_mode {
            MissingDataVizMode::Off => {}
            MissingDataVizMode::TranslucentCubes => {
                draw_missing_curved_hpx_frustums(painter, view, state);
            }
            MissingDataVizMode::WholeCubeQuestionMarks => {
                draw_missing_curved_hpx_question_marks(painter, view, state, pivot, false);
            }
            MissingDataVizMode::VisiblePartsQuestionMarks => {
                draw_missing_curved_hpx_question_marks(painter, view, state, pivot, true);
            }
            MissingDataVizMode::FogOfWar => {
                draw_missing_curved_hpx_fog_of_war(ctx, painter, view, state, pivot);
            }
        }
        return;
    }
    match state.settings.missing_viz_mode {
        MissingDataVizMode::Off => {}
        MissingDataVizMode::TranslucentCubes => {
            draw_missing_translucent_cubes(painter, view, state);
        }
        MissingDataVizMode::WholeCubeQuestionMarks => {
            draw_missing_question_marks(painter, view, state, pivot, false);
        }
        MissingDataVizMode::VisiblePartsQuestionMarks => {
            draw_missing_question_marks(painter, view, state, pivot, true);
        }
        MissingDataVizMode::FogOfWar => {
            draw_missing_fog_of_war(ctx, painter, view, state, pivot);
        }
    }
}

desktop! {
#[inline]
fn box_seed(key: BoxKey) -> u64 {
    splitmix64(
        splitmix64(
            splitmix64(
                splitmix64(key.tier as u64)
                    ^ (key.shell as u64).wrapping_mul(0x517cc1b727220a95),
            ) ^ ((key.part as u64) << 8 | key.order as u64).wrapping_mul(0x9e3779b97f4a7c15),
        ) ^ key.ipix.wrapping_mul(0xbf58476d1ce4e5b9),
    )
}

/// The sky patch in which to put one of the marks in a box that is not downloaded.
fn patch_for_mark(key: BoxKey, random: u64) -> (u8, u64) {
    if key.covers_whole_sky() {
        (0, random % 12)
    } else {
        (key.order, key.ipix)
    }
}

/// Mode 1 for DR3: Translucent curved 3D spherical HEALPix frustums with curved
/// subdivided diamond caps, 4 radial edges, interior-wall flip, and guaranteed blue in-flight priority.
fn draw_missing_curved_hpx_frustums(
    painter: &egui::Painter,
    view: &View3D,
    state: &Gaia3DState,
) {
    const MAX_FRUSTUMS: usize = 160;
    let settings = &state.settings;
    let opacity_mult = settings.missing_viz_opacity.clamp(0.1, 2.5);
    let eye = view.eye;
    let realistic = settings.realistic_photometry;
    let vis_lim = if realistic {
        settings.limiting_mag() as f64 + 0.35
    } else {
        settings.viz_mag_limit as f64 + 0.60
    };

    // Guarantee every actively downloading (blue) frustum is kept inside MAX_FRUSTUMS!
    let mut items: Vec<(HpxFrustum3D, bool)> = state
        .direct_hpx_unloaded_visible
        .iter()
        .filter_map(|&(key, inf)| HpxFrustum3D::from_box(key).map(|f| (f, inf)))
        .flat_map(|(f, inf)| {
            let patches = if f.whole_sky { 0..12 } else { f.ipix..f.ipix + 1 };
            patches.map(move |ipix| (HpxFrustum3D { ipix, ..f }, inf))
        })
        .collect();
    items.sort_by_key(|(_, inf)| !*inf);
    let mut ordered: Vec<(f64, HpxFrustum3D, bool)> = items
        .into_iter()
        .take(MAX_FRUSTUMS)
        .map(|(f, inf)| (f.center_pc().sub(eye).norm(), f, inf))
        .collect();
    ordered.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

    for (_, f, is_in_flight) in ordered {
        let m_bright = f.brightest_possible_app_mag_from(eye);
        let mag_fade = ((vis_lim - m_bright) / 2.2).clamp(0.0, 1.0) as f32;
        let strength = (mag_fade * opacity_mult).clamp(0.0, 1.4);
        if strength <= 0.015 {
            continue;
        }
        let (r, g, b) = if is_in_flight {
            (96u8, 212u8, 255u8)
        } else {
            (255u8, 194u8, 96u8)
        };

        let sub: usize = if f.order <= 1 { 4 } else { 2 };
        let stride = sub + 1;
        let inv_sub = 1.0 / sub as f64;
        let mut grid_u = Vec::with_capacity(stride * stride);
        for ix in 0..=sub {
            let dx = ix as f64 * inv_sub;
            for iy in 0..=sub {
                let dy = iy as f64 * inv_sub;
                grid_u.push(hpx_dxdy_to_galactic(f.order, f.ipix, dx, dy));
            }
        }
        let at_u = |ix: usize, iy: usize| grid_u[ix * stride + iy];

        let eye_inside = f.contains_point(eye);
        let fill_a = (strength * 19.0).round().clamp(0.0, 48.0) as u8;
        let hatch_a = (strength * 34.0).round().clamp(0.0, 76.0) as u8;
        if fill_a > 0 {
            let fill_col = egui::Color32::from_rgba_unmultiplied(r, g, b, fill_a);
            let hatch_stroke = egui::Stroke::new(
                0.75_f32,
                egui::Color32::from_rgba_unmultiplied(r, g, b, hatch_a),
            );
            let draw_quad = |v0: Vec3, v1: Vec3, v2: Vec3, v3: Vec3, n_out: Vec3| {
                let fc = v0.add(v1).add(v2).add(v3).scale(0.25);
                let dot = fc.sub(eye).dot(n_out);
                if (!eye_inside && dot >= 0.0) || (eye_inside && dot <= 0.0) {
                    return;
                }
                if let (Some((p0, _)), Some((p1, _)), Some((p2, _)), Some((p3, _))) = (
                    view.project(v0),
                    view.project(v1),
                    view.project(v2),
                    view.project(v3),
                ) {
                    painter.add(egui::Shape::convex_polygon(
                        vec![p0, p1, p2, p3],
                        fill_col,
                        egui::Stroke::NONE,
                    ));
                    if hatch_a >= 8 && (p0 - p2).length_sq() > 260.0 {
                        painter.line_segment([p1, p3], hatch_stroke);
                    }
                }
            };

            // Inner & outer curved spherical diamond caps
            for ix in 0..sub {
                for iy in 0..sub {
                    let u00 = at_u(ix, iy);
                    let u10 = at_u(ix + 1, iy);
                    let u11 = at_u(ix + 1, iy + 1);
                    let u01 = at_u(ix, iy + 1);
                    let u_mid = u00.add(u10).add(u11).add(u01).normalize();
                    draw_quad(
                        u00.scale(f.d_near),
                        u10.scale(f.d_near),
                        u11.scale(f.d_near),
                        u01.scale(f.d_near),
                        u_mid.scale(-1.0),
                    );
                    draw_quad(
                        u00.scale(f.d_far),
                        u10.scale(f.d_far),
                        u11.scale(f.d_far),
                        u01.scale(f.d_far),
                        u_mid,
                    );
                }
            }

            // 4 ruled side walls subdivided along the curved diamond edges
            let draw_wall_strip = |u0: Vec3, u1: Vec3| {
                let mut n = u0.cross(u1);
                let u_mid = u0.add(u1).scale(0.5);
                if n.dot(u_mid.sub(f.u_center)) < 0.0 {
                    n = n.scale(-1.0);
                }
                draw_quad(
                    u0.scale(f.d_near),
                    u1.scale(f.d_near),
                    u1.scale(f.d_far),
                    u0.scale(f.d_far),
                    n,
                );
            };
            for i in 0..sub {
                draw_wall_strip(at_u(i, 0), at_u(i + 1, 0));
                draw_wall_strip(at_u(sub, i), at_u(sub, i + 1));
                draw_wall_strip(at_u(sub - i, sub), at_u(sub - i - 1, sub));
                draw_wall_strip(at_u(0, sub - i), at_u(0, sub - i - 1));
            }
        }

        // Crisp 3D curved wireframe edges (near-plane clipped!)
        let edge_a = (strength * 78.0).round().clamp(0.0, 155.0) as u8;
        if edge_a > 0 {
            let edge_stroke = egui::Stroke::new(
                0.85_f32,
                egui::Color32::from_rgba_unmultiplied(r, g, b, edge_a),
            );
            // 4 radial edges (d_near -> d_far)
            for &cu in &f.corners_u {
                if let Some((pa, pb)) =
                    view.project_segment(cu.scale(f.d_near), cu.scale(f.d_far))
                {
                    painter.line_segment([pa, pb], edge_stroke);
                }
            }
            // Subdivided curved perimeter arcs on both inner & outer spherical caps
            for &rad in &[f.d_near, f.d_far] {
                for i in 0..sub {
                    let segs = [
                        (at_u(i, 0), at_u(i + 1, 0)),
                        (at_u(sub, i), at_u(sub, i + 1)),
                        (at_u(sub - i, sub), at_u(sub - i - 1, sub)),
                        (at_u(0, sub - i), at_u(0, sub - i - 1)),
                    ];
                    for (u0, u1) in segs {
                        if let Some((pa, pb)) =
                            view.project_segment(u0.scale(rad), u1.scale(rad))
                        {
                            painter.line_segment([pa, pb], edge_stroke);
                        }
                    }
                }
            }
        }
    }
}

/// Modes 2 & 3 for DR3: Volume-uniform deterministic `?` glyphs sampled inside each
/// curved HEALPix brick `(dx, dy) ∈ [0, 1)²`, `d = (d_near³ + u_r (d_far³ - d_near³))^(1/3)`.
fn draw_missing_curved_hpx_question_marks(
    painter: &egui::Painter,
    view: &View3D,
    state: &Gaia3DState,
    pivot: Vec3,
    only_visible_parts: bool,
) {
    const MAX_GLYPHS: usize = 1800;

    let settings = &state.settings;
    let realistic = settings.realistic_photometry;
    let m_lim = settings.limiting_mag();
    let brightness = settings.brightness;
    let size_mult = settings.star_size;
    let opacity_mult = settings.missing_viz_opacity.clamp(0.1, 2.5);
    let min_d = settings.min_dist_pc;
    let max_d = settings.max_dist_pc;
    let use_focus = settings.use_focus_cutoff;
    let focus_r2 = settings.focus_radius_pc * settings.focus_radius_pc;
    let rect = view.rect.expand(12.0);

    let mut glyphs = QuestionMarkStamp::default();
    let mut drawn = 0usize;
    for &(hk, is_in_flight) in &state.direct_hpx_unloaded_visible {
        if drawn >= MAX_GLYPHS {
            break;
        }
        let Some((d_near, d_far)) = hk.radial_bounds() else {
            continue;
        };
        let d_near3 = d_near * d_near * d_near;
        let d_span3 = d_far * d_far * d_far - d_near3;
        let seed_base = box_seed(hk);
        let tier = box_tier(hk.tier);
        let sample_count = match (only_visible_parts, hk.order) {
            (true, 0) => 24usize,
            (true, 1) => 18usize,
            (true, _) => 14usize,
            (false, 0) => 10usize,
            (false, 1) => 8usize,
            (false, _) => 6usize,
        };

        for k in 0..sample_count {
            if drawn >= MAX_GLYPHS {
                break;
            }
            let s = splitmix64(seed_base ^ (k as u64).wrapping_mul(0x517cc1b727220a95));
            let dx = hash_unit_f64(s.wrapping_add(0x9e3779b97f4a7c15));
            let dy = hash_unit_f64(s.wrapping_add(0xbf58476d1ce4e5b9));
            let ur = hash_unit_f64(s.wrapping_add(0x94d049bb133111eb));

            let d_sun64 = (d_near3 + ur * d_span3).cbrt();
            let d_sun = d_sun64 as f32;
            if settings.use_dist_cutoff && (d_sun < min_d || d_sun > max_d) {
                continue;
            }
            let (order, ipix) = patch_for_mark(hk, s);
            let u = hpx_dxdy_to_galactic(order, ipix, dx, dy);
            let px = (u.x * d_sun64) as f32;
            let py = (u.y * d_sun64) as f32;
            let pz = (u.z * d_sun64) as f32;

            if use_focus {
                let fx = px - pivot.x as f32;
                let fy = py - pivot.y as f32;
                let fz = pz - pivot.z as f32;
                if fx * fx + fy * fy + fz * fz > focus_r2 {
                    continue;
                }
            }

            let Some((sx, sy, _)) = view.project_f32(px, py, pz) else {
                continue;
            };
            let pos = egui::pos2(sx, sy);
            if !rect.contains(pos) {
                continue;
            }

            let u_m = hash_unit_f64(s.wrapping_add(0x2545f4914f6cdd1d)) as f32;
            let dm_sun = 5.0 * d_sun.max(0.1).log10() - 5.0;
            let m_lo_from_g82 = BASE_CATALOG_G - dm_sun;
            let m_lo_eff = tier
                .mg_lo
                .map_or(m_lo_from_g82.max(-5.5), |lo| (lo as f32).max(m_lo_from_g82));
            let m_hi_eff = tier.mg_hi.unwrap_or(13.0) as f32;
            if m_hi_eff <= m_lo_eff + 0.01 {
                continue;
            }
            let sample_mg = m_lo_eff + (m_hi_eff - m_lo_eff) * u_m * u_m;
            let app_mag = view.app_mag(sample_mg, px, py, pz);

            let (font_px, alpha_u8) = if only_visible_parts {
                let cutoff = if realistic { m_lim } else { settings.viz_mag_limit };
                let excess = cutoff - app_mag;
                if excess <= 0.0 {
                    continue;
                }
                let vis_ramp = (excess / 1.8).clamp(0.0, 1.0);
                let a = ((1.0 - (-0.55 * excess).exp()) * vis_ramp * opacity_mult * 195.0)
                    .round()
                    .clamp(0.0, 225.0) as u8;
                let px_sz = (6.8 + 1.15 * excess * size_mult.sqrt()).clamp(6.8, 15.0);
                (px_sz, a)
            } else if realistic {
                let excess = (m_lim + 0.35) - app_mag;
                if excess <= 0.0 {
                    continue;
                }
                let a = ((1.0 - (-0.42 * excess).exp()) * opacity_mult * 215.0)
                    .round()
                    .clamp(0.0, 225.0) as u8;
                let px_sz = (7.5 + 1.35 * excess).clamp(7.5, 16.0);
                (px_sz, a)
            } else {
                let viz_lim = settings.viz_mag_limit;
                let vis_fade = ((viz_lim + 0.6 - app_mag) / 2.2).clamp(0.0, 1.0);
                if vis_fade <= 0.004 {
                    continue;
                }
                let lum = ((viz_lim + 0.5) - app_mag).clamp(0.2, 13.5);
                let a = (((0.18 + 0.085 * lum) * brightness).clamp(0.08, 0.85)
                    * vis_fade
                    * opacity_mult
                    * 255.0)
                    .round()
                    .clamp(0.0, 225.0) as u8;
                let px_sz = (7.2 + 0.72 * lum * size_mult).clamp(7.2, 15.5);
                (px_sz, a)
            };
            if alpha_u8 == 0 {
                continue;
            }

            let col = if is_in_flight {
                egui::Color32::from_rgba_unmultiplied(110, 215, 255, alpha_u8)
            } else {
                egui::Color32::from_rgba_unmultiplied(255, 198, 108, alpha_u8)
            };
            glyphs.draw(painter, pos, font_px, col);
            drawn += 1;
        }
    }
}

/// Mode 4 for DR3: Soft volumetric "Fog of War" mist puffs sampled volume-uniformly
/// inside each curved HEALPix brick, with puff radius scaled to the brick's local linear width.
fn draw_missing_curved_hpx_fog_of_war(
    ctx: &egui::Context,
    painter: &egui::Painter,
    view: &View3D,
    state: &mut Gaia3DState,
    pivot: Vec3,
) {
    const MAX_BRICKS: usize = 220;

    let sprite_id = state.ensure_star_sprite(ctx);
    let settings = &state.settings;
    let realistic = settings.realistic_photometry;
    let cutoff = if realistic {
        settings.limiting_mag() as f64 + 0.35
    } else {
        settings.viz_mag_limit as f64 + 0.60
    };
    let opacity_mult = settings.missing_viz_opacity.clamp(0.1, 2.5);
    let min_d = settings.min_dist_pc;
    let max_d = settings.max_dist_pc;
    let use_focus = settings.use_focus_cutoff;
    let focus_r2 = settings.focus_radius_pc * settings.focus_radius_pc;
    let eye = view.eye;
    let focal = view.focal_px as f32;
    let rect = view.rect.expand(160.0);

    let mut mesh = egui::Mesh::with_texture(sprite_id);
    for &(hk, is_in_flight) in state.direct_hpx_unloaded_visible.iter().take(MAX_BRICKS) {
        let Some(f) = HpxFrustum3D::from_box(hk) else {
            continue;
        };
        let mag_fade = ((cutoff - f.brightest_possible_app_mag_from(eye)) / 2.4)
            .clamp(0.0, 1.0) as f32;
        if mag_fade <= 0.01 {
            continue;
        }
        let d_near3 = f.d_near * f.d_near * f.d_near;
        let d_span3 = f.d_far * f.d_far * f.d_far - d_near3;
        let ang_w = f.angular_width_rad();
        let radial_w = f.d_far - f.d_near;
        let seed_base = box_seed(hk);
        let puffs = match f.order {
            0 => 6usize,
            1 => 5usize,
            _ => 4usize,
        };

        for k in 0..puffs {
            let s = splitmix64(seed_base ^ (k as u64).wrapping_mul(0x94d049bb133111eb));
            let dx = 0.12 + 0.76 * hash_unit_f64(s.wrapping_add(0x9e3779b97f4a7c15));
            let dy = 0.12 + 0.76 * hash_unit_f64(s.wrapping_add(0xbf58476d1ce4e5b9));
            let ur = 0.10 + 0.80 * hash_unit_f64(s.wrapping_add(0x94d049bb133111eb));

            let d_sun64 = (d_near3 + ur * d_span3).cbrt();
            let d_sun = d_sun64 as f32;
            if settings.use_dist_cutoff && (d_sun < min_d || d_sun > max_d) {
                continue;
            }
            let (order, ipix) = patch_for_mark(hk, s);
            let u = hpx_dxdy_to_galactic(order, ipix, dx, dy);
            let px = (u.x * d_sun64) as f32;
            let py = (u.y * d_sun64) as f32;
            let pz = (u.z * d_sun64) as f32;

            if use_focus {
                let fx = px - pivot.x as f32;
                let fy = py - pivot.y as f32;
                let fz = pz - pivot.z as f32;
                if fx * fx + fy * fy + fz * fz > focus_r2 {
                    continue;
                }
            }

            let Some((sx, sy, cz)) = view.project_f32(px, py, pz) else {
                continue;
            };
            if !rect.contains(egui::pos2(sx, sy)) {
                continue;
            }

            let local_w = radial_w.min(d_sun64 * ang_w);
            let rad = ((0.55 * local_w as f32) * focal / cz.max(5.0)).clamp(10.0, 150.0);
            let alpha = (mag_fade * opacity_mult * 34.0)
                .round()
                .clamp(0.0, 88.0) as u8;
            if alpha == 0 {
                continue;
            }
            let col = if is_in_flight {
                egui::Color32::from_rgba_unmultiplied(88, 205, 255, alpha)
            } else {
                egui::Color32::from_rgba_unmultiplied(255, 178, 82, alpha)
            };

            let base = mesh.vertices.len() as u32;
            mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(sx - rad, sy - rad),
                uv: egui::pos2(0.0, 0.0),
                color: col,
            });
            mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(sx + rad, sy - rad),
                uv: egui::pos2(1.0, 0.0),
                color: col,
            });
            mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(sx + rad, sy + rad),
                uv: egui::pos2(1.0, 1.0),
                color: col,
            });
            mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(sx - rad, sy + rad),
                uv: egui::pos2(0.0, 1.0),
                color: col,
            });
            mesh.indices
                .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
    if !mesh.indices.is_empty() {
        painter.add(egui::Shape::mesh(mesh));
    }
}

} // desktop!

/// Mode 1: Translucent 3D hatched/tinted cubes showing exact unloaded cube bounds.
fn draw_missing_translucent_cubes(
    painter: &egui::Painter,
    view: &View3D,
    state: &Gaia3DState,
) {
    const MAX_CUBES: usize = 160;
    let settings = &state.settings;
    let opacity_mult = settings.missing_viz_opacity.clamp(0.1, 2.5);
    let eye = view.eye;
    let realistic = settings.realistic_photometry;
    let vis_lim = if realistic {
        settings.limiting_mag() as f64 + 0.35
    } else {
        settings.viz_mag_limit as f64 + 0.60
    };

    let mut boxes = collect_unloaded_boxes(state, eye);
    // Guarantee every actively downloading (blue) cube is kept inside MAX_CUBES!
    boxes.sort_by_key(|b| !b.in_flight);
    let mut ordered: Vec<(f64, UnloadedBox)> = boxes
        .into_iter()
        .take(MAX_CUBES)
        .map(|b| (b.center.sub(eye).norm(), b))
        .collect();
    ordered.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

    // 12 edges connecting the 8 corners indexed by (dx | dy<<1 | dz<<2)
    const EDGES: [(usize, usize); 12] = [
        (0, 1), (2, 3), (4, 5), (6, 7),
        (0, 2), (1, 3), (4, 6), (5, 7),
        (0, 4), (1, 5), (2, 6), (3, 7),
    ];
    // 6 faces (4 corner indices in CCW order + outward normal)
    const FACES: [([usize; 4], [f64; 3]); 6] = [
        ([0, 2, 3, 1], [0.0, 0.0, -1.0]), // -Z
        ([4, 5, 7, 6], [0.0, 0.0, 1.0]),  // +Z
        ([0, 1, 5, 4], [0.0, -1.0, 0.0]), // -Y
        ([2, 6, 7, 3], [0.0, 1.0, 0.0]),  // +Y
        ([0, 4, 6, 2], [-1.0, 0.0, 0.0]), // -X
        ([1, 3, 7, 5], [1.0, 0.0, 0.0]),  // +X
    ];

    for (_, bx) in ordered {
        let mag_fade = ((vis_lim - bx.brightest_app_mag) / 2.2).clamp(0.0, 1.0) as f32;
        let strength = (mag_fade * opacity_mult).clamp(0.0, 1.4);
        if strength <= 0.015 {
            continue;
        }
        let is_in_flight = bx.in_flight;
        let ((x0, x1), (y0, y1), (z0, z1)) = bx.bounds;
        let corners_3d = [
            Vec3::new(x0, y0, z0),
            Vec3::new(x1, y0, z0),
            Vec3::new(x0, y1, z0),
            Vec3::new(x1, y1, z0),
            Vec3::new(x0, y0, z1),
            Vec3::new(x1, y0, z1),
            Vec3::new(x0, y1, z1),
            Vec3::new(x1, y1, z1),
        ];

        let (r, g, b) = if is_in_flight {
            (96u8, 212u8, 255u8)
        } else {
            (255u8, 194u8, 96u8)
        };

        let eye_inside = eye.x > x0
            && eye.x < x1
            && eye.y > y0
            && eye.y < y1
            && eye.z > z0
            && eye.z < z1;

        // Project all 8 corners for translucent faces + subtle diagonal hatch texture
        let proj_corners: [Option<egui::Pos2>; 8] = std::array::from_fn(|i| {
            view.project(corners_3d[i]).map(|(p, _)| p)
        });
        let fill_a = (strength * 19.0).round().clamp(0.0, 48.0) as u8;
        let hatch_a = (strength * 34.0).round().clamp(0.0, 76.0) as u8;
        if fill_a > 0 {
            let fill_col = egui::Color32::from_rgba_unmultiplied(r, g, b, fill_a);
            let hatch_stroke = egui::Stroke::new(
                0.75_f32,
                egui::Color32::from_rgba_unmultiplied(r, g, b, hatch_a),
            );
            for &(f_idx, n) in &FACES {
                let fc = Vec3::new(
                    0.25 * (corners_3d[f_idx[0]].x + corners_3d[f_idx[1]].x + corners_3d[f_idx[2]].x + corners_3d[f_idx[3]].x),
                    0.25 * (corners_3d[f_idx[0]].y + corners_3d[f_idx[1]].y + corners_3d[f_idx[2]].y + corners_3d[f_idx[3]].y),
                    0.25 * (corners_3d[f_idx[0]].z + corners_3d[f_idx[1]].z + corners_3d[f_idx[2]].z + corners_3d[f_idx[3]].z),
                );
                let to_face = fc.sub(eye);
                let dot = to_face.x * n[0] + to_face.y * n[1] + to_face.z * n[2];
                // Outside cube: draw front-facing faces (dot < 0). Inside cube: draw interior walls (dot > 0)!
                if (!eye_inside && dot >= 0.0) || (eye_inside && dot <= 0.0) {
                    continue;
                }
                if let (Some(p0), Some(p1), Some(p2), Some(p3)) = (
                    proj_corners[f_idx[0]],
                    proj_corners[f_idx[1]],
                    proj_corners[f_idx[2]],
                    proj_corners[f_idx[3]],
                ) {
                    painter.add(egui::Shape::convex_polygon(
                        vec![p0, p1, p2, p3],
                        fill_col,
                        egui::Stroke::NONE,
                    ));
                    // Subtle diagonal hatching texture across front faces
                    if hatch_a >= 8 && (p0 - p2).length_sq() > 220.0 {
                        let lerp = |a: egui::Pos2, b: egui::Pos2, t: f32| {
                            egui::pos2(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
                        };
                        painter.line_segment([lerp(p0, p1, 0.5), lerp(p0, p3, 0.5)], hatch_stroke);
                        painter.line_segment([p1, p3], hatch_stroke);
                        painter.line_segment([lerp(p1, p2, 0.5), lerp(p3, p2, 0.5)], hatch_stroke);
                    }
                }
            }
        }

        // Crisp 3D wireframe edges (clipped smoothly against camera near-plane!)
        let edge_a = (strength * 78.0).round().clamp(0.0, 155.0) as u8;
        if edge_a > 0 {
            let edge_stroke = egui::Stroke::new(
                0.85_f32,
                egui::Color32::from_rgba_unmultiplied(r, g, b, edge_a),
            );
            for &(a, b) in &EDGES {
                if let Some((pa, pb)) = view.project_segment(corners_3d[a], corners_3d[b]) {
                    painter.line_segment([pa, pb], edge_stroke);
                }
            }
        }
    }
}

/// Modes 2 & 3: Deterministic 3D `?` glyphs sampled inside each unloaded cube.
fn draw_missing_question_marks(
    painter: &egui::Painter,
    view: &View3D,
    state: &Gaia3DState,
    pivot: Vec3,
    only_visible_parts: bool,
) {
    const MAX_GLYPHS: usize = 1800;

    let settings = &state.settings;
    let realistic = settings.realistic_photometry;
    let m_lim = settings.limiting_mag();
    let brightness = settings.brightness;
    let size_mult = settings.star_size;
    let opacity_mult = settings.missing_viz_opacity.clamp(0.1, 2.5);
    let min_d = settings.min_dist_pc;
    let max_d = settings.max_dist_pc;
    let use_focus = settings.use_focus_cutoff;
    let focus_r2 = settings.focus_radius_pc * settings.focus_radius_pc;
    let eye = view.eye;
    let rect = view.rect.expand(12.0);
    let boxes = collect_unloaded_boxes(state, eye);

    let mut glyphs = QuestionMarkStamp::default();
    let mut drawn = 0usize;
    for bx in boxes {
        if drawn >= MAX_GLYPHS {
            break;
        }
        let is_in_flight = bx.in_flight;
        let sides = bx.sides;
        let ((x0, _), (y0, _), (z0, _)) = bx.bounds;

        let sample_count = if only_visible_parts { 14usize } else { 6usize };
        for k in 0..sample_count {
            if drawn >= MAX_GLYPHS {
                break;
            }
            let s = splitmix64(bx.seed ^ (k as u64).wrapping_mul(0x517cc1b727220a95));
            let ux = hash_unit_f64(s.wrapping_add(0x9e3779b97f4a7c15));
            let uy = hash_unit_f64(s.wrapping_add(0xbf58476d1ce4e5b9));
            let uz = hash_unit_f64(s.wrapping_add(0x94d049bb133111eb));
            let px64 = x0 + ux * sides.x;
            let py64 = y0 + uy * sides.y;
            let pz64 = z0 + uz * sides.z;
            let px = px64 as f32;
            let py = py64 as f32;
            let pz = pz64 as f32;

            let d_sun = (px * px + py * py + pz * pz).sqrt();
            if settings.use_dist_cutoff && (d_sun < min_d || d_sun > max_d) {
                continue;
            }
            if use_focus {
                let dx = px - pivot.x as f32;
                let dy = py - pivot.y as f32;
                let dz = pz - pivot.z as f32;
                if dx * dx + dy * dy + dz * dz > focus_r2 {
                    continue;
                }
            }

            let Some((sx, sy, _)) = view.project_f32(px, py, pz) else {
                continue;
            };
            let pos = egui::pos2(sx, sy);
            if !rect.contains(pos) {
                continue;
            }

            let u = hash_unit_f64(s.wrapping_add(0x2545f4914f6cdd1d)) as f32;
            let dm_sun = 5.0 * d_sun.max(0.1).log10() - 5.0;
            let (brightest, faintest) = (bx.abs_mag.0, bx.abs_mag.1.min(DR4_FAINTEST_G - dm_sun));
            if faintest <= brightest + 0.01 {
                continue;
            }
            let sample_mg = brightest + (faintest - brightest) * u * u;
            let app_mag = view.app_mag(sample_mg, px, py, pz);

            let (font_px, alpha_u8) = if only_visible_parts {
                let cutoff = if realistic { m_lim } else { settings.viz_mag_limit };
                let excess = cutoff - app_mag;
                if excess <= 0.0 {
                    continue;
                }
                let vis_ramp = (excess / 1.8).clamp(0.0, 1.0);
                let a = ((1.0 - (-0.55 * excess).exp()) * vis_ramp * opacity_mult * 195.0)
                    .round()
                    .clamp(0.0, 225.0) as u8;
                let px_sz = (6.8 + 1.15 * excess * size_mult.sqrt()).clamp(6.8, 15.0);
                (px_sz, a)
            } else if realistic {
                let excess = (m_lim + 0.35) - app_mag;
                if excess <= 0.0 {
                    continue;
                }
                let a = ((1.0 - (-0.42 * excess).exp()) * opacity_mult * 215.0)
                    .round()
                    .clamp(0.0, 225.0) as u8;
                let px_sz = (7.5 + 1.35 * excess).clamp(7.5, 16.0);
                (px_sz, a)
            } else {
                let viz_lim = settings.viz_mag_limit;
                let vis_fade = ((viz_lim + 0.6 - app_mag) / 2.2).clamp(0.0, 1.0);
                if vis_fade <= 0.004 {
                    continue;
                }
                let lum = ((viz_lim + 0.5) - app_mag).clamp(0.2, 13.5);
                let a = (((0.18 + 0.085 * lum) * brightness).clamp(0.08, 0.85)
                    * vis_fade
                    * opacity_mult
                    * 255.0)
                    .round()
                    .clamp(0.0, 225.0) as u8;
                let px_sz = (7.2 + 0.72 * lum * size_mult).clamp(7.2, 15.5);
                (px_sz, a)
            };
            if alpha_u8 == 0 {
                continue;
            }

            let col = if is_in_flight {
                egui::Color32::from_rgba_unmultiplied(110, 215, 255, alpha_u8)
            } else {
                egui::Color32::from_rgba_unmultiplied(255, 198, 108, alpha_u8)
            };
            glyphs.draw(painter, pos, font_px, col);
            drawn += 1;
        }
    }
}

/// Mode 4: Soft volumetric "Fog of War" mist clouds scaled to each unloaded cube's size.
fn draw_missing_fog_of_war(
    ctx: &egui::Context,
    painter: &egui::Painter,
    view: &View3D,
    state: &mut Gaia3DState,
    pivot: Vec3,
) {
    const PUFFS_PER_CELL: usize = 4;
    const MAX_CELLS: usize = 220;

    let sprite_id = state.ensure_star_sprite(ctx);
    let settings = &state.settings;
    let realistic = settings.realistic_photometry;
    let cutoff = if realistic {
        settings.limiting_mag() as f64 + 0.35
    } else {
        settings.viz_mag_limit as f64 + 0.60
    };
    let opacity_mult = settings.missing_viz_opacity.clamp(0.1, 2.5);
    let min_d = settings.min_dist_pc;
    let max_d = settings.max_dist_pc;
    let use_focus = settings.use_focus_cutoff;
    let focus_r2 = settings.focus_radius_pc * settings.focus_radius_pc;
    let eye = view.eye;
    let focal = view.focal_px as f32;
    let rect = view.rect.expand(160.0);
    let boxes = collect_unloaded_boxes(state, eye);

    let mut mesh = egui::Mesh::with_texture(sprite_id);
    for bx in boxes.into_iter().take(MAX_CELLS) {
        let is_in_flight = bx.in_flight;
        let sides = bx.sides;
        let mag_fade = ((cutoff - bx.brightest_app_mag) / 2.4).clamp(0.0, 1.0) as f32;
        if mag_fade <= 0.01 {
            continue;
        }
        let ((x0, _), (y0, _), (z0, _)) = bx.bounds;

        for k in 0..PUFFS_PER_CELL {
            let s = splitmix64(bx.seed ^ (k as u64).wrapping_mul(0x94d049bb133111eb));
            let ux = 0.12 + 0.76 * hash_unit_f64(s.wrapping_add(0x9e3779b97f4a7c15));
            let uy = 0.12 + 0.76 * hash_unit_f64(s.wrapping_add(0xbf58476d1ce4e5b9));
            let uz = 0.12 + 0.76 * hash_unit_f64(s.wrapping_add(0x94d049bb133111eb));
            let px64 = x0 + ux * sides.x;
            let py64 = y0 + uy * sides.y;
            let pz64 = z0 + uz * sides.z;
            let px = px64 as f32;
            let py = py64 as f32;
            let pz = pz64 as f32;

            let d_sun = (px * px + py * py + pz * pz).sqrt();
            if settings.use_dist_cutoff && (d_sun < min_d || d_sun > max_d) {
                continue;
            }
            if use_focus {
                let dx = px - pivot.x as f32;
                let dy = py - pivot.y as f32;
                let dz = pz - pivot.z as f32;
                if dx * dx + dy * dy + dz * dz > focus_r2 {
                    continue;
                }
            }

            let Some((sx, sy, cz)) = view.project_f32(px, py, pz) else {
                continue;
            };
            if !rect.contains(egui::pos2(sx, sy)) {
                continue;
            }

            let size = sides.x.max(sides.y).max(sides.z);
            let rad = ((0.65 * size as f32) * focal / cz.max(5.0)).clamp(10.0, 150.0);
            let alpha = (mag_fade * opacity_mult * 34.0)
                .round()
                .clamp(0.0, 88.0) as u8;
            if alpha == 0 {
                continue;
            }
            let col = if is_in_flight {
                egui::Color32::from_rgba_unmultiplied(88, 205, 255, alpha)
            } else {
                egui::Color32::from_rgba_unmultiplied(255, 178, 82, alpha)
            };

            let base = mesh.vertices.len() as u32;
            mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(sx - rad, sy - rad),
                uv: egui::pos2(0.0, 0.0),
                color: col,
            });
            mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(sx + rad, sy - rad),
                uv: egui::pos2(1.0, 0.0),
                color: col,
            });
            mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(sx + rad, sy + rad),
                uv: egui::pos2(1.0, 1.0),
                color: col,
            });
            mesh.vertices.push(egui::epaint::Vertex {
                pos: egui::pos2(sx - rad, sy + rad),
                uv: egui::pos2(0.0, 1.0),
                color: col,
            });
            mesh.indices
                .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
    if !mesh.indices.is_empty() {
        painter.add(egui::Shape::mesh(mesh));
    }
}

fn draw_cutoff_shell_rings(
    painter: &egui::Painter,
    view: &View3D,
    settings: &Gaia3DSettings,
    pivot: Vec3,
) {
    let origin = Vec3::new(0.0, 0.0, 0.0);
    // Heliocentric slice boundary rings (only drawn when Sun distance slice is enabled!)
    if settings.use_dist_cutoff {
        if settings.max_dist_pc < 11_900.0 {
            draw_3d_ring(
                painter,
                view,
                origin,
                settings.max_dist_pc as f64,
                112,
                egui::Stroke::new(1.1_f32, egui::Color32::from_rgba_unmultiplied(95, 205, 255, 95)),
                false,
            );
        }
        if settings.min_dist_pc > 1.0 {
            draw_3d_ring(
                painter,
                view,
                origin,
                settings.min_dist_pc as f64,
                96,
                egui::Stroke::new(1.0_f32, egui::Color32::from_rgba_unmultiplied(255, 198, 92, 90)),
                false,
            );
        }
    }
    // Optional focus sphere rings around current pivot
    if settings.use_focus_cutoff {
        let r = settings.focus_radius_pc as f64;
        let stroke = egui::Stroke::new(1.15_f32, egui::Color32::from_rgba_unmultiplied(110, 245, 195, 115));
        draw_3d_ring(painter, view, pivot, r, 80, stroke, false);
        draw_3d_ring(
            painter,
            view,
            pivot,
            r,
            80,
            egui::Stroke::new(0.85_f32, egui::Color32::from_rgba_unmultiplied(110, 245, 195, 65)),
            true,
        );
    }
}

/// Captured viewpoint when `settings.freeze_selection` is enabled, so the user can fly around
/// inspecting the exact star chunks and haze blobs selected from this camera.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Copy)]
pub struct FrozenCamera {
    pub eye: Vec3,
    pub forward: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    pub half_tan_x: f64,
    pub half_tan_y: f64,
    pub bricks_count: usize,
    pub stars_count: usize,
}

/// Draws the frozen camera's 3D frustum pyramid, optional frozen chunk AABBs (when debug is on),
/// and a top-center status pill reminding the user that star/haze selection is frozen.
#[cfg(not(target_arch = "wasm32"))]
fn draw_frozen_camera_overlay(
    painter: &egui::Painter,
    view: &View3D,
    state: &Gaia3DState,
    fc: FrozenCamera,
) {
    let cam_col = egui::Color32::from_rgba_unmultiplied(255, 175, 70, 220);
    let ray_col = egui::Color32::from_rgba_unmultiplied(255, 175, 70, 120);
    let near_d = 4.0;
    let far_d = 250.0;
    let corner = |d: f64, sx: f64, sy: f64| {
        fc.eye
            .add(fc.forward.scale(d))
            .add(fc.right.scale(d * fc.half_tan_x * sx))
            .add(fc.up.scale(d * fc.half_tan_y * sy))
    };
    let signs = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
    let near: [Vec3; 4] = std::array::from_fn(|i| corner(near_d, signs[i].0, signs[i].1));
    let far: [Vec3; 4] = std::array::from_fn(|i| corner(far_d, signs[i].0, signs[i].1));
    for i in 0..4 {
        let j = (i + 1) % 4;
        if let Some((a, b)) = view.project_segment(fc.eye, far[i]) {
            painter.line_segment([a, b], egui::Stroke::new(1.1_f32, ray_col));
        }
        if let Some((a, b)) = view.project_segment(near[i], near[j]) {
            painter.line_segment([a, b], egui::Stroke::new(1.4_f32, cam_col));
        }
        if let Some((a, b)) = view.project_segment(far[i], far[j]) {
            painter.line_segment([a, b], egui::Stroke::new(1.0_f32, ray_col));
        }
    }
    if let Some((p, _)) = view.project(fc.eye) {
        if view.rect.contains(p) {
            painter.circle_filled(p, 4.5, cam_col);
            painter.text(
                p + egui::vec2(8.0, -6.0),
                egui::Align2::LEFT_CENTER,
                "FROZEN CAM",
                egui::FontId::monospace(10.0),
                cam_col,
            );
        }
    }

    // When debug is also enabled, outline the frozen loaded star bricks (3D AABBs) in subtle slate.
    if state.settings.debug_haze_blocks {
        let box_col = egui::Color32::from_rgba_unmultiplied(150, 170, 210, 55);
        let edges = [
            (0, 1), (1, 3), (3, 2), (2, 0),
            (4, 5), (5, 7), (7, 6), (6, 4),
            (0, 4), (1, 5), (2, 6), (3, 7),
        ];
        for brick in state.bricks.bricks(state.cache_backend).take(256) {
            let ((x0, x1), (y0, y1), (z0, z1)) = brick.aabb;
            let c = [
                Vec3::new(x0, y0, z0), Vec3::new(x1, y0, z0),
                Vec3::new(x0, y1, z0), Vec3::new(x1, y1, z0),
                Vec3::new(x0, y0, z1), Vec3::new(x1, y0, z1),
                Vec3::new(x0, y1, z1), Vec3::new(x1, y1, z1),
            ];
            for (a, b) in edges {
                if let Some((pa, pb)) = view.project_segment(c[a], c[b]) {
                    painter.line_segment([pa, pb], egui::Stroke::new(0.8_f32, box_col));
                }
            }
        }
    }

    // Top-center status banner.
    let blobs = state
        .haze_debug_snapshot()
        .map_or(0, |s| s.total_drawn);
    let text = format!(
        "FROZEN SELECTION  •  {} star chunks ({} stars)  •  {} haze blobs  •  uncheck 'Freeze selection' to resume",
        fc.bricks_count, fc.stars_count, blobs
    );
    let font = egui::FontId::monospace(10.5);
    let galley = painter.layout_no_wrap(text, font, cam_col);
    let pad = egui::vec2(10.0, 5.0);
    let pos = egui::pos2(
        view.rect.center().x - (galley.size().x * 0.5 + pad.x),
        view.rect.top() + 10.0,
    );
    let bg = egui::Rect::from_min_size(pos, galley.size() + pad * 2.0);
    painter.rect_filled(bg, 5.0, egui::Color32::from_rgba_unmultiplied(18, 14, 10, 225));
    painter.rect_stroke(bg, 5.0, egui::Stroke::new(1.0_f32, cam_col), egui::StrokeKind::Inside);
    painter.galley(pos + pad, galley, egui::Color32::WHITE);
}

/// Draws each active haze block as a true 3D wireframe box in Galactic space (`center ± √3·σ`,
/// matching the uniform-density half-widths of its underlying k-d cell), color-coded by tree level,
/// plus a compact HUD summary and interactive hover readout (with 3D `1σ` ellipsoid rings).
#[cfg(not(target_arch = "wasm32"))]
fn draw_haze_debug_grid(
    painter: &egui::Painter,
    view: &View3D,
    state: &Gaia3DState,
    hover_pos: Option<egui::Pos2>,
) {
    use crate::haze::gpu::DebugBlobKind;

    let Some(snap) = state.haze_debug_snapshot() else {
        return;
    };
    const WIDER: f64 = 1.5;
    const REACH: f64 = 2.8;
    const AT_REACH: f64 = 0.0198411;
    const NORM: f64 = 1.0 / (2.0 * PI * (1.0 - AT_REACH * (1.0 + 0.5 * REACH * REACH)));
    /// For a uniform 3D box of half-width `h`, `σ = h / √3`, so `h = √3 · σ`.
    const BOX_HALF_SIGMA: f64 = 1.732_050_807_568_877_2;
    const MAX_DRAWN_BOXES: usize = 1024;
    const EDGES: [(usize, usize); 12] = [
        (0, 1), (1, 3), (3, 2), (2, 0),
        (4, 5), (5, 7), (7, 6), (6, 4),
        (0, 4), (1, 5), (2, 6), (3, 7),
    ];

    let kind_color = |k: DebugBlobKind| -> (egui::Color32, &'static str) {
        match k {
            DebugBlobKind::Leaf4Star => (egui::Color32::from_rgb(80, 220, 255), "4-star leaf"),
            DebugBlobKind::BelowInternal => (egui::Color32::from_rgb(110, 235, 140), "Below internal"),
            DebugBlobKind::WholeChunk => (egui::Color32::from_rgb(255, 195, 85), "Whole chunk"),
            DebugBlobKind::AboveChunks => (egui::Color32::from_rgb(235, 120, 255), "Above chunks"),
            DebugBlobKind::OwnChunk => (egui::Color32::from_rgb(255, 245, 160), "Live chunk (dots)"),
        }
    };

    let rect = view.rect;
    let vw = rect.width() as f64;
    let vh = rect.height() as f64;
    let cell_px = (snap.cell_px as f64).max(1.0);
    let exp_mult = 2.0_f64.powf(state.settings.exposure_ev as f64);

    let box_corners = |center: Vec3, half: Vec3| -> [Vec3; 8] {
        [
            Vec3::new(center.x - half.x, center.y - half.y, center.z - half.z),
            Vec3::new(center.x + half.x, center.y - half.y, center.z - half.z),
            Vec3::new(center.x - half.x, center.y + half.y, center.z - half.z),
            Vec3::new(center.x + half.x, center.y + half.y, center.z - half.z),
            Vec3::new(center.x - half.x, center.y - half.y, center.z + half.z),
            Vec3::new(center.x + half.x, center.y - half.y, center.z + half.z),
            Vec3::new(center.x - half.x, center.y + half.y, center.z + half.z),
            Vec3::new(center.x + half.x, center.y + half.y, center.z + half.z),
        ]
    };

    struct ProjectedBlob {
        blob: crate::haze::gpu::DebugHazeBlob,
        center: Vec3,
        half: Vec3,
        center_px: Option<egui::Pos2>,
        sigma_px: [f64; 2],
        reach_px: [f64; 2],
        dist_pc: f64,
        level: u32,
        flux: f64,
        exposed_peak: f64,
        screen_frac: f64,
    }

    let mut counts = [0u32; 5];
    let mut screen_filling = 0u32;
    let mut max_exposed_peak = 0.0f64;
    let mut total_flux = 0.0f64;
    let mut drawn_boxes = 0usize;
    let mut best_hover: Option<(f64, ProjectedBlob)> = None;

    let stride = (snap.blobs.len() / MAX_DRAWN_BOXES).max(1);

    for (bi, &b) in snap.blobs.iter().enumerate() {
        let idx = match b.kind {
            DebugBlobKind::Leaf4Star => 0,
            DebugBlobKind::BelowInternal => 1,
            DebugBlobKind::WholeChunk => 2,
            DebugBlobKind::AboveChunks => 3,
            DebugBlobKind::OwnChunk => 4,
        };
        counts[idx] += 1;

        let center = Vec3::new(b.center[0] as f64, b.center[1] as f64, b.center[2] as f64);
        let rel = center.sub(view.eye);
        let size = Vec3::new(b.size[0] as f64, b.size[1] as f64, b.size[2] as f64);
        let half = Vec3::new(
            (size.x * BOX_HALF_SIGMA).max(0.02),
            (size.y * BOX_HALF_SIGMA).max(0.02),
            (size.z * BOX_HALF_SIGMA).max(0.02),
        );
        let var3 = Vec3::new(size.x * size.x * WIDER, size.y * size.y * WIDER, size.z * size.z * WIDER);
        let z = rel.dot(view.forward);
        let deep = var3.x * view.forward.x * view.forward.x
            + var3.y * view.forward.y * view.forward.y
            + var3.z * view.forward.z * view.forward.z;
        let mut part = 1.0;
        if z < 3.0 * deep.sqrt() {
            let t = z / deep.sqrt().max(1e-6);
            part = 1.0 / (1.0 + (-1.7 * t).exp());
            if t < -2.5 {
                continue;
            }
        }
        let depth = (z * z + deep).sqrt().max(1e-4);
        let sx = rel.dot(view.right) / depth;
        let sy = -rel.dot(view.up) / depth;

        let k = view.focal_px / depth / cell_px;
        let jx = view.right.sub(view.forward.scale(sx)).scale(k);
        let jy = view.up.scale(-1.0).sub(view.forward.scale(sy)).scale(k);
        let cov_x = var3.x * jx.x * jx.x + var3.y * jx.y * jx.y + var3.z * jx.z * jx.z;
        let cov_y = var3.x * jy.x * jy.x + var3.y * jy.y * jy.y + var3.z * jy.z * jy.z;
        let cov_xy = var3.x * jx.x * jy.x + var3.y * jx.y * jy.y + var3.z * jx.z * jy.z;
        let mean = 0.5 * (cov_x + cov_y);
        let apart = (mean * mean - cov_x * cov_y + cov_xy * cov_xy).max(0.0).sqrt();
        let narrow = (mean - apart).max(1e-6);
        let level = (0.5 * narrow.log2())
            .floor()
            .clamp(0.0, (snap.num_levels.saturating_sub(1)) as f64) as u32;
        let scale = (-((level) as f64)).exp2();
        let extra = if level == 0 { 0.2 } else { -0.3 };
        let c_x = (cov_x * scale * scale + extra).max(0.2);
        let c_y = (cov_y * scale * scale + extra).max(0.2);
        let c_xy = cov_xy * scale * scale;
        let det = (c_x * c_y - c_xy * c_xy).max(0.04);

        let px_per_cell = cell_px / scale;
        let sigma_x = c_x.sqrt() * px_per_cell;
        let sigma_y = c_y.sqrt() * px_per_cell;
        let reach_x = sigma_x * REACH;
        let reach_y = sigma_y * REACH;

        let s2 = (size.x * size.x + size.y * size.y + size.z * size.z) / 3.0;
        let d2 = rel.dot(rel) + s2;
        let flux = (b.light as f64) / d2.max(1e-9) * part;
        let peak_per_px = flux * NORM / (det.sqrt() * px_per_cell * px_per_cell);
        let exposed_peak = peak_per_px * exp_mult;
        let screen_frac = ((2.0 * reach_x) / vw).max((2.0 * reach_y) / vh);
        if screen_frac >= 0.5 {
            screen_filling += 1;
        }
        max_exposed_peak = max_exposed_peak.max(exposed_peak);
        total_flux += flux;

        if bi % stride != 0 {
            continue;
        }

        let corners = box_corners(center, half);
        let mut proj_bounds: Option<egui::Rect> = None;
        let mut segs: Vec<(egui::Pos2, egui::Pos2)> = Vec::with_capacity(12);
        for (a, c_idx) in EDGES {
            if let Some((pa, pb)) = view.project_segment(corners[a], corners[c_idx]) {
                let seg_r = egui::Rect::from_two_pos(pa, pb);
                if seg_r.intersects(rect) {
                    segs.push((pa, pb));
                    proj_bounds = Some(match proj_bounds {
                        Some(r) => r.union(seg_r),
                        None => seg_r,
                    });
                }
            }
        }
        let center_px = view.project(center).map(|(p, _)| p).filter(|p| rect.contains(*p));
        if segs.is_empty() && center_px.is_none() {
            continue;
        }
        drawn_boxes += 1;

        let (base_col, _) = kind_color(b.kind);
        let alpha = if screen_frac >= 0.5 { 60 } else { 115 };
        let col = egui::Color32::from_rgba_unmultiplied(base_col.r(), base_col.g(), base_col.b(), alpha);
        for (pa, pb) in segs {
            painter.line_segment([pa, pb], egui::Stroke::new(1.0_f32, col));
        }
        if let Some(cp) = center_px {
            let tick = if screen_frac >= 0.5 { 3.5 } else { 2.0 };
            let c_col = egui::Color32::from_rgba_unmultiplied(base_col.r(), base_col.g(), base_col.b(), 185);
            painter.line_segment(
                [egui::pos2(cp.x - tick, cp.y), egui::pos2(cp.x + tick, cp.y)],
                egui::Stroke::new(1.0_f32, c_col),
            );
            painter.line_segment(
                [egui::pos2(cp.x, cp.y - tick), egui::pos2(cp.x, cp.y + tick)],
                egui::Stroke::new(1.0_f32, c_col),
            );
        }

        if let Some(hp) = hover_pos {
            let dist_c = center_px.map_or(f64::INFINITY, |cp| hp.distance(cp) as f64);
            let inside = proj_bounds.is_some_and(|r| r.contains(hp));
            if inside || dist_c < 18.0 {
                let area = proj_bounds.map_or(1e9, |r| (r.width() as f64 * r.height() as f64).sqrt());
                let score = if inside {
                    area + dist_c.min(200.0) * 0.25
                } else {
                    1e6 + dist_c
                };
                if best_hover.as_ref().is_none_or(|(best, _)| score < *best) {
                    best_hover = Some((
                        score,
                        ProjectedBlob {
                            blob: b,
                            center,
                            half,
                            center_px,
                            sigma_px: [sigma_x, sigma_y],
                            reach_px: [reach_x, reach_y],
                            dist_pc: rel.norm(),
                            level,
                            flux,
                            exposed_peak,
                            screen_frac,
                        },
                    ));
                }
            }
        }
    }

    // Highlight hovered blob: thick 3D k-d box + 3 orthogonal 3D 1σ ellipsoid rings + readout box.
    if let Some((_, p)) = best_hover {
        let (col, kind_name) = kind_color(p.blob.kind);
        let corners = box_corners(p.center, p.half);
        for (a, c_idx) in EDGES {
            if let Some((pa, pb)) = view.project_segment(corners[a], corners[c_idx]) {
                painter.line_segment([pa, pb], egui::Stroke::new(2.0_f32, col));
            }
        }
        // 3 orthogonal 1σ ellipsoid rings (XY, XZ, YZ) showing the Gaussian splat volume inside the box.
        let ring_col = egui::Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 170);
        let sx = p.blob.size[0] as f64;
        let sy = p.blob.size[1] as f64;
        let sz = p.blob.size[2] as f64;
        let axes = [
            (Vec3::new(sx, 0.0, 0.0), Vec3::new(0.0, sy, 0.0)),
            (Vec3::new(sx, 0.0, 0.0), Vec3::new(0.0, 0.0, sz)),
            (Vec3::new(0.0, sy, 0.0), Vec3::new(0.0, 0.0, sz)),
        ];
        for (u, v) in axes {
            let n = 24;
            let mut prev = p.center.add(u);
            for i in 1..=n {
                let a = (i as f64 / n as f64) * 2.0 * PI;
                let next = p.center.add(u.scale(a.cos())).add(v.scale(a.sin()));
                if let Some((pa, pb)) = view.project_segment(prev, next) {
                    painter.line_segment([pa, pb], egui::Stroke::new(1.1_f32, ring_col));
                }
                prev = next;
            }
        }
        if let Some(cp) = p.center_px {
            painter.circle_stroke(cp, 4.0, egui::Stroke::new(1.5_f32, col));
        }
        if let Some(hp) = hover_pos {
            let deg_x = (2.0 * p.sigma_px[0] / view.focal_px).atan().to_degrees();
            let deg_y = (2.0 * p.sigma_px[1] / view.focal_px).atan().to_degrees();
            let reach_deg_x = (2.0 * p.reach_px[0] / view.focal_px).atan().to_degrees();
            let reach_deg_y = (2.0 * p.reach_px[1] / view.focal_px).atan().to_degrees();
            let text = format!(
                "{kind_name}  (mip L{})\ndist: {:.1} pc  •  3D box (±√3σ): {:.1} × {:.1} × {:.1} pc  (σ: {:.2} × {:.2} × {:.2})\n1σ: {:.1}° × {:.1}°  •  2.8σ reach: {:.1}° × {:.1}° ({:.0}% of view)\nlight: {:.3e}  •  flux: {:.3e}  •  peak @ {:+.1} EV: {:.4}",
                p.level,
                p.dist_pc,
                2.0 * p.half.x,
                2.0 * p.half.y,
                2.0 * p.half.z,
                p.blob.size[0],
                p.blob.size[1],
                p.blob.size[2],
                deg_x,
                deg_y,
                reach_deg_x,
                reach_deg_y,
                p.screen_frac * 100.0,
                p.blob.light,
                p.flux,
                state.settings.exposure_ev,
                p.exposed_peak,
            );
            let font = egui::FontId::monospace(10.5);
            let galley = painter.layout_no_wrap(text, font, egui::Color32::from_rgb(235, 242, 255));
            let pad = egui::vec2(7.0, 5.0);
            let mut pos = hp + egui::vec2(14.0, 14.0);
            if pos.x + galley.size().x + 2.0 * pad.x > rect.right() - 8.0 {
                pos.x = (hp.x - galley.size().x - 2.0 * pad.x - 14.0).max(rect.left() + 8.0);
            }
            if pos.y + galley.size().y + 2.0 * pad.y > rect.bottom() - 8.0 {
                pos.y = (hp.y - galley.size().y - 2.0 * pad.y - 14.0).max(rect.top() + 8.0);
            }
            let bg = egui::Rect::from_min_size(pos, galley.size() + pad * 2.0);
            painter.rect_filled(bg, 4.0, egui::Color32::from_rgba_unmultiplied(10, 14, 24, 232));
            painter.rect_stroke(bg, 4.0, egui::Stroke::new(1.0_f32, col), egui::StrokeKind::Inside);
            painter.galley(pos + pad, galley, egui::Color32::WHITE);
        }
    }

    // Compact legend & summary box at bottom-left of the viewport.
    let hud = format!(
        "HAZE DEBUG (3D ±√3σ boxes): {} active ({} drawn)  •  tol={:.4}  •  L0={:.0}px\n\
         Leaf(4★):{}  Below:{}  Chunk:{}  Above:{}  Live(dots):{}\n\
         Screen-filling (>50% view): {}  •  sampled flux: {:.4}  •  max peak @ {:+.1} EV: {:.4}",
        snap.total_drawn,
        drawn_boxes,
        snap.tolerance,
        snap.cell_px,
        counts[0],
        counts[1],
        counts[2],
        counts[3],
        counts[4],
        screen_filling,
        total_flux,
        state.settings.exposure_ev,
        max_exposed_peak,
    );
    let font = egui::FontId::monospace(10.5);
    let galley = painter.layout_no_wrap(hud, font, egui::Color32::from_rgb(220, 234, 250));
    let pad = egui::vec2(8.0, 6.0);
    let anchor = egui::pos2(rect.left() + 12.0, rect.bottom() - galley.size().y - pad.y * 2.0 - 38.0);
    let bg = egui::Rect::from_min_size(anchor, galley.size() + pad * 2.0);
    painter.rect_filled(bg, 4.0, egui::Color32::from_rgba_unmultiplied(10, 14, 24, 215));
    painter.rect_stroke(
        bg,
        4.0,
        egui::Stroke::new(1.0_f32, egui::Color32::from_rgba_unmultiplied(100, 180, 240, 140)),
        egui::StrokeKind::Inside,
    );
    painter.galley(anchor + pad, galley, egui::Color32::WHITE);
}

/// Draws subtle 3D cone outlines from the Sun for partial or patched DR4 catalog regions,
/// so the user can always see where the data in a partial release is valid.
#[cfg(not(target_arch = "wasm32"))]
fn draw_dr4_coverage_bounds(
    painter: &egui::Painter,
    view: &View3D,
    regions: &[CoveredRegion],
    is_partial: bool,
) {
    let sun = Vec3::new(0.0, 0.0, 0.0);
    let col = if is_partial {
        egui::Color32::from_rgba_unmultiplied(110, 225, 255, 110)
    } else {
        egui::Color32::from_rgba_unmultiplied(255, 200, 110, 110)
    };
    let ring_col = if is_partial {
        egui::Color32::from_rgba_unmultiplied(110, 225, 255, 80)
    } else {
        egui::Color32::from_rgba_unmultiplied(255, 200, 110, 80)
    };
    let stroke = egui::Stroke::new(1.0_f32, col);
    let ring_stroke = egui::Stroke::new(1.0_f32, ring_col);
    let max_dist = 15_000.0;
    let ring_dists = [500.0, 2_000.0, 8_000.0, max_dist];
    // Cap rendered cones if someone registered hundreds of regions.
    for r in regions.iter().take(64) {
        let (sl, cl) = r.l_deg.to_radians().sin_cos();
        let (sb, cb) = r.b_deg.to_radians().sin_cos();
        let axis = Vec3::new(cb * cl, cb * sl, sb);
        let ref_up = if axis.z.abs() < 0.9 {
            Vec3::new(0.0, 0.0, 1.0)
        } else {
            Vec3::new(1.0, 0.0, 0.0)
        };
        let u = axis.cross(ref_up).normalize();
        let v = axis.cross(u).normalize();
        let (sr, cr) = r.radius_deg.to_radians().sin_cos();
        let cone_dir = |angle: f64| {
            let (sa, ca) = angle.sin_cos();
            axis.scale(cr).add(u.scale(sr * ca)).add(v.scale(sr * sa))
        };
        for k in 0..4 {
            let edge = cone_dir(k as f64 * (PI * 0.5)).scale(max_dist);
            if let Some((s0, s1)) = view.project_segment(sun, edge) {
                painter.line_segment([s0, s1], stroke);
            }
        }
        let segs = 24;
        for &d in &ring_dists {
            let mut prev = cone_dir(0.0).scale(d);
            for i in 1..=segs {
                let next = cone_dir(i as f64 / segs as f64 * 2.0 * PI).scale(d);
                if let Some((s0, s1)) = view.project_segment(prev, next) {
                    painter.line_segment([s0, s1], ring_stroke);
                }
                prev = next;
            }
        }
    }
}

/// A dashed line from the Sun to a place, and one from there straight to the plane of the Milky Way.
fn draw_line_from_sun(painter: &egui::Painter, view: &View3D, place: Vec3, color: egui::Color32) {
    const DASHES: usize = 18;
    let stroke = egui::Stroke::new(1.0_f32, color.gamma_multiply(0.35));
    for i in 0..DASHES {
        let at = |part: f64| place.scale((i as f64 + part) / DASHES as f64);
        if let Some((a, b)) = view.project_segment(at(0.0), at(0.5)) {
            painter.line_segment([a, b], stroke);
        }
    }
    let foot = Vec3::new(place.x, place.y, 0.0);
    if let Some((a, b)) = view.project_segment(place, foot) {
        painter.line_segment([a, b], stroke);
    }
    if let Some((at, _)) = view.project(foot) {
        painter.circle_filled(at, 2.0, stroke.color);
    }
}

#[allow(clippy::too_many_arguments)]
/// A landmark or a star that may get a label.
struct Label {
    /// Less comes first, see [`crate::places::prominence`].
    score: f32,
    at: egui::Pos2,
    /// The radius on screen, or 0 for stars.
    size: f32,
    of: LabelOf,
}

enum LabelOf {
    Landmark(usize),
    Star(String, Box<Star3D>),
}

/// Name what can be seen well from here: near or bright stars, and clusters, nebulae, galaxies and constellations that
/// are large and bright enough.
fn draw_3d_landmarks(
    painter: &egui::Painter,
    view: &View3D,
    state: &Gaia3DState,
    hover_pos: Option<egui::Pos2>,
    stats: &mut Gaia3DFrameStats,
) {
    use crate::places;
    const MOST_LABELS: usize = 18;
    let (settings, pivot) = (&state.settings, state.camera.target);
    let only_selected = !settings.show_landmarks && state.visit.is_none();
    let height = view.rect.height() as f64;
    let star_names = crate::star_names::for_labels();
    let area = view.rect.shrink(6.0);
    let in_focus = |p: Vec3| {
        !settings.use_focus_cutoff || p.sub(pivot).norm() <= settings.focus_radius_pc as f64 * 1.25
    };
    let in_slice = |distance: f64| {
        let distance = distance as f32;
        !settings.use_dist_cutoff || (distance >= settings.min_dist_pc && distance <= settings.max_dist_pc)
    };

    let mut labels: Vec<Label> = Vec::new();
    for (idx, (lm, facts)) in state.landmarks.iter().zip(places::facts()).enumerate() {
        let is_sun = lm.id == "solar_system";
        let is_selected = state.selected_landmark == Some(idx);
        if !is_selected && only_selected {
            continue;
        }
        let size = places::size_on_screen(lm, facts, view.eye, view.focal_px);
        // Around the camera, it is no place on the screen. The status line says where the camera is.
        if !is_sun && size.is_none() {
            continue;
        }
        let is_right = !lm.kind.is_in_sky() || places::is_seen_right(lm, facts, view.eye);
        let score = if is_selected && is_right {
            -50.0
        } else if lm.kind == Landmark3DKind::Star && star_names.is_some() {
            continue;
        } else if let Some(score) = places::prominence(lm, facts, view.eye, view.focal_px, height) {
            score
        } else {
            continue;
        };
        let pos = if lm.kind == Landmark3DKind::Star { lm.pos_pc() } else { facts.position };
        let is_center = lm.kind == Landmark3DKind::GalacticCenter;
        // The slice and the focus are for places. The Galactic Center is a direction marker when they are not too tight.
        let is_kept = is_selected
            || (in_slice(lm.dist_pc) && !(lm.kind.is_in_sky() && settings.use_dist_cutoff))
            || is_sun
            || (is_center && settings.max_dist_pc >= 400.0);
        if !is_kept || !(is_selected || is_sun || in_focus(pos)) {
            continue;
        }
        let draw_pos = if lm.kind == Landmark3DKind::Constellation {
            view.eye.add(pos.scale(1000.0))
        } else if is_center && settings.use_dist_cutoff && settings.max_dist_pc < 4000.0 {
            pos.normalize().scale((settings.max_dist_pc as f64 * 1.05).max(320.0))
        } else {
            pos
        };
        if let Some((at, _)) = view.project(draw_pos).filter(|(at, _)| area.contains(*at)) {
            labels.push(Label { score, at, size: size.unwrap_or(0.0) as f32, of: LabelOf::Landmark(idx) });
        }
    }
    // Stars with a name. From Earth, these are the brightest ones, and elsewhere those that are bright there.
    if let Some(names) = star_names.filter(|_| !only_selected) {
        let faintest = 2.6 + places::magnified(view.focal_px);
        let mut stars: Vec<(f32, egui::Pos2, &crate::star_names::Notable)> = Vec::new();
        let notable = names.notable();
        for star in notable.iter() {
            let away = star.position.sub(view.eye);
            let squared = away.dot(away).max(1e-6);
            let score = star.abs_mag + 2.5 * (squared as f32).log10() - 5.0 + if star.is_official { 0.0 } else { 0.8 };
            if score > faintest || !in_slice(star.position.norm()) || !in_focus(star.position) {
                continue;
            }
            if let Some((at, _)) = view.project(star.position).filter(|(at, _)| area.contains(*at)) {
                stars.push((score, at, star));
            }
        }
        stars.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (score, at, star) in stars.into_iter().take(2 * MOST_LABELS) {
            let (name, star) = names.name_and_star(star, state.dr4.is_without_dust());
            labels.push(Label { score, at, size: 0.0, of: LabelOf::Star(name, Box::new(star)) });
        }
    }
    labels.sort_by(|a, b| a.score.total_cmp(&b.score));

    let mut placed: Vec<egui::Rect> = Vec::new();
    for Label { at, size, of, .. } in labels {
        if placed.len() >= MOST_LABELS {
            break;
        }
        let landmark = match &of {
            LabelOf::Landmark(idx) => Some(&state.landmarks[*idx]),
            LabelOf::Star(..) => None,
        };
        let kind = landmark.map_or(Landmark3DKind::Star, |l| l.kind);
        let is_sun = kind == Landmark3DKind::SolarSystem;
        let is_selected = matches!(of, LabelOf::Landmark(idx) if state.selected_landmark == Some(idx));
        let is_strong = is_sun || is_selected;
        let col = kind.color();
        let text = match (&of, landmark) {
            (_, Some(_)) if is_sun => crate::i18n::t("☀ Solar System").to_string(),
            (_, Some(l)) if kind == Landmark3DKind::Constellation => crate::i18n::t(l.name).to_uppercase(),
            (_, Some(l)) if kind == Landmark3DKind::Galaxy => format!("{} {}", kind.glyph(), crate::i18n::t(l.short_name)),
            (_, Some(l)) => {
                // From here, because the size and brightness that count are those from here.
                let away = l.pos_pc().sub(view.eye).norm();
                format!("{} {}  {}", kind.glyph(), crate::i18n::t(l.short_name), settings.format_dist(away))
            }
            (LabelOf::Star(name, _), _) => name.clone(),
            _ => continue,
        };
        let font = egui::FontId::proportional(if is_strong { 11.5 } else { 10.5 });
        let galley = painter.layout_no_wrap(text, font, col);
        let pad = egui::vec2(5.0, 2.0);
        let pill_size = galley.size() + pad * 2.0;
        // The name of a constellation is in its middle, and other ones are next to their marker.
        let pill_min = if kind == Landmark3DKind::Constellation {
            at - pill_size * 0.5
        } else {
            at + if is_sun { egui::vec2(14.0, -10.0) } else { egui::vec2(9.0, -8.0) }
        };
        let pill = egui::Rect::from_min_size(pill_min, pill_size);
        let around = pill.expand2(egui::vec2(10.0, 8.0));
        if !is_strong && placed.iter().any(|r| r.intersects(around)) {
            continue;
        }
        let hovered = hover_pos.is_some_and(|p| pill.expand(4.0).contains(p));

        match kind {
            Landmark3DKind::SolarSystem => {
                painter.circle_filled(at, 3.6, col);
                painter.circle_stroke(at, 8.5, egui::Stroke::new(1.2_f32, col.gamma_multiply(0.8)));
                for (dx, dy) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                    let ray = egui::vec2(dx, dy);
                    painter.line_segment([at + ray * 10.5, at + ray * 14.0], egui::Stroke::new(1.0_f32, col.gamma_multiply(0.65)));
                }
            }
            Landmark3DKind::Constellation => {}
            _ => {
                // As large as it is there, unless it would be too small to see or go around everything.
                let radius = if size < 0.4 * height as f32 { size.max(3.8) } else { 3.8 };
                let strength = if hovered || is_selected { 0.9 } else if radius > 12.0 { 0.35 } else { 0.8 };
                painter.circle_stroke(at, radius, egui::Stroke::new(1.0_f32, col.gamma_multiply(strength)));
            }
        }
        painter.rect_filled(pill, 4.0, LABEL_BACKGROUND);
        if is_strong || hovered {
            let stroke = egui::Stroke::new(
                if hovered { 1.1_f32 } else { 0.85 },
                col.gamma_multiply(if hovered { 0.95 } else { 0.65 }),
            );
            painter.rect_stroke(pill, 4.0, stroke, egui::StrokeKind::Inside);
        }
        painter.galley(pill_min + pad, galley, col);
        placed.push(pill);
        match of {
            LabelOf::Landmark(idx) => stats.clickable_landmarks.push((idx, pill.expand(4.0))),
            LabelOf::Star(_, star) => stats.clickable_stars.push((*star, pill.expand(4.0))),
        }
    }
    stats.landmarks_drawn = placed.len();
}

fn draw_3d_hud(
    painter: &egui::Painter,
    rect: egui::Rect,
    state: &Gaia3DState,
    stats: &Gaia3DFrameStats,
) {
    use crate::i18n::{t, tf1, tf2, tf3, tf4};
    let mut lines = Vec::new();
    let release = if state.cache_backend == CacheBackend3D::Dr4 { "DR4" } else { "DR3" };
    let cutoff_str = if state.settings.use_focus_cutoff && state.settings.use_dist_cutoff {
        tf4(
            "3D GAIA {0}  •  Slice {1}–{2}  •  Focus ≤ {3}",
            release,
            state.settings.format_dist(state.settings.min_dist_pc as f64),
            state.settings.format_dist(state.settings.max_dist_pc as f64),
            state.settings.format_dist(state.settings.focus_radius_pc as f64),
        )
    } else if state.settings.use_focus_cutoff {
        tf2(
            "3D GAIA {0}  •  Focus ≤ {1}",
            release,
            state.settings.format_dist(state.settings.focus_radius_pc as f64),
        )
    } else if state.settings.use_dist_cutoff {
        tf3(
            "3D GAIA {0}  •  Slice {1}–{2}",
            release,
            state.settings.format_dist(state.settings.min_dist_pc as f64),
            state.settings.format_dist(state.settings.max_dist_pc as f64),
        )
    } else {
        format!("3D GAIA {release}")
    };
    #[cfg(target_arch = "wasm32")]
    let cutoff_str = if state.sky.active { state.sky_text() } else { cutoff_str };
    lines.push((cutoff_str, egui::Color32::from_rgb(135, 220, 255)));

    #[cfg(target_arch = "wasm32")]
    if let Some(i) = state.sky.survey.filter(|_| state.sky.active && state.sky.seen.is_outside_survey && state.pictures.problem.is_none()) {
        let text = tf1("{0} has no pictures here", crate::sky::layers::SURVEYS[i].name);
        lines.push((text, egui::Color32::from_rgb(255, 212, 112)));
    }

    // Where the camera is, unless that is at home.
    let eye = state.camera.eye();
    let whereabouts = match crate::places::around(&state.landmarks, eye) {
        _ if eye.norm() < 1.0 => None,
        Some(l) => {
            let from_center = state.settings.format_dist(l.pos_pc().sub(eye).norm());
            Some(tf2("Inside {0}, {1} from its center", t(l.name), from_center))
        }
        None => Some(tf1("{0} from the Sun", state.settings.format_dist(eye.norm()))),
    };
    #[cfg(target_arch = "wasm32")]
    let whereabouts = if state.sky.active { state.sky_distance_text() } else { whereabouts };
    if let Some(text) = whereabouts {
        lines.push((text, egui::Color32::from_rgb(200, 214, 236)));
    }

    if state.cache_backend == CacheBackend3D::Dr4 {
        let warn = egui::Color32::from_rgb(255, 206, 115);
        if let Some(text) = state.dr4.opening_text() {
            lines.push((text, warn));
        }
        if let Some(e) = state.dr4.problem() {
            lines.push((format!("Gaia DR4: {e}"), warn));
        }
    }
    // With DR4, only the 2D map needs the bright stars of DR3.
    let is_dr4 = state.cache_backend == CacheBackend3D::Dr4;
    if state.loading_keys.iter().any(|key| !(is_dr4 && key == "allsky")) {
        lines.push((
            t("Loading the brightest stars...").to_string(),
            egui::Color32::from_rgb(255, 206, 115),
        ));
    }

    if state.settings.realistic_photometry {
        lines.push((
            tf4(
                "LINEAR HDR NIGHT-SKY: {0} EV  •  {1} Glow {2}×  •  {3} [N]",
                format!("{:+.1}", state.settings.image_ev()),
                state.settings.night_glow.label(),
                format!("{:.1}", state.settings.night_glow_strength),
                if state.settings.has_no_dots() {
                    t("no dots").to_string()
                } else {
                    format!("m_lim ≈ {:.1}", state.settings.limiting_mag())
                },
            ),
            egui::Color32::from_rgb(155, 232, 190),
        ));
    }

    if stats.data_end_marks > 0 {
        lines.push((
            t("×  Gaia cannot measure the distances of faint stars here").to_string(),
            egui::Color32::from_rgb(165, 178, 205),
        ));
    }

    if state.settings.transverse_jitter_experiment {
        lines.push((
            tf2(
                "EXPERIMENT ON: +{0}× σ_r random transverse jitter (seed #{1}) [J]",
                format!("{:.2}", state.settings.transverse_jitter_scale),
                state.settings.transverse_jitter_seed,
            ),
            egui::Color32::from_rgb(255, 196, 98),
        ));
    }

    // Below the others, because it comes and goes.
    #[cfg(target_arch = "wasm32")]
    if let Some(text) = state.photo_text() {
        lines.push((text, egui::Color32::from_rgb(200, 214, 236)));
    }

    let active_star = stats
        .hovered_star
        .map(|s| (s, false))
        .or_else(|| state.selected_star.map(|s| (s, true)));
    if let Some((st, is_pinned)) = active_star {
        let (ident, _) = st.identity_and_copy_text();
        let sigma = state.settings.error_bar_sigma;
        let (d_near, d_far) = st.dist_bounds_sigma(sigma);
        let unit_scale = if state.settings.use_light_years {
            PC_TO_LY as f32
        } else {
            1.0
        };
        let unit_lbl = if state.settings.use_light_years { t("ly") } else { t("pc") };
        let err_txt = if st.plx_err_mas > 1e-6 {
            let plus = (d_far - st.dist_pc) * unit_scale;
            let minus = (st.dist_pc - d_near) * unit_scale;
            t(" (+{0} / -{1} {2}, {3}σ | parallax {4}±{5} mas, {6}%)")
                .replace("{0}", &format!("{plus:.1}"))
                .replace("{1}", &format!("{minus:.1}"))
                .replace("{2}", unit_lbl)
                .replace("{3}", &format!("{sigma:.0}"))
                .replace("{4}", &format!("{:.2}", st.parallax_mas()))
                .replace("{5}", &format!("{:.2}", st.plx_err_mas))
                .replace("{6}", &format!("{:.1}", st.parallax_rel_err() * 100.0))
        } else if st.plx_err_mas == DISTANCE_FROM_SPECTRUM {
            let is_dr4 = matches!(st.layer, LAYER_DR4 | LAYER_DR4_NEARBY);
            let text = match state.dr4.recipe() {
                "kinegeo-members" if is_dr4 => " (estimated by a model or a list of members)",
                "prefer-kinegeo" if is_dr4 => " (estimated by a model of the Milky Way)",
                _ => " (estimated from its spectrum)",
            };
            t(text).to_string()
        } else if st.plx_err_mas == DISTANCE_GUESSED {
            t(" (rough guess!)").to_string()
        } else {
            String::new()
        };
        // `G` is as measured, and the absolute magnitude without dust if the user wants that.
        let dust = st.g_mag - (st.abs_mag + 5.0 * st.dist_pc.max(0.01).log10() - 5.0);
        let dust = if state.dr4.is_without_dust() && dust.abs() >= 0.05 {
            tf1("  (without {0} mag of dust)", format!("{dust:.1}"))
        } else {
            String::new()
        };
        let prefix = if is_pinned { "📌" } else { "★" };
        lines.push((
            format!(
                "{} {}  |  {}{}  |  G={:.2}  M_G={:.2}  BP-RP={:+.2}{}  {}",
                prefix,
                ident,
                state.settings.format_dist(st.dist_pc as f64),
                err_txt,
                st.g_mag,
                st.abs_mag,
                st.bp_rp,
                dust,
                t("[C: Copy]"),
            ),
            if is_pinned {
                egui::Color32::from_rgb(255, 224, 130)
            } else {
                egui::Color32::from_rgb(220, 236, 255)
            },
        ));
    }

    let font = egui::FontId::monospace(11.0);
    let mut y = rect.top() + 10.0;
    let x = rect.left() + 12.0;
    for (text, col) in lines {
        let galley = painter.layout_no_wrap(text, font.clone(), col);
        let box_rect = egui::Rect::from_min_size(
            egui::pos2(x, y),
            galley.size() + egui::vec2(12.0, 6.0),
        );
        painter.rect_filled(box_rect, 5.0, LABEL_BACKGROUND);
        painter.rect_stroke(
            box_rect,
            5.0,
            egui::Stroke::new(0.8_f32, egui::Color32::from_rgba_unmultiplied(65, 95, 140, 120)),
            egui::StrokeKind::Inside,
        );
        painter.galley(egui::pos2(x + 6.0, y + 3.0), galley, col);
        y += box_rect.height() + 4.0;
    }

    // Bottom-right subtle control hint
    let layout = |hint: &str| {
        let color = egui::Color32::from_rgba_unmultiplied(150, 168, 196, 175);
        painter.layout_no_wrap(hint.to_string(), egui::FontId::proportional(10.5), color)
    };
    #[cfg(target_arch = "wasm32")]
    let is_2d = state.sky.active;
    #[cfg(not(target_arch = "wasm32"))]
    let is_2d = false;
    let mut g_hint = layout(if is_2d && state.controls.is_touch {
        t("One finger: Move  •  Two: Zoom  •  Tap Star: Pin")
    } else if is_2d {
        t("Drag: Move  •  Scroll: Zoom  •  [V]: Back to 3D  •  [?]: All controls")
    } else if state.controls.is_touch {
        t("One finger: Turn  •  Two: Move and zoom  •  Tap Star: Pin")
    } else {
        t("Drag: Turn  •  Right-Drag: Move  •  Scroll: Zoom  •  W A S D: Fly  •  Click Star: Pin  •  [?]: All controls")
    });
    if g_hint.size().x > rect.width() - 28.0 {
        g_hint = layout(t("[?]: All controls"));
    }
    let h_pos = egui::pos2(
        rect.right() - g_hint.size().x - 14.0,
        rect.bottom() - g_hint.size().y - 10.0,
    );
    let h_rect = egui::Rect::from_min_size(h_pos - egui::vec2(6.0, 3.0), g_hint.size() + egui::vec2(12.0, 6.0));
    painter.rect_filled(h_rect, 4.0, LABEL_BACKGROUND);
    painter.galley(h_pos, g_hint, egui::Color32::from_rgb(165, 182, 208));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dr4_server::test_server::{Behavior, TestServer};
    use crate::star_render::count_without_culling;
    use crate::esa_tap::GaiaRow;
    use crate::gaia_box_jobs::store_boxes;
    use crate::gaia_boxes::{star_from_row, tier_and_shell};
    use crate::gaia_hpx::hpx_source_id_range;
    use crate::wcs::vec_to_radec_deg;

    #[test]
    fn test_m7_galactic_coordinates_and_cutoff() {
        let landmarks = all_3d_landmarks();
        let m7 = landmarks.iter().find(|l| l.id == "m7").expect("M7 exists");
        let pos = m7.pos_pc();
        // M7 sits at l ≈ 355.9°, b ≈ -4.5°, d ≈ 276 pc -> X ≈ +275, Y ≈ -20, Z ≈ -22 pc
        assert!((pos.norm() - m7.dist_pc).abs() < 0.1);
        assert!(pos.x > 270.0 && pos.x < 281.0, "M7 X should be ~275 pc, got {}", pos.x);
        assert!(pos.y > -30.0 && pos.y < -10.0, "M7 Y should be ~-20 pc, got {}", pos.y);
        assert!(pos.z > -30.0 && pos.z < -15.0, "M7 Z should be ~-22 pc, got {}", pos.z);

        let m7_star = Star3D::from_icrs(4039978718000001, m7.ra_deg, m7.dec_deg, 280.0, 0.04, 6.0, 0.05, LAYER_CELL);
        let bg_bulge = Star3D::from_icrs(4039978718000002, m7.ra_deg, m7.dec_deg, 1800.0, 0.06, 9.0, 1.4, LAYER_ALLSKY);
        let fg_star = Star3D::from_icrs(4039978718000003, m7.ra_deg, m7.dec_deg, 80.0, 0.02, 7.0, 0.8, LAYER_ALLSKY);

        // Verify asymmetric 1σ radial parallax bounds on M7 star (ϖ ≈ 3.571 ± 0.04 mas -> ~±3.1 pc)
        let (dn, df) = m7_star.dist_bounds_sigma(1.0);
        assert!(dn < 278.0 && dn > 275.0, "d_near expected ~276.9 pc, got {}", dn);
        assert!(df > 282.0 && df < 285.0, "d_far expected ~283.2 pc, got {}", df);
        assert!(df - 280.0 > 280.0 - dn, "1/(ϖ-σ) far tail should be slightly wider than near tail");

        let mut cfg = Gaia3DSettings::default();
        assert!(cfg.star_passes_cutoff(&bg_bulge, pos), "With use_dist_cutoff=false, every star passes");
        cfg.use_dist_cutoff = true;
        cfg.min_dist_pc = 245.0;
        cfg.max_dist_pc = 315.0;
        assert!(cfg.star_passes_cutoff(&m7_star, pos));
        assert!(!cfg.star_passes_cutoff(&bg_bulge, pos));
        assert!(!cfg.star_passes_cutoff(&fg_star, pos));

        // Focus sphere cutoff around M7 rejects a star at 280 pc on the opposite side of the sky
        let opposite_280pc = Star3D::from_icrs(999, 88.0, 34.0, 280.0, 0.04, 6.5, 0.4, LAYER_ALLSKY);
        cfg.use_focus_cutoff = true;
        cfg.focus_radius_pc = 35.0;
        assert!(cfg.star_passes_cutoff(&m7_star, pos));
        assert!(!cfg.star_passes_cutoff(&opposite_280pc, pos));
    }

    #[test]
    fn test_named_stars_are_found_where_dr4_has_them() {
        for (ra, dec, dist, g, name) in [
            (269.4477, 4.7439, 1.8282, 8.23, "Barnard's Star"),
            (37.9624, 89.2639, 109.707, 1.87, "Polaris"),
        ] {
            let star = Star3D::from_icrs(1, ra, dec, dist, 0.02, g, 1.0, LAYER_DR4);
            assert_eq!(lookup_star_common_name(&star).map(|n| n.0), Some(name));
            let landmarks = all_3d_landmarks();
            let landmark = landmarks.iter().find(|l| l.name.starts_with(name)).unwrap();
            assert!(landmark.pos_pc().sub(star.pos()).norm() < 1e-3 * dist);
        }
    }

    #[test]
    fn test_bp_rp_color_temperature_and_cache_roundtrip() {
        let blue = bp_rp_to_rgb(-0.3);
        let red = bp_rp_to_rgb(2.8);
        assert!(blue[2] > blue[0], "Hot O/B star should be blue-dominant: {:?}", blue);
        assert!(red[0] > red[2], "Cool M star should be red-dominant: {:?}", red);

        let sample = vec![
            Star3D::from_icrs(4039978718123456, 268.463, -34.793, 280.0, 0.042, 6.2, 0.05, LAYER_CELL),
            Star3D::from_icrs(32349, 101.287, -16.716, 2.64, 1.34, -1.46, 0.0, LAYER_CURATED),
        ];
        let tmp_path = std::env::temp_dir().join("gaia3d_unit_test_cache.bin");
        save_stars_cache(&tmp_path, &sample).expect("save cache");
        let loaded = load_stars_cache(&tmp_path).expect("load cache");
        let _ = fs::remove_file(&tmp_path);

        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].catalog_id, 4039978718123456);
        assert_eq!(loaded[1].catalog_id, 32349);
        assert!((loaded[0].dist_pc - 280.0).abs() < 1e-3);
        assert!((loaded[0].plx_err_mas - 0.042).abs() < 1e-5);
        assert_eq!(loaded[0].layer, LAYER_CELL);
        assert!((loaded[1].g_mag - (-1.46)).abs() < 1e-4);

        let (disp_gaia, copy_gaia) = loaded[0].identity_and_copy_text();
        assert_eq!(disp_gaia, "Gaia DR3 4039978718123456");
        assert_eq!(copy_gaia, "Gaia DR3 4039978718123456");

        let (disp_sirius, copy_sirius) = loaded[1].identity_and_copy_text();
        assert!(disp_sirius.contains("Sirius") && disp_sirius.contains("HIP 32349"), "got {}", disp_sirius);
        assert_eq!(copy_sirius, "Sirius (HIP 32349)");
    }

    #[test]
    fn test_transverse_jitter_orthogonal_and_matches_sigma_r() {
        let star = Star3D::from_icrs(123456789, 268.463, -34.793, 280.0, 0.05, 11.0, 0.7, LAYER_CELL);
        let (dn, df) = star.dist_bounds_sigma(1.0);
        let sigma_r = 0.5 * (df - dn);
        let n = 4000usize;
        let mut sum_sq = 0.0_f64;
        for i in 0..n {
            let (ox, oy, oz) = transverse_jitter_offset(&star, i, 42, 1.0);
            // Must be strictly perpendicular to the radial Sun->Star vector
            let dot = (ox * star.x + oy * star.y + oz * star.z) / star.dist_pc;
            assert!(dot.abs() < 1e-3, "Jitter offset should be orthogonal to radial axis, dot={}", dot);
            sum_sq += (ox * ox + oy * oy + oz * oz) as f64;
        }
        // E[|offset|^2] = E[g1^2 + g2^2] * sigma_r^2 = 2 * sigma_r^2
        let rms_per_axis = (sum_sq / (2.0 * n as f64)).sqrt();
        let rel_diff = (rms_per_axis - sigma_r as f64).abs() / sigma_r as f64;
        assert!(
            rel_diff < 0.05,
            "Transverse per-axis RMS ({:.3} pc) should match radial sigma_r ({:.3} pc)",
            rms_per_axis,
            sigma_r
        );
    }

    #[test]
    fn test_sptype_to_bp_rp_and_hipparcos_dedup() {
        assert!(sptype_to_bp_rp("B2V") < 0.0);
        assert!(sptype_to_bp_rp("A0Vvar").abs() < 0.1);
        assert!(sptype_to_bp_rp("G2V") > 0.7 && sptype_to_bp_rp("G2V") < 0.95);
        assert!(sptype_to_bp_rp("M2Ia") > 2.0);

        // Verify deduplication removes stars present in Gaia DR3 and keeps Gaia-missing Sirius
        let mut st = Gaia3DState::new(Path::new("data"), None);
        st.datasets.insert(
            "allsky".to_string(),
            vec![Star3D::from_icrs(5550001, 10.0, 20.0, 50.0, 0.05, 3.8, 0.5, LAYER_ALLSKY)],
        );
        st.datasets.insert(
            "hipparcos".to_string(),
            vec![
                // Same star as Gaia DR3 (shifted 10 arcsec by proper motion) -> should be deduplicated
                Star3D::from_icrs(1001, 10.002, 20.001, 50.2, 0.4, 3.85, 0.5, LAYER_CURATED),
                // Sirius (not in Gaia DR3) -> must be kept in BOTH 3D and 2D patch!
                Star3D::from_icrs(32349, 101.287, -16.716, 2.64, 1.34, -1.44, 0.0, LAYER_CURATED),
            ],
        );
        st.rebuild_base_stars();
        assert_eq!(st.hipparcos_patched_count, 1);
        assert_eq!(st.missing_bright_2d.len(), 1);
        assert!((st.missing_bright_2d[0].v_mag - (-1.44)).abs() < 1e-4);
    }

    #[test]
    fn test_project_segment_clips_endpoint_behind_camera() {
        let cam = Camera3D {
            target: Vec3::new(10.0, 0.0, 0.0),
            distance: 10.0, // eye at (0,0,0) looking toward +X
            yaw: 0.0,
            pitch: 0.0,
            fov_deg: 60.0,
            attitude: None,
        };
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 800.0));
        let view = cam.build_view(rect);
        // Star A in front at (+100, 0, 0); Star B behind camera at (-50, +80, 0)
        let seg = view.project_segment(Vec3::new(100.0, 0.0, 0.0), Vec3::new(-50.0, 80.0, 0.0));
        assert!(seg.is_some(), "Segment crossing near-plane must clip into viewport, not vanish!");
        let (p0, p1) = seg.unwrap();
        assert!(rect.expand(4.0).contains(p0));
        assert!(rect.expand(4.0).contains(p1));
        assert!((p0 - p1).length() > 100.0, "Clipped line should span visibly across viewport");

        // Exact 5-plane AABB frustum test must reject a giant 640 pc cube strictly behind the camera
        // (even though its 554 pc circumsphere would falsely protrude in front of the near plane!)
        let behind_640 = ((-650.0, -10.0), (-320.0, 320.0), (-320.0, 320.0));
        assert!(
            !view.aabb_in_frustum(behind_640),
            "640 pc cube strictly behind camera (x <= -10) must be rejected by exact AABB frustum test"
        );
        let in_front_640 = ((10.0, 650.0), (-320.0, 320.0), (-320.0, 320.0));
        assert!(
            view.aabb_in_frustum(in_front_640),
            "640 pc cube directly in front of camera must pass AABB frustum test"
        );
    }

    #[test]
    fn test_empty_cell_cache_and_source_id_dedup() {
        let tmp = std::env::temp_dir().join("roman_star_map_empty_cell_test.bin");
        save_stars_cache(&tmp, &[]).unwrap();
        let loaded = load_stars_cache(&tmp).unwrap();
        let _ = fs::remove_file(&tmp);
        assert!(loaded.is_empty(), "Empty 0-star G3D3 cache must round-trip cleanly");

        // A star of the base catalogs must not be drawn again from a spatial cell.
        let dir = std::env::temp_dir().join(format!("gaia3d_dedup_test_{}", std::process::id()));
        let cell_star =
            |id| Star3D::from_icrs(id, 268.463, -34.793, 280.0, 0.03, 10.5, 0.2, LAYER_CELL);
        let star = cell_star(900001);
        // Its absolute magnitude is 3.3.
        let box_key = BoxKey::at(3, star.pos().normalize(), 280.0).unwrap();
        let stars = [cell_star(900001), cell_star(900002)];
        save_stars_cache(&box_key.path(&dir.join("gaia3d")), &stars).unwrap();

        let mut st = Gaia3DState::new(&dir, None);
        st.set_offline_mode(true);
        st.set_cache_backend(CacheBackend3D::Dr3);
        st.initialized = true;
        st.datasets.insert("allsky".to_string(), vec![star]);
        st.rebuild_base_stars();
        st.camera.target = cell_star(900001).pos();
        st.camera.distance = 60.0;
        load_everything_on_disk(&mut st, test_viewport());
        fs::remove_dir_all(&dir).unwrap();

        let count = |id| st.loaded_stars().filter(|s| s.catalog_id == id).count();
        assert_eq!(count(900001), 1, "Shared Gaia source_id across layers must not double-draw");
        assert_eq!(count(900002), 1);
    }

    #[test]
    fn test_direct_hpx_offline_and_split_traversal() {
        for name in ["dr3", "hpx", "tiered", "legacy"] {
            assert_eq!(CacheBackend3D::from_cli_name(name), Some(CacheBackend3D::Dr3));
        }
        for backend in [CacheBackend3D::Dr3, CacheBackend3D::Dr4] {
            assert_eq!(CacheBackend3D::from_cli_name(backend.cli_name()), Some(backend));
        }

        let mut st = Gaia3DState::new(Path::new("__nonexistent_direct_hpx_test__"), None);
        assert_eq!(st.cache_backend, CacheBackend3D::Dr4, "DR4 is the default");
        st.set_cache_backend(CacheBackend3D::Dr3);
        st.initialized = true;
        st.set_offline_mode(true);
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1280.0, 720.0));

        // 1. Flying near M7 (~280 pc) while offline: flags curved bricks across dwarf & giant tiers, 0 net jobs
        st.camera.target = Vec3::new(278.4, -20.2, -21.9);
        st.camera.distance = 65.0;
        st.update_visible_cell_streaming(rect, 1.0);
        assert!(
            !st.direct_hpx_unloaded_visible.is_empty(),
            "DR3 near M7 must flag unloaded curved HEALPix bricks"
        );
        assert!(st.hpx_jobs_in_flight.is_empty());
        assert!(st.direct_hpx_unloaded_visible.iter().any(|(key, _)| key.tier >= 4));
        assert!(st.direct_hpx_unloaded_visible.iter().any(|(key, _)| key.tier <= 2));

        // 1b. Where a smaller box is on disk, the rest of the larger one is missing piece by piece.
        let key = st.direct_hpx_unloaded_visible[0].0;
        for child in key.children().skip(1) {
            st.box_index.insert(child);
        }
        st.stream_epoch += 1;
        st.update_visible_cell_streaming(rect, 1.5);
        let missing: Vec<BoxKey> = st.direct_hpx_unloaded_visible.iter().map(|m| m.0).collect();
        assert!(!missing.contains(&key));
        assert!(missing.iter().all(|k| !k.is_within(key) || *k == key.children().next().unwrap()));

        // 2. View from Earth at 0.0 EV (naked eye): ZERO unloaded bricks!
        st.apply_preset_view_from_earth(2.0);
        st.settings.exposure_ev = 0.0;
        st.animation = None;
        st.camera.target = Vec3::new(0.0, 0.0, 0.0);
        st.camera.distance = 0.02;
        st.update_visible_cell_streaming(rect, 3.0);
        assert!(
            st.direct_hpx_unloaded_visible.is_empty(),
            "DR3 from Earth at 0.0 EV needs zero bricks (allsky G<8.2 covers m_lim=6.5)"
        );

        // 3. Zoomed out 3,000 pc above the Galactic plane at m_lim=11.0:
        //    must surface T0 supergiant bricks and ZERO T5 dwarf bricks!
        st.settings.realistic_photometry = false;
        st.settings.viz_mag_limit = 11.0;
        st.camera.target = Vec3::new(0.0, 0.0, 0.0);
        st.camera.distance = 3000.0;
        st.camera.pitch = 1.2;
        st.update_visible_cell_streaming(rect, 4.0);
        assert!(
            st.direct_hpx_unloaded_visible.iter().any(|(key, _)| key.tier == 0),
            "Wide 3,000 pc DR3 view must surface Tier 0 bricks"
        );
        // Dwarfs only right around the camera, however far that is from the Sun.
        let eye = st.camera.build_view(rect).eye;
        for (key, _) in st.direct_hpx_unloaded_visible.iter().filter(|(key, _)| key.tier >= 5) {
            let distance = HpxFrustum3D::from_box(*key).unwrap().min_dist_to_point(eye);
            assert!(distance < 175.0, "{:?} is {:.0} pc away", key, distance);
        }
    }

    #[test]
    fn test_dr3_view_draws_exactly_the_visible_stars_m7() {
        check_drawn_stars("M7 close-up", Vec3::new(278.4, -20.2, -21.9), 65.0, -0.8, 0.25, 11.0, &[0.0, 20.0]);
    }

    #[test]
    fn test_dr3_view_draws_exactly_the_visible_stars_m6() {
        check_drawn_stars("M6 mid-range", Vec3::new(480.0, -35.0, -10.0), 140.0, -0.4, 0.35, 11.5, &[0.0]);
    }

    #[test]
    fn test_dr3_view_draws_exactly_the_visible_stars_solar_wide() {
        check_drawn_stars("Solar wide", Vec3::new(0.0, 0.0, 0.0), 260.0, -0.2, 0.30, 10.5, &[0.0]);
    }

    /// Rows of a made-up archive: 750 stars around M7, M6, Lagoon & the Sun.
    fn made_up_archive(faintest_g: f64) -> Vec<GaiaRow> {
        let anchors = [
            (278.4, -20.2, -21.9, 60.0),   // M7
            (480.0, -35.0, -10.0, 120.0),  // M6
            (1240.0, 120.0, -25.0, 260.0), // Lagoon
            (120.0, 40.0, 15.0, 90.0),     // Local shell
            (0.0, 0.0, 0.0, 25.0),         // Right around the Sun
        ];
        let mut rows = Vec::new();
        for (seq, k) in (1u64..).zip((0..750u64).map(|i| i % 150)) {
            let (ax, ay, az, spread) = anchors[(seq as usize - 1) / 150];
            let s = splitmix64(seq.wrapping_mul(0x9e3779b97f4a7c15) ^ k);
            let offset = |i: u64| (hash_unit_f64(s.wrapping_add(i)) - 0.5) * 2.0 * spread;
            let p = Vec3::new(ax + offset(0), ay + offset(1), az + offset(2));
            let parallax = 1000.0 / p.norm();
            let (ra, dec) = vec_to_radec_deg(galactic_to_icrs(p.normalize()));
            let ra = ra.rem_euclid(360.0);
            // Exact Gaia DR3 source_id encoding: order-12 NESTED ipix in bits [35..59]
            let ipix12 = cdshealpix::nested::get(12).hash(ra.to_radians(), dec.to_radians());
            rows.push(GaiaRow {
                source_id: (ipix12 << 35) | seq,
                ra,
                dec,
                parallax,
                parallax_error: 0.02,
                g_mag: (8.25 + (faintest_g - 8.25) * hash_unit_f64(s.wrapping_add(3))) as f32,
                bp_rp: 0.65,
            });
        }
        assert!(rows.len() == 750, "Expected many made-up stars, got {}", rows.len());
        rows
    }

    /// Download from the made-up archive what the view is missing. Returns the number of queries.
    fn download_missing(st: &mut Gaia3DState, archive: &[GaiaRow]) -> usize {
        let within = |order: u8, ipix: u64| -> Vec<GaiaRow> {
            let (first, last) = hpx_source_id_range(order, ipix);
            let inside = |r: &&GaiaRow| (first..=last).contains(&r.source_id);
            archive.iter().filter(inside).copied().collect()
        };
        let missing: Vec<BoxKey> = st.direct_hpx_unloaded_visible.iter().map(|m| m.0).collect();
        let jobs = plan_box_jobs(&missing);
        use rayon::prelude::*;
        let (cache_dir, tx) = (st.cache_dir.clone(), st.hpx_tx.clone());
        jobs.par_iter().for_each(|&job| {
            let result = store_boxes(&cache_dir, job, &|job: BoxJob, _: &mut usize| {
                Ok(Some(match job.patch {
                    Patch::AllSky => archive.to_vec(),
                    Patch::Pixel(order, ipix) => within(order, ipix),
                }))
            });
            assert_eq!(result.error, None);
            tx.send((job, result)).unwrap();
        });
        st.poll_background(1.0);
        jobs.len()
    }

    fn empty_state(name: &str, backend: CacheBackend3D) -> Gaia3DState {
        let dir = std::env::temp_dir().join(format!(
            "gaia3d_{}_{}_{}",
            name.replace(' ', "_"),
            backend.cli_name(),
            std::process::id()
        ));
        // An earlier run may have left files, and process IDs are used again.
        let _ = fs::remove_dir_all(&dir);
        let mut st = Gaia3DState::new(&dir, None);
        st.datasets.clear();
        st.rebuild_base_stars();
        st.initialized = true;
        st.set_offline_mode(true);
        st.set_cache_backend(backend);
        st
    }

    /// IDs of the stars on screen that are brighter than the limit, in order. A star that is loaded twice
    /// is listed twice.
    fn ids_on_screen<'a>(
        view: &View3D,
        mag_limit: f32,
        stars: impl Iterator<Item = &'a Star3D>,
    ) -> Vec<u64> {
        let mut ids: Vec<u64> = stars
            .filter_map(|s| {
                let (sx, sy, _) = view.project_f32(s.x, s.y, s.z)?;
                let on_screen = view.rect.contains(egui::pos2(sx, sy));
                let app_mag = view.app_mag(s.abs_mag, s.x, s.y, s.z);
                (on_screen && app_mag <= mag_limit).then_some(s.catalog_id)
            })
            .collect();
        ids.sort_unstable();
        ids
    }

    /// Fill the view of an empty cache one query at a time.
    fn check_filling(target: Vec3, distance: f64, mag_limit: f32) -> Gaia3DState {
        let rect = test_viewport();
        let archive = made_up_archive(20.0);
        let all: Vec<Star3D> = archive.iter().map(star_from_row).collect();
        let name = format!("filling {:.0} {:.0}", target.norm(), distance);
        let mut st = empty_state(&name, CacheBackend3D::Dr3);
        st.camera.target = target;
        st.camera.distance = distance;
        st.settings.viz_mag_limit = mag_limit;
        let view = st.camera.build_view(rect);
        let expected = ids_on_screen(&view, mag_limit, all.iter());
        assert!(expected.len() > 20);

        st.update_visible_cell_streaming(rect, 1.0);
        let missing: Vec<BoxKey> = st.direct_hpx_unloaded_visible.iter().map(|m| m.0).collect();
        // Every visible star that is not loaded is in a box that is marked.
        for star in all.iter().filter(|s| expected.binary_search(&s.catalog_id).is_ok()) {
            let row = archive.iter().find(|r| r.source_id == star.catalog_id).unwrap();
            let (tier, shell) = tier_and_shell(row).unwrap();
            let marked = missing.iter().filter(|k| (k.tier, k.shell) == (tier, shell));
            assert_eq!(marked.filter(|k| k.contains(star)).count(), 1, "{:?}", star);
        }

        let mut previous = 0;
        for job in plan_box_jobs(&missing) {
            st.direct_hpx_unloaded_visible.retain(|(key, _)| job.covers(*key));
            download_missing(&mut st, &archive);
            load_everything_on_disk(&mut st, rect);
            let ids = ids_on_screen(&view, mag_limit, st.loaded_stars());
            assert!(ids.windows(2).all(|w| w[0] < w[1]), "a star is there twice");
            assert!(ids.len() >= previous);
            previous = ids.len();
        }
        assert!(st.direct_hpx_unloaded_visible.is_empty(), "nothing is marked in the end");
        assert_eq!(ids_on_screen(&view, mag_limit, st.loaded_stars()), expected);
        let _ = fs::remove_dir_all(&st.cache_dir);
        st
    }

    #[test]
    fn test_distant_view_gets_stars_too_faint_for_the_old_limit() {
        let st = check_filling(Vec3::new(1240.0, 120.0, -25.0), 200.0, 13.0);
        assert!(st.loaded_stars().any(|s| s.g_mag > 15.2));
    }

    #[test]
    fn test_boxes_around_the_sun_hold_the_nearest_stars_from_inside() {
        check_filling_around_the_sun(8.0);
    }

    #[test]
    fn test_boxes_around_the_sun_hold_the_nearest_stars_from_outside() {
        check_filling_around_the_sun(90.0);
    }

    fn check_filling_around_the_sun(distance: f64) {
        let st = check_filling(Vec3::new(0.0, 0.0, 0.0), distance, 11.0);
        assert!(st.loaded_stars().any(|s| s.dist_pc < 20.0));
        assert!(!st.datasets.contains_key("local"));
    }

    #[test]
    fn test_dr4_view_shows_exactly_the_visible_stars_of_the_store() {
        check_dr4_views("dr4 store", |dir| {
            let store = dir.join("stars.db");
            (crate::dr4_store::write_test_store(&store), Dr4Source::Sqlite(store))
        });
    }

    #[test]
    fn test_dr4_view_shows_exactly_the_visible_stars_of_the_packed_files() {
        check_dr4_views("dr4 folder", |dir| {
            let files = dir.join("packed");
            (crate::dr4_packed::write_test_files(&files), Dr4Source::Folder(files))
        });
    }

    #[test]
    fn test_dr4_view_shows_exactly_the_visible_stars_of_a_server() {
        check_dr4_views("dr4 server", |dir| {
            let files = dir.join("packed");
            let all = crate::dr4_packed::write_test_files(&files);
            crate::dr4_packed::write_octree(&files, &dir.join("made")).unwrap();
            let failing = Behavior { fail_every: 4, ..Default::default() };
            (all, Dr4Source::Server(TestServer::start(&files, failing).url))
        });
    }

    #[test]
    fn test_dr4_view_shows_exactly_the_visible_stars_of_the_chunk_files() {
        check_dr4_views("dr4 chunks", |dir| {
            let files = dir.join("chunks");
            (crate::dr4_packed::write_test_chunks(&files), Dr4Source::Folder(files))
        });
    }

    #[test]
    fn test_dr4_view_shows_exactly_the_visible_stars_of_a_server_with_chunk_files() {
        check_dr4_views("dr4 chunk server", |dir| {
            let files = dir.join("chunks");
            let all = crate::dr4_packed::write_test_chunks(&files);
            let failing = Behavior { fail_every: 4, ..Default::default() };
            (all, Dr4Source::Server(TestServer::start(&files, failing).url))
        });
    }

    #[test]
    fn test_dr4_shows_all_visible_stars_from_two_orders_of_chunks_in_a_folder() {
        check_two_orders("two chunk folders", None);
    }

    #[test]
    fn test_dr4_shows_all_visible_stars_from_two_orders_of_chunks_on_a_server() {
        check_two_orders("two chunk servers", Some(0));
    }

    #[test]
    fn test_dr4_shows_all_visible_stars_from_two_orders_of_chunks_on_a_failing_server() {
        check_two_orders("bad two chunk servers", Some(4));
    }

    fn check_two_orders(name: &str, fail_every: Option<usize>) {
        check_dr4_views(name, |dir| {
            let files = dir.join("chunks");
            let all = crate::dr4_packed::write_both_test_chunks(&files, crate::dr4_chunks::SETS);
            let source = match fail_every {
                None => Dr4Source::Folder(files),
                Some(fail_every) => {
                    let behavior = Behavior { fail_every, ..Default::default() };
                    Dr4Source::Server(TestServer::start(&files, behavior).url)
                }
            };
            (all, source)
        });
    }

    #[test]
    fn test_dr4_keeps_its_stars_while_other_files_are_opened() {
        let mut st = empty_state("dr4 switches", CacheBackend3D::Dr3);
        let files = st.cache_dir.join("chunks");
        crate::dr4_packed::write_both_test_chunks(&files, crate::dr4_chunks::SETS);
        let server = TestServer::start(&files, Behavior::default());
        let rect = test_viewport();
        st.dr4.source = Dr4Source::Server(server.url.clone());
        st.camera.distance = 300.0;
        st.set_offline_mode(false);
        st.set_cache_backend(CacheBackend3D::Dr4);
        st.wait_for_dr4();
        load_everything_on_disk(&mut st, rect);
        let as_seen = from_files(&st).count();
        assert!(as_seen > 100);
        let is_dust_free = |st: &Gaia3DState| st.dr4.open.as_ref().unwrap().index.is_dust_free();

        // The sky is never dark in between, not even if nothing arrives. That can take a while.
        let stuck = Behavior { delay: Duration::from_millis(500), ..Default::default() };
        st.set_without_dust(true);
        assert_eq!(from_files(&st).count(), as_seen);
        st.wait_for_dr4();
        assert!(is_dust_free(&st));
        server.set_behavior(stuck);
        for (clock, shown) in [(1.0, as_seen), (2.0, as_seen), (1.0 + MAX_SWITCH_S, 0)] {
            st.update_visible_cell_streaming(rect, clock);
            assert_eq!(from_files(&st).count(), shown, "at {clock}");
        }
        server.set_behavior(Behavior::default());
        st.set_without_dust(false);
        st.wait_for_dr4();
        load_everything_on_disk(&mut st, rect);
        assert_eq!(from_files(&st).count(), as_seen);
        // Start over with nothing on disk.
        let source = st.dr4.source.clone();
        st.dr4.open = None;
        // Threads that were still downloading may write one more file.
        let start = std::time::Instant::now();
        while let Err(e) = fs::remove_dir_all(st.cache_dir.join("dr4_server")) {
            assert!(start.elapsed() < Duration::from_secs(20), "{e}");
            std::thread::sleep(Duration::from_millis(5));
        }
        st.set_dr4_source(source);
        st.wait_for_dr4();
        load_everything_on_disk(&mut st, rect);

        // Paused before the other files were ever opened: nothing is lost, and it goes on by itself later.
        st.set_offline_mode(true);
        st.update_visible_cell_streaming(rect, 1.0);
        let requests = server.requests();
        st.set_without_dust(true);
        st.wait_for_dr4();
        st.update_visible_cell_streaming(rect, 1.0);
        assert!(st.dr4.problem().unwrap().contains("paused"));
        assert!(st.dr4.wants_no_dust() && !st.dr4.is_without_dust());
        assert_eq!((server.requests(), from_files(&st).count()), (requests, as_seen));
        st.set_offline_mode(false);
        st.update_visible_cell_streaming(rect, 1.0);
        st.wait_for_dr4();
        assert!(st.dr4.is_without_dust() && is_dust_free(&st));
        assert_eq!(st.dr4.problem(), None);
        load_everything_on_disk(&mut st, rect);
        let without_dust = from_files(&st).count();
        assert!(without_dust > as_seen);

        // Back and forth faster than files can be opened.
        st.set_without_dust(false);
        st.set_without_dust(true);
        assert!(st.dr4.opening.is_none() && st.dr4.is_without_dust());
        st.wait_for_dr4();
        load_everything_on_disk(&mut st, rect);
        assert!(is_dust_free(&st));
        assert_eq!(from_files(&st).count(), without_dust);

        // Both are kept on disk by now.
        st.set_offline_mode(true);
        // A download that had started before still reaches the server.
        let mut requests = server.requests();
        loop {
            std::thread::sleep(Duration::from_millis(200));
            if server.requests() == requests {
                break;
            }
            requests = server.requests();
        }
        for wants_no_dust in [false, true] {
            st.set_without_dust(wants_no_dust);
            st.wait_for_dr4();
            assert_eq!((st.dr4.is_without_dust(), is_dust_free(&st)), (wants_no_dust, wants_no_dust));
            load_everything_on_disk(&mut st, rect);
            assert!(from_files(&st).count() >= as_seen);
        }
        assert_eq!(server.requests(), requests);

        // Without these files, the usual ones have to do.
        st.set_offline_mode(false);
        st.set_without_dust(false);
        st.wait_for_dr4();
        fs::remove_dir_all(files.join(crate::dr4_chunks::SETS[1])).unwrap();
        st.set_without_dust(true);
        st.wait_for_dr4();
        assert!(st.dr4.is_without_dust() && !is_dust_free(&st));
        load_everything_on_disk(&mut st, rect);
        assert_eq!(st.dr4.problem(), None);
        assert!(from_files(&st).count() > as_seen);
        let _ = fs::remove_dir_all(&st.cache_dir);
    }

    /// Without those of the list in `src/bright_stars.rs`.
    fn from_files(st: &Gaia3DState) -> impl Iterator<Item = &Star3D> {
        st.loaded_stars().filter(|s| s.layer != LAYER_CURATED && !crate::bright_stars::replaces(s.catalog_id))
    }

    /// Compare what several views show with all stars of a source.
    fn check_dr4_views(name: &str, make_source: impl FnOnce(&Path) -> (Vec<Star3D>, Dr4Source)) {
        let mut st = empty_state(name, CacheBackend3D::Dr3);
        let (all, source) = make_source(&st.cache_dir);
        st.dr4.source = source;
        st.set_offline_mode(false);
        // One bright star is in both catalogs, and the other is missing in Gaia.
        let (x, y, z) = (all[0].x, all[0].y, all[0].z);
        let hip = |id, x, y, z| Star3D { catalog_id: id, x, y, z, layer: LAYER_CURATED, ..all[0] };
        st.datasets.insert("hipparcos".to_string(), vec![hip(1, x, y, z), hip(2, -x, y, z)]);
        // The bright DR3 stars must not be drawn on top.
        let dr3 = Star3D { catalog_id: 3, layer: LAYER_ALLSKY, ..all[0] };
        st.datasets.insert("allsky".to_string(), vec![dr3]);
        st.set_cache_backend(CacheBackend3D::Dr4);
        st.wait_for_dr4();
        let mut clock = 0.0;
        while st.dr4.open.is_none() && clock < 100.0 {
            // A server can fail right at the start.
            clock += DR4_RETRY_S + 1.0;
            st.update_visible_cell_streaming(test_viewport(), clock);
            st.wait_for_dr4();
        }
        assert_eq!(st.dr4.error, None);
        let base: Vec<u64> = st.stars.stars.iter().map(|s| s.catalog_id).collect();
        assert_eq!(base.len(), crate::bright_stars::stars(false).len());
        assert!(!base.contains(&2), "DR4 does not need the catalog of Hipparcos");
        assert_eq!(st.missing_bright_2d.len(), 1, "the 2D map goes by DR3");

        // The same stars without dust. Many of them are a lot brighter.
        let knows_dust = st.dr4.knows_dust();
        assert_eq!(knows_dust, name.contains("chunk"));
        let files = Dr4Source::Folder(st.cache_dir.join("chunks"));
        let without_dust: Vec<Star3D> = if knows_dust {
            let open = OpenDr4::open(&files, &st.cache_dir, &AtomicU64::new(0), Arc::default(), None).unwrap();
            let cubes = open.index.random_cubes(usize::MAX);
            cubes.iter().flat_map(|c| open.reader.load(*c, Dr4Distances::All, true).unwrap()).collect()
        } else {
            Vec::new()
        };
        assert_eq!(without_dust.len(), if knows_dust { all.len() } else { 0 });
        let mut set_without_dust = |st: &mut Gaia3DState, without: bool| {
            st.set_without_dust(without);
            st.wait_for_dr4();
            while st.dr4.is_without_dust() != (without && knows_dust) && clock < 10_000.0 {
                // Opening the files for it can fail as well.
                clock += DR4_RETRY_S + 1.0;
                st.update_visible_cell_streaming(test_viewport(), clock);
                st.wait_for_dr4();
            }
            let is_dust_free = st.dr4.open.as_ref().unwrap().index.is_dust_free();
            // A damaged answer looks as if there were no such files.
            assert!(is_dust_free == (without && name.starts_with("two")) || name.starts_with("bad"));
        };

        // Stars are chosen in the same way wherever they come from. With a server, each chunk is read from a file
        // of its own, which takes long, so every view gets just one choice there. The last one has all stars.
        let is_server = matches!(st.dr4.source, Dr4Source::Server(_));
        let rect = test_viewport();
        for (i, (target, distance, limit)) in [
            (Vec3::new(0.0, 0.0, 0.0), 30.0, 12.0),
            (Vec3::new(0.0, 0.0, 0.0), 400.0, 11.0),
            (Vec3::new(1300.0, -400.0, 50.0), 150.0, 12.5),
        ]
        .into_iter()
        .enumerate()
        {
            let mut seen = 0;
            let choices = if is_server { &Dr4Distances::CHOICES[i..=i] } else { &Dr4Distances::CHOICES[..] };
            for &distances in choices {
                st.set_dr4_distances(distances);
                st.camera.target = target;
                st.camera.distance = distance;
                st.settings.viz_mag_limit = limit;
                load_everything_on_disk(&mut st, rect);
                let view = st.camera.build_view(rect);
                let wanted = all.iter().filter(|s| s.catalog_id % 3 <= distances as u64);
                let expected = ids_on_screen(&view, limit, wanted);
                let stars = from_files(&st);
                assert_eq!(ids_on_screen(&view, limit, stars), expected);
                assert!(expected.len() > seen, "only {} stars", expected.len());
                seen = expected.len();

                set_without_dust(&mut st, true);
                load_everything_on_disk(&mut st, rect);
                if knows_dust {
                    let wanted = without_dust.iter().filter(|s| s.catalog_id % 3 <= distances as u64);
                    let more = ids_on_screen(&view, limit, wanted);
                    let stars = from_files(&st);
                    assert_eq!(ids_on_screen(&view, limit, stars), more);
                    assert!(more.len() > expected.len(), "{} and {} stars", more.len(), expected.len());
                } else {
                    let stars = from_files(&st);
                    assert_eq!(ids_on_screen(&view, limit, stars), expected);
                }
                set_without_dust(&mut st, false);
                load_everything_on_disk(&mut st, rect);
            }
        }
        assert!(st.loaded_stars().any(|s| s.catalog_designation().starts_with("Gaia DR4 ")));
        // Only the first kind of stars has a parallax to show, and to limit the error of.
        st.settings.max_plx_rel_err_pct = 19.0;
        for s in from_files(&st).filter(|s| s.catalog_id % 3 > 0) {
            assert_eq!(s.dist_bounds_sigma(1.0), (s.dist_pc, s.dist_pc));
            assert!(!st.settings.star_passes_cutoff(s, st.camera.target));
        }

        // Coming back from DR3 must not open DR4 again: when that is done, all stars would blink.
        st.set_cache_backend(CacheBackend3D::Dr3);
        st.set_cache_backend(CacheBackend3D::Dr4);
        assert!(st.dr4.open.is_some() && st.dr4.opening.is_none());
        load_everything_on_disk(&mut st, rect);
        let loaded = st.loaded_stars().count();
        st.poll_background(clock);
        assert!(loaded > 1 && st.loaded_stars().count() == loaded);
        let _ = fs::remove_dir_all(&st.cache_dir);
    }

    #[test]
    fn test_bright_stars_come_from_the_list_and_never_move() {
        let mut st = empty_state("dr4 bright", CacheBackend3D::Dr3);
        // The files have some stars of the list at another distance, as good, estimated and unreliable ones.
        let listed: Vec<Star3D> = crate::bright_stars::stars(false).iter().filter(|s| s.layer != LAYER_CURATED).step_by(97).copied().collect();
        let files = st.cache_dir.join("chunks");
        let all = crate::dr4_packed::write_test_chunks_with(&files, &listed);
        st.dr4.source = Dr4Source::Folder(files);
        st.set_cache_backend(CacheBackend3D::Dr4);
        st.wait_for_dr4();
        assert_eq!(st.dr4.error, None);
        let rect = test_viewport();
        let open = st.dr4.open.clone().unwrap();
        let crate::dr4_source::Dr4Map::Chunks(index) = &open.index else { panic!() };
        assert_eq!(index.replaced.len(), listed.len());
        let mut shown_before = None;
        for distances in Dr4Distances::CHOICES {
            st.set_dr4_distances(distances);
            (st.camera.target, st.camera.distance, st.settings.viz_mag_limit) = (Vec3::new(0.0, 0.0, 0.0), 1.0, 30.0);
            load_everything_on_disk(&mut st, rect);
            let is_shown = |s: &&Star3D| st.settings.star_passes_cutoff(s, st.camera.target);
            let of = |id: u64| st.loaded_stars().filter(is_shown).filter(move |s| s.catalog_id == id).copied().collect::<Vec<_>>();
            let shown: Vec<Vec<Star3D>> = listed.iter().map(|s| of(s.catalog_id)).collect();
            assert!(shown.iter().zip(&listed).all(|(shown, s)| shown == &[*s]), "each is shown once, where the list has it");
            assert_eq!(*shown_before.get_or_insert(shown.clone()), shown);
        }
        assert!(all > listed.len());
        let _ = fs::remove_dir_all(&st.cache_dir);
    }

    #[test]
    fn test_dr4_marks_what_is_not_downloaded_and_pauses() {
        let mut st = empty_state("dr4 marks", CacheBackend3D::Dr3);
        let files = st.cache_dir.join("packed");
        crate::dr4_packed::write_test_files(&files);
        crate::dr4_packed::write_octree(&files, &st.cache_dir.join("made")).unwrap();
        let server = TestServer::start(&files, Behavior::default());
        let rect = test_viewport();
        st.dr4.source = Dr4Source::Server(server.url.clone());
        st.camera.distance = 300.0;
        assert!(st.offline_mode);
        st.set_cache_backend(CacheBackend3D::Dr4);
        st.wait_for_dr4();
        st.update_visible_cell_streaming(rect, 1.0);
        assert!(st.dr4.problem().unwrap().contains("paused") && st.dr4.opening.is_none());
        assert_eq!(server.requests(), 0);

        // It opens by itself when downloads go on. Then they are paused again, before the first block.
        st.set_offline_mode(false);
        st.update_visible_cell_streaming(rect, 1.0);
        st.wait_for_dr4();
        // The lists, after a look for the newer folders and for a list of versions.
        assert_eq!((st.dr4.problem(), server.requests()), (None, 5));
        st.set_offline_mode(true);
        for _ in 0..5 {
            st.poll_background(1.0);
            st.update_visible_cell_streaming(rect, 1.0);
            std::thread::sleep(Duration::from_millis(150));
        }
        let missing = st.active_unloaded_count();
        assert!(missing > 10 && st.active_streaming_unloaded_count() == 0);
        assert_eq!((server.requests(), st.active_queue_len(), st.disk_loads_pending), (5, 0, 0));
        let view = st.camera.build_view(rect);
        let boxes = collect_unloaded_boxes(&st, view.eye);
        assert_eq!(boxes.len(), missing, "every missing cube is marked");
        let limit = st.settings.streaming_mag_limit() + NEARBY_EXTRA_MAG as f64;
        assert!(boxes.iter().all(|b| b.brightest_app_mag < limit));

        st.set_offline_mode(false);
        load_everything_on_disk(&mut st, rect);
        assert!(server.requests() > 4 && st.active_unloaded_count() == 0);
        assert!(st.loaded_stars().count() > 1_000);
        let _ = fs::remove_dir_all(&st.cache_dir);
    }

    #[test]
    fn test_missing_dr4_store_is_reported_and_not_created() {
        let mut st = empty_state("no dr4", CacheBackend3D::Dr3);
        let store = st.cache_dir.join("stars.db");
        st.dr4.source = Dr4Source::Sqlite(store.clone());
        st.set_cache_backend(CacheBackend3D::Dr4);
        st.wait_for_dr4();
        assert!(st.dr4.error.as_ref().unwrap().contains("does not exist"));
        st.update_visible_cell_streaming(test_viewport(), 1.0);
        assert!(!store.exists() && st.active_queue_len() == 0);
    }

    fn check_drawn_stars(
        label: &str,
        target: Vec3,
        dist: f64,
        yaw: f64,
        pitch: f64,
        m_lim: f32,
        jitter_scales: &[f32],
    ) {
        let archive = made_up_archive(15.15);
        let all: Vec<Star3D> = archive.iter().map(star_from_row).collect();
        let rect = test_viewport();
        let mut st = empty_state(label, CacheBackend3D::Dr3);
        st.camera.target = target;
        st.camera.distance = dist;
        st.camera.yaw = yaw;
        st.camera.pitch = pitch;
        st.settings.viz_mag_limit = m_lim;
        st.update_visible_cell_streaming(rect, 1.0);
        download_missing(&mut st, &archive);
        load_everything_on_disk(&mut st, rect);
        assert_eq!(st.active_unloaded_count(), 0, "'{}': all data was provided", label);
        let _ = fs::remove_dir_all(&st.cache_dir);

        let view = st.camera.build_view(rect);
        // Lists, not sets: a star loaded twice must not go unnoticed.
        let expected = ids_on_screen(&view, m_lim, all.iter());
        assert!(!expected.is_empty(), "Pose '{}' should have visible stars", label);
        assert_eq!(ids_on_screen(&view, m_lim, st.loaded_stars()), expected, "'{}'", label);

        // Culling whole bricks and faint brick tails must not lose a single drawn star.
        let ctx = egui::Context::default();
        for realistic in [false, true] {
            st.settings.realistic_photometry = realistic;
            st.settings.exposure_ev = 4.0;
            for &jitter_scale in jitter_scales {
                st.settings.transverse_jitter_experiment = jitter_scale > 0.0;
                st.settings.transverse_jitter_scale = jitter_scale;
                let mut drawn = 0;
                let _ = ctx.run(egui::RawInput::default(), |ctx| {
                    let painter = ctx.layer_painter(egui::LayerId::background());
                    drawn = render_gaia_3d_viewport(ctx, &painter, rect, &mut st, None).stars_drawn;
                });
                let all = count_without_culling(&st, &st.camera.build_view(rect));
                assert!(drawn > 0);
                assert_eq!(drawn, all, "'{label}' {realistic} {jitter_scale}");
            }
            st.settings.transverse_jitter_experiment = false;
        }
    }

    #[test]
    fn test_question_marks_use_few_font_sizes() {
        let ctx = egui::Context::default();
        let mut stamp = QuestionMarkStamp::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            for i in 0..2_000 {
                let size = 6.8 + 9.2 * i as f32 / 2_000.0;
                stamp.draw(&painter, egui::pos2(50.0, 50.0), size, egui::Color32::WHITE);
            }
        });
        assert!(stamp.by_half_px.len() <= 20, "{} sizes", stamp.by_half_px.len());
    }

    #[test]
    fn test_dr4_catalog_switches_between_releases() {
        let mut st = empty_state("dr4 catalog switch", CacheBackend3D::Dr3);
        let root = st.cache_dir.join("versioned_root");
        let r1 = root.join("releases").join("v1-before");
        let r2 = root.join("releases").join("v2-after");
        let s1 = crate::dr4_packed::write_test_chunks(&r1);
        let s2 = crate::dr4_packed::write_test_chunks(&r2);
        let catalog = format!(
            r#"{{
  "format": "dr4-catalog-1",
  "default": "v1-before",
  "releases": [
    {{
      "id": "v1-before",
      "label": "Before (baseline)",
      "path": "releases/v1-before",
      "created": "2026-12-27T00:00:00Z",
      "stars": {},
      "recipe": {{ "distvel_mode": "none", "bands": ["seen"] }},
      "coverage": {{ "kind": "all" }}
    }},
    {{
      "id": "v2-after",
      "label": "After (gdr4distvel)",
      "path": "releases/v2-after",
      "created": "2026-12-29T00:00:00Z",
      "stars": {},
      "recipe": {{ "distvel_mode": "replace-weak", "bands": ["seen"] }},
      "coverage": {{
        "kind": "regions",
        "regions": [{{ "order": 6, "ipix": 28711, "l_deg": 356.1, "b_deg": -4.5, "radius_deg": 0.65 }}]
      }}
    }}
  ]
}}"#,
            s1.len(),
            s2.len()
        );
        fs::write(root.join("catalog.json"), catalog).unwrap();

        st.set_cache_backend(CacheBackend3D::Dr4);
        st.set_dr4_source(Dr4Source::Folder(root.clone()));
        st.wait_for_dr4();
        assert_eq!(st.dr4.problem(), None);
        assert_eq!(st.dr4.active_release.as_deref(), Some("v1-before"));
        assert_eq!(st.dr4.source, Dr4Source::Folder(r1.clone()));
        assert_eq!(st.dr4.swap_candidate().map(|r| r.id.as_str()), Some("v2-after"));

        st.select_dr4_release("v2-after");
        st.wait_for_dr4();
        assert_eq!(st.dr4.problem(), None);
        assert_eq!(st.dr4.active_release.as_deref(), Some("v2-after"));
        assert_eq!(st.dr4.source, Dr4Source::Folder(r2.clone()));
        assert!(st.dr4.active_release_entry().unwrap().coverage.is_partial());

        st.swap_dr4_release();
        st.wait_for_dr4();
        assert_eq!(st.dr4.active_release.as_deref(), Some("v1-before"));
        assert_eq!(st.dr4.source, Dr4Source::Folder(r1));
        let _ = fs::remove_dir_all(&st.cache_dir);
    }

    #[test]
    fn test_a_server_can_have_other_versions_next_to_the_usual_one() {
        use crate::dr4_server::test_server::{Behavior, TestServer};
        let mut st = empty_state("dr4 server catalog", CacheBackend3D::Dr3);
        let root = st.cache_dir.join("server");
        crate::dr4_packed::write_test_chunks(&root);
        crate::dr4_packed::write_test_chunks(&root.join("releases").join("with-members"));
        let server = TestServer::start(&root, Behavior::default());
        let source = Dr4Source::Server(server.url.clone());

        // Without a list, there is only one.
        st.set_offline_mode(false);
        st.set_cache_backend(CacheBackend3D::Dr4);
        st.set_dr4_source(source.clone());
        st.wait_for_dr4();
        assert_eq!((st.dr4.problem(), st.dr4.release(), st.dr4.recipe()), (None, "", ""));

        let entry = |id: &str, path: &str, mode: &str| {
            format!(r#"{{"id": "{id}", "label": "{id}", "path": "{path}", "created": "", "stars": 1,
                "recipe": {{"distvel_mode": "{mode}", "bands": []}}, "coverage": {{"kind": "all"}}}}"#)
        };
        let (usual, other) = (entry("current", ".", "none"), entry("with-members", "releases/with-members", "kinegeo-members"));
        let list = format!(r#"{{"format": "dr4-catalog-1", "default": "current", "releases": [{usual}, {other}]}}"#);
        fs::write(root.join("catalog.json"), list).unwrap();
        st.set_dr4_source(source.clone());
        st.wait_for_dr4();
        assert_eq!((st.dr4.problem(), st.dr4.release()), (None, "current"));
        assert_eq!(st.dr4.source, source);
        st.choose_dr4_release("with-members");
        st.wait_for_dr4();
        assert_eq!((st.dr4.problem(), st.dr4.release(), st.dr4.recipe()), (None, "with-members", "kinegeo-members"));
        assert_eq!(st.dr4.source, Dr4Source::Server(format!("{}/releases/with-members", server.url)));
        st.choose_dr4_release("nonsense");
        assert_eq!(st.dr4.release(), "with-members");

        // Without a connection, it still knows them, and which one is the usual one.
        st.set_offline_mode(true);
        st.set_dr4_source(source.clone());
        st.wait_for_dr4();
        assert_eq!((st.dr4.problem(), st.dr4.release()), (None, "current"));
        st.choose_dr4_release("with-members");
        st.wait_for_dr4();
        assert_eq!((st.dr4.problem(), st.dr4.release()), (None, "with-members"));
        st.set_offline_mode(false);

        // A link can come before the list.
        st.set_dr4_source(source);
        st.choose_dr4_release("with-members");
        st.wait_for_dr4();
        st.poll_background(0.0);
        st.wait_for_dr4();
        assert_eq!((st.dr4.problem(), st.dr4.release()), (None, "with-members"));
        let _ = fs::remove_dir_all(&st.cache_dir);
    }

    #[test]
    fn test_slow_frames_count_even_if_no_other_follows() {
        let mut perf = FramePerf::default();
        // The next frame counts the first one.
        let frame = |ms, waited_ms, is_alone| crate::whole_frame::Whole { ms, waited_ms, is_alone };
        assert_eq!(perf.note_whole(1.0, &[frame(200.0, 0.0, false), frame(2.0, 0.0, true)]), None);
        assert_eq!((perf.avg_whole_ms, perf.worst_whole_ms), (101.0, 200.0));
        assert_eq!(perf.note_whole(1.5, &[frame(80.0, 0.0, true), frame(310.0, 10.0, true), frame(400.0, 0.0, false)]), Some(300.0));
        // Behind other ones.
        assert_eq!(perf.note_whole(2.0, &[frame(47.0, 31.0, true)]), None);
        assert_eq!(perf.note_whole(9.0, &[frame(5.0, 0.0, true)]), None);
        assert_eq!(perf.worst_whole_ms, 5.0);
    }

    #[test]
    fn test_frame_perf_harmonic_and_worst_1s() {
        let mut perf = FramePerf::default();
        // Alternating 40 ms stutter + 4 ms cached frame => true avg is 22 ms (45.45 fps), NOT (25+250)/2 = 137.5 fps!
        let mut t = 0.0;
        for i in 0..20 {
            let dt = if i % 2 == 0 { 40.0 } else { 4.0 };
            let cpu = if i % 2 == 0 { 12.0 } else { 1.5 };
            t += dt as f64 / 1000.0;
            perf.map_ms = 0.25 * cpu;
            perf.record(t, Some(dt), cpu);
        }
        assert!((perf.avg_ms - 22.0).abs() < 0.2, "avg_ms={}", perf.avg_ms);
        assert!((perf.avg_fps - 1000.0 / 22.0).abs() < 0.5, "avg_fps={}", perf.avg_fps);
        assert!((perf.worst_ms - 40.0).abs() < 0.1, "worst_ms={}", perf.worst_ms);
        assert!((perf.worst_map_ms - 3.0).abs() < 0.1 && (perf.avg_map_ms - 0.25 * perf.avg_cpu_ms).abs() < 0.01);
        assert!((perf.worst_cpu_ms - 12.0).abs() < 0.1, "worst_cpu_ms={}", perf.worst_cpu_ms);

        // After > 1s of clean 8 ms frames, the old 40 ms spike ages out.
        for _ in 0..140 {
            t += 0.008;
            perf.record(t, Some(8.0), 2.0);
        }
        assert!((perf.worst_ms - 8.0).abs() < 0.1, "aged worst_ms={}", perf.worst_ms);
        assert!((perf.avg_fps - 125.0).abs() < 1.0, "aged avg_fps={}", perf.avg_fps);
    }

    fn test_viewport() -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1280.0, 720.0))
    }

    /// Run frames until the background loader has delivered every visible chunk that is on disk.
    fn load_everything_on_disk(st: &mut Gaia3DState, rect: egui::Rect) {
        let start = std::time::Instant::now();
        loop {
            st.update_visible_cell_streaming(rect, 1.0);
            // The DR4 server of a test is as good as a disk.
            let downloads = if st.offline_mode { 0 } else { st.dr4.unloaded_visible.len() };
            if st.disk_loads_pending + downloads == 0 {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(60), "background loads never finished");
            std::thread::sleep(Duration::from_millis(1));
            st.poll_background(1.0);
        }
    }
}
