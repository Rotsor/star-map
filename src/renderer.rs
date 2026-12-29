use crate::catalog::{DziSource, ObservatoryShowcase, RomanTarget, SkySurvey};
use crate::constellations::Constellation;
use crate::gaia3d::{clip_segment_f64, BrightStar2D};
use crate::hips::{build_hips_cell_mesh, healpix_cell_dxdy_to_icrs, HdrToneSettings, HipsManager};
use crate::landmarks::Landmark;
use crate::roman_tiles::{build_wcs_tile_mesh, LocalPyramidMeta, RomanTileManager};
use crate::wcs::{
    format_angle, format_dec_dms, format_ra_hms, radec_deg_to_vec, vec_to_radec_deg, CameraView,
    TanWcs,
};

#[derive(Debug, Clone)]
pub struct RenderSettings {
    pub show_roman: bool,
    pub roman_opacity: f32,
    pub show_rubin: bool,
    pub rubin_opacity: f32,
    /// Master toggle for individual standalone Hubble & JWST high-res WCS pictures
    pub show_hubble: bool,
    pub hubble_opacity: f32,
    /// Independent toggle for the all-sky flattened CDS Hubble EPO HiPS mosaic (off by default
    /// so individual Pillars of Creation / Hubble JPEGs can be toggled cleanly without bleed-through)
    pub show_hubble_epo_hips: bool,
    pub show_euclid: bool,
    pub show_desi_dr10: bool,
    pub show_decaps_dr2: bool,
    pub show_chandra: bool,
    pub hubble_above_roman: bool,
    pub enable_gigapixel_dzi: bool,
    pub mask_dzi_black_border: bool,
    /// Apply Gaia DR3 zero-point astrometry corrections to pre-Gaia press-release AVM headers
    pub apply_gaia_astrometry_fix: bool,
    /// Patch Gaia DR3 saturated bright stars (G < ~3–5 missing from Gaia) using Hipparcos on 2D Gaia maps
    pub patch_gaia_bright_stars: bool,
    /// Live HDR tone-mapping & smooth mip cross-fade parameters for 32-bit FITS / HiPS base layers
    pub hdr: HdrToneSettings,
    pub show_grid: bool,
    pub show_constellations: bool,
    pub show_footprints: bool,
    pub show_landmarks: bool,
    pub show_compass: bool,
    pub show_scale_bar: bool,
    pub split_compare: bool,
    /// Normalized split divider X position [0.05..0.95] across sky viewport
    pub split_fraction: f32,
    /// Per-target visibility toggles (all standalone WCS targets: Roman + Hubble + JWST)
    pub target_visible: Vec<bool>,
    /// Draw order (back-to-front) of standalone WCS targets so overlapping pictures can be stacked!
    pub layer_order: Vec<usize>,
    /// Per-field visibility toggles (Vera C. Rubin First Look)
    pub rubin_visible: Vec<bool>,
    /// Per-picture visibility toggles (Hubble EPO HiPS Showcase)
    pub hubble_visible: Vec<bool>,
    /// Whether to also show the hundreds of other Hubble EPO fields outside the showcase list
    pub hubble_include_unlisted: bool,
}

impl RenderSettings {
    pub fn new(num_targets: usize, num_rubin: usize, num_hubble: usize) -> Self {
        Self {
            show_roman: true,
            roman_opacity: 1.0,
            show_rubin: true,
            rubin_opacity: 1.0,
            show_hubble: true,
            hubble_opacity: 1.0,
            show_hubble_epo_hips: false,
            show_euclid: false,
            show_desi_dr10: false,
            show_decaps_dr2: false,
            show_chandra: false,
            hubble_above_roman: false,
            enable_gigapixel_dzi: true,
            mask_dzi_black_border: true,
            apply_gaia_astrometry_fix: true,
            patch_gaia_bright_stars: true,
            hdr: HdrToneSettings::default(),
            show_grid: true,
            show_constellations: true,
            show_footprints: true,
            show_landmarks: true,
            show_compass: true,
            show_scale_bar: true,
            split_compare: false,
            split_fraction: 0.5,
            target_visible: vec![true; num_targets],
            layer_order: (0..num_targets).collect(),
            rubin_visible: vec![true; num_rubin],
            hubble_visible: vec![true; num_hubble],
            hubble_include_unlisted: true,
        }
    }

    /// Move standalone WCS target `idx` to the top of the draw stack (drawn last / on top).
    pub fn bring_to_front(&mut self, idx: usize) {
        if let Some(pos) = self.layer_order.iter().position(|&x| x == idx) {
            self.layer_order.remove(pos);
            self.layer_order.push(idx);
        }
    }

    pub fn any_overlay_enabled(&self) -> bool {
        self.show_roman
            || self.show_rubin
            || self.show_hubble
            || self.show_hubble_epo_hips
            || self.show_euclid
            || self.show_desi_dr10
            || self.show_decaps_dr2
            || self.show_chandra
    }
}

#[derive(Debug, Default)]
pub struct FrameStats {
    pub hips_order: u8,
    pub hips_tiles_drawn: usize,
    pub rubin_order: Option<u8>,
    pub rubin_tiles_drawn: usize,
    pub euclid_order: Option<u8>,
    pub chandra_order: Option<u8>,
    pub desi_order: Option<u8>,
    pub decaps_order: Option<u8>,
    pub hubble_order: Option<u8>,
    pub hubble_tiles_drawn: usize,
    pub roman_local_tiles_drawn: usize,
    /// `(level, max_level, width, height)`
    pub roman_local_level: Option<(u32, u32, u32, u32)>,
    pub roman_dzi_tiles_drawn: usize,
    /// `(level, max_level, width, height, ready_tiles, total_visible_tiles)`
    pub roman_dzi_level: Option<(u32, u32, u32, u32, usize, usize)>,
    /// Human-readable badge for the topmost visible standalone WCS picture (Roman / Hubble / JWST)
    pub active_wcs_label: Option<String>,
    pub active_dzi_mode: bool,
    pub screen_arcsec_per_phys_px: f64,
    /// Clickable target label rectangles for full-sky quick-fly
    pub clickable_badges: Vec<(usize, egui::Rect)>,
    /// Clickable Rubin showcase badge rectangles for full-sky quick-fly
    pub clickable_rubin_badges: Vec<(usize, egui::Rect)>,
    /// Clickable landmark annotation rectangles for smooth fly-to
    pub clickable_landmarks: Vec<(usize, egui::Rect)>,
}

pub struct ExtraHipsOverlays<'a> {
    pub euclid: &'a SkySurvey,
    pub desi_dr10: &'a SkySurvey,
    pub decaps_dr2: &'a SkySurvey,
    pub chandra: &'a SkySurvey,
}

