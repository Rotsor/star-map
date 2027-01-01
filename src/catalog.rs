use crate::wcs::TanWcs;

/// Unified per-observatory signature colors (no per-picture rainbow clutter).
pub const COLOR_ROMAN: [u8; 3] = [90, 215, 255]; // Roman: crisp cyan
pub const COLOR_HUBBLE: [u8; 3] = [205, 138, 255]; // Hubble: purple
pub const COLOR_JWST: [u8; 3] = [255, 198, 72]; // JWST: gold mirror amber
pub const COLOR_RUBIN: [u8; 3] = [72, 232, 165]; // Rubin: emerald green (distinct from Roman cyan)
pub const COLOR_ESO: [u8; 3] = [255, 128, 112]; // ESO: coral red
pub const COLOR_EUCLID: [u8; 3] = [108, 166, 255]; // Euclid: cobalt blue
pub const COLOR_CHANDRA: [u8; 3] = [255, 108, 168]; // Chandra X-Ray: rose-magenta
pub const COLOR_GROUND: [u8; 3] = [165, 200, 232]; // Wide-field ground overlays (DESI / DECaPS)

/// Coordinate frame of a CDS HiPS background sky survey.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurveyFrame {
    Equatorial,
    Galactic,
}

/// Optional 32-bit floating-point FITS HDR streaming mode for raw scientific flux maps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HdrSurveyMode {
    /// 3-channel 32-bit float FITS (Red=Rp, Green=G, Blue=Bp) with Lupton color-preserving HDR stretch.
    GaiaRgb {
        rp_url: &'static str,
        g_url: &'static str,
        bp_url: &'static str,
    },
    /// Single-channel 32-bit float FITS (e.g. Gaia star density) with custom HDR stretch & colormap.
    ScalarFits,
}

/// Definition of a HiPS telescope survey (all-sky base survey or sparse high-res overlay).
#[derive(Debug, Clone)]
pub struct SkySurvey {
    pub id: &'static str,
    pub name: &'static str,
    pub band: &'static str,
    pub description: &'static str,
    pub base_url: &'static str,
    pub tile_ext: &'static str,
    pub min_order: u8,
    pub max_order: u8,
    pub frame: SurveyFrame,
    /// True for partial-sky transparent-PNG overlays (Rubin First Look, Hubble EPO) where 404 means empty sky.
    pub is_sparse_overlay: bool,
}

impl SkySurvey {
    pub fn hdr_mode(&self) -> Option<HdrSurveyMode> {
        match self.id {
            "gaia_dr3_hdr_rgb" => Some(HdrSurveyMode::GaiaRgb {
                rp_url: "https://alasky.cds.unistra.fr/ancillary/GaiaDR3/Rp-flux-map",
                g_url: "https://alasky.cds.unistra.fr/ancillary/GaiaDR3/G-flux-map",
                bp_url: "https://alasky.cds.unistra.fr/ancillary/GaiaDR3/Bp-flux-map",
            }),
            "gaia_dr3_hdr_density" => Some(HdrSurveyMode::ScalarFits),
            _ => None,
        }
    }
}

/// Curated showcase field for a non-Roman observatory overlay (Vera C. Rubin or Hubble).
#[derive(Debug, Clone)]
pub struct ObservatoryShowcase {
    #[allow(dead_code)]
    pub observatory: &'static str,
    pub name: &'static str,
    pub subtitle: &'static str,
    pub ra_deg: f64,
    pub dec_deg: f64,
    pub fov_deg: f64,
    /// Angular radius (degrees) of this picture on the sky, used for individual on/off selection.
    pub radius_deg: f64,
    pub footprint_deg: Option<(f64, f64)>,
    pub accent_rgb: [u8; 3],
    pub hotkey: Option<u8>,
}

/// Downloadable JPEG resolution tier for a Nancy Grace Roman Space Telescope observation.
#[derive(Debug, Clone)]
pub struct JpegDownloadTier {
    pub id: &'static str,
    pub label: &'static str,
    pub width: u32,
    pub height: u32,
    pub size_mb: f32,
    pub url: &'static str,
}

/// Official STScI Deep Zoom Image (DZI) 100% full-resolution gigapixel tile pyramid endpoint.
#[derive(Debug, Clone)]
pub struct DziSource {
    pub base_url: &'static str,
    pub format: &'static str,
    pub tile_size: u32,
    pub overlap: u32,
    pub width: u32,
    pub height: u32,
}

impl DziSource {
    /// Maximum DZI pyramid level (`ceil(log2(max(width, height)))`).
    pub fn max_level(&self) -> u32 {
        let max_dim = self.width.max(self.height).max(1);
        (max_dim as f64).log2().ceil() as u32
    }

    /// Pixel dimensions of the image at a given DZI level.
    pub fn level_size(&self, level: u32) -> (u32, u32) {
        let max_lvl = self.max_level();
        if level >= max_lvl {
            return (self.width, self.height);
        }
        let shift = max_lvl - level;
        let div = 1u64 << shift;
        let w = ((self.width as u64 + div - 1) / div).max(1) as u32;
        let h = ((self.height as u64 + div - 1) / div).max(1) as u32;
        (w, h)
    }

    /// URL for a specific DZI tile.
    pub fn tile_url(&self, level: u32, col: u32, row: u32) -> String {
        format!(
            "{}/manifest_files/{}/{}_{}.{}",
            self.base_url, level, col, row, self.format
        )
    }
}

/// A standalone WCS-aligned high-res observatory observation (Roman, Hubble, or JWST).
#[derive(Debug, Clone)]
pub struct RomanTarget {
    pub id: &'static str,
    pub observatory: &'static str,
    pub name: &'static str,
    pub subtitle: &'static str,
    pub constellation: &'static str,
    pub distance: &'static str,
    pub filters: &'static str,
    pub description: &'static str,
    pub hotkey: Option<u8>,
    pub accent_rgb: [u8; 3],
    pub wcs: TanWcs,
    /// Downloadable JPEG tiers. Index 0 is preview/default or fast tier; `default_highres_tier()` picks index 1 if available else 0.
    pub jpeg_tiers: &'static [JpegDownloadTier],
    /// Optional STScI 100% Gigapixel Deep Zoom Image stream (used by the 6 Roman gigapixel mosaics).
    pub dzi: Option<DziSource>,
}

impl RomanTarget {
    pub fn default_highres_tier(&self) -> &'static JpegDownloadTier {
        self.jpeg_tiers
            .get(1)
            .unwrap_or(&self.jpeg_tiers[0])
    }

    /// Optional astrometric zero-point correction `(d_ra_cos_dec_arcsec, d_dec_arcsec)` fitted
    /// directly against ESA Gaia DR3 stars to correct pre-Gaia press-release AVM WCS headers
    /// (e.g., ESA/Hubble's 2014 Pillars of Creation release sits ~4.5″ north of Gaia DR3 & JWST).
    pub fn gaia_offset_arcsec(&self) -> Option<(f64, f64)> {
        match self.id {
            "hst_pillars_vis" => Some((0.743, -4.518)),
            "hst_pillars_ir" => Some((0.997, -4.226)),
            "hst_eagle_spire" => Some((-1.536, 0.453)),
            "jwst_pillars_nircam" => Some((0.093, -0.159)),
            "jwst_pillars_miri" => Some((0.009, 0.242)),
            _ => None,
        }
    }

    /// Resolve effective WCS: prefers embedded AVM WCS from the downloaded JPEG (falling back
    /// to catalog WCS) and optionally applies our Gaia DR3 astrometry zero-point correction.
    pub fn resolved_wcs(&self, avm_wcs: Option<TanWcs>, apply_gaia_fix: bool) -> TanWcs {
        let base = avm_wcs.unwrap_or(self.wcs);
        if apply_gaia_fix {
            if let Some((dra, ddec)) = self.gaia_offset_arcsec() {
                return base.with_sky_offset_arcsec(dra, ddec);
            }
        }
        base
    }
}

pub fn all_sky_surveys() -> Vec<SkySurvey> {
    vec![
        SkySurvey {
            id: "dss2_color",
            name: "DSS2 Color (Optical All-Sky)",
            band: "Optical",
            description: "Digitized Sky Survey 2 — all-sky optical photographic plates (Palomar & UK Schmidt)",
            base_url: "https://alasky.cds.unistra.fr/DSS/DSSColor",
            tile_ext: "jpg",
            min_order: 0,
            max_order: 9,
            frame: SurveyFrame::Equatorial,
            is_sparse_overlay: false,
        },
        SkySurvey {
            id: "gaia_dr3_color",
            name: "Gaia DR3 True-Color Flux (JPEG, 1.8B Stars)",
            band: "Gaia Rp/G/Bp",
            description: "Pre-baked all-sky true-color Milky Way JPEG synthesized from 1.8 billion Gaia DR3 stars",
            base_url: "https://alasky.cds.unistra.fr/ancillary/GaiaDR3/color-Rp-G-Bp-flux-map",
            tile_ext: "jpg",
            min_order: 0,
            max_order: 7,
            frame: SurveyFrame::Equatorial,
            is_sparse_overlay: false,
        },
        SkySurvey {
            id: "gaia_dr3_hdr_rgb",
            name: "Gaia DR3 HDR Color (32-bit FITS • Live Tone-Map)",
            band: "32-bit Float Rp/G/Bp",
            description: "Raw 32-bit floating-point Gaia Rp/G/Bp fluxes (~3 MB/tile) with live Lupton HDR stretch & linear star bloom",
            base_url: "https://alasky.cds.unistra.fr/ancillary/GaiaDR3/G-flux-map",
            tile_ext: "fits",
            min_order: 0,
            max_order: 7,
            frame: SurveyFrame::Equatorial,
            is_sparse_overlay: false,
        },
        SkySurvey {
            id: "gaia_dr3_hdr_density",
            name: "Gaia DR3 HDR Density (32-bit FITS • Live Tone-Map)",
            band: "32-bit Float Density",
            description: "Raw 32-bit floating-point Gaia star-count density (~1 MB/tile) with live HDR stretch & colormaps",
            base_url: "https://alasky.cds.unistra.fr/ancillary/GaiaDR3/density-map",
            tile_ext: "fits",
            min_order: 0,
            max_order: 7,
            frame: SurveyFrame::Equatorial,
            is_sparse_overlay: false,
        },
        SkySurvey {
            id: "gaia_dr3_density",
            name: "Gaia DR3 Star Density (1.8B Stars)",
            band: "Gaia Counts",
            description: "All-sky star-count density map exposing dark dust clouds, clusters, and Milky Way structure",
            base_url: "https://alasky.cds.unistra.fr/ancillary/GaiaDR3/density-map",
            tile_ext: "jpg",
            min_order: 0,
            max_order: 7,
            frame: SurveyFrame::Equatorial,
            is_sparse_overlay: false,
        },
        SkySurvey {
            id: "gaia_dr3_rv",
            name: "Gaia DR3 Radial Velocity (Doppler)",
            band: "Gaia Kinematics",
            description: "All-sky Doppler radial velocity map revealing Milky Way galactic rotation in blue/red shift",
            base_url: "https://alasky.cds.unistra.fr/ancillary/GaiaDR3/radial-velocity",
            tile_ext: "jpg",
            min_order: 0,
            max_order: 3,
            frame: SurveyFrame::Equatorial,
            is_sparse_overlay: false,
        },
        SkySurvey {
            id: "panstarrs_dr1",
            name: "Pan-STARRS DR1 Color (0.25″/px, Dec > -30°)",
            band: "Optical g/r/i/z",
            description: "Deep modern CCD optical survey covering 78% of the sky north of Dec -30°",
            base_url: "https://alasky.cds.unistra.fr/Pan-STARRS/DR1/color-z-zg-g",
            tile_ext: "jpg",
            min_order: 0,
            max_order: 11,
            frame: SurveyFrame::Equatorial,
            is_sparse_overlay: true,
        },
        SkySurvey {
            id: "2mass_color",
            name: "2MASS Color (Near-IR)",
            band: "Near-IR J/H/K",
            description: "Two Micron All-Sky Survey (1.23–2.16 µm) — closest wavelength match to Roman WFI",
            base_url: "https://alasky.cds.unistra.fr/2MASS/Color",
            tile_ext: "jpg",
            min_order: 0,
            max_order: 9,
            frame: SurveyFrame::Equatorial,
            is_sparse_overlay: false,
        },
        SkySurvey {
            id: "allwise_rgb",
            name: "AllWISE RGB (Mid-IR)",
            band: "Mid-IR W1/W2/W4",
            description: "NASA WISE all-sky mid-infrared dust & star-formation mosaic",
            base_url: "https://alasky.cds.unistra.fr/AllWISE/RGB-W4-W2-W1",
            tile_ext: "jpg",
            min_order: 0,
            max_order: 8,
            frame: SurveyFrame::Equatorial,
            is_sparse_overlay: false,
        },
        SkySurvey {
            id: "unwise_color",
            name: "unWISE Color (Deep Mid-IR)",
            band: "Mid-IR W1/W2",
            description: "Deep coadded unWISE infrared sky survey",
            base_url: "https://alasky.cds.unistra.fr/unWISE/color-W2-W1W2-W1",
            tile_ext: "jpg",
            min_order: 0,
            max_order: 8,
            frame: SurveyFrame::Equatorial,
            is_sparse_overlay: false,
        },
        SkySurvey {
            id: "mellinger_rgb",
            name: "Mellinger RGB (All-Sky Panorama)",
            band: "Optical Wide",
            description: "Axel Mellinger's deep color optical all-sky Milky Way panorama (Galactic -> ICRS)",
            base_url: "https://alasky.cds.unistra.fr/MellingerRGB",
            tile_ext: "jpg",
            min_order: 0,
            max_order: 4,
            frame: SurveyFrame::Galactic,
            is_sparse_overlay: false,
        },
        SkySurvey {
            id: "fermi_gamma",
            name: "Fermi Gamma-Ray Color (High Energy)",
            band: "Gamma-Ray",
            description: "NASA Fermi LAT all-sky gamma-ray map highlighting pulsars, blazars & Milky Way cosmic rays",
            base_url: "https://alasky.cds.unistra.fr/Fermi/Color",
            tile_ext: "jpg",
            min_order: 0,
            max_order: 3,
            frame: SurveyFrame::Equatorial,
            is_sparse_overlay: false,
        },
    ]
}

/// Official CDS HiPS transparent-PNG overlay for ESA Euclid Early Release Observations (Norder 12).
pub fn euclid_ero_survey() -> SkySurvey {
    SkySurvey {
        id: "euclid_ero",
        name: "ESA Euclid ERO (Optical + NIR)",
        band: "VIS + NISP",
        description: "ESA Euclid space telescope Early Release Observations (Horsehead, Perseus, M78, IC 342, Abell 2390)",
        base_url: "https://alasky.cds.unistra.fr/Euclid/ERO/CDS_P_Euclid_ERO_color",
        tile_ext: "png",
        min_order: 0,
        max_order: 12,
        frame: SurveyFrame::Equatorial,
        is_sparse_overlay: true,
    }
}

/// Official CDS HiPS transparent-PNG overlay for DESI Legacy Surveys DR10 Color (67% of sky, Norder 11).
pub fn desi_dr10_survey() -> SkySurvey {
    SkySurvey {
        id: "desi_dr10",
        name: "DESI Legacy Surveys DR10 (Deep Optical)",
        band: "Optical g/r/z",
        description: "Ultra-deep ground-based optical survey covering 67% of the sky (transparent PNG overlay)",
        base_url: "https://alasky.cds.unistra.fr/DESI-legacy-surveys/DR10/CDS_P_DESI-Legacy-Surveys_DR10_color",
        tile_ext: "png",
        min_order: 0,
        max_order: 11,
        frame: SurveyFrame::Equatorial,
        is_sparse_overlay: true,
    }
}

/// Official CDS HiPS transparent-PNG overlay for DECaPS DR2 (3.3 billion stars in Southern Galactic Plane).
pub fn decaps_dr2_survey() -> SkySurvey {
    SkySurvey {
        id: "decaps_dr2",
        name: "DECaPS DR2 (Southern Plane • 3.3B Stars)",
        band: "Optical g/r/i",
        description: "Dark Energy Camera Plane Survey — 3.3 billion stars across the southern Milky Way (0.26″/px)",
        base_url: "https://alasky.cds.unistra.fr/DECaPS/DR2/CDS_P_DECaPS_DR2_color",
        tile_ext: "png",
        min_order: 0,
        max_order: 11,
        frame: SurveyFrame::Equatorial,
        is_sparse_overlay: true,
    }
}

/// Official CDS HiPS transparent-PNG overlay for NASA Chandra X-Ray Observatory RGB.
pub fn chandra_xray_survey() -> SkySurvey {
    SkySurvey {
        id: "chandra_rgb",
        name: "Chandra X-Ray Observatory (RGB)",
        band: "X-Ray 0.5–7 keV",
        description: "NASA Chandra X-ray RGB composite showing supernova shocks, neutron stars, and black hole jets",
        base_url: "https://alasky.cds.unistra.fr/CHANDRA/cxc.harvard.edu_P_cda_hips_allsky_rgb",
        tile_ext: "png",
        min_order: 3,
        max_order: 11,
        frame: SurveyFrame::Equatorial,
        is_sparse_overlay: true,
    }
}