pub fn render_sky_viewport(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: &CameraView,
    survey: &SkySurvey,
    rubin_survey: &SkySurvey,
    hubble_survey: &SkySurvey,
    extra_overlays: &ExtraHipsOverlays<'_>,
    targets: &[RomanTarget],
    rubin_fields: &[ObservatoryShowcase],
    hubble_fields: &[ObservatoryShowcase],
    landmarks: &[Landmark],
    constellations: &[Constellation],
    hips: &mut HipsManager,
    roman: &mut RomanTileManager,
    bright_patch_2d: Option<(&[BrightStar2D], egui::TextureId)>,
    settings: &RenderSettings,
    frame_idx: u64,
    selected_target: Option<usize>,
    hover_pos: Option<egui::Pos2>,
) -> FrameStats {
    let mut stats = FrameStats::default();
    stats.screen_arcsec_per_phys_px = view.arcsec_per_physical_pixel();
    let sky_painter = painter.with_clip_rect(rect);

    // Deep space background
    sky_painter.rect_filled(rect, 0.0, egui::Color32::from_rgb(4, 6, 12));

    // 1. Background All-Sky HiPS Survey Layer (with smooth trilinear-like mip cross-fade!)
    let (base_order, base_drawn) = render_hips_layer(
        &sky_painter,
        rect,
        view,
        survey,
        hips,
        egui::Color32::WHITE,
        frame_idx,
        None,
        settings.hdr.mip_crossfade,
    );
    stats.hips_order = base_order;
    stats.hips_tiles_drawn = base_drawn;

    // 1b. Optional Hipparcos Bright-Star Patch on 2D Gaia Color / HDR Base Maps
    // Fills in the ~100–200 saturated bright stars (Sirius, Canopus, Alpha Cen, Betelgeuse, Rigel,
    // Vega, Arcturus, Antares, Orion's Belt, etc.) absent from Gaia DR3, strictly beneath overlays!
    if settings.patch_gaia_bright_stars
        && matches!(survey.id, "gaia_dr3_color" | "gaia_dr3_hdr_rgb")
    {
        if let Some((stars, sprite_id)) = bright_patch_2d {
            let exp_mult = if survey.id == "gaia_dr3_hdr_rgb" {
                2.0_f32.powf((settings.hdr.exposure_ev * 0.25).clamp(-0.8, 0.8))
            } else {
                1.0
            };
            render_gaia_bright_patch_2d(&sky_painter, rect, view, stars, sprite_id, exp_mult);
        }
    }

    // Clipped painter for observatory overlays (respects Split-Screen Swipe Compare)
    let overlay_rect = if settings.split_compare {
        let split_x = rect.left() + rect.width() * settings.split_fraction.clamp(0.02, 0.98);
        egui::Rect::from_min_max(rect.min, egui::pos2(split_x, rect.max.y))
    } else {
        rect
    };
    let overlay_painter = painter.with_clip_rect(overlay_rect);

    let rubin_filter = OverlayRegionFilter {
        fields: rubin_fields,
        visible: &settings.rubin_visible,
        include_unlisted: false,
    };
    let hubble_filter = OverlayRegionFilter {
        fields: hubble_fields,
        visible: &settings.hubble_visible,
        include_unlisted: settings.hubble_include_unlisted,
    };

    // 2a-0. Optional Deep Ground-Based Optical Overlays (DESI Legacy DR10 & DECaPS DR2 Southern Plane)
    if settings.show_desi_dr10 && settings.roman_opacity > 0.005 {
        let a = (settings.roman_opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
        let tint = egui::Color32::from_rgba_unmultiplied(255, 255, 255, a);
        let (ord, drawn) = render_hips_layer(
            &overlay_painter,
            overlay_rect,
            view,
            extra_overlays.desi_dr10,
            hips,
            tint,
            frame_idx,
            None,
            false,
        );
        if drawn > 0 {
            stats.desi_order = Some(ord);
        }
    }
    if settings.show_decaps_dr2 && settings.roman_opacity > 0.005 {
        let a = (settings.roman_opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
        let tint = egui::Color32::from_rgba_unmultiplied(255, 255, 255, a);
        let (ord, drawn) = render_hips_layer(
            &overlay_painter,
            overlay_rect,
            view,
            extra_overlays.decaps_dr2,
            hips,
            tint,
            frame_idx,
            None,
            false,
        );
        if drawn > 0 {
            stats.decaps_order = Some(ord);
        }
    }

    // 2a. Vera C. Rubin Observatory First Look Overlay (transparent PNG HiPS, Norder 0..12)
    if settings.show_rubin
        && settings.rubin_opacity > 0.005
        && settings.rubin_visible.iter().any(|&v| v)
    {
        let a = (settings.rubin_opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
        let tint = egui::Color32::from_rgba_unmultiplied(255, 255, 255, a);
        let (r_ord, r_drawn) = render_hips_layer(
            &overlay_painter,
            overlay_rect,
            view,
            rubin_survey,
            hips,
            tint,
            frame_idx,
            Some(&rubin_filter),
            false,
        );
        if r_drawn > 0 {
            stats.rubin_order = Some(r_ord);
            stats.rubin_tiles_drawn = r_drawn;
        }
    }

    // 2a-2. ESA Euclid Early Release Observations Overlay (transparent PNG HiPS, Norder 0..12)
    if settings.show_euclid && settings.roman_opacity > 0.005 {
        let a = (settings.roman_opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
        let tint = egui::Color32::from_rgba_unmultiplied(255, 255, 255, a);
        let (e_ord, e_drawn) = render_hips_layer(
            &overlay_painter,
            overlay_rect,
            view,
            extra_overlays.euclid,
            hips,
            tint,
            frame_idx,
            None,
            false,
        );
        if e_drawn > 0 {
            stats.euclid_order = Some(e_ord);
        }
    }

    // 2b. Optional Hubble Space Telescope EPO All-Sky HiPS Mosaic (beneath standalone WCS pictures unless on top)
    let any_hubble_epo_enabled = settings.show_hubble_epo_hips
        && (settings.hubble_include_unlisted || settings.hubble_visible.iter().any(|&v| v));
    if any_hubble_epo_enabled
        && !settings.hubble_above_roman
        && settings.hubble_opacity > 0.005
    {
        let a = (settings.hubble_opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
        let tint = egui::Color32::from_rgba_unmultiplied(255, 255, 255, a);
        let (h_ord, h_drawn) = render_hips_layer(
            &overlay_painter,
            overlay_rect,
            view,
            hubble_survey,
            hips,
            tint,
            frame_idx,
            Some(&hubble_filter),
            false,
        );
        if h_drawn > 0 {
            stats.hubble_order = Some(h_ord);
            stats.hubble_tiles_drawn = h_drawn;
        }
    }

    // 2c. Standalone WCS-Aligned High-Res Pictures (Roman + Individual Hubble & JWST JPEGs)
    // Iterated in `settings.layer_order` so overlapping images (like all 5 Pillars of Creation views)
    // can be toggled and brought to the top independently!
    {
        let view_radius = view.bounding_radius_rad();

        for &idx in &settings.layer_order {
            let Some(target) = targets.get(idx) else {
                continue;
            };
            if !settings.target_visible.get(idx).copied().unwrap_or(true) {
                continue;
            }

            let is_roman = target.observatory == "Roman";
            let (master_on, opacity) = if is_roman {
                (settings.show_roman, settings.roman_opacity)
            } else {
                (settings.show_hubble, settings.hubble_opacity)
            };
            if !master_on || opacity <= 0.005 {
                continue;
            }

            let alpha_u8 = (opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
            let tint = egui::Color32::from_rgba_unmultiplied(255, 255, 255, alpha_u8);

            // Use embedded AVM WCS from downloaded JPEG if available, optionally corrected to Gaia DR3
            let local_meta = roman.local_pyramids.get(target.id).cloned();
            let wcs = target.resolved_wcs(
                local_meta.as_ref().and_then(|m| m.avm_wcs),
                settings.apply_gaia_astrometry_fix,
            );

            // Fast angular visibility cull
            let ang_dist = view
                .center
                .dot(wcs.center_vec())
                .clamp(-1.0, 1.0)
                .acos();
            if ang_dist > view_radius + wcs.bounding_radius_rad() + 0.05 {
                continue;
            }

            // Compute visible UV bounds inside this image
            let Some((u_min, v_min, u_max, v_max)) = compute_visible_uv_bounds(&wcs, view, rect)
            else {
                continue;
            };

            // Determine required resolution in reference pixels per TRUE PHYSICAL screen pixel
            let screen_arcsec_per_px = view.arcsec_per_physical_pixel().max(1e-4);
            let native_arcsec_per_px = wcs.pixel_scale_arcsec().max(1e-4);
            let ref_px_per_screen_px = screen_arcsec_per_px / native_arcsec_per_px;

            // Step A: Render local downloaded JPEG pre-filtered mip pyramid as instant base layer
            let mut local_width = 0u32;
            let mut local_outperformed = true;
            if let Some(meta) = &local_meta {
                local_width = meta.width;
                let local_ref_ratio = wcs.ref_width / (meta.width.max(1) as f64);
                let local_px_per_screen_px = ref_px_per_screen_px / local_ref_ratio;
                local_outperformed = local_px_per_screen_px < 1.25;

                let (drawn, lvl_info) = draw_local_pyramid_layer(
                    &overlay_painter,
                    &wcs,
                    view,
                    rect,
                    meta,
                    roman,
                    (u_min, v_min, u_max, v_max),
                    local_px_per_screen_px,
                    tint,
                    frame_idx,
                );
                stats.roman_local_tiles_drawn += drawn;
                if drawn > 0 {
                    stats.roman_local_level = Some(lvl_info);
                    stats.active_wcs_label = Some(format!(
                        "{} {} • MIP L{}/{} ({}×{})",
                        target.observatory.to_ascii_uppercase(),
                        target.name,
                        lvl_info.0,
                        lvl_info.1,
                        lvl_info.2,
                        lvl_info.3
                    ));
                }
            }

            // Step B: Seamless 100% Gigapixel DZI Upgrade (for Roman targets with a DZI stream)
            if let Some(dzi) = &target.dzi {
                let want_dzi = settings.enable_gigapixel_dzi
                    && ((local_meta.is_some() && local_outperformed)
                        || (local_meta.is_none() && view.fov_deg < 15.0));
                if want_dzi {
                    let (drawn, dzi_info) = draw_dzi_layer(
                        &overlay_painter,
                        target,
                        dzi,
                        &wcs,
                        view,
                        rect,
                        roman,
                        (u_min, v_min, u_max, v_max),
                        ref_px_per_screen_px,
                        local_width,
                        tint,
                        settings.mask_dzi_black_border,
                        frame_idx,
                    );
                    if drawn > 0 {
                        stats.roman_dzi_tiles_drawn += drawn;
                        stats.roman_dzi_level = dzi_info;
                        stats.active_dzi_mode = true;
                        if let Some((lvl, max_lvl, lw, lh, ready, total)) = dzi_info {
                            stats.active_wcs_label = Some(format!(
                                "ROMAN DZI L{}/{} ({}×{} • {}/{})",
                                lvl, max_lvl, lw, lh, ready, total
                            ));
                        }
                    }
                }
            }
        }
    }

    // 2d. Optional Hubble EPO All-Sky HiPS Mosaic on top
    if any_hubble_epo_enabled
        && settings.hubble_above_roman
        && settings.hubble_opacity > 0.005
    {
        let a = (settings.hubble_opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
        let tint = egui::Color32::from_rgba_unmultiplied(255, 255, 255, a);
        let (h_ord, h_drawn) = render_hips_layer(
            &overlay_painter,
            overlay_rect,
            view,
            hubble_survey,
            hips,
            tint,
            frame_idx,
            Some(&hubble_filter),
            false,
        );
        if h_drawn > 0 {
            stats.hubble_order = Some(h_ord);
            stats.hubble_tiles_drawn = h_drawn;
        }
    }

    // 2e. Optional NASA Chandra X-Ray Observatory RGB Overlay (drawn on top so X-ray emission glows!)
    if settings.show_chandra && settings.roman_opacity > 0.005 {
        let a = (settings.roman_opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
        let tint = egui::Color32::from_rgba_unmultiplied(255, 255, 255, a);
        let (c_ord, c_drawn) = render_hips_layer(
            &overlay_painter,
            overlay_rect,
            view,
            extra_overlays.chandra,
            hips,
            tint,
            frame_idx,
            None,
            false,
        );
        if c_drawn > 0 {
            stats.chandra_order = Some(c_ord);
        }
    }

    // 3. Equatorial RA/Dec Coordinate Graticule
    if settings.show_grid {
        draw_ra_dec_grid(&sky_painter, rect, view);
    }

    // 3b. Wide-Field Constellation Stick Figures (fades smoothly out when zoomed deep < 20° FOV!)
    if settings.show_constellations && view.fov_deg > 6.0 {
        draw_2d_constellations(&sky_painter, rect, view, constellations);
    }

    // 4. Roman, Hubble/JWST & Rubin Observation Footprints & Target Markers
    if settings.show_footprints {
        draw_roman_footprints(
            &sky_painter,
            rect,
            view,
            targets,
            roman,
            settings,
            selected_target,
            &mut stats.clickable_badges,
        );
        if settings.show_rubin {
            draw_rubin_footprints(
                &sky_painter,
                rect,
                view,
                rubin_fields,
                &settings.rubin_visible,
                &mut stats.clickable_rubin_badges,
            );
        }
    }

    // 4b. Astronomical Landmark Annotations (zoom-adaptive & collision-free)
    if settings.show_landmarks {
        draw_landmarks(
            &sky_painter,
            rect,
            view,
            landmarks,
            hover_pos,
            &stats.clickable_badges,
            &mut stats.clickable_landmarks,
        );
    }

    // 5. Split-Screen Compare Divider Line & Labels
    if settings.split_compare && settings.any_overlay_enabled() {
        let split_x = rect.left() + rect.width() * settings.split_fraction.clamp(0.02, 0.98);
        sky_painter.line_segment(
            [egui::pos2(split_x, rect.top()), egui::pos2(split_x, rect.bottom())],
            egui::Stroke::new(2.0_f32, egui::Color32::from_rgb(90, 210, 255)),
        );

        // Handle pill in center
        let handle_rect = egui::Rect::from_center_size(
            egui::pos2(split_x, rect.center().y),
            egui::vec2(26.0, 44.0),
        );
        sky_painter.rect_filled(
            handle_rect,
            8.0,
            egui::Color32::from_rgba_unmultiplied(12, 20, 34, 220),
        );
        sky_painter.rect_stroke(
            handle_rect,
            8.0,
            egui::Stroke::new(1.5_f32, egui::Color32::from_rgb(90, 210, 255)),
            egui::StrokeKind::Inside,
        );
        sky_painter.text(
            handle_rect.center(),
            egui::Align2::CENTER_CENTER,
            "◀ ▶",
            egui::FontId::proportional(11.0),
            egui::Color32::from_rgb(210, 240, 255),
        );

        // Left / Right side badges
        let label_y = rect.top() + 14.0;
        let mut left_parts: Vec<&str> = Vec::new();
        if settings.show_roman {
            left_parts.push("ROMAN");
        }
        if settings.show_rubin {
            left_parts.push("RUBIN");
        }
        if settings.show_euclid {
            left_parts.push("EUCLID");
        }
        if settings.show_hubble || settings.show_hubble_epo_hips {
            left_parts.push("HST/JWST");
        }
        if settings.show_desi_dr10 {
            left_parts.push("DESI");
        }
        if settings.show_decaps_dr2 {
            left_parts.push("DECaPS");
        }
        if settings.show_chandra {
            left_parts.push("CHANDRA");
        }
        let left_label = left_parts.join(" + ");
        draw_pill_label(
            &sky_painter,
            egui::pos2((split_x - 12.0).max(rect.left() + 90.0), label_y),
            egui::Align2::RIGHT_TOP,
            &left_label,
            egui::Color32::from_rgb(110, 220, 255),
        );
        draw_pill_label(
            &sky_painter,
            egui::pos2((split_x + 12.0).min(rect.right() - 90.0), label_y),
            egui::Align2::LEFT_TOP,
            crate::i18n::t(survey.name),
            egui::Color32::from_rgb(255, 200, 120),
        );
    }

    // 6. North/East Compass Rose (top-right)
    if settings.show_compass {
        draw_compass_rose(&sky_painter, rect, view);
    }

    // 7. Dynamic Scale Bar (bottom-left)
    if settings.show_scale_bar {
        draw_scale_bar(&sky_painter, rect, view);
    }

    stats
}

struct OverlayRegionFilter<'a> {
    fields: &'a [ObservatoryShowcase],
    visible: &'a [bool],
    include_unlisted: bool,
}

impl<'a> OverlayRegionFilter<'a> {
    /// Decide whether a HEALPix cell `(order, ipix)` should be rendered under per-picture selection.
    fn allows_cell(&self, order: u8, ipix: u64, survey: &SkySurvey) -> bool {
        let cell_center = healpix_cell_dxdy_to_icrs(order, ipix, 0.5, 0.5, survey.frame);
        let cell_rad = (std::f64::consts::PI / 3.0) / (1u64 << order) as f64;

        if self.include_unlisted {
            // Draw everything EXCEPT cells falling inside an explicitly unchecked showcase picture
            for (i, field) in self.fields.iter().enumerate() {
                if !self.visible.get(i).copied().unwrap_or(true) {
                    let f_vec = radec_deg_to_vec(field.ra_deg, field.dec_deg);
                    let ang = cell_center.dot(f_vec).clamp(-1.0, 1.0).acos();
                    let r_rad = field.radius_deg.to_radians();
                    if ang <= r_rad && cell_rad <= r_rad * 2.5 {
                        return false;
                    }
                }
            }
            true
        } else {
            // Draw ONLY cells intersecting at least one checked showcase picture
            for (i, field) in self.fields.iter().enumerate() {
                if self.visible.get(i).copied().unwrap_or(false) {
                    let f_vec = radec_deg_to_vec(field.ra_deg, field.dec_deg);
                    let ang = cell_center.dot(f_vec).clamp(-1.0, 1.0).acos();
                    let r_rad = field.radius_deg.to_radians();
                    if ang <= r_rad + cell_rad {
                        return true;
                    }
                }
            }
            false
        }
    }
}

/// Draw smooth geodesic constellation stick figures & non-overlapping labels on the 2D celestial sphere.
/// Fades smoothly out between 22° and 6° FOV so deep-zoom telescope imagery stays completely unobstructed.
fn draw_2d_constellations(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: &CameraView,
    constellations: &[Constellation],
) {
    let fade = ((view.fov_deg - 6.0) / 16.0).clamp(0.0, 1.0) as f32;
    if fade <= 0.01 {
        return;
    }
    let line_alpha = (fade * 74.0).round() as u8;
    let label_alpha = (fade * 140.0).round() as u8;
    let line_stroke = egui::Stroke::new(
        1.05_f32,
        egui::Color32::from_rgba_unmultiplied(120, 175, 245, line_alpha),
    );
    let label_col = egui::Color32::from_rgba_unmultiplied(145, 195, 250, label_alpha);
    let clip_rect = rect.expand(2.0);
    // Only guard against antipodal Stereographic wraparound at very wide FOV (>= 60°)
    let max_antipode_px = if view.fov_deg >= 60.0 {
        rect.width().max(rect.height()) * 2.5
    } else {
        f32::INFINITY
    };
    let mut placed_labels: Vec<egui::Rect> = Vec::new();

    for c in constellations {
        let mut any_visible = false;
        for &(a, b) in c.edges {
            let va = c.stars[a].icrs_unit();
            let vb = c.stars[b].icrs_unit();
            // Adaptive geodesic subdivision (~1.2° per step) so arcs curve cleanly & clip accurately
            // even when BOTH star endpoints sit far outside the viewport!
            let ang_deg = va.dot(vb).clamp(-1.0, 1.0).acos().to_degrees();
            let steps = ((ang_deg / 1.2).ceil() as usize).clamp(4, 32);
            let mut prev = view.project_pos2(va);
            for s in 1..=steps {
                let t = s as f64 / steps as f64;
                let vm = va.scale(1.0 - t).add(vb.scale(t)).normalize();
                let cur = view.project_pos2(vm);
                if let (Some(p0), Some(p1)) = (prev, cur) {
                    if (p0 - p1).length() < max_antipode_px {
                        if let Some((c0, c1)) = clip_segment_f64(
                            p0.x as f64,
                            p0.y as f64,
                            p1.x as f64,
                            p1.y as f64,
                            clip_rect,
                        ) {
                            painter.line_segment([c0, c1], line_stroke);
                            any_visible = true;
                        }
                    }
                }
                prev = cur;
            }
        }
        if any_visible {
            if let Some(pt) = view.project_pos2(c.icrs_centroid()) {
                if rect.shrink(20.0).contains(pt) {
                    let galley = painter.layout_no_wrap(
                        crate::i18n::t(c.name).to_uppercase(),
                        egui::FontId::proportional(10.0),
                        label_col,
                    );
                    let r = egui::Rect::from_center_size(pt, galley.size());
                    let pad = r.expand2(egui::vec2(12.0, 8.0));
                    if !placed_labels.iter().any(|p| p.intersects(pad)) {
                        painter.galley(r.min, galley, label_col);
                        placed_labels.push(r);
                    }
                }
            }
        }
    }
}

/// Render Gaia-missing bright Hipparcos stars directly onto 2D Gaia Color / HDR sky maps
/// using the radial Airy/Gaussian PSF sprite texture.
fn render_gaia_bright_patch_2d(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: &CameraView,
    stars: &[BrightStar2D],
    sprite_id: egui::TextureId,
    exposure_mult: f32,
) {
    if stars.is_empty() {
        return;
    }
    let mut mesh = egui::Mesh::with_texture(sprite_id);
    let pad = 36.0_f32;
    let clip = rect.expand(pad);
    // Gently scale PSF radius with zoom so Sirius & Betelgeuse look natural from full-sky to 0.1° zoom
    let fov_boost = (60.0_f64 / view.fov_deg.clamp(0.12, 175.0)).powf(0.22) as f32;

    for st in stars {
        let Some(pos) = view.project_pos2(st.icrs_unit) else {
            continue;
        };
        if !clip.contains(pos) {
            continue;
        }
        let mag_score = (5.2 - st.v_mag).clamp(0.4, 7.2);
        let radius = ((1.15 + 0.23 * mag_score * mag_score) * fov_boost * exposure_mult.sqrt())
            .clamp(1.6, 30.0);
        let alpha_f = ((0.42 + 0.12 * mag_score) * exposure_mult).clamp(0.25, 1.0);
        let alpha = (alpha_f * 255.0).round() as u8;

        // Lift bright star cores toward incandescent white while keeping tinted outer halo
        let core_lift = ((mag_score - 2.2) / 5.5).clamp(0.0, 0.62);
        let [r0, g0, b0] = st.color_rgb;
        let r = (r0 as f32 + (255.0 - r0 as f32) * core_lift).round() as u8;
        let g = (g0 as f32 + (255.0 - g0 as f32) * core_lift).round() as u8;
        let b = (b0 as f32 + (255.0 - b0 as f32) * core_lift).round() as u8;
        let col = egui::Color32::from_rgba_unmultiplied(r, g, b, alpha);

        let base = mesh.vertices.len() as u32;
        mesh.vertices.push(egui::epaint::Vertex {
            pos: egui::pos2(pos.x - radius, pos.y - radius),
            uv: egui::pos2(0.0, 0.0),
            color: col,
        });
        mesh.vertices.push(egui::epaint::Vertex {
            pos: egui::pos2(pos.x + radius, pos.y - radius),
            uv: egui::pos2(1.0, 0.0),
            color: col,
        });
        mesh.vertices.push(egui::epaint::Vertex {
            pos: egui::pos2(pos.x + radius, pos.y + radius),
            uv: egui::pos2(1.0, 1.0),
            color: col,
        });
        mesh.vertices.push(egui::epaint::Vertex {
            pos: egui::pos2(pos.x - radius, pos.y + radius),
            uv: egui::pos2(0.0, 1.0),
            color: col,
        });
        mesh.indices.extend_from_slice(&[
            base,
            base + 1,
            base + 2,
            base,
            base + 2,
            base + 3,
        ]);
    }
    if !mesh.indices.is_empty() {
        painter.add(egui::Shape::mesh(mesh));
    }
}

/// Render a HiPS layer (all-sky base survey OR sparse transparent-PNG overlay like Rubin / Hubble)
/// with in-GPU child retention on zoom-out, per-picture selection filtering, and best-available
/// ancestor retention when zooming past a sparse image's maximum populated `Norder`!
fn render_hips_layer(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: &CameraView,
    survey: &SkySurvey,
    hips: &mut HipsManager,
    tint: egui::Color32,
    frame_idx: u64,
    region_filter: Option<&OverlayRegionFilter<'_>>,
    enable_crossfade: bool,
) -> (u8, usize) {
    hips.warm_base_tiles(survey, frame_idx);
    let (order, cells) = HipsManager::choose_order_and_visible_cells(survey, view, rect);
    let ideal_f = HipsManager::choose_order_continuous(survey, view);

    // Smooth trilinear-like mip cross-fade: as you zoom into a new `order` across its first
    // 65% of an octave (`frac in 0..0.65`), fade the sharper tile in over the already-cached
    // coarser parent (`order - 1`) so mip transitions feel continuous instead of snapping!
    let crossfade_alpha: Option<u8> = if enable_crossfade
        && !survey.is_sparse_overlay
        && order > survey.min_order
    {
        let frac = (ideal_f - (order as f64 - 1.0)).clamp(0.0, 1.0);
        let transition_span = 0.65;
        if frac < transition_span {
            let u = (frac / transition_span).clamp(0.0, 1.0);
            let smooth = u * u * (3.0 - 2.0 * u); // cubic smoothstep
            let a = (tint.a() as f64 * smooth).round().clamp(0.0, 255.0) as u8;
            if a < tint.a() {
                Some(a)
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    let mut drawn = 0usize;

    for ipix in cells {
        if let Some(filter) = region_filter {
            if !filter.allows_cell(order, ipix, survey) {
                continue;
            }
        }

        // For sparse overlays (Rubin / Hubble), if this exact `order` tile returned 404
        // (either empty sky OR we zoomed deeper than this specific Hubble mosaic's native max Norder),
        // walk UP to the best available ancestor so the picture NEVER disappears when zooming in!
        if survey.is_sparse_overlay && hips.is_known_empty(survey, order, ipix) {
            if let Some((tex_id, uv_min, uv_max)) =
                hips.resolve_best_sparse_ancestor(survey, order, ipix, frame_idx)
            {
                if let Some(mesh) = build_hips_cell_mesh(
                    order,
                    ipix,
                    survey.frame,
                    view,
                    tex_id,
                    uv_min,
                    uv_max,
                    tint,
                ) {
                    painter.add(egui::Shape::mesh(mesh));
                    drawn += 1;
                }
            }
            continue;
        }

        // Fast path: exact tile at target order is already in GPU cache
        if let Some(tex_id) = hips.peek_tile(survey.id, order, ipix, frame_idx) {
            let mut draw_tint = tint;
            if let Some(fade_a) = crossfade_alpha {
                if let Some((anc_tex, uv_min, uv_max)) =
                    hips.peek_coarser_ancestor(survey, order, ipix, frame_idx)
                {
                    if let Some(anc_mesh) = build_hips_cell_mesh(
                        order,
                        ipix,
                        survey.frame,
                        view,
                        anc_tex,
                        uv_min,
                        uv_max,
                        tint,
                    ) {
                        painter.add(egui::Shape::mesh(anc_mesh));
                        drawn += 1;
                        draw_tint = egui::Color32::from_rgba_unmultiplied(
                            tint.r(),
                            tint.g(),
                            tint.b(),
                            fade_a,
                        );
                    }
                }
            }
            if draw_tint.a() > 0 {
                if let Some(mesh) = build_hips_cell_mesh(
                    order,
                    ipix,
                    survey.frame,
                    view,
                    tex_id,
                    (0.0, 0.0),
                    (1.0, 1.0),
                    draw_tint,
                ) {
                    painter.add(egui::Shape::mesh(mesh));
                    drawn += 1;
                }
            }
            continue;
        }

        // Queue the target tile in the background
        hips.request_tile(survey, order, ipix, frame_idx);

        // When zooming OUT, retain already-in-GPU child tiles (order + 1) until the coarser
        // mip tile finishes loading so resolution never temporarily drops!
        let mut child_textures: [Option<(u64, egui::TextureId)>; 4] = [None; 4];
        let mut cached_children = 0usize;
        if order < survey.max_order {
            let child_order = order + 1;
            let base_child = ipix << 2;
            for q in 0..4u64 {
                let cipix = base_child | q;
                if let Some(ctex) = hips.peek_tile(survey.id, child_order, cipix, frame_idx) {
                    child_textures[q as usize] = Some((cipix, ctex));
                    cached_children += 1;
                }
            }
        }

        // If not all 4 children are in GPU cache, draw the nearest coarser ancestor underneath first
        if cached_children < 4 {
            let anc = if survey.is_sparse_overlay {
                hips.resolve_best_sparse_ancestor(survey, order, ipix, frame_idx)
            } else {
                hips.resolve_tile_or_ancestor(survey, order, ipix, frame_idx)
            };
            if let Some((tex_id, uv_min, uv_max)) = anc {
                if let Some(mesh) = build_hips_cell_mesh(
                    order,
                    ipix,
                    survey.frame,
                    view,
                    tex_id,
                    uv_min,
                    uv_max,
                    tint,
                ) {
                    painter.add(egui::Shape::mesh(mesh));
                    drawn += 1;
                }
            }
        }

        // Overlay any already-in-GPU child tiles at `order + 1`
        if cached_children > 0 {
            let child_order = order + 1;
            for item in child_textures.into_iter().flatten() {
                let (cipix, ctex) = item;
                if let Some(mesh) = build_hips_cell_mesh(
                    child_order,
                    cipix,
                    survey.frame,
                    view,
                    ctex,
                    (0.0, 0.0),
                    (1.0, 1.0),
                    tint,
                ) {
                    painter.add(egui::Shape::mesh(mesh));
                    drawn += 1;
                }
            }
        }
    }

    (order, drawn)
}

fn draw_rubin_footprints(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: &CameraView,
    rubin_fields: &[ObservatoryShowcase],
    rubin_visible: &[bool],
    clickable_rubin_badges: &mut Vec<(usize, egui::Rect)>,
) {
    let max_jump = rect.width().max(rect.height()) * 0.6;
    for (idx, field) in rubin_fields.iter().enumerate() {
        if !rubin_visible.get(idx).copied().unwrap_or(true) {
            continue;
        }
        let [r, g, b] = field.accent_rgb;
        let color = egui::Color32::from_rgb(r, g, b);
        let alpha = if view.fov_deg < 0.8 { 60 } else { 185 };
        let stroke = egui::Stroke::new(
            1.4_f32,
            egui::Color32::from_rgba_unmultiplied(r, g, b, alpha),
        );

        if let Some((w_deg, h_deg)) = field.footprint_deg {
            let cos_dec = field.dec_deg.to_radians().cos().abs().max(0.2);
            let half_ra = (w_deg * 0.5) / cos_dec;
            let half_dec = h_deg * 0.5;
            let corners = [
                (field.ra_deg - half_ra, field.dec_deg - half_dec),
                (field.ra_deg + half_ra, field.dec_deg - half_dec),
                (field.ra_deg + half_ra, field.dec_deg + half_dec),
                (field.ra_deg - half_ra, field.dec_deg + half_dec),
            ];
            for e in 0..4 {
                let (ra0, dec0) = corners[e];
                let (ra1, dec1) = corners[(e + 1) % 4];
                let mut prev: Option<egui::Pos2> = None;
                for s in 0..=8 {
                    let t = s as f64 / 8.0;
                    let cur = view.project_pos2(radec_deg_to_vec(
                        ra0 + (ra1 - ra0) * t,
                        dec0 + (dec1 - dec0) * t,
                    ));
                    if let (Some(p0), Some(p1)) = (prev, cur) {
                        if p0.distance(p1) < max_jump {
                            painter.line_segment([p0, p1], stroke);
                        }
                    }
                    prev = cur;
                }
            }
        }

        if let Some(center_pos) = view.project_pos2(radec_deg_to_vec(field.ra_deg, field.dec_deg)) {
            if rect.contains(center_pos) && view.fov_deg > 4.0 {
                if view.fov_deg > 18.0 {
                    painter.circle_stroke(center_pos, 9.0, egui::Stroke::new(1.5_f32, color));
                    painter.circle_filled(center_pos, 2.2, color);
                }
                let tag = if let Some(hk) = field.hotkey {
                    format!("[{}] Rubin: {}", hk, field.name)
                } else {
                    format!("Rubin: {}", field.name)
                };
                let badge_rect = draw_pill_label(
                    painter,
                    egui::pos2(center_pos.x + 13.0, center_pos.y - 10.0),
                    egui::Align2::LEFT_CENTER,
                    &tag,
                    color,
                );
                clickable_rubin_badges.push((idx, badge_rect));
            }
        }
    }
}

fn compute_visible_uv_bounds(
    wcs: &TanWcs,
    view: &CameraView,
    rect: egui::Rect,
) -> Option<(f64, f64, f64, f64)> {
    let mut u_min = f64::INFINITY;
    let mut v_min = f64::INFINITY;
    let mut u_max = f64::NEG_INFINITY;
    let mut v_max = f64::NEG_INFINITY;

    // Sample a 9x9 grid across the viewport and project into image UV space
    let steps = 8;
    for iy in 0..=steps {
        let sy = rect.top() as f64 + (rect.height() as f64) * (iy as f64 / steps as f64);
        for ix in 0..=steps {
            let sx = rect.left() as f64 + (rect.width() as f64) * (ix as f64 / steps as f64);
            if let Some(sky) = view.unproject(sx, sy) {
                if let Some((u, v)) = wcs.vec_to_uv(sky) {
                    u_min = u_min.min(u);
                    v_min = v_min.min(v);
                    u_max = u_max.max(u);
                    v_max = v_max.max(v);
                }
            }
        }
    }

    // Also check if any image corners, edge midpoints, or center project onto the viewport
    // (covers the zoomed-out case where a small image sits between grid samples).
    // IMPORTANT: expand bounds ONLY to the actual projected `(cu, cv)` coordinate — NEVER blindly
    // to `(0, 0, 1, 1)`, otherwise zooming deep onto the image center `(0.5, 0.5)` or a corner
    // blows up the DZI candidate grid to 50,000+ tiles and aborts DZI rendering!
    for &(cu, cv) in &[
        (0.0, 0.0),
        (0.5, 0.0),
        (1.0, 0.0),
        (0.0, 0.5),
        (0.5, 0.5),
        (1.0, 0.5),
        (0.0, 1.0),
        (0.5, 1.0),
        (1.0, 1.0),
    ] {
        if let Some(pos) = view.project_pos2(wcs.uv_to_vec(cu, cv)) {
            if rect.expand(64.0).contains(pos) {
                u_min = u_min.min(cu);
                v_min = v_min.min(cv);
                u_max = u_max.max(cu);
                v_max = v_max.max(cv);
            }
        }
    }

    if !u_min.is_finite() {
        return None;
    }

    let u0 = u_min.clamp(0.0, 1.0);
    let v0 = v_min.clamp(0.0, 1.0);
    let u1 = u_max.clamp(0.0, 1.0);
    let v1 = v_max.clamp(0.0, 1.0);

    if u1 <= u0 + 1e-9 || v1 <= v0 + 1e-9 {
        return None;
    }
    Some((u0, v0, u1, v1))
}

/// Fast viewport frustum check for a WCS tile `[iu0..iu1] x [iv0..iv1]`.
/// Eliminates wasted tile fetches on rotated Roman mosaics where the axis-aligned UV bbox
/// extends outside the screen!
fn wcs_tile_intersects_rect(
    wcs: &TanWcs,
    view: &CameraView,
    rect: egui::Rect,
    iu0: f64,
    iv0: f64,
    iu1: f64,
    iv1: f64,
) -> bool {
    let expanded = rect.expand(48.0);
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut any_valid = false;

    for &(u, v) in &[
        (iu0, iv0),
        (iu1, iv0),
        (iu1, iv1),
        (iu0, iv1),
        (0.5 * (iu0 + iu1), 0.5 * (iv0 + iv1)),
    ] {
        if let Some(p) = view.project_pos2(wcs.uv_to_vec(u, v)) {
            any_valid = true;
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
    }
    if !any_valid {
        return false;
    }
    let tile_bbox = egui::Rect::from_min_max(egui::pos2(min_x, min_y), egui::pos2(max_x, max_y));
    tile_bbox.intersects(expanded)
}

fn draw_local_pyramid_layer(
    painter: &egui::Painter,
    wcs: &TanWcs,
    view: &CameraView,
    rect: egui::Rect,
    meta: &LocalPyramidMeta,
    roman: &mut RomanTileManager,
    uv_bounds: (f64, f64, f64, f64),
    local_px_per_screen_px: f64,
    tint: egui::Color32,
    frame_idx: u64,
) -> (usize, (u32, u32, u32, u32)) {
    let max_lvl = meta.levels.saturating_sub(1);
    // Keep texels per physical pixel in [1.15, 2.30): engages higher-res tiles as soon as
    // they outperform and uses pre-filtered coarse mip levels (down to 16px) when zoomed out!
    let downsample_steps = if local_px_per_screen_px <= 1.15 {
        0
    } else {
        (local_px_per_screen_px / 1.15).log2().floor().max(0.0) as u32
    };
    let level = max_lvl.saturating_sub(downsample_steps);

    let (lw, lh) = meta.level_size(level);
    let ts = meta.tile_size;
    let (cols, rows) = meta.level_grid(level);

    let (u0, v0, u1, v1) = uv_bounds;
    let c0 = ((u0 * lw as f64) / ts as f64).floor().max(0.0) as u32;
    let c1 = (((u1 * lw as f64) / ts as f64).ceil() as u32).min(cols);
    let r0 = ((v0 * lh as f64) / ts as f64).floor().max(0.0) as u32;
    let r1 = (((v1 * lh as f64) / ts as f64).ceil() as u32).min(rows);

    // Collect frustum-culled visible tiles
    let mut visible_tiles: Vec<(u32, u32, f64, f64, f64, f64)> = Vec::new();
    for r in r0..r1 {
        let py0 = r * ts;
        let py1 = ((r + 1) * ts).min(lh);
        let iv0 = py0 as f64 / lh as f64;
        let iv1 = py1 as f64 / lh as f64;
        for c in c0..c1 {
            let px0 = c * ts;
            let px1 = ((c + 1) * ts).min(lw);
            let iu0 = px0 as f64 / lw as f64;
            let iu1 = px1 as f64 / lw as f64;
            if cols * rows <= 4 || wcs_tile_intersects_rect(wcs, view, rect, iu0, iv0, iu1, iv1) {
                visible_tiles.push((c, r, iu0, iv0, iu1, iv1));
            }
        }
    }

    // Finest single-tile level (<= 256px) kept warm as ultimate coarse fallback
    let mut single_tile_lvl = 0u32;
    for l in 0..=max_lvl {
        let (gc, gr) = meta.level_grid(l);
        if gc == 1 && gr == 1 {
            single_tile_lvl = l;
        } else {
            break;
        }
    }
    let fallback_lvl = single_tile_lvl.min(level);
    let fallback_tex = roman.get_local_tile(meta, fallback_lvl, 0, 0, frame_idx);

    let mut drawn = 0usize;
    let subdiv = if cols * rows == 1 { 4 } else { 2 };

    // First pass: check which visible tiles are ready vs missing (triggering async disk loads)
    let mut missing_tiles: Vec<(u32, u32, f64, f64, f64, f64)> = Vec::new();
    let mut ready_tiles: Vec<(egui::TextureId, f64, f64, f64, f64)> = Vec::new();
    for (c, r, iu0, iv0, iu1, iv1) in visible_tiles {
        if let Some(tex_id) = roman.get_local_tile(meta, level, c, r, frame_idx) {
            ready_tiles.push((tex_id, iu0, iv0, iu1, iv1));
        } else {
            missing_tiles.push((c, r, iu0, iv0, iu1, iv1));
        }
    }

    // For each missing tile, prefer already-in-GPU finer children (`level + 1`) when zooming OUT
    // so resolution never drops momentarily before the coarser mip tile finishes loading!
    let mut need_coarse_fallback = false;
    let mut child_overlays: Vec<(egui::TextureId, f64, f64, f64, f64)> = Vec::new();
    let mut parent_overlays: Vec<(egui::TextureId, f64, f64, f64, f64)> = Vec::new();
    let mut drawn_parents = std::collections::HashSet::new();

    for &(c, r, ..) in &missing_tiles {
        let mut full_child_coverage = false;
        if level < max_lvl {
            let clvl = level + 1;
            let (clw, clh) = meta.level_size(clvl);
            let (ccols, crows) = meta.level_grid(clvl);
            // If `level` is a single-tile coarse mip (`cols == 1 && rows == 1`), its child at
            // `level + 1` spans all of `(0..ccols, 0..crows)` (1x1 or 2x2).
            let (cc0, cc1, cr0, cr1) = if cols == 1 && rows == 1 {
                (0, ccols, 0, crows)
            } else {
                (c * 2, (c * 2 + 2).min(ccols), r * 2, (r * 2 + 2).min(crows))
            };
            let expected = ((cc1 - cc0) * (cr1 - cr0)) as usize;
            let mut found = 0usize;
            for cr in cr0..cr1 {
                let cpy0 = cr * ts;
                let cpy1 = ((cr + 1) * ts).min(clh);
                let civ0 = cpy0 as f64 / clh as f64;
                let civ1 = cpy1 as f64 / clh as f64;
                for cc in cc0..cc1 {
                    if let Some(ctex) = roman.peek_local_tile(meta, clvl, cc, cr, frame_idx) {
                        let cpx0 = cc * ts;
                        let cpx1 = ((cc + 1) * ts).min(clw);
                        let ciu0 = cpx0 as f64 / clw as f64;
                        let ciu1 = cpx1 as f64 / clw as f64;
                        child_overlays.push((ctex, ciu0, civ0, ciu1, civ1));
                        found += 1;
                    }
                }
            }
            if expected > 0 && found == expected {
                full_child_coverage = true;
            }
        }

        if !full_child_coverage {
            // Check 1-level-coarser parent tile (`level - 1`) already in GPU cache before falling back to 256px
            let mut got_parent = false;
            if level > 0 {
                let plvl = level - 1;
                let (plw, plh) = meta.level_size(plvl);
                let (pcols, prows) = meta.level_grid(plvl);
                let pc = (c / 2).min(pcols.saturating_sub(1));
                let pr = (r / 2).min(prows.saturating_sub(1));
                if let Some(ptex) = roman.peek_local_tile(meta, plvl, pc, pr, frame_idx) {
                    if drawn_parents.insert((pc, pr)) {
                        let ppx0 = pc * ts;
                        let ppx1 = ((pc + 1) * ts).min(plw);
                        let ppy0 = pr * ts;
                        let ppy1 = ((pr + 1) * ts).min(plh);
                        parent_overlays.push((
                            ptex,
                            ppx0 as f64 / plw as f64,
                            ppy0 as f64 / plh as f64,
                            ppx1 as f64 / plw as f64,
                            ppy1 as f64 / plh as f64,
                        ));
                    }
                    got_parent = true;
                }
            }
            if !got_parent {
                need_coarse_fallback = true;
            }
        }
    }

    // Draw back-to-front: coarse fallback (only if needed) -> parent tiles -> retained higher-res children -> ready target tiles
    if need_coarse_fallback {
        if let Some(fb) = fallback_tex {
            if let Some(mesh) = build_wcs_tile_mesh(
                wcs, view, fb, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 6, tint,
            ) {
                painter.add(egui::Shape::mesh(mesh));
                drawn += 1;
            }
        }
    }

    for (ptex, iu0, iv0, iu1, iv1) in parent_overlays {
        if let Some(mesh) = build_wcs_tile_mesh(
            wcs, view, ptex, iu0, iv0, iu1, iv1, 0.0, 0.0, 1.0, 1.0, 2, tint,
        ) {
            painter.add(egui::Shape::mesh(mesh));
            drawn += 1;
        }
    }

    for (ctex, iu0, iv0, iu1, iv1) in child_overlays {
        if let Some(mesh) = build_wcs_tile_mesh(
            wcs, view, ctex, iu0, iv0, iu1, iv1, 0.0, 0.0, 1.0, 1.0, 2, tint,
        ) {
            painter.add(egui::Shape::mesh(mesh));
            drawn += 1;
        }
    }

    for (tex_id, iu0, iv0, iu1, iv1) in ready_tiles {
        if let Some(mesh) = build_wcs_tile_mesh(
            wcs, view, tex_id, iu0, iv0, iu1, iv1, 0.0, 0.0, 1.0, 1.0, subdiv, tint,
        ) {
            painter.add(egui::Shape::mesh(mesh));
            drawn += 1;
        }
    }

    (drawn, (level, max_lvl, lw, lh))
}

fn draw_dzi_layer(
    painter: &egui::Painter,
    target: &RomanTarget,
    dzi: &DziSource,
    wcs: &TanWcs,
    view: &CameraView,
    rect: egui::Rect,
    roman: &mut RomanTileManager,
    uv_bounds: (f64, f64, f64, f64),
    ref_px_per_screen_px: f64,
    local_width: u32,
    tint: egui::Color32,
    mask_black: bool,
    frame_idx: u64,
) -> (usize, Option<(u32, u32, u32, u32, usize, usize)>) {
    let max_lvl = dzi.max_level();
    // Pick the DZI level delivering [1.10, 2.20) texels per true physical pixel
    let downsample_steps = if ref_px_per_screen_px <= 1.10 {
        0
    } else {
        (ref_px_per_screen_px / 1.10).log2().floor().max(0.0) as u32
    };
    let mut level = max_lvl.saturating_sub(downsample_steps).max(8);

    // Ensure DZI strictly outperforms the local JPEG (if a local JPEG is loaded)
    if local_width > 0 {
        while level < max_lvl && dzi.level_size(level).0 <= local_width {
            level += 1;
        }
    }

    let ts = dzi.tile_size;
    let ov = dzi.overlap;
    let (u0, v0, u1, v1) = uv_bounds;

    // Frustum-cull visible tiles; if a very wide 4K viewport exceeds 140 tiles, step down 1 level
    // gracefully instead of silently returning 0!
    let mut visible_tiles: Vec<(u32, u32, u32, u32, u32, u32)> = Vec::new();
    let (mut lw, mut lh);
    loop {
        visible_tiles.clear();
        let (w, h) = dzi.level_size(level);
        lw = w;
        lh = h;
        let cols = (lw + ts - 1) / ts;
        let rows = (lh + ts - 1) / ts;
        let c0 = ((u0 * lw as f64) / ts as f64).floor().max(0.0) as u32;
        let c1 = (((u1 * lw as f64) / ts as f64).ceil() as u32).min(cols);
        let r0 = ((v0 * lh as f64) / ts as f64).floor().max(0.0) as u32;
        let r1 = (((v1 * lh as f64) / ts as f64).ceil() as u32).min(rows);

        // Quick upper-bound check before projecting corners (sized generously for 4K HiDPI monitors)
        if ((c1 - c0) as usize) * ((r1 - r0) as usize) <= 800 {
            for r in r0..r1 {
                let py0 = r * ts;
                let py1 = ((r + 1) * ts).min(lh);
                let iv0 = py0 as f64 / lh as f64;
                let iv1 = py1 as f64 / lh as f64;
                for c in c0..c1 {
                    let px0 = c * ts;
                    let px1 = ((c + 1) * ts).min(lw);
                    let iu0 = px0 as f64 / lw as f64;
                    let iu1 = px1 as f64 / lw as f64;
                    if wcs_tile_intersects_rect(wcs, view, rect, iu0, iv0, iu1, iv1) {
                        visible_tiles.push((c, r, px0, py0, px1, py1));
                    }
                }
            }
            if visible_tiles.len() <= 320 {
                break;
            }
        }
        if level <= 8 || (local_width > 0 && dzi.level_size(level - 1).0 <= local_width) {
            // Never draw a partially-truncated tile grid (which creates jagged missing chunks);
            // if the lowest DZI level above local_width still has too many tiles on a massive screen,
            // let the complete local JPEG pyramid carry this zoom until slightly deeper!
            if visible_tiles.len() > 320 || visible_tiles.is_empty() {
                return (0, None);
            }
            break;
        }
        level -= 1;
    }

    // Progressive parent DZI fallback: if any target DZI tile is still streaming and a parent
    // DZI tile (1 level coarser) is already in GPU cache, render the parent underneath first!
    let mut drawn = 0usize;
    if level > 8 {
        let parent_lvl = level - 1;
        let (plw, plh) = dzi.level_size(parent_lvl);
        if plw > local_width {
            let mut drawn_parents = std::collections::HashSet::new();
            for &(c, r, ..) in &visible_tiles {
                let pc = c / 2;
                let pr = r / 2;
                if !drawn_parents.insert((pc, pr)) {
                    continue;
                }
                // Only draw parent if already cached (don't trigger extra network fetches for parent)
                let ppx0 = pc * ts;
                let ppx1 = ((pc + 1) * ts).min(plw);
                let ppy0 = pr * ts;
                let ppy1 = ((pr + 1) * ts).min(plh);
                if let Some(tex_id) = roman.peek_dzi_tile(target.id, parent_lvl, pc, pr, frame_idx)
                {
                    let ov_l = if pc > 0 { ov } else { 0 };
                    let ov_r = if ppx1 < plw { ov } else { 0 };
                    let ov_t = if pr > 0 { ov } else { 0 };
                    let ov_b = if ppy1 < plh { ov } else { 0 };
                    let tw = (ppx1 - ppx0) + ov_l + ov_r;
                    let th = (ppy1 - ppy0) + ov_t + ov_b;
                    if let Some(mesh) = build_wcs_tile_mesh(
                        wcs,
                        view,
                        tex_id,
                        ppx0 as f64 / plw as f64,
                        ppy0 as f64 / plh as f64,
                        ppx1 as f64 / plw as f64,
                        ppy1 as f64 / plh as f64,
                        ov_l as f32 / tw as f32,
                        ov_t as f32 / th as f32,
                        (tw - ov_r) as f32 / tw as f32,
                        (th - ov_b) as f32 / th as f32,
                        2,
                        tint,
                    ) {
                        painter.add(egui::Shape::mesh(mesh));
                        drawn += 1;
                    }
                }
            }
        }
    }

    let total_visible = visible_tiles.len();
    let mut exact_ready = 0usize;
    for (c, r, px0, py0, px1, py1) in visible_tiles {
        let iu0 = px0 as f64 / lw as f64;
        let iu1 = px1 as f64 / lw as f64;
        let iv0 = py0 as f64 / lh as f64;
        let iv1 = py1 as f64 / lh as f64;

        // Exact DZI overlap UV trimming so adjacent tiles stitch with zero double-overlap seam!
        let ov_top = if r > 0 { ov } else { 0 };
        let ov_bot = if py1 < lh { ov } else { 0 };
        let tile_h = (py1 - py0) + ov_top + ov_bot;
        let tv0 = ov_top as f32 / tile_h as f32;
        let tv1 = (tile_h - ov_bot) as f32 / tile_h as f32;

        let ov_left = if c > 0 { ov } else { 0 };
        let ov_right = if px1 < lw { ov } else { 0 };
        let tile_w = (px1 - px0) + ov_left + ov_right;
        let tu0 = ov_left as f32 / tile_w as f32;
        let tu1 = (tile_w - ov_right) as f32 / tile_w as f32;

        if let Some(tex_id) =
            roman.get_dzi_tile(target.id, dzi, level, c, r, mask_black, frame_idx)
        {
            if let Some(mesh) = build_wcs_tile_mesh(
                wcs, view, tex_id, iu0, iv0, iu1, iv1, tu0, tv0, tu1, tv1, 2, tint,
            ) {
                painter.add(egui::Shape::mesh(mesh));
                drawn += 1;
                exact_ready += 1;
            }
        } else if level < max_lvl {
            // While zooming OUT from deeper DZI tiles, retain already-in-GPU child tiles at `level + 1`
            // until this coarser DZI mip tile finishes streaming!
            let clvl = level + 1;
            let (clw, clh) = dzi.level_size(clvl);
            let ccols = (clw + ts - 1) / ts;
            let crows = (clh + ts - 1) / ts;
            for dr in 0..2u32 {
                let cr = r * 2 + dr;
                if cr >= crows {
                    continue;
                }
                let cpy0 = cr * ts;
                let cpy1 = ((cr + 1) * ts).min(clh);
                let cov_t = if cr > 0 { ov } else { 0 };
                let cov_b = if cpy1 < clh { ov } else { 0 };
                let cth = (cpy1 - cpy0) + cov_t + cov_b;
                for dc in 0..2u32 {
                    let cc = c * 2 + dc;
                    if cc >= ccols {
                        continue;
                    }
                    if let Some(ctex) = roman.peek_dzi_tile(target.id, clvl, cc, cr, frame_idx) {
                        let cpx0 = cc * ts;
                        let cpx1 = ((cc + 1) * ts).min(clw);
                        let cov_l = if cc > 0 { ov } else { 0 };
                        let cov_r = if cpx1 < clw { ov } else { 0 };
                        let ctw = (cpx1 - cpx0) + cov_l + cov_r;
                        if let Some(mesh) = build_wcs_tile_mesh(
                            wcs,
                            view,
                            ctex,
                            cpx0 as f64 / clw as f64,
                            cpy0 as f64 / clh as f64,
                            cpx1 as f64 / clw as f64,
                            cpy1 as f64 / clh as f64,
                            cov_l as f32 / ctw as f32,
                            cov_t as f32 / cth as f32,
                            (ctw - cov_r) as f32 / ctw as f32,
                            (cth - cov_b) as f32 / cth as f32,
                            2,
                            tint,
                        ) {
                            painter.add(egui::Shape::mesh(mesh));
                            drawn += 1;
                        }
                    }
                }
            }
        }
    }

    let info = if drawn > 0 {
        Some((level, max_lvl, lw, lh, exact_ready, total_visible))
    } else {
        None
    };
    (drawn, info)
}

fn draw_ra_dec_grid(painter: &egui::Painter, rect: egui::Rect, view: &CameraView) {
    let fov = view.fov_deg;
    // Choose clean astronomical grid spacing based on FOV
    let step_dec: f64 = if fov > 90.0 {
        30.0
    } else if fov > 40.0 {
        15.0
    } else if fov > 15.0 {
        5.0
    } else if fov > 5.0 {
        2.0
    } else if fov > 1.5 {
        0.5
    } else if fov > 0.4 {
        1.0 / 6.0 // 10'
    } else if fov > 0.12 {
        1.0 / 12.0 // 5'
    } else if fov > 0.03 {
        1.0 / 60.0 // 1'
    } else if fov > 0.008 {
        1.0 / 300.0 // 12"
    } else {
        1.0 / 1200.0 // 3"
    };

    let (center_ra, center_dec) = vec_to_radec_deg(view.center);
    let cos_dec = center_dec.to_radians().cos().abs().max(0.15);
    let step_ra = (step_dec / cos_dec).clamp(step_dec, 60.0);
    // Snap RA step to nice values (hours/minutes/degrees)
    let nice_ra_steps = [
        45.0, 30.0, 15.0, 7.5, 5.0, 2.5, 1.0, 0.5, 0.25, 1.0 / 6.0, 1.0 / 12.0, 1.0 / 60.0,
        1.0 / 240.0, 1.0 / 1200.0,
    ];
    let step_ra = nice_ra_steps
        .iter()
        .copied()
        .rev()
        .find(|&s| s >= step_ra)
        .unwrap_or(45.0);

    let stroke = egui::Stroke::new(1.0_f32, egui::Color32::from_rgba_unmultiplied(120, 175, 255, 42));
    let label_color = egui::Color32::from_rgba_unmultiplied(150, 200, 255, 130);
    let font = egui::FontId::monospace(10.0);

    let span_dec = (fov * 0.85).min(90.0);
    let dec_start = ((center_dec - span_dec).max(-85.0) / step_dec).floor() as i64;
    let dec_end = ((center_dec + span_dec).min(85.0) / step_dec).ceil() as i64;

    let span_ra = (fov * 1.1 / cos_dec).min(180.0);
    let ra_start = ((center_ra - span_ra) / step_ra).floor() as i64;
    let ra_end = ((center_ra + span_ra) / step_ra).ceil() as i64;

    let max_jump = rect.width().max(rect.height()) * 0.45;

    // Constant-Dec parallels
    for k in dec_start..=dec_end {
        let dec = k as f64 * step_dec;
        if dec <= -89.5 || dec >= 89.5 {
            continue;
        }
        let samples = 48;
        let mut prev: Option<egui::Pos2> = None;
        let mut labeled = false;
        for s in 0..=samples {
            let ra = (center_ra - span_ra) + (2.0 * span_ra) * (s as f64 / samples as f64);
            let cur = view.project_pos2(radec_deg_to_vec(ra, dec));
            if let (Some(p0), Some(p1)) = (prev, cur) {
                if p0.distance(p1) < max_jump && (rect.contains(p0) || rect.contains(p1)) {
                    painter.line_segment([p0, p1], stroke);
                    if !labeled && p1.x > rect.left() + 8.0 && p1.x < rect.left() + 140.0 && rect.contains(p1) {
                        labeled = true;
                        painter.text(
                            egui::pos2(rect.left() + 6.0, p1.y - 2.0),
                            egui::Align2::LEFT_BOTTOM,
                            format_dec_dms(dec),
                            font.clone(),
                            label_color,
                        );
                    }
                }
            }
            prev = cur;
        }
    }

    // Constant-RA meridians
    for k in ra_start..=ra_end {
        let ra = (k as f64 * step_ra).rem_euclid(360.0);
        let samples = 48;
        let d0 = (center_dec - span_dec).max(-89.0);
        let d1 = (center_dec + span_dec).min(89.0);
        let mut prev: Option<egui::Pos2> = None;
        let mut labeled = false;
        for s in 0..=samples {
            let dec = d0 + (d1 - d0) * (s as f64 / samples as f64);
            let cur = view.project_pos2(radec_deg_to_vec(ra, dec));
            if let (Some(p0), Some(p1)) = (prev, cur) {
                if p0.distance(p1) < max_jump && (rect.contains(p0) || rect.contains(p1)) {
                    painter.line_segment([p0, p1], stroke);
                    if !labeled && p1.y > rect.top() + 8.0 && p1.y < rect.top() + 90.0 && rect.contains(p1) {
                        labeled = true;
                        painter.text(
                            egui::pos2(p1.x + 3.0, rect.top() + 6.0),
                            egui::Align2::LEFT_TOP,
                            format_ra_hms(ra),
                            font.clone(),
                            label_color,
                        );
                    }
                }
            }
            prev = cur;
        }
    }
}

fn draw_roman_footprints(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: &CameraView,
    targets: &[RomanTarget],
    roman: &RomanTileManager,
    settings: &RenderSettings,
    selected_target: Option<usize>,
    clickable_badges: &mut Vec<(usize, egui::Rect)>,
) {
    let max_jump = rect.width().max(rect.height()) * 0.6;

    for (idx, target) in targets.iter().enumerate() {
        let is_roman = target.observatory == "Roman";
        if is_roman && !settings.show_roman {
            continue;
        }
        if !is_roman && !settings.show_hubble {
            continue;
        }
        let is_visible = settings.target_visible.get(idx).copied().unwrap_or(true);
        let downloaded = roman.local_pyramids.contains_key(target.id);

        // Keep wide-sky views clean: only draw Hubble/JWST footprint outlines when zoomed in (< 12°)
        // and enabled (or selected), while showing a single grouped `[9] Pillars of Creation` badge on wide views!
        let show_outline = is_roman || (is_visible && view.fov_deg < 12.0);

        let wcs = target.resolved_wcs(
            roman.local_pyramids.get(target.id).and_then(|m| m.avm_wcs),
            settings.apply_gaia_astrometry_fix,
        );
        let is_selected = selected_target == Some(idx);
        let [r, g, b] = target.accent_rgb;

        if show_outline {
            let border_alpha = if view.fov_deg < 0.25 && is_roman {
                70
            } else if view.fov_deg < 0.04 && !is_roman {
                60
            } else if is_selected {
                235
            } else if is_roman {
                175
            } else {
                145
            };
            let stroke = egui::Stroke::new(
                if is_selected { 2.0_f32 } else { 1.3_f32 },
                egui::Color32::from_rgba_unmultiplied(r, g, b, border_alpha),
            );

            let segs = 10;
            let edges: [((f64, f64), (f64, f64)); 4] = [
                ((0.0, 0.0), (1.0, 0.0)),
                ((1.0, 0.0), (1.0, 1.0)),
                ((1.0, 1.0), (0.0, 1.0)),
                ((0.0, 1.0), (0.0, 0.0)),
            ];
            for ((u0, v0), (u1, v1)) in edges {
                let mut prev: Option<egui::Pos2> = None;
                for s in 0..=segs {
                    let t = s as f64 / segs as f64;
                    let cur =
                        view.project_pos2(wcs.uv_to_vec(u0 + (u1 - u0) * t, v0 + (v1 - v0) * t));
                    if let (Some(p0), Some(p1)) = (prev, cur) {
                        if p0.distance(p1) < max_jump {
                            painter.line_segment([p0, p1], stroke);
                        }
                    }
                    prev = cur;
                }
            }
        }

        // Draw pulsing reticle + clickable badge when zoomed out enough to locate the target
        let show_badge = if is_roman {
            view.fov_deg > 1.8
        } else if target.id == "hst_pillars_vis" {
            view.fov_deg > 1.5
        } else {
            // Avoid stacking overlapping badges on wide sky; show non-Pillars Hubble badges at mid-zoom
            downloaded
                && !target.id.contains("pillars")
                && target.id != "hst_eagle_spire"
                && view.fov_deg > 1.2
                && view.fov_deg < 35.0
        };

        if show_badge {
            if let Some(center_pos) = view.project_pos2(wcs.center_vec()) {
                if rect.contains(center_pos) {
                    let color = egui::Color32::from_rgb(r, g, b);
                    if view.fov_deg > 12.0 {
                        painter.circle_stroke(center_pos, 9.0, egui::Stroke::new(1.5_f32, color));
                        painter.circle_filled(center_pos, 2.2, color);
                    }

                    let tag = if target.id == "hst_pillars_vis" {
                        "[9] Pillars of Creation (5 views)".to_string()
                    } else if let Some(hk) = target.hotkey {
                        if downloaded {
                            format!("[{}] {}", hk, target.name)
                        } else {
                            format!("[{}] {} (DZI)", hk, target.name)
                        }
                    } else {
                        format!("[{}] {}", target.observatory, target.name)
                    };
                    let badge_pos = egui::pos2(center_pos.x + 13.0, center_pos.y - 10.0);
                    let badge_rect = draw_pill_label(
                        painter,
                        badge_pos,
                        egui::Align2::LEFT_CENTER,
                        &tag,
                        color,
                    );
                    clickable_badges.push((idx, badge_rect));
                }
            }
        }
    }
}

fn draw_landmarks(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: &CameraView,
    landmarks: &[Landmark],
    hover_pos: Option<egui::Pos2>,
    existing_badges: &[(usize, egui::Rect)],
    clickable_landmarks: &mut Vec<(usize, egui::Rect)>,
) {
    let fov = view.fov_deg;

    // Filter to landmarks visible at the current FOV and project them on screen
    let mut visible: Vec<(usize, egui::Pos2, u8)> = Vec::new();
    for (idx, lm) in landmarks.iter().enumerate() {
        if fov > lm.max_fov_deg || fov < lm.min_fov_deg {
            continue;
        }
        if let Some(pos) = view.project_pos2(lm.unit_vec()) {
            if rect.shrink(10.0).contains(pos) {
                visible.push((idx, pos, lm.priority));
            }
        }
    }

    // Highest priority labels win collision checks
    visible.sort_by(|a, b| b.2.cmp(&a.2));

    let mut occupied: Vec<egui::Rect> = existing_badges
        .iter()
        .map(|(_, r)| r.expand(6.0))
        .collect();

    let mut hovered_lm: Option<(usize, egui::Pos2)> = None;

    for (idx, pos, _) in visible {
        let lm = &landmarks[idx];
        let base_col = lm.kind.color();
        let is_hovered = hover_pos
            .map(|hp| hp.distance(pos) < 16.0)
            .unwrap_or(false);

        // Draw crisp reticle marker at exact celestial position
        let marker_r = if is_hovered { 7.5_f32 } else { 5.5_f32 };
        let stroke_w = if is_hovered { 1.8_f32 } else { 1.2_f32 };
        painter.circle_stroke(pos, marker_r, egui::Stroke::new(stroke_w, base_col));
        painter.circle_filled(pos, 1.8_f32, base_col);

        // Compute candidate label pill position (try right, then left, then above)
        let label_text = format!("{} {}", lm.kind.glyph(), lm.name);
        let font = egui::FontId::proportional(11.0);
        let galley = painter.layout_no_wrap(label_text, font, base_col);
        let pad = egui::vec2(6.0, 2.5);
        let size = galley.size() + pad * 2.0;

        let candidates = [
            egui::Align2::LEFT_CENTER.anchor_size(egui::pos2(pos.x + 11.0, pos.y - 6.0), size),
            egui::Align2::RIGHT_CENTER.anchor_size(egui::pos2(pos.x - 11.0, pos.y - 6.0), size),
            egui::Align2::CENTER_BOTTOM.anchor_size(egui::pos2(pos.x, pos.y - 11.0), size),
            egui::Align2::CENTER_TOP.anchor_size(egui::pos2(pos.x, pos.y + 11.0), size),
        ];

        let mut chosen_rect: Option<egui::Rect> = None;
        for cand in candidates {
            if !rect.shrink(4.0).contains_rect(cand) {
                continue;
            }
            if is_hovered || !occupied.iter().any(|o| o.intersects(cand)) {
                chosen_rect = Some(cand);
                break;
            }
        }

        if let Some(label_rect) = chosen_rect {
            let pill_hovered = is_hovered
                || hover_pos.map(|hp| label_rect.contains(hp)).unwrap_or(false);
            if pill_hovered {
                hovered_lm = Some((idx, pos));
            }

            // Subtle connector line from reticle to pill
            let anchor = egui::pos2(
                pos.x.clamp(label_rect.left(), label_rect.right()),
                pos.y.clamp(label_rect.top(), label_rect.bottom()),
            );
            painter.line_segment(
                [pos, anchor],
                egui::Stroke::new(1.0_f32, base_col.gamma_multiply(0.55)),
            );

            painter.rect_filled(
                label_rect,
                4.0,
                egui::Color32::from_rgba_unmultiplied(
                    8,
                    12,
                    22,
                    if pill_hovered { 235 } else { 185 },
                ),
            );
            painter.rect_stroke(
                label_rect,
                4.0,
                egui::Stroke::new(
                    if pill_hovered { 1.4_f32 } else { 0.9_f32 },
                    base_col.gamma_multiply(if pill_hovered { 1.0 } else { 0.6 }),
                ),
                egui::StrokeKind::Inside,
            );
            painter.galley(label_rect.min + pad, galley, base_col);

            occupied.push(label_rect.expand(5.0));
            clickable_landmarks.push((idx, label_rect.union(egui::Rect::from_center_size(pos, egui::vec2(16.0, 16.0)))));
        } else {
            // Even if label couldn't fit without colliding, keep marker hoverable/clickable
            let hit = egui::Rect::from_center_size(pos, egui::vec2(16.0, 16.0));
            if is_hovered {
                hovered_lm = Some((idx, pos));
            }
            clickable_landmarks.push((idx, hit));
        }
    }

    // Draw rich observatory info tooltip card for hovered landmark
    if let Some((idx, pos)) = hovered_lm {
        let lm = &landmarks[idx];
        let accent = lm.kind.color();
        let max_w = 270.0_f32;
        let title = format!("{} {}  [{}]", lm.kind.glyph(), lm.name, lm.kind.label());
        let coords = format!(
            "ICRS {}   {}",
            format_ra_hms(lm.ra_deg),
            format_dec_dms(lm.dec_deg)
        );
        let hint = "Click to fly to this landmark";

        let g_title = painter.layout(title, egui::FontId::proportional(12.0), accent, max_w);
        let g_coords = painter.layout(
            coords,
            egui::FontId::monospace(10.0),
            egui::Color32::from_rgb(165, 200, 235),
            max_w,
        );
        let g_note = painter.layout(
            lm.note.to_string(),
            egui::FontId::proportional(11.0),
            egui::Color32::from_rgb(215, 224, 238),
            max_w,
        );
        let g_hint = painter.layout(
            hint.to_string(),
            egui::FontId::proportional(10.0),
            egui::Color32::from_rgb(130, 155, 185),
            max_w,
        );

        let pad = 9.0_f32;
        let card_w = g_title
            .size()
            .x
            .max(g_coords.size().x)
            .max(g_note.size().x)
            .max(g_hint.size().x)
            + pad * 2.0;
        let card_h =
            pad * 2.0 + g_title.size().y + g_coords.size().y + g_note.size().y + g_hint.size().y + 12.0;

        let mut x = pos.x + 18.0;
        let mut y = pos.y + 18.0;
        if x + card_w > rect.right() - 10.0 {
            x = (pos.x - card_w - 18.0).max(rect.left() + 10.0);
        }
        if y + card_h > rect.bottom() - 10.0 {
            y = (pos.y - card_h - 18.0).max(rect.top() + 10.0);
        }

        let card_rect = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(card_w, card_h));
        painter.rect_filled(
            card_rect,
            6.0,
            egui::Color32::from_rgba_unmultiplied(10, 14, 26, 242),
        );
        painter.rect_stroke(
            card_rect,
            6.0,
            egui::Stroke::new(1.2_f32, accent),
            egui::StrokeKind::Inside,
        );

        let mut cy = card_rect.top() + pad;
        painter.galley(egui::pos2(card_rect.left() + pad, cy), g_title.clone(), accent);
        cy += g_title.size().y + 3.0;
        painter.galley(
            egui::pos2(card_rect.left() + pad, cy),
            g_coords.clone(),
            egui::Color32::WHITE,
        );
        cy += g_coords.size().y + 5.0;
        painter.galley(
            egui::pos2(card_rect.left() + pad, cy),
            g_note.clone(),
            egui::Color32::WHITE,
        );
        cy += g_note.size().y + 4.0;
        painter.galley(
            egui::pos2(card_rect.left() + pad, cy),
            g_hint,
            egui::Color32::WHITE,
        );
    }
}

#[cfg(test)]
mod diag_tests {
    use super::*;
    use crate::catalog::roman_first_images;
    use crate::wcs::{Projection, SkyCamera};

    #[test]
    fn test_orion_4k_hidpi_dzi_tile_count_fits_budget() {
        let targets = roman_first_images();
        let orion = targets.iter().find(|t| t.id == "orion_nebula").unwrap();
        let cam = SkyCamera {
            ra_deg: 83.938751,
            dec_deg: -5.302896,
            fov_deg: 0.058257,
            roll_deg: 0.0,
            projection: Projection::Stereographic,
        };
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(2240.0, 1343.0));
        let view = cam.build_view(rect, 1.5);
        let wcs = &orion.wcs;
        let uv = compute_visible_uv_bounds(wcs, &view, rect).unwrap();
        let dzi = orion.dzi.as_ref().unwrap();
        let (lw, lh) = dzi.level_size(16);
        let ts = dzi.tile_size;
        let cols = (lw + ts - 1) / ts;
        let rows = (lh + ts - 1) / ts;
        let c0 = ((uv.0 * lw as f64) / ts as f64).floor().max(0.0) as u32;
        let c1 = (((uv.2 * lw as f64) / ts as f64).ceil() as u32).min(cols);
        let r0 = ((uv.1 * lh as f64) / ts as f64).floor().max(0.0) as u32;
        let r1 = (((uv.3 * lh as f64) / ts as f64).ceil() as u32).min(rows);
        let mut vis = 0usize;
        for r in r0..r1 {
            let py0 = r * ts;
            let py1 = ((r + 1) * ts).min(lh);
            for c in c0..c1 {
                let px0 = c * ts;
                let px1 = ((c + 1) * ts).min(lw);
                if wcs_tile_intersects_rect(
                    wcs,
                    &view,
                    rect,
                    px0 as f64 / lw as f64,
                    py0 as f64 / lh as f64,
                    px1 as f64 / lw as f64,
                    py1 as f64 / lh as f64,
                ) {
                    vis += 1;
                }
            }
        }
        assert!(vis > 0 && vis <= 160, "Expected 1..=160 visible L16 tiles, got {}", vis);
    }

    #[test]
    fn test_orion_center_deep_zoom_keeps_tight_uv_bounds() {
        let targets = roman_first_images();
        let orion = targets.iter().find(|t| t.id == "orion_nebula").unwrap();
        let cam = SkyCamera {
            ra_deg: 83.844970,
            dec_deg: -5.410693,
            fov_deg: 0.010945,
            roll_deg: 0.0,
            projection: Projection::Stereographic,
        };
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(2240.0, 1343.0));
        let view = cam.build_view(rect, 1.5);
        let wcs = &orion.wcs;
        let uv = compute_visible_uv_bounds(wcs, &view, rect).unwrap();
        let dzi = orion.dzi.as_ref().unwrap();
        let max_lvl = dzi.max_level();
        let (lw, lh) = dzi.level_size(max_lvl);
        let ts = dzi.tile_size;
        let cols = (lw + ts - 1) / ts;
        let rows = (lh + ts - 1) / ts;
        let c0 = ((uv.0 * lw as f64) / ts as f64).floor().max(0.0) as u32;
        let c1 = (((uv.2 * lw as f64) / ts as f64).ceil() as u32).min(cols);
        let r0 = ((uv.1 * lh as f64) / ts as f64).floor().max(0.0) as u32;
        let r1 = (((uv.3 * lh as f64) / ts as f64).ceil() as u32).min(rows);
        let candidate_count = ((c1 - c0) as usize) * ((r1 - r0) as usize);
        assert!(
            candidate_count > 0 && candidate_count <= 64,
            "UV bounds blew up near image center! uv={:?} candidates={}",
            uv,
            candidate_count
        );
    }

    #[test]
    fn test_ultra_deep_zoom_meshes_never_disappear() {
        // Exact Galactic Center viewport reported at fov=0.000678° (2.44 arcsec)
        let targets = roman_first_images();
        let gc = targets.iter().find(|t| t.id == "galactic_center").unwrap();
        let cam = SkyCamera {
            ra_deg: 268.010236,
            dec_deg: -29.500868,
            fov_deg: 0.000678,
            roll_deg: 0.0,
            projection: Projection::Stereographic,
        };
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(2240.0, 1343.0));
        let view = cam.build_view(rect, 1.5);
        let wcs = &gc.wcs;
        let uv = compute_visible_uv_bounds(wcs, &view, rect).expect("visible UV bounds");
        let dzi = gc.dzi.as_ref().unwrap();
        let max_lvl = dzi.max_level();
        let (lw, lh) = dzi.level_size(max_lvl);
        let ts = dzi.tile_size;
        let c0 = ((uv.0 * lw as f64) / ts as f64).floor().max(0.0) as u32;
        let r0 = ((uv.1 * lh as f64) / ts as f64).floor().max(0.0) as u32;
        let iu0 = (c0 * ts) as f64 / lw as f64;
        let iu1 = ((c0 + 1) * ts).min(lw) as f64 / lw as f64;
        let iv0 = (r0 * ts) as f64 / lh as f64;
        let iv1 = ((r0 + 1) * ts).min(lh) as f64 / lh as f64;

        let dummy_tex = egui::TextureId::Managed(0);
        // 1. Galactic Center DZI L17 tile must intersect and produce a non-empty mesh!
        assert!(wcs_tile_intersects_rect(wcs, &view, rect, iu0, iv0, iu1, iv1));
        let dzi_mesh = build_wcs_tile_mesh(
            wcs,
            &view,
            dummy_tex,
            iu0,
            iv0,
            iu1,
            iv1,
            0.0,
            0.0,
            1.0,
            1.0,
            2,
            egui::Color32::WHITE,
        );
        assert!(
            dzi_mesh.is_some(),
            "DZI L17 tile mesh disappeared at fov=0.000678°!"
        );

        // 2. Underlying DSS2 Norder9 HiPS cell must ALSO produce a non-empty mesh!
        let surveys = crate::catalog::all_sky_surveys();
        let dss = &surveys[0];
        let (order, cells) = HipsManager::choose_order_and_visible_cells(dss, &view, rect);
        assert!(!cells.is_empty(), "Expected visible DSS2 HiPS cells at ultra-deep zoom");
        let hips_mesh = build_hips_cell_mesh(
            order,
            cells[0],
            dss.frame,
            &view,
            dummy_tex,
            (0.0, 0.0),
            (1.0, 1.0),
            egui::Color32::WHITE,
        );
        assert!(
            hips_mesh.is_some(),
            "DSS2 HiPS cell mesh disappeared at fov=0.000678°!"
        );
    }
}

fn draw_pill_label(
    painter: &egui::Painter,
    pos: egui::Pos2,
    align: egui::Align2,
    text: &str,
    accent: egui::Color32,
) -> egui::Rect {
    let font = egui::FontId::proportional(11.5);
    let galley = painter.layout_no_wrap(text.to_string(), font, accent);
    let pad = egui::vec2(7.0, 3.5);
    let size = galley.size() + pad * 2.0;
    let rect = align.anchor_size(pos, size);
    painter.rect_filled(
        rect,
        5.0,
        egui::Color32::from_rgba_unmultiplied(8, 12, 22, 205),
    );
    painter.rect_stroke(
        rect,
        5.0,
        egui::Stroke::new(1.0_f32, accent.gamma_multiply(0.75)),
        egui::StrokeKind::Inside,
    );
    painter.galley(rect.min + pad, galley, accent);
    rect
}

fn draw_compass_rose(painter: &egui::Painter, rect: egui::Rect, view: &CameraView) {
    let center = egui::pos2(rect.right() - 46.0, rect.top() + 46.0);
    let radius = 26.0;

    painter.circle_filled(
        center,
        radius + 6.0,
        egui::Color32::from_rgba_unmultiplied(8, 12, 22, 185),
    );
    painter.circle_stroke(
        center,
        radius + 6.0,
        egui::Stroke::new(1.0_f32, egui::Color32::from_rgba_unmultiplied(120, 160, 220, 90)),
    );

    // Compute exact screen-space North and East directions at view center
    let (ra_c, dec_c) = vec_to_radec_deg(view.center);
    let delta = (view.fov_deg * 0.02).clamp(1e-4, 0.5);
    let p_c = view.project_pos2(view.center).unwrap_or(center);

    let north_vec = radec_deg_to_vec(ra_c, (dec_c + delta).min(89.999));
    let east_vec = radec_deg_to_vec(ra_c + delta / dec_c.to_radians().cos().abs().max(0.1), dec_c);

    if let Some(p_n) = view.project_pos2(north_vec) {
        let dir = (p_n - p_c).normalized();
        let tip = center + dir * radius;
        painter.line_segment(
            [center, tip],
            egui::Stroke::new(2.0_f32, egui::Color32::from_rgb(255, 110, 110)),
        );
        painter.text(
            center + dir * (radius + 9.0),
            egui::Align2::CENTER_CENTER,
            "N",
            egui::FontId::proportional(10.5),
            egui::Color32::from_rgb(255, 130, 130),
        );
    }

    if let Some(p_e) = view.project_pos2(east_vec) {
        let dir = (p_e - p_c).normalized();
        let tip = center + dir * (radius * 0.85);
        painter.line_segment(
            [center, tip],
            egui::Stroke::new(1.6_f32, egui::Color32::from_rgb(110, 215, 255)),
        );
        painter.text(
            center + dir * (radius + 9.0),
            egui::Align2::CENTER_CENTER,
            "E",
            egui::FontId::proportional(10.0),
            egui::Color32::from_rgb(130, 225, 255),
        );
    }
}

fn draw_scale_bar(painter: &egui::Painter, rect: egui::Rect, view: &CameraView) {
    let target_px = 130.0;
    let deg_at_target = view.deg_per_pixel() * target_px;

    // Nice astronomical scale bar increments (in degrees)
    let nice_deg = [
        60.0,
        30.0,
        15.0,
        10.0,
        5.0,
        2.0,
        1.0,
        0.5,        // 30'
        1.0 / 3.0,  // 20'
        1.0 / 6.0,  // 10'
        1.0 / 12.0, // 5'
        1.0 / 30.0, // 2'
        1.0 / 60.0, // 1'
        30.0 / 3600.0,
        15.0 / 3600.0,
        10.0 / 3600.0,
        5.0 / 3600.0,
        2.0 / 3600.0,
        1.0 / 3600.0,
        0.5 / 3600.0,
    ];

    let chosen_deg = nice_deg
        .iter()
        .copied()
        .find(|&d| d <= deg_at_target)
        .unwrap_or(0.5 / 3600.0);

    let bar_px = (chosen_deg / view.deg_per_pixel()).clamp(30.0, 240.0) as f32;
    let x0 = rect.left() + 18.0;
    let y = rect.bottom() - 22.0;

    let bg = egui::Rect::from_min_max(
        egui::pos2(x0 - 8.0, y - 24.0),
        egui::pos2(x0 + bar_px + 10.0, y + 8.0),
    );
    painter.rect_filled(bg, 5.0, egui::Color32::from_rgba_unmultiplied(8, 12, 22, 185));

    let bar_col = egui::Color32::from_rgb(210, 232, 255);
    painter.line_segment(
        [egui::pos2(x0, y), egui::pos2(x0 + bar_px, y)],
        egui::Stroke::new(2.0_f32, bar_col),
    );
    painter.line_segment(
        [egui::pos2(x0, y - 5.0), egui::pos2(x0, y + 2.0)],
        egui::Stroke::new(2.0_f32, bar_col),
    );
    painter.line_segment(
        [
            egui::pos2(x0 + bar_px, y - 5.0),
            egui::pos2(x0 + bar_px, y + 2.0),
        ],
        egui::Stroke::new(2.0_f32, bar_col),
    );
    painter.text(
        egui::pos2(x0 + bar_px * 0.5, y - 7.0),
        egui::Align2::CENTER_BOTTOM,
        format_angle(chosen_deg),
        egui::FontId::monospace(11.0),
        bar_col,
    );
}