/// Featured ESA Euclid Early Release Observations showcase destinations.
pub fn euclid_showcases() -> Vec<ObservatoryShowcase> {
    let hms = |h: f64, m: f64, s: f64| (h + m / 60.0 + s / 3600.0) * 15.0;
    let dms = |sign: f64, d: f64, m: f64, s: f64| sign * (d + m / 60.0 + s / 3600.0);
    vec![
        ObservatoryShowcase {
            observatory: "Euclid",
            name: "Horsehead Nebula (Barnard 33)",
            subtitle: "Euclid ERO • Wide 0.7° space-telescope view (zoom in for JWST!)",
            ra_deg: hms(5.0, 40.0, 59.0),
            dec_deg: dms(-1.0, 2.0, 27.0, 30.0),
            fov_deg: 0.75,
            radius_deg: 0.9,
            footprint_deg: None,
            accent_rgb: COLOR_EUCLID,
            hotkey: None,
        },
        ObservatoryShowcase {
            observatory: "Euclid",
            name: "Perseus Galaxy Cluster",
            subtitle: "Euclid ERO • 1,000+ cluster galaxies & 100,000 background galaxies",
            ra_deg: hms(3.0, 19.0, 48.0),
            dec_deg: dms(1.0, 41.0, 30.0, 42.0),
            fov_deg: 0.85,
            radius_deg: 0.9,
            footprint_deg: None,
            accent_rgb: COLOR_EUCLID,
            hotkey: None,
        },
        ObservatoryShowcase {
            observatory: "Euclid",
            name: "Messier 78 Star Nursery",
            subtitle: "Euclid ERO • Reflection nebula & hidden newborn stars in Orion",
            ra_deg: hms(5.0, 46.0, 46.0),
            dec_deg: dms(1.0, 0.0, 3.0, 0.0),
            fov_deg: 0.9,
            radius_deg: 0.9,
            footprint_deg: None,
            accent_rgb: COLOR_EUCLID,
            hotkey: None,
        },
        ObservatoryShowcase {
            observatory: "Euclid",
            name: "IC 342 (Hidden Galaxy)",
            subtitle: "Euclid ERO • Face-on spiral galaxy behind Milky Way dust",
            ra_deg: hms(3.0, 46.0, 48.5),
            dec_deg: dms(1.0, 68.0, 5.0, 46.0),
            fov_deg: 0.75,
            radius_deg: 0.8,
            footprint_deg: None,
            accent_rgb: COLOR_EUCLID,
            hotkey: None,
        },
        ObservatoryShowcase {
            observatory: "Euclid",
            name: "Abell 2390 Galaxy Cluster",
            subtitle: "Euclid ERO • Giant gravitational lensing arcs",
            ra_deg: hms(21.0, 53.0, 36.8),
            dec_deg: dms(1.0, 17.0, 41.0, 44.0),
            fov_deg: 0.65,
            radius_deg: 0.8,
            footprint_deg: None,
            accent_rgb: COLOR_EUCLID,
            hotkey: None,
        },
        ObservatoryShowcase {
            observatory: "Euclid",
            name: "NGC 6397 Globular Cluster",
            subtitle: "Euclid ERO • Ancient sphere of hundreds of thousands of stars",
            ra_deg: hms(17.0, 40.0, 42.0),
            dec_deg: dms(-1.0, 53.0, 40.0, 28.0),
            fov_deg: 0.7,
            radius_deg: 0.8,
            footprint_deg: None,
            accent_rgb: COLOR_EUCLID,
            hotkey: None,
        },
    ]
}

/// Official CDS HiPS transparent-PNG overlay for Vera C. Rubin Observatory First Look (29 sq deg, Norder 12).
pub fn rubin_first_look_survey() -> SkySurvey {
    SkySurvey {
        id: "rubin_first_look",
        name: "Vera C. Rubin First Look (Optical)",
        band: "Optical ugrizy",
        description: "NSF–DOE Vera C. Rubin Observatory First Look (Trifid & Lagoon + Southern Virgo Cluster, 0.2″/px)",
        base_url: "https://alasky.cds.unistra.fr/Rubin/CDS_P_Rubin_FirstLook",
        tile_ext: "png",
        min_order: 0,
        max_order: 12,
        frame: SurveyFrame::Equatorial,
        is_sparse_overlay: true,
    }
}

/// Official CDS HiPS transparent-PNG overlay for Hubble Space Telescope Outreach (hundreds of targets, Norder 14).
pub fn hubble_epo_survey() -> SkySurvey {
    SkySurvey {
        id: "hst_epo",
        name: "Hubble Space Telescope (EPO)",
        band: "UV/Optical/IR",
        description: "Hubble Space Telescope public outreach mosaics hipsilized by CDS (0.05″/px)",
        base_url: "https://alasky.cds.unistra.fr/HST-outreach/CDS_P_HST_EPO",
        tile_ext: "png",
        min_order: 0,
        max_order: 14,
        frame: SurveyFrame::Equatorial,
        is_sparse_overlay: true,
    }
}

/// Featured Vera C. Rubin First Look fields (keys 7 & 8).
pub fn rubin_showcases() -> Vec<ObservatoryShowcase> {
    vec![
        ObservatoryShowcase {
            observatory: "Rubin",
            name: "Trifid & Lagoon Nebulae",
            subtitle: "M20 & M8 • Rubin First Look • 0.2″/px Optical",
            ra_deg: 271.25,
            dec_deg: -23.80,
            fov_deg: 4.8,
            radius_deg: 3.6,
            footprint_deg: Some((4.2, 3.6)),
            accent_rgb: COLOR_RUBIN,
            hotkey: Some(7),
        },
        ObservatoryShowcase {
            observatory: "Rubin",
            name: "Virgo Cluster (Treasure Chest)",
            subtitle: "Southern Virgo • 5.0 Gigapixels • Millions of Galaxies",
            ra_deg: (12.0 + 25.0 / 60.0 + 28.45 / 3600.0) * 15.0,
            dec_deg: 6.0 + 55.0 / 60.0 + 48.78 / 3600.0,
            fov_deg: 4.5,
            radius_deg: 4.2,
            footprint_deg: Some((5.44, 2.86)),
            accent_rgb: COLOR_RUBIN,
            hotkey: Some(8),
        },
    ]
}

/// Curated Hubble Space Telescope showcase destinations inside `CDS_P_HST_EPO`.
pub fn hubble_showcases() -> Vec<ObservatoryShowcase> {
    let hms = |h: f64, m: f64, s: f64| (h + m / 60.0 + s / 3600.0) * 15.0;
    let dms = |sign: f64, d: f64, m: f64, s: f64| sign * (d + m / 60.0 + s / 3600.0);
    vec![
        ObservatoryShowcase {
            observatory: "Hubble",
            name: "Pillars of Creation (M16)",
            subtitle: "Eagle Nebula • Iconic Hubble dust pillars",
            ra_deg: hms(18.0, 18.0, 48.0),
            dec_deg: dms(-1.0, 13.0, 49.0, 0.0),
            fov_deg: 0.14,
            radius_deg: 0.35,
            footprint_deg: None,
            accent_rgb: COLOR_HUBBLE,
            hotkey: Some(9),
        },
        ObservatoryShowcase {
            observatory: "Hubble",
            name: "Orion Nebula (Hubble Optical M42)",
            subtitle: "Hubble Treasury Mosaic of M42 & Trapezium",
            ra_deg: hms(5.0, 35.0, 17.3),
            dec_deg: dms(-1.0, 5.0, 23.0, 28.0),
            fov_deg: 0.55,
            radius_deg: 0.65,
            footprint_deg: None,
            accent_rgb: COLOR_HUBBLE,
            hotkey: None,
        },
        ObservatoryShowcase {
            observatory: "Hubble",
            name: "Mystic Mountain / Carina",
            subtitle: "NGC 3372 • Giant star-forming pillar in Carina",
            ra_deg: hms(10.0, 44.0, 19.0),
            dec_deg: dms(-1.0, 59.0, 53.0, 21.0),
            fov_deg: 0.25,
            radius_deg: 0.90,
            footprint_deg: None,
            accent_rgb: COLOR_HUBBLE,
            hotkey: None,
        },
        ObservatoryShowcase {
            observatory: "Hubble",
            name: "Whirlpool Galaxy (M51)",
            subtitle: "Grand-design interacting spiral galaxy",
            ra_deg: hms(13.0, 29.0, 52.7),
            dec_deg: dms(1.0, 47.0, 11.0, 43.0),
            fov_deg: 0.22,
            radius_deg: 0.35,
            footprint_deg: None,
            accent_rgb: COLOR_HUBBLE,
            hotkey: None,
        },
        ObservatoryShowcase {
            observatory: "Hubble",
            name: "Sombrero Galaxy (M104)",
            subtitle: "Edge-on spiral with crisp dark dust ring",
            ra_deg: hms(12.0, 39.0, 59.4),
            dec_deg: dms(-1.0, 11.0, 37.0, 23.0),
            fov_deg: 0.18,
            radius_deg: 0.30,
            footprint_deg: None,
            accent_rgb: COLOR_HUBBLE,
            hotkey: None,
        },
        ObservatoryShowcase {
            observatory: "Hubble",
            name: "Crab Nebula (M1)",
            subtitle: "Supernova 1054 CE pulsar wind nebula",
            ra_deg: hms(5.0, 34.0, 31.9),
            dec_deg: dms(1.0, 22.0, 0.0, 52.0),
            fov_deg: 0.15,
            radius_deg: 0.25,
            footprint_deg: None,
            accent_rgb: COLOR_HUBBLE,
            hotkey: None,
        },
        ObservatoryShowcase {
            observatory: "Hubble",
            name: "Ring Nebula (M57)",
            subtitle: "Glowing planetary nebula shell in Lyra",
            ra_deg: hms(18.0, 53.0, 35.1),
            dec_deg: dms(1.0, 33.0, 1.0, 45.0),
            fov_deg: 0.055,
            radius_deg: 0.15,
            footprint_deg: None,
            accent_rgb: COLOR_HUBBLE,
            hotkey: None,
        },
        ObservatoryShowcase {
            observatory: "Hubble",
            name: "Antennae Galaxies",
            subtitle: "NGC 4038/4039 • Colliding starburst galaxies",
            ra_deg: hms(12.0, 1.0, 53.0),
            dec_deg: dms(-1.0, 18.0, 52.0, 10.0),
            fov_deg: 0.11,
            radius_deg: 0.25,
            footprint_deg: None,
            accent_rgb: COLOR_HUBBLE,
            hotkey: None,
        },
        ObservatoryShowcase {
            observatory: "Hubble",
            name: "Stephan's Quintet",
            subtitle: "Compact colliding galaxy group in Pegasus",
            ra_deg: hms(22.0, 35.0, 57.5),
            dec_deg: dms(1.0, 33.0, 57.0, 36.0),
            fov_deg: 0.11,
            radius_deg: 0.25,
            footprint_deg: None,
            accent_rgb: COLOR_HUBBLE,
            hotkey: None,
        },
        ObservatoryShowcase {
            observatory: "Hubble",
            name: "Hubble Ultra Deep Field",
            subtitle: "HUDF • ~10,000 ancient galaxies back to cosmic dawn",
            ra_deg: hms(3.0, 32.0, 39.0),
            dec_deg: dms(-1.0, 27.0, 47.0, 29.0),
            fov_deg: 0.08,
            radius_deg: 0.20,
            footprint_deg: None,
            accent_rgb: COLOR_HUBBLE,
            hotkey: None,
        },
        ObservatoryShowcase {
            observatory: "Hubble",
            name: "Helix Nebula (NGC 7293)",
            subtitle: "Nearest bright planetary nebula (~650 ly)",
            ra_deg: hms(22.0, 29.0, 38.6),
            dec_deg: dms(-1.0, 20.0, 50.0, 14.0),
            fov_deg: 0.35,
            radius_deg: 0.55,
            footprint_deg: None,
            accent_rgb: COLOR_HUBBLE,
            hotkey: None,
        },
        ObservatoryShowcase {
            observatory: "Hubble",
            name: "Tarantula Nebula (30 Dor)",
            subtitle: "Monster starburst nebula in the LMC",
            ra_deg: hms(5.0, 38.0, 42.4),
            dec_deg: dms(-1.0, 69.0, 6.0, 3.0),
            fov_deg: 0.32,
            radius_deg: 0.65,
            footprint_deg: None,
            accent_rgb: COLOR_HUBBLE,
            hotkey: None,
        },
        ObservatoryShowcase {
            observatory: "Hubble",
            name: "Veil Nebula (Witch's Broom)",
            subtitle: "NGC 6960 • Glowing supernova shock filaments",
            ra_deg: hms(20.0, 45.0, 38.0),
            dec_deg: dms(1.0, 30.0, 42.0, 30.0),
            fov_deg: 0.40,
            radius_deg: 0.70,
            footprint_deg: None,
            accent_rgb: COLOR_HUBBLE,
            hotkey: None,
        },
    ]
}

static GALACTIC_CENTER_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "preview",
        label: "Preview 2K (5.7 MB)",
        width: 1809,
        height: 2000,
        size_mb: 5.73,
        url: "https://stsci-opo.org/STScI-01M8YHP1KXHR8VGPNA6DAGXQP4.jpg",
    },
    JpegDownloadTier {
        id: "highres",
        label: "High-Res 4K (25.2 MB)",
        width: 3617,
        height: 4000,
        size_mb: 25.18,
        url: "https://stsci-opo.org/STScI-01M91239P2E7R443PXVB8R7Y3H.jpg",
    },
    JpegDownloadTier {
        id: "ultrares",
        label: "Ultra-Res 12K (290 MB)",
        width: 12188,
        height: 13478,
        size_mb: 290.54,
        url: "https://stsci-opo.org/STScI-01M8YGSZ8KJV4ECKWCP2E2BBZ7.jpg",
    },
];

static ORION_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "preview",
        label: "Preview 2K (3.4 MB)",
        width: 1913,
        height: 2000,
        size_mb: 3.39,
        url: "https://stsci-opo.org/STScI-01M8YFK0EKRK36T3ECFDYEQGRN.jpg",
    },
    JpegDownloadTier {
        id: "highres",
        label: "High-Res 7K (33.4 MB)",
        width: 6695,
        height: 7000,
        size_mb: 33.35,
        url: "https://stsci-opo.org/STScI-01M912197P56F57W76FA1F75HH.jpg",
    },
    JpegDownloadTier {
        id: "ultrares",
        label: "Ultra-Res 14K (137 MB)",
        width: 13830,
        height: 14461,
        size_mb: 136.96,
        url: "https://stsci-opo.org/STScI-01M8YEY1NS7Q2Q8W5NQ3Y5GE2V.jpg",
    },
];

static CARINA_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "preview",
        label: "Preview 2K (3.4 MB)",
        width: 2000,
        height: 1244,
        size_mb: 3.40,
        url: "https://stsci-opo.org/STScI-01M8XXBV6589HK6PDE6W0Q163B.jpg",
    },
    JpegDownloadTier {
        id: "highres",
        label: "High-Res 6K (31.2 MB)",
        width: 6000,
        height: 3731,
        size_mb: 31.19,
        url: "https://stsci-opo.org/STScI-01M9127D0NP9VQR3GVYXKY7AYM.jpg",
    },
    JpegDownloadTier {
        id: "ultrares",
        label: "Ultra-Res 11K (103 MB)",
        width: 11420,
        height: 7102,
        size_mb: 103.14,
        url: "https://stsci-opo.org/STScI-01M8Y114SGNKVN68MZTT5HYM5A.jpg",
    },
];

static LMC_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "preview",
        label: "Preview 2K (3.5 MB)",
        width: 2000,
        height: 1194,
        size_mb: 3.46,
        url: "https://stsci-opo.org/STScI-01M8XVRSQTP6S92R908DYATP5C.jpg",
    },
    JpegDownloadTier {
        id: "highres",
        label: "High-Res 6K (32.2 MB)",
        width: 6000,
        height: 3583,
        size_mb: 32.16,
        url: "https://stsci-opo.org/STScI-01M912A0QA0JKBN3A99GAVHWZQ.jpg",
    },
    JpegDownloadTier {
        id: "ultrares",
        label: "Ultra-Res 13K (156 MB)",
        width: 13051,
        height: 7793,
        size_mb: 156.14,
        url: "https://stsci-opo.org/STScI-01M8WPX565NSBSVFF2604JYBF5.jpg",
    },
];

static FORNAX_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "preview",
        label: "Preview 2K (2.6 MB)",
        width: 2000,
        height: 1321,
        size_mb: 2.56,
        url: "https://stsci-opo.org/STScI-01M8Y2ZAZZD6E7TYB794ZE8H14.jpg",
    },
    JpegDownloadTier {
        id: "highres",
        label: "High-Res 7.5K (36.1 MB)",
        width: 7559,
        height: 4994,
        size_mb: 36.09,
        url: "https://stsci-opo.org/STScI-01M90ZZTSTZEH4SZN6SVCJZVN4.jpg",
    },
    JpegDownloadTier {
        id: "ultrares",
        label: "Ultra-Res 15K (138 MB)",
        width: 15119,
        height: 9988,
        size_mb: 138.14,
        url: "https://stsci-opo.org/STScI-01M8Y2YMDRKS7D5R0XW4VWBR6W.jpg",
    },
];

static ABELL3128_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "preview",
        label: "Preview 2K (2.6 MB)",
        width: 2000,
        height: 1355,
        size_mb: 2.62,
        url: "https://stsci-opo.org/STScI-01M8YEMK659BN4196TCBV7WECY.jpg",
    },
    JpegDownloadTier {
        id: "highres",
        label: "High-Res 7.7K (38.1 MB)",
        width: 7750,
        height: 5250,
        size_mb: 38.10,
        url: "https://stsci-opo.org/STScI-01M8YEM6DKGDVYNZAXYC0F3DBX.jpg",
    },
    JpegDownloadTier {
        id: "ultrares",
        label: "Ultra-Res 15K (139 MB)",
        width: 15000,
        height: 10161,
        size_mb: 138.56,
        url: "https://stsci-opo.org/STScI-01M8YEK3H9VCVHXC9BVH2TH0B4.jpg",
    },
];

/// All 6 official Nancy Grace Roman Space Telescope First Images (Dec 2026)
/// with exact AVM ICRS TAN WCS and official STScI high-res JPEG + 100% DZI sources.
pub fn roman_first_images() -> Vec<RomanTarget> {
    vec![
        RomanTarget {
            id: "galactic_center",
            observatory: "Roman",
            name: "Galactic Center",
            subtitle: "Milky Way Core • 10.5 Gigapixels",
            constellation: "Sagittarius",
            distance: "26,000 ly",
            filters: "F062, F106, F158, F184, F213",
            description: "28-footprint Roman WFI mosaic spanning 1,600 light-years across the heart of the Milky Way (~300 million stars).",
            hotkey: Some(1),
            accent_rgb: COLOR_ROMAN,
            wcs: TanWcs {
                ref_width: 97501.0,
                ref_height: 107819.0,
                crpix1: 91817.0,
                crpix2: 95802.0,
                crval1_deg: 269.012781144,
                crval2_deg: -28.4497401326,
                cd: [
                    1.507574706920e-05,
                    2.657750600817e-05,
                    2.657750600817e-05,
                    -1.507574706920e-05,
                ],
            },
            jpeg_tiers: GALACTIC_CENTER_TIERS,
            dzi: Some(DziSource {
                base_url: "https://stsci-opo.org/STScI-01M8S7KHFSSGZG3Y26GBBRKDS8",
                format: "jpg",
                tile_size: 256,
                overlap: 1,
                width: 97501,
                height: 107819,
            }),
        },
        RomanTarget {
            id: "orion_nebula",
            observatory: "Roman",
            name: "Orion Nebula",
            subtitle: "M42 Star-Forming Region • 3.2 Gigapixels",
            constellation: "Orion",
            distance: "1,400 ly",
            filters: "F062, F106, F146, F213",
            description: "Sweeping near-infrared portrait of the nearest massive stellar nursery, revealing protostars and glowing jets.",
            hotkey: Some(2),
            accent_rgb: COLOR_ROMAN,
            wcs: TanWcs {
                ref_width: 55320.0,
                ref_height: 57844.0,
                crpix1: 42026.0,
                crpix2: 7729.0,
                crval1_deg: 83.1479857731,
                crval2_deg: -5.75880723219,
                cd: [
                    -2.647326714233e-05,
                    1.525805040363e-05,
                    1.525805040363e-05,
                    2.647326714233e-05,
                ],
            },
            jpeg_tiers: ORION_TIERS,
            dzi: Some(DziSource {
                base_url: "https://stsci-opo.org/STScI-01M8PTVR3M16AVNEX6S6D1HV45",
                format: "jpg",
                tile_size: 256,
                overlap: 1,
                width: 55320,
                height: 57844,
            }),
        },
        RomanTarget {
            id: "carina_nebula",
            observatory: "Roman",
            name: "Carina Nebula Complex",
            subtitle: "Gum 31 Bubble • 1.3 Gigapixels",
            constellation: "Carina",
            distance: "7,600 ly",
            filters: "F062, F087, F106, F129, F158, F184, F213",
            description: "Billion-pixel mosaic of massive young stars sculpting glowing dust pillars and the Gum 31 cavity.",
            hotkey: Some(3),
            accent_rgb: COLOR_ROMAN,
            wcs: TanWcs {
                ref_width: 45680.0,
                ref_height: 28406.0,
                crpix1: 35343.0,
                crpix2: 13271.0,
                crval1_deg: 159.372494353,
                crval2_deg: -58.2054963096,
                cd: [
                    -5.372322314998e-06,
                    3.007956329890e-05,
                    3.007956329890e-05,
                    5.372322314998e-06,
                ],
            },
            jpeg_tiers: CARINA_TIERS,
            dzi: Some(DziSource {
                base_url: "https://stsci-opo.org/STScI-01M8T3MQVVB82KNJ2RBHKEM0ND",
                format: "jpg",
                tile_size: 256,
                overlap: 1,
                width: 45680,
                height: 28406,
            }),
        },
        RomanTarget {
            id: "lmc",
            observatory: "Roman",
            name: "Large Magellanic Cloud",
            subtitle: "Central Bar • 1.6 Gigapixels",
            constellation: "Dorado",
            distance: "163,000 ly",
            filters: "F062, F087, F106, F146, F158, F184, F213",
            description: "Ultra-dense stellar field spanning 4,600 light-years across the central bar of our neighboring dwarf galaxy.",
            hotkey: Some(4),
            accent_rgb: COLOR_ROMAN,
            wcs: TanWcs {
                ref_width: 52205.0,
                ref_height: 31171.0,
                crpix1: 27988.0,
                crpix2: 13338.0,
                crval1_deg: 80.1214985384,
                crval2_deg: -69.4588501401,
                cd: [
                    -4.070116412649e-06,
                    3.028326481237e-05,
                    3.028326481237e-05,
                    4.070116412649e-06,
                ],
            },
            jpeg_tiers: LMC_TIERS,
            dzi: Some(DziSource {
                base_url: "https://stsci-opo.org/STScI-01M84PD57MCHYM3B4JF4878WPS",
                format: "jpg",
                tile_size: 256,
                overlap: 1,
                width: 52205,
                height: 31171,
            }),
        },
        RomanTarget {
            id: "fornax_a",
            observatory: "Roman",
            name: "Fornax A (NGC 1316/1317)",
            subtitle: "Merging Galaxy Pair • 604 Megapixels",
            constellation: "Fornax",
            distance: "60 million ly",
            filters: "F062, F146, F158, F213",
            description: "Panoramic view of giant radio galaxy NGC 1316's tidal merger shells alongside barred spiral NGC 1317.",
            hotkey: Some(5),
            accent_rgb: COLOR_ROMAN,
            wcs: TanWcs {
                ref_width: 30237.0,
                ref_height: 19976.0,
                crpix1: 13275.0,
                crpix2: 12243.0,
                crval1_deg: 50.6476631048,
                crval2_deg: -37.1624376742,
                cd: [
                    -1.663926593774e-05,
                    -2.562765702053e-05,
                    -2.562765702053e-05,
                    1.663926593774e-05,
                ],
            },
            jpeg_tiers: FORNAX_TIERS,
            dzi: Some(DziSource {
                base_url: "https://stsci-opo.org/STScI-01M89HW1PJ88FH3T7X9EATNR95",
                format: "png",
                tile_size: 256,
                overlap: 1,
                width: 30237,
                height: 19976,
            }),
        },
        RomanTarget {
            id: "abell_3128",
            observatory: "Roman",
            name: "Abell 3128 Galaxy Cluster",
            subtitle: "Deep Field • 651 Megapixels",
            constellation: "Horologium",
            distance: "800 million ly",
            filters: "F062, F106, F146, F158, F213, G150",
            description: "Deep-field galaxy cluster view teeming with thousands of background galaxies and gravitational arcs.",
            hotkey: Some(6),
            accent_rgb: COLOR_ROMAN,
            wcs: TanWcs::from_scale_rotation(
                31000.0,
                21000.0,
                15501.92392665285,
                10499.362564832925,
                52.649679092104215,
                -52.591604721498385,
                -3.0211405771072354e-05,
                3.020555569838125e-05,
                75.48144740963062,
            ),
            jpeg_tiers: ABELL3128_TIERS,
            dzi: Some(DziSource {
                base_url: "https://stsci-opo.org/STScI-01M8G3A09A2C9YBP30DJNDAQNK",
                format: "jpg",
                tile_size: 256,
                overlap: 1,
                width: 31000,
                height: 21000,
            }),
        },
    ]
}

// ==================== STANDALONE HUBBLE & JWST INDIVIDUAL PICTURES ====================

static HST_PILLARS_VIS_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "screen",
        label: "Screen 1.2K (0.8 MB)",
        width: 1228,
        height: 1280,
        size_mb: 0.8,
        url: "https://cdn.esahubble.org/archives/images/screen/heic1501a.jpg",
    },
    JpegDownloadTier {
        id: "highres",
        label: "Full 6.8K (25.6 MB)",
        width: 6780,
        height: 7071,
        size_mb: 25.6,
        url: "https://cdn.esahubble.org/archives/images/large/heic1501a.jpg",
    },
];

static HST_PILLARS_IR_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "screen",
        label: "Screen 1.3K (0.7 MB)",
        width: 1280,
        height: 1200,
        size_mb: 0.7,
        url: "https://cdn.esahubble.org/archives/images/screen/heic1501b.jpg",
    },
    JpegDownloadTier {
        id: "highres",
        label: "Full 3.2K (5.8 MB)",
        width: 3249,
        height: 3045,
        size_mb: 5.8,
        url: "https://cdn.esahubble.org/archives/images/large/heic1501b.jpg",
    },
];

static HST_EAGLE_SPIRE_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "screen",
        label: "Screen (0.6 MB)",
        width: 633,
        height: 1280,
        size_mb: 0.6,
        url: "https://cdn.esahubble.org/archives/images/screen/heic0506b.jpg",
    },
    JpegDownloadTier {
        id: "highres",
        label: "Full 3.9K×7.8K (11.7 MB)",
        width: 3857,
        height: 7804,
        size_mb: 11.7,
        url: "https://cdn.esahubble.org/archives/images/large/heic0506b.jpg",
    },
];

static JWST_PILLARS_NIRCAM_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "pub",
        label: "High-Res 4K (4.2 MB)",
        width: 2309,
        height: 4000,
        size_mb: 4.2,
        url: "https://cdn.esawebb.org/archives/images/publicationjpg/weic2216b.jpg",
    },
    JpegDownloadTier {
        id: "highres",
        label: "Full 8.4K×14.6K (30.3 MB)",
        width: 8423,
        height: 14589,
        size_mb: 30.3,
        url: "https://cdn.esawebb.org/archives/images/large/weic2216b.jpg",
    },
];

static JWST_PILLARS_MIRI_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "highres",
        label: "Full 2K (0.6 MB)",
        width: 1987,
        height: 1817,
        size_mb: 0.6,
        url: "https://cdn.esawebb.org/archives/images/large/weic2218a.jpg",
    },
];

static HST_ORION_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "screen",
        label: "Screen 1.3K (0.6 MB)",
        width: 1280,
        height: 1280,
        size_mb: 0.6,
        url: "https://cdn.esahubble.org/archives/images/screen/heic0601a.jpg",
    },
    JpegDownloadTier {
        id: "highres",
        label: "Full 18K×18K (42.5 MB)",
        width: 18000,
        height: 18000,
        size_mb: 42.5,
        url: "https://cdn.esahubble.org/archives/images/large/heic0601a.jpg",
    },
];

static HST_MYSTIC_MTN_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "highres",
        label: "Full 2.1K (1.6 MB)",
        width: 2104,
        height: 1937,
        size_mb: 1.6,
        url: "https://cdn.esahubble.org/archives/images/large/heic1007a.jpg",
    },
];

static HST_CARINA_PANO_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "screen",
        label: "Screen (0.6 MB)",
        width: 1280,
        height: 620,
        size_mb: 0.6,
        url: "https://cdn.esahubble.org/archives/images/screen/heic0707a.jpg",
    },
    JpegDownloadTier {
        id: "highres",
        label: "Full 29.5K×14.3K (66.8 MB)",
        width: 29566,
        height: 14321,
        size_mb: 66.8,
        url: "https://cdn.esahubble.org/archives/images/large/heic0707a.jpg",
    },
];

static HST_WHIRLPOOL_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "screen",
        label: "Screen (0.5 MB)",
        width: 1280,
        height: 888,
        size_mb: 0.5,
        url: "https://cdn.esahubble.org/archives/images/screen/heic0506a.jpg",
    },
    JpegDownloadTier {
        id: "highres",
        label: "Full 11.5K×8K (37.8 MB)",
        width: 11477,
        height: 7965,
        size_mb: 37.8,
        url: "https://cdn.esahubble.org/archives/images/large/heic0506a.jpg",
    },
];

static HST_SOMBRERO_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "screen",
        label: "Screen (0.3 MB)",
        width: 1280,
        height: 717,
        size_mb: 0.3,
        url: "https://cdn.esahubble.org/archives/images/screen/opo0328a.jpg",
    },
    JpegDownloadTier {
        id: "highres",
        label: "Full 11.5K×6.4K (25.8 MB)",
        width: 11472,
        height: 6429,
        size_mb: 25.8,
        url: "https://cdn.esahubble.org/archives/images/large/opo0328a.jpg",
    },
];

static HST_CRAB_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "highres",
        label: "Full 3.9K (6.2 MB)",
        width: 3864,
        height: 3864,
        size_mb: 6.2,
        url: "https://cdn.esahubble.org/archives/images/large/heic0515a.jpg",
    },
];

static HST_RING_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "highres",
        label: "Full 3.2K (3.1 MB)",
        width: 3179,
        height: 3179,
        size_mb: 3.1,
        url: "https://cdn.esahubble.org/archives/images/large/heic1310a.jpg",
    },
];

static JWST_CARINA_CLIFFS_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "pub",
        label: "High-Res 4K (2.3 MB)",
        width: 4000,
        height: 2317,
        size_mb: 2.3,
        url: "https://cdn.esawebb.org/archives/images/publicationjpg/weic2205a.jpg",
    },
    JpegDownloadTier {
        id: "highres",
        label: "Full 14.6K×8.4K (17.0 MB)",
        width: 14575,
        height: 8441,
        size_mb: 17.0,
        url: "https://cdn.esawebb.org/archives/images/large/weic2205a.jpg",
    },
];

static JWST_TARANTULA_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "pub",
        label: "High-Res 4K (2.7 MB)",
        width: 4000,
        height: 2313,
        size_mb: 2.7,
        url: "https://cdn.esawebb.org/archives/images/publicationjpg/weic2212a.jpg",
    },
    JpegDownloadTier {
        id: "highres",
        label: "Full 14.6K×8.4K (21.2 MB)",
        width: 14557,
        height: 8418,
        size_mb: 21.2,
        url: "https://cdn.esawebb.org/archives/images/large/weic2212a.jpg",
    },
];

static JWST_STEPHANS_QUINTET_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "pub",
        label: "High-Res 4K (2.7 MB)",
        width: 4000,
        height: 3835,
        size_mb: 2.7,
        url: "https://cdn.esawebb.org/archives/images/publicationjpg/weic2208a.jpg",
    },
    JpegDownloadTier {
        id: "highres",
        label: "Full 12.7K×12.1K (23.0 MB)",
        width: 12654,
        height: 12132,
        size_mb: 23.0,
        url: "https://cdn.esawebb.org/archives/images/large/weic2208a.jpg",
    },
];

static JWST_CRAB_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "pub",
        label: "High-Res 4K (3.1 MB)",
        width: 4000,
        height: 3483,
        size_mb: 3.1,
        url: "https://cdn.esawebb.org/archives/images/publicationjpg/weic2326a.jpg",
    },
    JpegDownloadTier {
        id: "highres",
        label: "Full 10.5K×9.2K (20.1 MB)",
        width: 10509,
        height: 9151,
        size_mb: 20.1,
        url: "https://cdn.esawebb.org/archives/images/large/weic2326a.jpg",
    },
];

static JWST_HORSEHEAD_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "highres",
        label: "Full 4.2K×4.2K (3.0 MB)",
        width: 4159,
        height: 4187,
        size_mb: 3.0,
        url: "https://cdn.esawebb.org/archives/images/large/weic2411a.jpg",
    },
];

static JWST_SOUTHERN_RING_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "highres",
        label: "Full 4.8K×4.5K (3.0 MB)",
        width: 4833,
        height: 4501,
        size_mb: 3.0,
        url: "https://cdn.esawebb.org/archives/images/large/weic2207b.jpg",
    },
];

static JWST_SMACS0723_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "highres",
        label: "Full 4.5K×4.6K (4.1 MB)",
        width: 4537,
        height: 4630,
        size_mb: 4.1,
        url: "https://cdn.esawebb.org/archives/images/large/weic2209a.jpg",
    },
];

static JWST_CAS_A_TIERS: &[JpegDownloadTier] = &[
    JpegDownloadTier {
        id: "pub",
        label: "High-Res 4K (3.4 MB)",
        width: 3493,
        height: 4000,
        size_mb: 3.4,
        url: "https://cdn.esawebb.org/archives/images/publicationjpg/weic2330a.jpg",
    },
    JpegDownloadTier {
        id: "highres",
        label: "Full 11.7K×13.4K (22.6 MB)",
        width: 11694,
        height: 13392,
        size_mb: 22.6,
        url: "https://cdn.esawebb.org/archives/images/large/weic2330a.jpg",
    },
];

/// Individual, independently-toggleable, independently-reorderable Hubble & JWST AVM-WCS pictures.
/// Overlapping observations (such as all 5 Pillars of Creation images!) can each be toggled and
/// brought to top independently!
pub fn hubble_webb_pictures() -> Vec<RomanTarget> {
    vec![
        RomanTarget {
            id: "hst_pillars_vis",
            observatory: "Hubble",
            name: "Pillars of Creation (Visible 2014)",
            subtitle: "Hubble WFC3/UVIS • 0.04″/px • heic1501a",
            constellation: "Serpens",
            distance: "6,500 ly",
            filters: "F502N [O III], F657N Hα, F673N [S II]",
            description: "Iconic 2014 visible-light Hubble WFC3 portrait of the Eagle Nebula's Pillars of Creation.",
            hotkey: None,
            accent_rgb: COLOR_HUBBLE,
            wcs: TanWcs::from_scale_rotation(
                6780.0,
                7071.0,
                3390.0,
                3535.0,
                274.719656784,
                -13.8394365494,
                -1.11332810765e-05,
                1.11332810765e-05,
                34.980000000000011,
            ),
            jpeg_tiers: HST_PILLARS_VIS_TIERS,
            dzi: None,
        },
        RomanTarget {
            id: "hst_pillars_ir",
            observatory: "Hubble",
            name: "Pillars of Creation (Infrared 2014)",
            subtitle: "Hubble WFC3/IR • 0.08″/px • heic1501b",
            constellation: "Serpens",
            distance: "6,500 ly",
            filters: "F110W, F160W (Near-IR)",
            description: "Hubble's near-infrared view peering directly through the dusty Pillars to reveal hidden newborn stars.",
            hotkey: None,
            accent_rgb: COLOR_HUBBLE,
            wcs: TanWcs::from_scale_rotation(
                3249.0,
                3045.0,
                1624.0,
                1522.0,
                274.717058739,
                -13.8347924699,
                -2.2249004567e-05,
                2.2249004567e-05,
                35.060000000000052,
            ),
            jpeg_tiers: HST_PILLARS_IR_TIERS,
            dzi: None,
        },
        RomanTarget {
            id: "hst_eagle_spire",
            observatory: "Hubble",
            name: "Eagle Nebula Stellar Spire",
            subtitle: "Hubble ACS • 0.05″/px • heic0506b",
            constellation: "Serpens",
            distance: "6,500 ly",
            filters: "F502N, F658N, F673N",
            description: "9.5-light-year-tall towering column of cold gas and dust just northeast of the Pillars inside M16.",
            hotkey: None,
            accent_rgb: COLOR_HUBBLE,
            wcs: TanWcs::from_scale_rotation(
                3857.0,
                7804.0,
                1929.5,
                3903.0,
                274.8174588,
                -13.7565451,
                -1.3862137186e-05,
                1.38824518657e-05,
                96.8,
            ),
            jpeg_tiers: HST_EAGLE_SPIRE_TIERS,
            dzi: None,
        },
        RomanTarget {
            id: "jwst_pillars_nircam",
            observatory: "JWST",
            name: "Pillars of Creation (JWST NIRCam)",
            subtitle: "Webb NIRCam • 0.03″/px • 123 MP • weic2216b",
            constellation: "Serpens",
            distance: "6,500 ly",
            filters: "F090W, F187N, F200W, F335M, F444W, F470N",
            description: "James Webb Space Telescope's glittering 123-megapixel near-infrared portrait of the Pillars of Creation.",
            hotkey: None,
            accent_rgb: COLOR_JWST,
            wcs: TanWcs {
                ref_width: 8423.0,
                ref_height: 14589.0,
                crpix1: 4248.67530921143,
                crpix2: 7301.42638900652,
                crval1_deg: 274.72992785796,
                crval2_deg: -13.85173905846,
                cd: [
                    -0.00000832674,
                    0.00000037296,
                    0.00000037296,
                    0.00000832674,
                ],
            },
            jpeg_tiers: JWST_PILLARS_NIRCAM_TIERS,
            dzi: None,
        },
        RomanTarget {
            id: "jwst_pillars_miri",
            observatory: "JWST",
            name: "Pillars of Creation (JWST MIRI)",
            subtitle: "Webb Mid-Infrared • 0.11″/px • weic2218a",
            constellation: "Serpens",
            distance: "6,500 ly",
            filters: "F770W, F1130W, F1500W (Mid-IR)",
            description: "James Webb MIRI mid-infrared view exposing eerie, glowing ribbons of interstellar dust inside the Pillars.",
            hotkey: None,
            accent_rgb: COLOR_JWST,
            wcs: TanWcs::from_scale_rotation(
                1987.0,
                1817.0,
                993.5,
                908.5,
                274.72680754588174,
                -13.837672924447393,
                -3.08147099043626e-05,
                3.08147099043626e-05,
                -7.2399999999999833,
            ),
            jpeg_tiers: JWST_PILLARS_MIRI_TIERS,
            dzi: None,
        },
        RomanTarget {
            id: "hst_orion_m42",
            observatory: "Hubble",
            name: "Orion Nebula (Hubble Optical M42)",
            subtitle: "Hubble ACS Treasury • 324 MP • heic0601a",
            constellation: "Orion",
            distance: "1,400 ly",
            filters: "F435W, F555W, F658N, F775W, F850LP",
            description: "Hubble's iconic 18,000×18,000 optical portrait of M42 — toggle & stack directly over Roman's near-IR Orion!",
            hotkey: None,
            accent_rgb: COLOR_HUBBLE,
            wcs: TanWcs::from_scale_rotation(
                18000.0,
                18000.0,
                9000.0,
                9000.0,
                83.7905320053,
                -5.41397796614,
                -2.78028143237e-05,
                2.78028143237e-05,
                0.0,
            ),
            jpeg_tiers: HST_ORION_TIERS,
            dzi: None,
        },
        RomanTarget {
            id: "hst_mystic_mtn",
            observatory: "Hubble",
            name: "Mystic Mountain (Carina Pillar)",
            subtitle: "Hubble WFC3 • 0.04″/px • heic1007a",
            constellation: "Carina",
            distance: "7,500 ly",
            filters: "F502N, F657N, F673N",
            description: "3-light-year-tall cosmic dust spire inside the Carina Nebula, firing jets from hidden infant stars.",
            hotkey: None,
            accent_rgb: COLOR_HUBBLE,
            wcs: TanWcs::from_scale_rotation(
                2104.0,
                1937.0,
                1053.0,
                969.5,
                161.0099338,
                -59.5082083,
                -1.09854e-05,
                1.0985355e-05,
                165.49,
            ),
            jpeg_tiers: HST_MYSTIC_MTN_TIERS,
            dzi: None,
        },
        RomanTarget {
            id: "hst_carina_pano",
            observatory: "Hubble",
            name: "Carina Nebula Panorama (Hubble)",
            subtitle: "Hubble ACS • 423 MP • heic0707a",
            constellation: "Carina",
            distance: "7,500 ly",
            filters: "Hα + CTIO color",
            description: "50-light-year-wide Hubble panorama of the Great Carina Nebula right next to Roman's Gum 31 mosaic.",
            hotkey: None,
            accent_rgb: COLOR_HUBBLE,
            wcs: TanWcs::from_scale_rotation(
                29566.0,
                14321.0,
                14783.0,
                7160.5,
                161.120000825,
                -59.5965242562,
                -1.38679806218e-05,
                1.38679806218e-05,
                -50.320000000000043,
            ),
            jpeg_tiers: HST_CARINA_PANO_TIERS,
            dzi: None,
        },
        RomanTarget {
            id: "hst_whirlpool_m51",
            observatory: "Hubble",
            name: "Whirlpool Galaxy (M51)",
            subtitle: "Hubble ACS • 91 MP • heic0506a",
            constellation: "Canes Venatici",
            distance: "31 million ly",
            filters: "F435W, F555W, F658N, F814W",
            description: "Classic grand-design spiral galaxy M51 and its interacting companion NGC 5195.",
            hotkey: None,
            accent_rgb: COLOR_HUBBLE,
            wcs: TanWcs::from_scale_rotation(
                11477.0,
                7965.0,
                5739.5,
                3983.5,
                202.468074158,
                47.213174399,
                -1.38852130116e-05,
                1.38852130116e-05,
                -91.908150788000142,
            ),
            jpeg_tiers: HST_WHIRLPOOL_TIERS,
            dzi: None,
        },
        RomanTarget {
            id: "hst_sombrero_m104",
            observatory: "Hubble",
            name: "Sombrero Galaxy (M104)",
            subtitle: "Hubble ACS • 74 MP • opo0328a",
            constellation: "Virgo",
            distance: "28 million ly",
            filters: "F435W, F555W, F625W",
            description: "Nearly edge-on galaxy with a razor-sharp dark equatorial dust ring and luminous white core.",
            hotkey: None,
            accent_rgb: COLOR_HUBBLE,
            wcs: TanWcs::from_scale_rotation(
                11472.0,
                6429.0,
                5737.0,
                3215.5,
                189.997030464,
                -11.6227458432,
                -1.39062501049e-05,
                1.39062501049e-05,
                -5.0199999999999934,
            ),
            jpeg_tiers: HST_SOMBRERO_TIERS,
            dzi: None,
        },
        RomanTarget {
            id: "hst_crab_m1",
            observatory: "Hubble",
            name: "Crab Nebula (M1)",
            subtitle: "Hubble WFPC2 • 15 MP • heic0515a",
            constellation: "Taurus",
            distance: "6,500 ly",
            filters: "F502N, F631N, F673N",
            description: "Expanding filigree of glowing filaments left behind by the 1054 CE supernova explosion.",
            hotkey: None,
            accent_rgb: COLOR_HUBBLE,
            wcs: TanWcs::from_scale_rotation(
                3864.0,
                3864.0,
                1933.0,
                1933.0,
                83.6355343,
                22.0152411,
                -2.76551527063e-05,
                2.76381692778e-05,
                0.0,
            ),
            jpeg_tiers: HST_CRAB_TIERS,
            dzi: None,
        },
        RomanTarget {
            id: "hst_ring_m57",
            observatory: "Hubble",
            name: "Ring Nebula (M57)",
            subtitle: "Hubble WFC3 • 10 MP • heic1310a",
            constellation: "Lyra",
            distance: "2,500 ly",
            filters: "F469N, F502N, F658N, F673N",
            description: "Luminous barrel-shaped planetary nebula surrounding a scorching central white dwarf.",
            hotkey: None,
            accent_rgb: COLOR_HUBBLE,
            wcs: TanWcs::from_scale_rotation(
                3179.0,
                3179.0,
                1589.5,
                1589.5,
                283.396717725,
                33.028925174,
                -1.10095253725e-05,
                1.10095253725e-05,
                11.700000000000003,
            ),
            jpeg_tiers: HST_RING_TIERS,
            dzi: None,
        },
        // --- Additional Iconic JWST Masterpieces ---
        RomanTarget {
            id: "jwst_carina_cliffs",
            observatory: "JWST",
            name: "Carina Cosmic Cliffs (NGC 3324)",
            subtitle: "Webb NIRCam • 0.03″/px • 123 MP • weic2205a",
            constellation: "Carina",
            distance: "7,600 ly",
            filters: "F090W, F187N, F200W, F335M, F444W, F470N",
            description: "Towering 7-light-year-tall dusty mountain range inside Roman's Carina Nebula field!",
            hotkey: None,
            accent_rgb: COLOR_JWST,
            wcs: TanWcs::from_scale_rotation(
                14575.0,
                8441.0,
                7299.61155348266,
                4191.47108627124,
                159.21261854583,
                -58.62001801087,
                -8.33367e-06,
                8.33367e-06,
                -102.98495181249,
            ),
            jpeg_tiers: JWST_CARINA_CLIFFS_TIERS,
            dzi: None,
        },
        RomanTarget {
            id: "jwst_tarantula",
            observatory: "JWST",
            name: "Tarantula Nebula (30 Doradus)",
            subtitle: "Webb NIRCam • 0.03″/px • 123 MP • weic2212a",
            constellation: "Dorado (LMC)",
            distance: "161,000 ly",
            filters: "F090W, F200W, F335M, F444W",
            description: "Largest, hottest star-forming region in the Local Group, nestled in the Large Magellanic Cloud.",
            hotkey: None,
            accent_rgb: COLOR_JWST,
            wcs: TanWcs {
                ref_width: 14557.0,
                ref_height: 8418.0,
                crpix1: 7278.5,
                crpix2: 4209.0,
                crval1_deg: 84.69836050725499,
                crval2_deg: -69.09526593027363,
                cd: [-0.00000810195, -0.00000193873, -0.00000193873, 0.00000810195],
            },
            jpeg_tiers: JWST_TARANTULA_TIERS,
            dzi: None,
        },
        RomanTarget {
            id: "jwst_stephans_quintet",
            observatory: "JWST",
            name: "Stephan's Quintet (Galaxy Group)",
            subtitle: "Webb NIRCam+MIRI • 153 MP • weic2208a",
            constellation: "Pegasus",
            distance: "290 million ly",
            filters: "NIRCam + MIRI Composite",
            description: "Webb's largest early mosaic: 5 galaxies locked in a cosmic dance with sparkling starburst shockwaves.",
            hotkey: None,
            accent_rgb: COLOR_JWST,
            wcs: TanWcs::from_scale_rotation(
                12654.0,
                12132.0,
                6077.86560792786,
                6000.62105317815,
                338.99822512414,
                33.95839892526,
                -8.3459e-06,
                8.3459e-06,
                -62.019562298659984,
            ),
            jpeg_tiers: JWST_STEPHANS_QUINTET_TIERS,
            dzi: None,
        },
        RomanTarget {
            id: "jwst_crab_m1",
            observatory: "JWST",
            name: "Crab Nebula (JWST M1)",
            subtitle: "Webb NIRCam+MIRI • 96 MP • weic2326a",
            constellation: "Taurus",
            distance: "6,500 ly",
            filters: "NIRCam + MIRI Synchrotron",
            description: "Infrared portrait of the 1054 CE supernova remnant — stacks directly over Hubble's Crab Nebula!",
            hotkey: None,
            accent_rgb: COLOR_JWST,
            wcs: TanWcs {
                ref_width: 10509.0,
                ref_height: 9151.0,
                crpix1: 5254.5,
                crpix2: 4575.5,
                crval1_deg: 83.63572694617777,
                crval2_deg: 22.016661852311525,
                cd: [-0.00000866859, 0.00000032823, 0.00000032823, 0.00000866859],
            },
            jpeg_tiers: JWST_CRAB_TIERS,
            dzi: None,
        },
        RomanTarget {
            id: "jwst_horsehead",
            observatory: "JWST",
            name: "Horsehead Nebula (Edge Close-Up)",
            subtitle: "Webb NIRCam • 0.03″/px • weic2411a",
            constellation: "Orion",
            distance: "1,300 ly",
            filters: "NIRCam Near-IR",
            description: "Sharpest infrared close-up ever taken of the illuminated top of the Horsehead Nebula — nests inside Euclid's wide view!",
            hotkey: None,
            accent_rgb: COLOR_JWST,
            wcs: TanWcs::from_scale_rotation(
                4159.0,
                4187.0,
                2079.5,
                2093.5,
                85.21924025403591,
                -2.4798574192046114,
                -8.53657724254032e-06,
                8.53657724254032e-06,
                112.21999999999983,
            ),
            jpeg_tiers: JWST_HORSEHEAD_TIERS,
            dzi: None,
        },
        RomanTarget {
            id: "jwst_southern_ring",
            observatory: "JWST",
            name: "Southern Ring Nebula (NGC 3132)",
            subtitle: "Webb NIRCam • 22 MP • weic2207b",
            constellation: "Vela",
            distance: "2,500 ly",
            filters: "NIRCam Near-IR",
            description: "Expanding frothy shells of gas and dust sculpted by a central binary star system.",
            hotkey: None,
            accent_rgb: COLOR_JWST,
            wcs: TanWcs::from_scale_rotation(
                4833.0,
                4501.0,
                2401.40007552582,
                2371.89879593347,
                151.7570552015,
                -40.43643336052,
                -8.3344e-06,
                8.3344e-06,
                -111.98886592188,
            ),
            jpeg_tiers: JWST_SOUTHERN_RING_TIERS,
            dzi: None,
        },
        RomanTarget {
            id: "jwst_smacs0723",
            observatory: "JWST",
            name: "SMACS 0723 (Webb's First Deep Field)",
            subtitle: "Webb NIRCam • 21 MP • weic2209a",
            constellation: "Volans",
            distance: "4.6–13.1 billion ly",
            filters: "F090W, F150W, F200W, F277W, F356W, F444W",
            description: "Thousands of ancient gravitationally lensed galaxies warped into shimmering Einstein arcs.",
            hotkey: None,
            accent_rgb: COLOR_JWST,
            wcs: TanWcs::from_scale_rotation(
                4537.0,
                4630.0,
                3164.45080566,
                3546.60713196,
                110.785677941,
                -73.4497732804,
                -8.3307098715e-06,
                8.3307098715e-06,
                34.968546008628266,
            ),
            jpeg_tiers: JWST_SMACS0723_TIERS,
            dzi: None,
        },
        RomanTarget {
            id: "jwst_cas_a",
            observatory: "JWST",
            name: "Cassiopeia A (Supernova Remnant)",
            subtitle: "Webb NIRCam • 157 MP • weic2330a",
            constellation: "Cassiopeia",
            distance: "11,000 ly",
            filters: "NIRCam Near-IR",
            description: "Shattered glowing glass-like knots of sulfur, oxygen, and argon from a star that exploded 340 years ago — awesome with Chandra X-Ray!",
            hotkey: None,
            accent_rgb: COLOR_JWST,
            wcs: TanWcs {
                ref_width: 11694.0,
                ref_height: 13392.0,
                crpix1: 5847.0,
                crpix2: 6696.0,
                crval1_deg: 350.8497673360222,
                crval2_deg: 58.815053958723766,
                cd: [-0.00000771701, 0.00000396385, 0.00000396385, 0.00000771701],
            },
            jpeg_tiers: JWST_CAS_A_TIERS,
            dzi: None,
        },
    ]
}

/// Combined catalog of all standalone WCS-aligned high-res pictures (6 Roman + 12 Hubble/JWST).
pub fn all_wcs_targets() -> Vec<RomanTarget> {
    let mut v = roman_first_images();
    v.extend(hubble_webb_pictures());
    v
}
