use crate::dr4_source::Dr4Source;
use crate::dr4_store::{Dr4Version, DR4_SOURCES};
use crate::catalog::{
    all_sky_surveys, all_wcs_targets, chandra_xray_survey, decaps_dr2_survey, desi_dr10_survey,
    euclid_ero_survey, euclid_showcases, hubble_epo_survey, hubble_showcases,
    rubin_first_look_survey, rubin_showcases, HdrSurveyMode, ObservatoryShowcase, RomanTarget,
    SkySurvey, COLOR_CHANDRA, COLOR_EUCLID, COLOR_GROUND, COLOR_HUBBLE, COLOR_JWST, COLOR_ROMAN,
    COLOR_RUBIN,
};
use crate::constellations::{all_constellations, Constellation};
use crate::gaia3d_ui::{self, is_3d_view_config, layer_card, row_from_right};
use crate::gaia3d::{CacheBackend3D, Camera3D, Camera3DAnimation, Gaia3DState};
use crate::gaia_boxes::NUM_BOX_TIERS;
use crate::hips::{HdrColormap, HdrToneSettings, HipsManager};
use crate::i18n::{self, t, tf1, tf2, tf3, tf4, tf5};
use crate::landmarks::{all_landmarks, Landmark};
use crate::all_stars;
use crate::perfect_view;
use crate::renderer::{render_sky_viewport, ExtraHipsOverlays, FrameStats, RenderSettings};
use crate::roman_tiles::{DownloadStage, RomanTileManager};
use crate::wcs::{
    format_angle, format_dec_dms, format_ra_hms, parse_dec_input, parse_ra_input,
    vec_to_radec_deg, CameraAnimation, Projection, SkyCamera,
};
use std::path::PathBuf;
use std::sync::atomic::Ordering;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    Sky2D,
    Gaia3D,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SidebarTab {
    Layers,
    Roman,
    HubbleWebb,
    Explore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PictureFilter {
    All,
    Pillars,
    Jwst,
    Hubble,
    Local,
}

fn rgb(c: [u8; 3]) -> egui::Color32 {
    egui::Color32::from_rgb(c[0], c[1], c[2])
}

fn is_pillars_target_id(id: &str) -> bool {
    matches!(
        id,
        "hst_pillars_vis"
            | "hst_pillars_ir"
            | "hst_eagle_spire"
            | "jwst_pillars_nircam"
            | "jwst_pillars_miri"
    )
}

pub struct StarMapApp {
    surveys: Vec<SkySurvey>,
    active_survey: usize,
    rubin_survey: SkySurvey,
    hubble_survey: SkySurvey,
    euclid_survey: SkySurvey,
    desi_dr10_survey: SkySurvey,
    decaps_dr2_survey: SkySurvey,
    chandra_survey: SkySurvey,
    targets: Vec<RomanTarget>,
    rubin_fields: Vec<ObservatoryShowcase>,
    euclid_fields: Vec<ObservatoryShowcase>,
    hubble_fields: Vec<ObservatoryShowcase>,
    landmarks: Vec<Landmark>,
    constellations: Vec<Constellation>,
    selected_target: Option<usize>,

    camera: SkyCamera,
    animation: Option<CameraAnimation>,
    settings: RenderSettings,

    hips: HipsManager,
    roman: RomanTileManager,

    frame_idx: u64,
    last_stats: FrameStats,
    cursor_radec: Option<(f64, f64)>,

    view_mode: ViewMode,
    gaia3d: Gaia3DState,
    /// Global offline / pause-all-downloads mode (serves disk cache only across 2D HiPS, DZI, and 3D Gaia).
    offline_mode: bool,

    // Sidebar & diagnostics window state
    sidebar_open: bool,
    active_tab: SidebarTab,
    pic_filter: PictureFilter,
    landmark_search: String,
    network_panel_open: bool,
    goto_ra_str: String,
    goto_dec_str: String,
    goto_error: Option<String>,
    paste_view_str: String,
    /// For settings that the app saves.
    data_root: PathBuf,
    /// Text field for where to read Gaia DR4 from.
    dr4_source_input: String,
    esa_login_open: bool,
    esa_user_input: String,
    esa_pass_input: String,
    esa_remember: bool,
    esa_auth_status: Option<(String, bool)>,
    last_viewport_size: egui::Vec2,
    toast_msg: Option<(String, f64)>,
    dragging_split: bool,
    /// Frame pacing timestamp for the optional 3D FPS limit.
    last_frame_instant: Option<std::time::Instant>,
    /// Whether the previous frame requested a continuous repaint (so its full `dt` is real frame time, not idle sleep).
    was_active_frame: bool,
    /// Smoothed FPS readout for the 3D panel.
    fps_ema: f32,
}

impl StarMapApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        data_root: PathBuf,
        initial_view: Option<String>,
    ) -> Self {
        i18n::init_desktop(&data_root);
        i18n::install_fonts(&cc.egui_ctx);
        // Force dark observatory theme regardless of Windows Light/Dark system theme
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = egui::Color32::from_rgb(11, 14, 23);
        visuals.window_fill = egui::Color32::from_rgb(13, 17, 28);
        visuals.extreme_bg_color = egui::Color32::from_rgb(6, 8, 14);
        visuals.faint_bg_color = egui::Color32::from_rgb(18, 23, 36);
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        cc.egui_ctx.set_visuals_of(egui::Theme::Dark, visuals.clone());
        cc.egui_ctx.set_visuals_of(egui::Theme::Light, visuals);

        let surveys = all_sky_surveys();
        let rubin_survey = rubin_first_look_survey();
        let hubble_survey = hubble_epo_survey();
        let euclid_survey = euclid_ero_survey();
        let desi_dr10_survey = desi_dr10_survey();
        let decaps_dr2_survey = decaps_dr2_survey();
        let chandra_survey = chandra_xray_survey();
        let targets = all_wcs_targets();
        let rubin_fields = rubin_showcases();
        let euclid_fields = euclid_showcases();
        let hubble_fields = hubble_showcases();
        let landmarks = all_landmarks();
        let constellations = all_constellations();
        let settings = RenderSettings::new(targets.len(), rubin_fields.len(), hubble_fields.len());

        let hips = HipsManager::new(data_root.join("cache").join("hips"), Some(cc.egui_ctx.clone()));
        let roman = RomanTileManager::new(&data_root, Some(cc.egui_ctx.clone()));
        let mut gaia3d = Gaia3DState::new(&data_root, Some(cc.egui_ctx.clone()));
        let source = &gaia3d.dr4.source;
        let is_default = *source == Dr4Source::default();
        let dr4_source_input = if is_default { String::new() } else { source.to_string() };
        std::thread::spawn(crate::star_names::load_built_in);
        // With this flag, not even the shaders for it are compiled, which can already crash a bad driver. The haze then
        // has a device of its own.
        if !crate::cpu_stars_requested() {
            gaia3d.enable_gpu_stars(cc);
        }
        gaia3d.enable_haze(&cc.egui_ctx);
        // Pre-load Hipparcos + Gaia DR3 bright-star dedup patch so 2D Gaia maps patch saturated stars immediately
        gaia3d.ensure_bright_patch_loaded();

        // Start framed nicely on the first downloaded Roman target, otherwise target 0
        let mut camera = SkyCamera::default();
        let initial_target = targets
            .iter()
            .position(|t| t.observatory == "Roman" && roman.local_pyramids.contains_key(t.id))
            .or(Some(0));
        if let Some(idx) = initial_target {
            let wcs = roman
                .local_pyramids
                .get(targets[idx].id)
                .and_then(|m| m.avm_wcs)
                .unwrap_or(targets[idx].wcs);
            let (ra, dec) = wcs.center_radec();
            let (w_deg, h_deg) = wcs.angular_size_deg();
            camera.ra_deg = ra;
            camera.dec_deg = dec;
            camera.fov_deg = (w_deg.max(h_deg) * 2.2).clamp(1.2, 12.0);
        }

        let mut app = Self {
            surveys,
            active_survey: 0, // DSS2 Color optical by default
            rubin_survey,
            hubble_survey,
            euclid_survey,
            desi_dr10_survey,
            decaps_dr2_survey,
            chandra_survey,
            targets,
            rubin_fields,
            euclid_fields,
            hubble_fields,
            landmarks,
            constellations,
            selected_target: initial_target,
            camera,
            animation: None,
            settings,
            hips,
            roman,
            frame_idx: 0,
            last_stats: FrameStats::default(),
            cursor_radec: None,
            view_mode: ViewMode::Sky2D,
            gaia3d,
            offline_mode: false,
            sidebar_open: true,
            active_tab: SidebarTab::Layers,
            pic_filter: PictureFilter::All,
            landmark_search: String::new(),
            network_panel_open: false,
            goto_ra_str: String::new(),
            goto_dec_str: String::new(),
            goto_error: None,
            paste_view_str: String::new(),
            data_root,
            dr4_source_input,
            esa_login_open: false,
            esa_user_input: String::new(),
            esa_pass_input: String::new(),
            esa_remember: true,
            esa_auth_status: None,
            last_viewport_size: egui::vec2(1440.0, 900.0),
            toast_msg: None,
            dragging_split: false,
            last_frame_instant: None,
            was_active_frame: false,
            fps_ema: 0.0,
        };
        // A 3D view that was copied leaves out some settings, and means the usual ones.
        if !initial_view.as_deref().is_some_and(is_3d_view_config) {
            app.gaia3d.start_on_earth();
        }
        if let Some(view_str) = initial_view {
            app.apply_viewport_config(&view_str);
        }
        app
    }

    /// Start with the more conservative way of drawing 3D stars (`--cpu-stars`).
    pub fn project_stars_on_cpu(&mut self) {
        self.gaia3d.set_project_stars_on_gpu(false);
    }

    pub fn enter_3d_mode(&mut self) {
        self.view_mode = ViewMode::Gaia3D;
        self.gaia3d.ensure_default_loaded();
    }

    pub fn set_offline_mode(&mut self, offline: bool, now: f64) {
        self.offline_mode = offline;
        self.hips.set_offline_mode(offline);
        self.roman.set_offline_mode(offline);
        self.gaia3d.set_offline_mode(offline);
        self.toast_msg = Some((
            if offline {
                t("⏸ All network downloads paused (Offline mode — disk cache only)").to_string()
            } else {
                t("▶ Network downloads resumed").to_string()
            },
            now + 2.8,
        ));
    }

    /// Format the current 2D or 3D viewport state as a compact copyable config string.
    pub fn format_viewport_config(&self, dpi: f32) -> String {
        if self.view_mode == ViewMode::Gaia3D {
            return gaia3d_ui::format_view(&self.gaia3d, self.offline_mode, self.last_viewport_size, dpi);
        }
        let proj = match self.camera.projection {
            Projection::Stereographic => "Stereographic",
            Projection::Gnomonic => "Gnomonic",
            Projection::Orthographic => "Orthographic",
        };
        let survey_id = self.surveys[self.active_survey].id;
        format!(
            "ra={:.6} dec={:.6} fov={:.6} roll={:.2} proj={} survey={} roman={} rubin={} hubble={} opacity={:.2} dzi={} split={} size={}x{} dpi={:.2}",
            self.camera.ra_deg,
            self.camera.dec_deg,
            self.camera.fov_deg,
            self.camera.roll_deg,
            proj,
            survey_id,
            if self.settings.show_roman { 1 } else { 0 },
            if self.settings.show_rubin { 1 } else { 0 },
            if self.settings.show_hubble { 1 } else { 0 },
            self.settings.roman_opacity,
            if self.settings.enable_gigapixel_dzi { 1 } else { 0 },
            if self.settings.split_compare { 1 } else { 0 },
            self.last_viewport_size.x.round() as u32,
            self.last_viewport_size.y.round() as u32,
            dpi,
        )
    }

    /// Parse and apply a 2D or 3D viewport config string produced by `Copy View [C]`.
    pub fn apply_viewport_config(&mut self, cfg: &str) -> bool {
        if is_3d_view_config(cfg) {
            self.enter_3d_mode();
            let (applied_any, offline) = gaia3d_ui::apply_view(&mut self.gaia3d, cfg);
            if let Some(offline) = offline {
                self.offline_mode = offline;
                self.hips.set_offline_mode(offline);
                self.roman.set_offline_mode(offline);
                self.gaia3d.set_offline_mode(offline);
            }
            return applied_any;
        }
        let mut applied_any = false;
        self.animation = None;
        for token in cfg.split_whitespace() {
            if let Some((k, v)) = token.split_once('=') {
                match k {
                    "ra" => {
                        if let Ok(val) = v.parse::<f64>() {
                            self.camera.ra_deg = val;
                            applied_any = true;
                        }
                    }
                    "dec" => {
                        if let Ok(val) = v.parse::<f64>() {
                            self.camera.dec_deg = val;
                            applied_any = true;
                        }
                    }
                    "fov" => {
                        if let Ok(val) = v.parse::<f64>() {
                            self.camera.fov_deg = val;
                            applied_any = true;
                        }
                    }
                    "roll" => {
                        if let Ok(val) = v.parse::<f64>() {
                            self.camera.roll_deg = val;
                            applied_any = true;
                        }
                    }
                    "proj" => {
                        match v.to_ascii_lowercase().as_str() {
                            "stereographic" | "stereo" => self.camera.projection = Projection::Stereographic,
                            "gnomonic" | "tan" => self.camera.projection = Projection::Gnomonic,
                            "orthographic" | "ortho" => self.camera.projection = Projection::Orthographic,
                            _ => {}
                        }
                    }
                    "survey" => {
                        if let Some(idx) = self.surveys.iter().position(|s| s.id == v) {
                            self.active_survey = idx;
                        }
                    }
                    "roman" => self.settings.show_roman = v != "0" && v != "false",
                    "rubin" => self.settings.show_rubin = v != "0" && v != "false",
                    "hubble" => self.settings.show_hubble = v != "0" && v != "false",
                    "opacity" => {
                        if let Ok(val) = v.parse::<f32>() {
                            self.settings.roman_opacity = val.clamp(0.0, 1.0);
                        }
                    }
                    "dzi" => self.settings.enable_gigapixel_dzi = v != "0" && v != "false",
                    "split" => self.settings.split_compare = v != "0" && v != "false",
                    _ => {}
                }
            }
        }
        self.camera.clamp();
        applied_any
    }

    /// Offers to download all stars first if they are not there.
    fn start_perfect_view(&mut self, ctx: &egui::Context) {
        let gaia3d = &mut self.gaia3d;
        let Some(source) = all_stars::source(&gaia3d.dr4.source, &self.data_root) else {
            return gaia3d.all_stars.open(&self.data_root);
        };
        let shot = perfect_view::Shot {
            camera: gaia3d.camera.clone(),
            settings: gaia3d.settings.clone(),
            size: self.last_viewport_size,
            px_per_point: ctx.pixels_per_point(),
            distances: gaia3d.dr4.distances,
            without_dust: gaia3d.dr4.wants_no_dust(),
            text: gaia3d_ui::format_view(gaia3d, self.offline_mode, self.last_viewport_size, ctx.pixels_per_point()),
        };
        gaia3d.perfect_view = Some(perfect_view::Job::start(shot, source, &self.data_root, ctx.clone()));
    }

    fn copy_viewport_to_clipboard(&mut self, ctx: &egui::Context, now: f64) {
        let cfg = self.format_viewport_config(ctx.pixels_per_point());
        ctx.copy_text(cfg);
        self.toast_msg = Some((t("Copied viewport config to clipboard!").to_string(), now + 2.5));
    }

    fn fly_to_target(&mut self, idx: usize, now: f64) {
        if let Some(target) = self.targets.get(idx).cloned() {
            self.selected_target = Some(idx);
            self.settings.target_visible[idx] = true;
            self.settings.bring_to_front(idx);
            if target.observatory == "Roman" {
                self.settings.show_roman = true;
            } else {
                self.settings.show_hubble = true;
                // Auto-download standalone Hubble/JWST JPEG if not yet local so clicking Fly To works right away!
                if !self.roman.local_pyramids.contains_key(target.id)
                    && !self.roman.active_downloads.contains_key(target.id)
                {
                    let tier = target.default_highres_tier().clone();
                    self.roman.start_download(&target, &tier);
                }
            }
            let wcs = target.resolved_wcs(
                self.roman
                    .local_pyramids
                    .get(target.id)
                    .and_then(|m| m.avm_wcs),
                self.settings.apply_gaia_astrometry_fix,
            );
            let (ra, dec) = wcs.center_radec();
            let (w_deg, h_deg) = wcs.angular_size_deg();
            let target_fov = (w_deg.max(h_deg) * 1.45).clamp(0.035, 8.0);
            self.animation = Some(CameraAnimation::new(
                &self.camera,
                ra,
                dec,
                target_fov,
                now,
                1.15,
            ));
        }
    }

    fn reset_all_network(&mut self, clear_404s: bool, now: f64) {
        self.hips.reset_and_retry(clear_404s);
        self.roman.reset_and_retry();
        let msg = if clear_404s {
            "Reset network pools, queues & 404 cache — retrying visible tiles"
        } else {
            "Reset network pools & flushed stale queues — retrying visible tiles"
        };
        self.toast_msg = Some((msg.to_string(), now + 3.0));
    }

    fn fly_to_showcase(&mut self, field: &ObservatoryShowcase, now: f64) {
        self.animation = Some(CameraAnimation::new(
            &self.camera,
            field.ra_deg,
            field.dec_deg,
            field.fov_deg,
            now,
            1.15,
        ));
    }

    fn fly_to_landmark(&mut self, idx: usize, now: f64) {
        if let Some(lm) = self.landmarks.get(idx) {
            if let Some(tid) = lm.roman_target {
                if let Some(t_idx) = self.targets.iter().position(|t| t.id == tid) {
                    self.selected_target = Some(t_idx);
                }
            }
            self.animation = Some(CameraAnimation::new(
                &self.camera,
                lm.ra_deg,
                lm.dec_deg,
                lm.ideal_fov_deg,
                now,
                1.05,
            ));
        }
    }

    fn fly_to_full_sky(&mut self, now: f64) {
        self.animation = Some(CameraAnimation::new(
            &self.camera,
            self.camera.ra_deg,
            self.camera.dec_deg,
            135.0,
            now,
            0.9,
        ));
    }

    fn handle_hotkeys(&mut self, ctx: &egui::Context, now: f64) {
        if ctx.wants_keyboard_input() || ctx.input(|i| crate::controls::has_command(&i.modifiers)) {
            return;
        }
        let toggle_3d = ctx.input(|i| i.key_pressed(egui::Key::V) && !i.modifiers.ctrl && !i.modifiers.command);
        if toggle_3d {
            match self.view_mode {
                ViewMode::Sky2D => self.enter_3d_mode(),
                ViewMode::Gaia3D => self.view_mode = ViewMode::Sky2D,
            }
            return;
        }
        if self.view_mode == ViewMode::Gaia3D {
            let copy_view = gaia3d_ui::hotkeys(
                ctx,
                &mut self.gaia3d,
                &mut self.sidebar_open,
                &mut self.toast_msg,
                now,
            );
            if copy_view {
                self.copy_viewport_to_clipboard(ctx, now);
            }
            return;
        }
        ctx.input(|i| {
            // 1..6 fly to Roman First Images
            let keys = [
                (1u8, egui::Key::Num1),
                (2u8, egui::Key::Num2),
                (3u8, egui::Key::Num3),
                (4u8, egui::Key::Num4),
                (5u8, egui::Key::Num5),
                (6u8, egui::Key::Num6),
            ];
            for (hk, k) in keys {
                if i.key_pressed(k) {
                    if let Some(idx) = self.targets.iter().position(|t| t.hotkey == Some(hk)) {
                        self.fly_to_target(idx, now);
                    }
                }
            }
            if i.key_pressed(egui::Key::Num7) && !self.rubin_fields.is_empty() {
                let f = self.rubin_fields[0].clone();
                self.fly_to_showcase(&f, now);
            }
            if i.key_pressed(egui::Key::Num8) && self.rubin_fields.len() > 1 {
                let f = self.rubin_fields[1].clone();
                self.fly_to_showcase(&f, now);
            }
            if i.key_pressed(egui::Key::Num9) {
                if let Some(idx) = self.targets.iter().position(|t| t.id == "hst_pillars_vis") {
                    self.fly_to_target(idx, now);
                }
            }
            if i.key_pressed(egui::Key::Num0) {
                self.fly_to_full_sky(now);
            }
            if i.key_pressed(egui::Key::Space) {
                self.settings.show_roman = !self.settings.show_roman;
            }
            if i.key_pressed(egui::Key::U) {
                self.settings.show_rubin = !self.settings.show_rubin;
            }
            if i.key_pressed(egui::Key::H) {
                self.settings.show_hubble = !self.settings.show_hubble;
            }
            if i.key_pressed(egui::Key::G) {
                self.settings.show_grid = !self.settings.show_grid;
            }
            if i.key_pressed(egui::Key::K) {
                self.settings.show_constellations = !self.settings.show_constellations;
            }
            if i.key_pressed(egui::Key::F) {
                self.settings.show_footprints = !self.settings.show_footprints;
            }
            if i.key_pressed(egui::Key::L) {
                self.settings.show_landmarks = !self.settings.show_landmarks;
            }
            if i.key_pressed(egui::Key::S) {
                self.settings.split_compare = !self.settings.split_compare;
            }
            if i.key_pressed(egui::Key::R) {
                self.camera.roll_deg = 0.0;
            }
            if i.key_pressed(egui::Key::Equals) || i.key_pressed(egui::Key::Plus) {
                self.animation = None;
                self.camera.fov_deg =
                    (self.camera.fov_deg * 0.65).clamp(SkyCamera::MIN_FOV_DEG, SkyCamera::MAX_FOV_DEG);
            }
            if i.key_pressed(egui::Key::Minus) {
                self.animation = None;
                self.camera.fov_deg =
                    (self.camera.fov_deg / 0.65).clamp(SkyCamera::MIN_FOV_DEG, SkyCamera::MAX_FOV_DEG);
            }
            if i.key_pressed(egui::Key::Tab) {
                self.sidebar_open = !self.sidebar_open;
            }
        });
        let copy_pressed = ctx.input(|i| i.key_pressed(egui::Key::C) && !i.modifiers.ctrl && !i.modifiers.command);
        if copy_pressed {
            self.copy_viewport_to_clipboard(ctx, now);
        }
    }

    fn draw_sidebar(&mut self, ctx: &egui::Context, now: f64) {
        egui::SidePanel::left("observatory_sidebar")
            .resizable(true)
            .default_width(336.0)
            .min_width(285.0)
            .max_width(460.0)
            .show(ctx, |ui| {
                // Only the user may resize the sidebar. egui would widen it for content that is too wide,
                // which even its own rounding can cause, and then again in every frame.
                let area = ui.max_rect();
                ui.expand_to_include_rect(area);
                let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(area));

                // --- PINNED TOP HEADER (never scrolls away!) ---
                ui.add_space(5.0);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(t("★ STAR MAP EXPLORER"))
                            .size(16.0)
                            .strong()
                            .color(rgb(COLOR_ROMAN)),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.view_mode == ViewMode::Sky2D {
                            if ui.small_button(t("Full Sky [0]")).clicked() {
                                self.fly_to_full_sky(now);
                            }
                        } else if ui.small_button(t("Overview [0]")).clicked() {
                            let def = Camera3D::default();
                            self.gaia3d.animation = Some(Camera3DAnimation::new(
                                &self.gaia3d.camera,
                                def.target,
                                def.distance,
                                def.yaw,
                                def.pitch,
                                now,
                                0.9,
                            ));
                        }
                    });
                });

                // Prominent 2D Sky / 3D Gaia mode switcher
                ui.add_space(4.0);
                ui.columns(2, |cols| {
                    let is_2d = self.view_mode == ViewMode::Sky2D;
                    let t2 = egui::RichText::new(t("🌌 2D Sky Map"))
                        .size(11.5)
                        .strong()
                        .color(if is_2d {
                            rgb(COLOR_ROMAN)
                        } else {
                            egui::Color32::from_rgb(155, 168, 192)
                        });
                    if cols[0]
                        .add_sized([cols[0].available_width(), 24.0], egui::Button::new(t2).selected(is_2d))
                        .on_hover_text(t("2D deep-zoom telescope sky map [V]"))
                        .clicked()
                    {
                        self.view_mode = ViewMode::Sky2D;
                    }

                    let is_3d = self.view_mode == ViewMode::Gaia3D;
                    let t3 = egui::RichText::new(t("★ 3D Gaia Map [V]"))
                        .size(11.5)
                        .strong()
                        .color(if is_3d {
                            egui::Color32::from_rgb(255, 212, 112)
                        } else {
                            egui::Color32::from_rgb(155, 168, 192)
                        });
                    if cols[1]
                        .add_sized([cols[1].available_width(), 24.0], egui::Button::new(t3).selected(is_3d))
                        .on_hover_text(t("Interactive 3D map of the stars that Gaia measured, from its latest release DR4 [V]"))
                        .clicked()
                    {
                        self.enter_3d_mode();
                    }
                });

                if self.view_mode == ViewMode::Gaia3D {
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.add_space(4.0);
                            self.draw_3d_sidebar_body(ui, now);
                            ui.add_space(8.0);
                        });
                    return;
                }

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(t("Base:"))
                            .size(11.0)
                            .strong()
                            .color(egui::Color32::from_rgb(200, 210, 228)),
                    );
                    egui::ComboBox::from_id_salt("survey_selector")
                        .width(ui.available_width() - 4.0)
                        .selected_text(t(self.surveys[self.active_survey].name))
                        .show_ui(ui, |ui| {
                            for (i, s) in self.surveys.iter().enumerate() {
                                ui.selectable_value(&mut self.active_survey, i, t(s.name))
                                    .on_hover_text(format!("[{}] {}", s.band, s.description));
                            }
                        });
                });
                ui.label(
                    egui::RichText::new(format!(
                        "[{}] {}",
                        self.surveys[self.active_survey].band,
                        self.surveys[self.active_survey].description
                    ))
                    .size(10.0)
                    .color(egui::Color32::from_rgb(138, 152, 175)),
                );

                ui.add_space(3.0);
                // Compact Opacity + Swipe + View Flags row
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(t("Alpha")).size(10.5));
                    if ui
                        .add(
                            egui::Slider::new(&mut self.settings.roman_opacity, 0.0..=1.0)
                                .show_value(false),
                        )
                        .changed()
                    {
                        self.settings.rubin_opacity = self.settings.roman_opacity;
                        self.settings.hubble_opacity = self.settings.roman_opacity;
                    }
                    ui.toggle_value(&mut self.settings.split_compare, t("Split [S]"))
                        .on_hover_text(t("Swipe split-screen compare between overlays and base survey"));
                });
                ui.horizontal_wrapped(|ui| {
                    ui.toggle_value(&mut self.settings.show_grid, t("Grid [G]"));
                    ui.toggle_value(&mut self.settings.show_constellations, t("Const [K]"));
                    ui.toggle_value(&mut self.settings.show_footprints, t("Frames [F]"));
                    ui.toggle_value(&mut self.settings.show_landmarks, t("Labels [L]"));
                    ui.label(
                        egui::RichText::new(format!("{:.0}%", self.settings.roman_opacity * 100.0))
                            .monospace()
                            .size(10.0)
                            .color(egui::Color32::from_rgb(150, 165, 190)),
                    );
                });

                ui.add_space(5.0);

                // --- 4 SEGMENTED TABS ---
                let roman_count = self.targets.iter().filter(|t| t.observatory == "Roman").count();
                let hw_count = self.targets.len() - roman_count;
                ui.columns(4, |cols| {
                    let tabs = [
                        (SidebarTab::Layers, t("Layers").to_string(), egui::Color32::from_rgb(200, 225, 255)),
                        (SidebarTab::Roman, tf1("Roman ({0})", roman_count), rgb(COLOR_ROMAN)),
                        (SidebarTab::HubbleWebb, format!("HST/JWST ({})", hw_count), rgb(COLOR_JWST)),
                        (SidebarTab::Explore, t("Explore").to_string(), egui::Color32::from_rgb(200, 215, 235)),
                    ];
                    for (col_idx, (tab, label, col)) in tabs.into_iter().enumerate() {
                        let selected = self.active_tab == tab;
                        let text = egui::RichText::new(label)
                            .size(11.0)
                            .strong()
                            .color(if selected { col } else { egui::Color32::from_rgb(155, 168, 192) });
                        if cols[col_idx]
                            .add_sized(
                                [cols[col_idx].available_width(), 24.0],
                                egui::Button::new(text).selected(selected),
                            )
                            .clicked()
                        {
                            self.active_tab = tab;
                        }
                    }
                });

                ui.separator();

                // --- SCROLLABLE TAB BODY (full remaining height!) ---
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add_space(4.0);
                        match self.active_tab {
                            SidebarTab::Layers => self.draw_tab_layers(ui, now),
                            SidebarTab::Roman => self.draw_tab_roman(ui, now),
                            SidebarTab::HubbleWebb => self.draw_tab_hubble_webb(ui, now),
                            SidebarTab::Explore => self.draw_tab_explore(ui, now),
                        }
                        ui.add_space(8.0);
                    });
            });
    }

    fn draw_3d_sidebar_body(&mut self, ui: &mut egui::Ui, now: f64) {
        let jump_2d_coords = gaia3d_ui::view_cards(ui, &mut self.gaia3d, now);

        // 5. Data source and download status card
        layer_card(ui, false, egui::Color32::from_rgb(130, 160, 200), |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(t("GAIA 3D CATALOGS"))
                        .strong()
                        .size(10.5)
                        .color(egui::Color32::from_rgb(165, 185, 215)),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !self.gaia3d.failed_messages.is_empty() && ui.small_button(t("↻ Retry")).clicked()
                    {
                        self.gaia3d.retry_failed();
                    }
                    let pause_lbl = if self.offline_mode {
                        t("▶ Resume Net")
                    } else {
                        t("⏸ Pause All")
                    };
                    if ui
                        .small_button(
                            egui::RichText::new(pause_lbl).color(if self.offline_mode {
                                egui::Color32::from_rgb(255, 198, 102)
                            } else {
                                egui::Color32::from_rgb(190, 210, 235)
                            }),
                        )
                        .on_hover_text(t("Pause or resume ALL network downloads across 2D & 3D (offline test mode — disk cache still loads)"))
                        .clicked()
                    {
                        self.set_offline_mode(!self.offline_mode, now);
                    }
                });
            });
            let cur_backend = self.gaia3d.cache_backend;
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(t("Source:"))
                        .size(10.0)
                        .color(egui::Color32::from_rgb(155, 175, 200)),
                );
                let dr4_place = match self.gaia3d.dr4.source {
                    Dr4Source::Server(_) => t("star server"),
                    Dr4Source::Folder(_) | Dr4Source::Sqlite(_) => t("local files"),
                };
                for (backend, label, tip) in [
                    (
                        CacheBackend3D::Dr4,
                        tf1("DR4 ({0})", dr4_place),
                        "Gaia's newest release, from December 2026: more stars with better distances. It is read from files prepared for this map, on a web server or in a folder",
                    ),
                    (
                        CacheBackend3D::Dr3,
                        t("DR3 (ESA archive)").to_string(),
                        "Gaia's release from 2022: all stars that are bright enough from the camera and have good distances. It is downloaded piece by piece from ESA's public archive, which is slower",
                    ),
                ] {
                    let text = egui::RichText::new(label).size(10.0);
                    if ui.selectable_label(cur_backend == backend, text).on_hover_text(t(tip)).clicked() {
                        self.gaia3d.set_cache_backend(backend);
                    }
                }
            });
            if cur_backend == CacheBackend3D::Dr4 {
                self.dr4_card(ui);
            }
            let n_all = self.gaia3d.datasets.get("allsky").map(|v| v.len()).unwrap_or(0);
            let n_hip = self.gaia3d.hipparcos_patched_count;
            let gaia = match cur_backend {
                CacheBackend3D::Dr4 => String::new(),
                CacheBackend3D::Dr3 => format!("All-Sky (G<8.2): {}  •  ", n_all),
            };
            ui.label(
                egui::RichText::new(format!("{}Hipparcos: +{}", gaia, n_hip))
                .monospace()
                .size(10.0)
                .color(egui::Color32::from_rgb(155, 175, 200)),
            );
            let active_batches = self.gaia3d.active_tiered_jobs_count();
            let active_leaves = self.gaia3d.in_flight_leaf_cells();
            let missing_vis = self.gaia3d.active_unloaded_count();
            let queue_len = self.gaia3d.active_queue_len();
            let disk_total = self.gaia3d.disk_cached_cells_count();
            let ram_loaded = self.gaia3d.active_ram_loaded_count();
            let disk_pending = self.gaia3d.disk_loads_pending;
            let (mode_tag, unit_lbl) = match self.gaia3d.cache_backend {
                CacheBackend3D::Dr3 => ("Gaia DR3", t("sky patches")),
                CacheBackend3D::Dr4 => ("Gaia DR4", t("cubes")),
            };
            let cell_status = if self.offline_mode {
                tf3(
                    "⏸ OFFLINE • {0} missing ('?') • {1} on disk ({2} in RAM)",
                    missing_vis, disk_total, ram_loaded,
                )
            } else if active_batches > 0 {
                tf5(
                    "⏳ fetching {0} {1} • {2} rem • {3} on disk ({4} in RAM)",
                    active_leaves, unit_lbl, queue_len, disk_total, ram_loaded,
                )
            } else if queue_len > 0 {
                tf4(
                    "⏳ {0} {1} rem • {2} on disk ({3} in RAM)",
                    queue_len, unit_lbl, disk_total, ram_loaded,
                )
            } else if disk_pending > 0 {
                tf3(
                    "⏳ reading {0} from disk • {1} on disk ({2} in RAM)",
                    disk_pending, disk_total, ram_loaded,
                )
            } else if missing_vis > 0 {
                tf3(
                    "⚠ {0} missing ('?') • {1} on disk ({2} in RAM)",
                    missing_vis, disk_total, ram_loaded,
                )
            } else {
                tf3(
                    "{0}: {1} on disk ({2} in RAM)",
                    mode_tag, disk_total, ram_loaded,
                )
            };
            ui.label(
                egui::RichText::new(cell_status)
                    .monospace()
                    .size(9.5)
                    .color(if self.offline_mode {
                        egui::Color32::from_rgb(255, 196, 102)
                    } else if active_batches > 0 {
                        egui::Color32::from_rgb(120, 225, 255)
                    } else if missing_vis > 0 {
                        egui::Color32::from_rgb(255, 196, 102)
                    } else {
                        egui::Color32::from_rgb(135, 195, 165)
                    }),
            );
            if self.gaia3d.cache_backend == CacheBackend3D::Dr3 {
                let tiers = self.gaia3d.ram_loaded_per_tier();
                let tiers = tiers.iter().take(NUM_BOX_TIERS as usize).enumerate();
                let tiers: Vec<String> = tiers.map(|(t, n)| format!("T{t}:{n}")).collect();
                ui.label(
                    egui::RichText::new(tf1("Boxes in RAM by tier: {0}", tiers.join(" ")))
                        .monospace()
                        .size(9.0)
                        .color(egui::Color32::from_rgb(125, 210, 225)),
                );
            }
            // Optional ESA Gaia Archive Account sign-in (dedicated 5-slot async queue, 120m timeout)
            ui.horizontal(|ui| {
                if let Some(user) = crate::gaia3d::esa_signed_in_user() {
                    ui.label(
                        egui::RichText::new(format!("🔑 ESA: {} (5 async)", user))
                            .monospace()
                            .size(9.5)
                            .color(egui::Color32::from_rgb(130, 225, 165)),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button(t("Sign Out")).clicked() {
                            crate::gaia3d::esa_logout(&self.gaia3d.cache_dir);
                            self.esa_auth_status = Some((t("Signed out of ESA").to_string(), false));
                        }
                    });
                } else {
                    ui.label(
                        egui::RichText::new(t("ESA: Anonymous (4 async)"))
                            .monospace()
                            .size(9.5)
                            .color(egui::Color32::from_rgb(150, 168, 192)),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button(if self.esa_login_open { t("× Close") } else { t("🔑 ESA Login") })
                            .on_hover_text(t("Sign in with a free ESA Cosmos / Gaia Archive account (or set ESA_GAIA_USER & ESA_GAIA_PASS env vars)"))
                            .clicked()
                        {
                            self.esa_login_open = !self.esa_login_open;
                        }
                    });
                }
            });
            if self.esa_login_open && crate::gaia3d::esa_signed_in_user().is_none() {
                ui.group(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(t("User:")).size(9.5));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.esa_user_input)
                                .hint_text(t("ESA Cosmos username"))
                                .desired_width(ui.available_width()),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(t("Pass:")).size(9.5));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.esa_pass_input)
                                .password(true)
                                .hint_text(t("password"))
                                .desired_width(ui.available_width()),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.esa_remember, egui::RichText::new(t("Remember locally")).size(9.5))
                            .on_hover_text("Saves to gitignored data/gaia3d/esa_credentials.json");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button(t("Sign In")).clicked() {
                                match crate::gaia3d::esa_login_and_save(
                                    &self.gaia3d.cache_dir,
                                    &self.esa_user_input,
                                    &self.esa_pass_input,
                                    self.esa_remember,
                                ) {
                                    Ok(u) => {
                                        self.esa_pass_input.clear();
                                        self.esa_login_open = false;
                                        self.esa_auth_status =
                                            Some((tf1("Signed in as {0}", u), false));
                                        self.gaia3d.retry_failed();
                                    }
                                    Err(e) => {
                                        self.esa_auth_status = Some((e.to_string(), true));
                                    }
                                }
                            }
                        });
                    });
                });
            }
            if let Some((ref msg, is_err)) = self.esa_auth_status {
                ui.label(
                    egui::RichText::new(msg)
                        .size(9.0)
                        .color(if is_err {
                            egui::Color32::from_rgb(255, 145, 125)
                        } else {
                            egui::Color32::from_rgb(130, 220, 165)
                        }),
                );
            }
            for msg in self.gaia3d.failed_messages.values() {
                ui.label(
                    egui::RichText::new(msg)
                        .size(9.5)
                        .color(egui::Color32::from_rgb(255, 145, 125)),
                );
            }
            ui.add_space(4.0);
            row_from_right(ui, |ui| {
                let apply = ui.small_button(t("Apply")).clicked();
                ui.add(
                    egui::TextEdit::singleline(&mut self.paste_view_str)
                        .hint_text(t("Paste 3D/2D view config..."))
                        .desired_width(f32::INFINITY),
                );
                if apply {
                    let s = self.paste_view_str.clone();
                    if self.apply_viewport_config(&s) {
                        self.toast_msg = Some((t("Applied pasted viewport config!").to_string(), now + 2.5));
                    } else {
                        self.toast_msg = Some((t("Could not parse viewport config").to_string(), now + 2.5));
                    }
                }
            });
        });

        if let Some((ra, dec, fov)) = jump_2d_coords {
            self.view_mode = ViewMode::Sky2D;
            self.animation = Some(CameraAnimation::new(&self.camera, ra, dec, fov, now, 0.9));
        }
    }

    /// Where to read Gaia DR4 from, and which of its stars to show.
    fn dr4_card(&mut self, ui: &mut egui::Ui) {
        let small = |text: String| egui::RichText::new(text).size(9.5);
        gaia3d_ui::distances_row(ui, &mut self.gaia3d);
        gaia3d_ui::dust_row(ui, &mut self.gaia3d);
        ui.horizontal(|ui| {
            ui.label(small(t("From:").to_string()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let apply = ui.small_button(t("Open")).clicked();
                let hint = self.gaia3d.dr4.root_source.to_string();
                let field = egui::TextEdit::singleline(&mut self.dr4_source_input).hint_text(hint);
                let field = ui.add(field.desired_width(ui.available_width())).on_hover_text(t(
                    "A folder with the chunk files, packed files, or a versioned catalog.json of Gaia DR4, or the address of a web server that has them (https://...). Leave it empty for the default server. Saved for the next start.",
                ));
                let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if apply || entered {
                    match Dr4Source::choose(&self.dr4_source_input, &self.data_root) {
                        Ok(source) => self.gaia3d.set_dr4_source(source),
                        Err(e) => self.gaia3d.dr4.error = Some(format!("{e:#}")),
                    }
                }
            });
        });
        if let Some(cat) = self.gaia3d.dr4.catalog.clone() {
            let active_id = self.gaia3d.dr4.active_release.clone().unwrap_or_default();
            let active_label = cat
                .release(&active_id)
                .map(|r| r.label.clone())
                .unwrap_or_else(|| active_id.clone());
            let swap_label = self.gaia3d.dr4.swap_candidate().map(|r| r.label.clone());
            let mut chosen: Option<String> = None;
            let mut do_swap = false;
            ui.horizontal(|ui| {
                ui.label(small("Version:".to_string()));
                if let Some(target_label) = &swap_label {
                    if ui
                        .small_button("⇄")
                        .on_hover_text(format!("Swap with {target_label}"))
                        .clicked()
                    {
                        do_swap = true;
                    }
                }
                egui::ComboBox::from_id_salt("dr4_catalog_version")
                    .selected_text(small(active_label))
                    .width(ui.available_width().max(80.0))
                    .show_ui(ui, |ui| {
                        for rel in &cat.releases {
                            let tag = if rel.coverage.is_partial() { " [partial]" } else { "" };
                            let text = format!("{}{tag}", rel.label);
                            let hover = format!(
                                "{} • {:.2}M stars • distvel={} • {}",
                                rel.id,
                                rel.stars as f64 / 1e6,
                                rel.recipe.distvel_mode,
                                rel.created
                            );
                            if ui
                                .selectable_label(rel.id == active_id, text)
                                .on_hover_text(hover)
                                .clicked()
                            {
                                chosen = Some(rel.id.clone());
                            }
                        }
                    });
            });
            if do_swap {
                self.gaia3d.swap_dr4_release();
            } else if let Some(id) = chosen {
                self.gaia3d.select_dr4_release(&id);
            }
            if let Some(entry) = self.gaia3d.dr4.active_release_entry().cloned() {
                if let Some(summary) = entry.coverage.summary() {
                    let mut go_dir = None;
                    ui.horizontal(|ui| {
                        ui.label(
                            small(summary)
                                .color(if entry.coverage.is_partial() {
                                    egui::Color32::from_rgb(120, 220, 255)
                                } else {
                                    egui::Color32::from_rgb(255, 205, 120)
                                }),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if let Some((l, b, _)) = entry.coverage.target_direction() {
                                if ui
                                    .small_button("Go")
                                    .on_hover_text("Aim / fly the 3D camera toward the valid region")
                                    .clicked()
                                {
                                    go_dir = Some((l, b));
                                }
                            }
                            ui.checkbox(&mut self.gaia3d.dr4.show_coverage_bounds, "")
                                .on_hover_text("Show 3D cone boundary of valid region(s)");
                        });
                    });
                    if let Some((l, b)) = go_dir {
                        let now = ui.input(|i| i.time);
                        self.gaia3d.fly_to_galactic_region(l, b, now);
                    }
                }
            }
        } else if self.gaia3d.dr4.source == Dr4Source::default() {
            ui.horizontal(|ui| {
                ui.label(small(t("Catalog:").to_string()));
                let _ = ui
                    .selectable_label(true, small("DR4 baseline".to_string()))
                    .on_hover_text(t(gaia3d_ui::BASELINE_HELP));
                ui.add_enabled(
                    false,
                    egui::SelectableLabel::new(false, small(t("gdr4distvel (upcoming)").to_string())),
                )
                .on_disabled_hover_text(t(gaia3d_ui::UPCOMING_HELP));
            });
        }
        let dr4 = &self.gaia3d.dr4;
        let text = match (&dr4.open, &dr4.opening, dr4.problem()) {
            (_, Some(_), _) => t("Opening...").to_string(),
            (_, _, Some(e)) => format!("⚠ {e}"),
            (Some(open), ..) => {
                let stars = open.index.num_stars(dr4.distances) as f64 / 1e6;
                match open.index.version() {
                    // A store that is still being filled lacks parts of the sky.
                    Dr4Version::Sqlite { sources, .. } => tf2(
                        "{0} million stars • {1}% of Gaia DR4 imported",
                        format!("{stars:.0}"),
                        format!("{:.0}", 100.0 * sources as f64 / DR4_SOURCES as f64),
                    ),
                    Dr4Version::Packed { .. } | Dr4Version::Chunks { .. } => {
                        tf1("{0} million stars", format!("{stars:.0}"))
                    }
                }
            }
            _ => String::new(),
        };
        ui.label(small(text).monospace());
    }

    fn draw_tab_layers(&mut self, ui: &mut egui::Ui, now: f64) {
        let mut fly_target_id: Option<&'static str> = None;
        let mut fly_showcase: Option<ObservatoryShowcase> = None;
        let mut fly_coords: Option<(f64, f64, f64)> = None;

        // 0. Live 32-bit FITS HDR Tone-Mapping Card (appears automatically when a float HDR base layer is active!)
        if let Some(hdr_mode) = self.surveys[self.active_survey].hdr_mode() {
            layer_card(ui, true, egui::Color32::from_rgb(255, 196, 108), |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(t("32-BIT FLOAT HDR TONE-MAPPING"))
                            .strong()
                            .size(11.0)
                            .color(egui::Color32::from_rgb(255, 206, 120)),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button(t("Reset")).clicked() {
                            self.settings.hdr = HdrToneSettings::default();
                        }
                    });
                });
                ui.add(
                    egui::Slider::new(&mut self.settings.hdr.exposure_ev, -3.0..=3.5)
                        .text(t("Exposure (EV)"))
                        .fixed_decimals(2),
                );
                ui.add(
                    egui::Slider::new(&mut self.settings.hdr.asinh_q, 1.0..=40.0)
                        .text(t("Asinh Stretch (Q)"))
                        .fixed_decimals(1),
                )
                .on_hover_text(t("Higher Q lifts faint Milky Way streams while keeping bright star cores colorful (Lupton RGB)"));
                ui.add(
                    egui::Slider::new(&mut self.settings.hdr.zoom_boost_ev, -1.5..=1.5)
                        .text(t("Zoom Gain (EV/lvl)"))
                        .fixed_decimals(2),
                )
                .on_hover_text("Optional per-order exposure slope on sparse high orders (Norder 4..7); 0.0 preserves exact physical sr⁻¹ units");
                ui.add(
                    egui::Slider::new(&mut self.settings.hdr.star_bloom, 0.0..=1.0)
                        .text(t("Linear PSF Soften"))
                        .fixed_decimals(2),
                )
                .on_hover_text("Energy-conserving linear-light Gaussian PSF softening on sparse high-order stars before tonemapping");
                ui.add(
                    egui::Slider::new(&mut self.settings.hdr.gamma, 0.5..=2.0)
                        .text(t("Gamma"))
                        .fixed_decimals(2),
                );
                if matches!(hdr_mode, HdrSurveyMode::ScalarFits) {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(t("Colormap:")).size(10.5));
                        for cmap in HdrColormap::ALL {
                            ui.selectable_value(
                                &mut self.settings.hdr.colormap,
                                cmap,
                                cmap.label(),
                            );
                        }
                    });
                }
            });
        }

        // 0b. Hipparcos Bright-Star Patch control when viewing 2D Gaia Color / HDR Color base maps
        if matches!(
            self.surveys[self.active_survey].id,
            "gaia_dr3_color" | "gaia_dr3_hdr_rgb"
        ) {
            layer_card(
                ui,
                self.settings.patch_gaia_bright_stars,
                egui::Color32::from_rgb(165, 215, 255),
                |ui| {
                    let lbl = tf1(
                        "Patch Gaia-saturated bright stars (Hipparcos +{0})",
                        self.gaia3d.hipparcos_patched_count,
                    );
                    ui.checkbox(&mut self.settings.patch_gaia_bright_stars, lbl)
                        .on_hover_text(
                            "Fills in the bright naked-eye stars (Sirius, Canopus, α Cen, Vega, Betelgeuse, Rigel, Antares, Orion's Belt, etc.) that saturate Gaia's CCDs, strictly deduplicated against Gaia DR3",
                        );
                },
            );
        }

        // 1. Roman Space Telescope (Cyan)
        layer_card(ui, self.settings.show_roman, rgb(COLOR_ROMAN), |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.settings.show_roman, "");
                ui.label(
                    egui::RichText::new(t("Roman Space Telescope [Space]"))
                        .strong()
                        .size(11.5)
                        .color(rgb(COLOR_ROMAN)),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button(t("Browse →")).clicked() {
                        self.active_tab = SidebarTab::Roman;
                    }
                });
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.settings.enable_gigapixel_dzi, t("100% Gigapixel DZI"))
                    .on_hover_text("Auto-stream STScI full-resolution DZI tiles (up to 10.5 GP) on deep zoom");
                let prev = self.settings.mask_dzi_black_border;
                ui.checkbox(&mut self.settings.mask_dzi_black_border, t("Border mask"));
                if prev != self.settings.mask_dzi_black_border {
                    self.roman.invalidate_dzi_gpu_cache();
                }
            });
        });

        // 2. Hubble & JWST Standalone Pictures (Purple / Gold)
        layer_card(ui, self.settings.show_hubble, rgb(COLOR_JWST), |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.settings.show_hubble, "");
                ui.label(
                    egui::RichText::new(t("Hubble & JWST Pictures [H]"))
                        .strong()
                        .size(11.5)
                        .color(rgb(COLOR_JWST)),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button(t("Browse →")).clicked() {
                        self.active_tab = SidebarTab::HubbleWebb;
                    }
                });
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.settings.apply_gaia_astrometry_fix, t("Gaia DR3 alignment fix"))
                    .on_hover_text("Corrects ~4.5″ pre-Gaia offset on 2014 Hubble Pillars AVM headers so HST & JWST lock within ~0.2″");
                if ui.small_button(t("Pillars [9]")).clicked() {
                    fly_target_id = Some("hst_pillars_vis");
                }
            });
        });

        // 3. Vera C. Rubin Observatory First Look (Emerald Green)
        layer_card(ui, self.settings.show_rubin, rgb(COLOR_RUBIN), |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.settings.show_rubin, "");
                ui.label(
                    egui::RichText::new(t("Vera C. Rubin First Look [U]"))
                        .strong()
                        .size(11.5)
                        .color(rgb(COLOR_RUBIN)),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new("0.2″/px")
                            .size(10.0)
                            .color(egui::Color32::from_rgb(135, 165, 160)),
                    );
                });
            });
            ui.horizontal_wrapped(|ui| {
                for (idx, field) in self.rubin_fields.iter().enumerate() {
                    ui.checkbox(&mut self.settings.rubin_visible[idx], "");
                    let tag = if let Some(hk) = field.hotkey {
                        format!("[{}] {}", hk, field.name)
                    } else {
                        field.name.to_string()
                    };
                    if ui.small_button(tag).on_hover_text(field.subtitle).clicked() {
                        self.settings.show_rubin = true;
                        self.settings.rubin_visible[idx] = true;
                        fly_showcase = Some(field.clone());
                    }
                }
            });
        });

        // 4. ESA Euclid Space Telescope ERO (Cobalt Blue)
        layer_card(ui, self.settings.show_euclid, rgb(COLOR_EUCLID), |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.settings.show_euclid, "");
                ui.label(
                    egui::RichText::new(t("ESA Euclid ERO (Optical + NIR)"))
                        .strong()
                        .size(11.5)
                        .color(rgb(COLOR_EUCLID)),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new("0.1″/px")
                            .size(10.0)
                            .color(egui::Color32::from_rgb(145, 165, 195)),
                    );
                });
            });
            ui.horizontal_wrapped(|ui| {
                for field in &self.euclid_fields {
                    let short = field.name.split(" (").next().unwrap_or(field.name);
                    if ui.small_button(short).on_hover_text(field.subtitle).clicked() {
                        self.settings.show_euclid = true;
                        fly_showcase = Some(field.clone());
                    }
                }
            });
        });

        // 5. Wide-Field Deep Ground Surveys (Silver-Blue)
        let any_ground = self.settings.show_desi_dr10 || self.settings.show_decaps_dr2;
        layer_card(ui, any_ground, rgb(COLOR_GROUND), |ui| {
            ui.label(
                egui::RichText::new(t("Deep Ground-Based Optical Overlays"))
                    .strong()
                    .size(11.0)
                    .color(rgb(COLOR_GROUND)),
            );
            ui.checkbox(
                &mut self.settings.show_desi_dr10,
                t("DESI Legacy Surveys DR10 (67% sky)"),
            )
            .on_hover_text("Ultra-deep g/r/z optical survey overlaid cleanly over your base map");
            ui.horizontal(|ui| {
                ui.checkbox(
                    &mut self.settings.show_decaps_dr2,
                    t("DECaPS DR2 (3.3B stars, S. Plane)"),
                )
                .on_hover_text("3.3 billion stars across the southern Milky Way galactic plane (0.26″/px)");
            });
        });

        // 6. NASA Chandra X-Ray Observatory RGB (Magenta-Rose)
        layer_card(ui, self.settings.show_chandra, rgb(COLOR_CHANDRA), |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.settings.show_chandra, "");
                ui.label(
                    egui::RichText::new(t("Chandra X-Ray Observatory (RGB)"))
                        .strong()
                        .size(11.5)
                        .color(rgb(COLOR_CHANDRA)),
                );
            });
            ui.horizontal_wrapped(|ui| {
                for &(name, ra, dec, fov) in &[
                    ("Cas A", 350.85, 58.815, 0.16),
                    ("Crab M1", 83.633, 22.015, 0.18),
                    ("Sgr A*", 266.417, -29.008, 0.65),
                    ("Orion M42", 83.822, -5.391, 0.45),
                ] {
                    if ui.small_button(name).clicked() {
                        self.settings.show_chandra = true;
                        fly_coords = Some((ra, dec, fov));
                    }
                }
            });
        });

        // 7. Optional Hubble All-Sky EPO Mosaic (HiPS)
        layer_card(ui, self.settings.show_hubble_epo_hips, rgb(COLOR_HUBBLE), |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.settings.show_hubble_epo_hips, "");
                ui.label(
                    egui::RichText::new(t("Hubble All-Sky EPO Mosaic (HiPS)"))
                        .strong()
                        .size(11.0)
                        .color(rgb(COLOR_HUBBLE)),
                );
            });
            if self.settings.show_hubble_epo_hips {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.settings.hubble_above_roman, t("On Top"));
                    if ui.small_button(t("All")).clicked() {
                        self.settings.hubble_visible.fill(true);
                        self.settings.hubble_include_unlisted = true;
                    }
                    if ui.small_button(t("None")).clicked() {
                        self.settings.hubble_visible.fill(false);
                        self.settings.hubble_include_unlisted = false;
                    }
                    ui.checkbox(&mut self.settings.hubble_include_unlisted, t("Other EPO"));
                });
                ui.horizontal_wrapped(|ui| {
                    for (idx, field) in self.hubble_fields.iter().enumerate() {
                        let short = field.name.split(" (").next().unwrap_or(field.name);
                        if ui.small_button(short).on_hover_text(field.subtitle).clicked() {
                            self.settings.hubble_visible[idx] = true;
                            fly_showcase = Some(field.clone());
                        }
                    }
                });
            }
        });

        // Projection & mip transition controls
        ui.add_space(2.0);
        ui.checkbox(
            &mut self.settings.hdr.mip_crossfade,
            t("Smooth mip-level cross-fade (no step pop)"),
        )
        .on_hover_text(
            "Smoothly fades finer HiPS tiles over coarser parents across zoom transitions instead of snapping abruptly",
        );
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(t("Projection:")).size(11.0));
            egui::ComboBox::from_id_salt("proj_selector")
                .width(ui.available_width() - 4.0)
                .selected_text(self.camera.projection.label())
                .show_ui(ui, |ui| {
                    for p in Projection::ALL {
                        ui.selectable_value(&mut self.camera.projection, p, p.label());
                    }
                });
        });

        if let Some(tid) = fly_target_id {
            if let Some(idx) = self.targets.iter().position(|t| t.id == tid) {
                self.fly_to_target(idx, now);
            }
        }
        if let Some(field) = fly_showcase {
            self.fly_to_showcase(&field, now);
        }
        if let Some((ra, dec, fov)) = fly_coords {
            self.animation = Some(CameraAnimation::new(&self.camera, ra, dec, fov, now, 1.1));
        }
    }

    fn draw_tab_roman(&mut self, ui: &mut egui::Ui, now: f64) {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(t("ROMAN FIRST IMAGES (DEC 2026)"))
                    .size(11.0)
                    .strong()
                    .color(rgb(COLOR_ROMAN)),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let missing_any = self
                    .targets
                    .iter()
                    .filter(|t| t.observatory == "Roman")
                    .any(|t| !self.roman.local_pyramids.contains_key(t.id));
                if missing_any && ui.small_button(t("⬇ All High-Res")).clicked() {
                    for t in &self.targets {
                        if t.observatory == "Roman" && !self.roman.local_pyramids.contains_key(t.id)
                        {
                            self.roman.start_download(t, t.default_highres_tier());
                        }
                    }
                }
            });
        });

        if let Some(err) = &self.roman.last_error {
            ui.colored_label(egui::Color32::from_rgb(255, 110, 110), err);
        }

        ui.add_space(4.0);
        let mut fly_req: Option<usize> = None;
        let mut dl_req: Option<(usize, usize)> = None;
        let mut cancel_dl_req: Option<String> = None;

        for (idx, target) in self.targets.iter().enumerate() {
            if target.observatory != "Roman" {
                continue;
            }
            let accent = rgb(target.accent_rgb);
            let is_selected = self.selected_target == Some(idx);

            let frame = egui::Frame::NONE
                .fill(if is_selected {
                    egui::Color32::from_rgb(20, 30, 46)
                } else {
                    egui::Color32::from_rgb(15, 20, 32)
                })
                .stroke(egui::Stroke::new(
                    if is_selected { 1.4_f32 } else { 1.0_f32 },
                    if is_selected {
                        accent
                    } else {
                        egui::Color32::from_rgb(34, 46, 66)
                    },
                ))
                .corner_radius(6.0)
                .inner_margin(8.0);

            frame.show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.settings.target_visible[idx], "");
                    let title_str = if let Some(hk) = target.hotkey {
                        format!("[{}] {}", hk, target.name)
                    } else {
                        target.name.to_string()
                    };
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new(title_str).strong().color(accent))
                                .frame(false),
                        )
                        .on_hover_text(format!("{}\nFilters: {}", target.description, target.filters))
                        .clicked()
                    {
                        fly_req = Some(idx);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button(t("Fly To")).clicked() {
                            fly_req = Some(idx);
                        }
                    });
                });

                ui.label(
                    egui::RichText::new(format!(
                        "{} • {} • {}",
                        target.subtitle, target.constellation, target.distance
                    ))
                    .size(10.5)
                    .color(egui::Color32::from_rgb(160, 175, 198)),
                );

                ui.add_space(3.0);
                Self::draw_target_download_row(
                    &self.roman,
                    ui,
                    idx,
                    target,
                    &mut dl_req,
                    &mut cancel_dl_req,
                );
            });
            ui.add_space(4.0);
        }

        if let Some(idx) = fly_req {
            self.fly_to_target(idx, now);
        }
        if let Some((t_idx, tier_idx)) = dl_req {
            let target = self.targets[t_idx].clone();
            let tier = target.jpeg_tiers[tier_idx].clone();
            self.settings.target_visible[t_idx] = true;
            self.settings.show_roman = true;
            self.roman.start_download(&target, &tier);
        }
        if let Some(tid) = cancel_dl_req {
            self.roman.cancel_download(&tid);
        }
    }

    fn draw_tab_hubble_webb(&mut self, ui: &mut egui::Ui, now: f64) {
        let pillars_indices: Vec<usize> = self
            .targets
            .iter()
            .enumerate()
            .filter(|(_, t)| is_pillars_target_id(t.id))
            .map(|(i, _)| i)
            .collect();

        // Filter pills row
        ui.horizontal_wrapped(|ui| {
            let pills = [
                (PictureFilter::All, t("All")),
                (PictureFilter::Pillars, t("Pillars (5)")),
                (PictureFilter::Jwst, "JWST"),
                (PictureFilter::Hubble, t("Hubble")),
                (PictureFilter::Local, t("Downloaded")),
            ];
            for (f, lbl) in pills {
                if ui.selectable_label(self.pic_filter == f, lbl).clicked() {
                    self.pic_filter = f;
                }
            }
        });

        ui.horizontal(|ui| {
            ui.checkbox(&mut self.settings.apply_gaia_astrometry_fix, t("Gaia DR3 fix"))
                .on_hover_text("Toggle Gaia DR3 astrometry correction (~4.5″ on 2014 Hubble Pillars)");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let missing_pillars = pillars_indices
                    .iter()
                    .any(|&i| !self.roman.local_pyramids.contains_key(self.targets[i].id));
                if missing_pillars && ui.small_button(t("⬇ All 5 Pillars")).clicked() {
                    for &i in &pillars_indices {
                        let t = &self.targets[i];
                        if !self.roman.local_pyramids.contains_key(t.id) {
                            self.roman.start_download(t, t.default_highres_tier());
                        }
                    }
                }
            });
        });

        if let Some(err) = &self.roman.last_error {
            ui.colored_label(egui::Color32::from_rgb(255, 110, 110), err);
        }
        ui.add_space(3.0);

        let top_pillars_idx = self
            .settings
            .layer_order
            .iter()
            .rev()
            .copied()
            .find(|&i| {
                pillars_indices.contains(&i)
                    && self.settings.target_visible.get(i).copied().unwrap_or(false)
            });

        let mut fly_req: Option<usize> = None;
        let mut dl_req: Option<(usize, usize)> = None;
        let mut cancel_dl_req: Option<String> = None;
        let mut bring_top_req: Option<usize> = None;
        let mut only_pillars_req: Option<usize> = None;

        for (idx, target) in self.targets.iter().enumerate() {
            if target.observatory == "Roman" {
                continue;
            }
            let is_pillar = is_pillars_target_id(target.id);
            let is_local = self.roman.local_pyramids.contains_key(target.id);
            let matches = match self.pic_filter {
                PictureFilter::All => true,
                PictureFilter::Pillars => is_pillar,
                PictureFilter::Jwst => target.observatory == "JWST",
                PictureFilter::Hubble => target.observatory == "Hubble",
                PictureFilter::Local => is_local,
            };
            if !matches {
                continue;
            }

            let accent = rgb(target.accent_rgb);
            let is_top = is_pillar && top_pillars_idx == Some(idx);
            let is_selected = self.selected_target == Some(idx);

            let frame = egui::Frame::NONE
                .fill(if is_top || is_selected {
                    egui::Color32::from_rgb(22, 24, 38)
                } else {
                    egui::Color32::from_rgb(15, 18, 29)
                })
                .stroke(egui::Stroke::new(
                    if is_top || is_selected { 1.3_f32 } else { 0.9_f32 },
                    if is_top || is_selected {
                        accent
                    } else {
                        egui::Color32::from_rgb(38, 42, 62)
                    },
                ))
                .corner_radius(6.0)
                .inner_margin(7.0);

            frame.show(ui, |ui| {
                row_from_right(ui, |ui| {
                    if is_pillar {
                        if ui
                            .small_button(t("Only"))
                            .on_hover_text("Show ONLY this Pillars view & fly to it")
                            .clicked()
                        {
                            only_pillars_req = Some(idx);
                        }
                    } else if ui.small_button(t("Fly")).clicked() {
                        fly_req = Some(idx);
                    }
                    if is_top {
                        ui.label(
                            egui::RichText::new(t("TOP"))
                                .size(9.5)
                                .strong()
                                .color(egui::Color32::from_rgb(120, 240, 175)),
                        );
                    } else if ui
                        .small_button("⬆")
                        .on_hover_text("Bring this picture to the top of overlapping layers")
                        .clicked()
                    {
                        bring_top_req = Some(idx);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        if ui.checkbox(&mut self.settings.target_visible[idx], "").changed()
                            && self.settings.target_visible[idx]
                        {
                            self.settings.show_hubble = true;
                        }
                        let badge = if target.observatory == "JWST" { "JWST" } else { "HST" };
                        let title = format!("[{}] {}", badge, target.name);
                        let text = egui::RichText::new(&title).size(11.2).strong().color(accent);
                        if ui
                            .add(egui::Button::new(text).frame(false).truncate())
                            .on_hover_text(format!(
                                "{}\n{}\nFilters: {}",
                                title, target.description, target.filters
                            ))
                            .clicked()
                        {
                            fly_req = Some(idx);
                        }
                    });
                });

                ui.label(
                    egui::RichText::new(target.subtitle)
                        .size(10.0)
                        .color(egui::Color32::from_rgb(155, 168, 194)),
                );
                Self::draw_target_download_row(
                    &self.roman,
                    ui,
                    idx,
                    target,
                    &mut dl_req,
                    &mut cancel_dl_req,
                );
            });
            ui.add_space(3.0);
        }

        if let Some(idx) = only_pillars_req {
            for &p_idx in &pillars_indices {
                self.settings.target_visible[p_idx] = p_idx == idx;
            }
            self.settings.show_hubble = true;
            self.settings.show_hubble_epo_hips = false;
            self.fly_to_target(idx, now);
        }
        if let Some(idx) = bring_top_req {
            self.settings.target_visible[idx] = true;
            self.settings.show_hubble = true;
            self.settings.bring_to_front(idx);
        }
        if let Some(idx) = fly_req {
            self.fly_to_target(idx, now);
        }
        if let Some((t_idx, tier_idx)) = dl_req {
            let target = self.targets[t_idx].clone();
            let tier = target.jpeg_tiers[tier_idx].clone();
            self.settings.target_visible[t_idx] = true;
            self.settings.show_hubble = true;
            self.roman.start_download(&target, &tier);
        }
        if let Some(tid) = cancel_dl_req {
            self.roman.cancel_download(&tid);
        }
    }

    fn draw_target_download_row(
        roman: &RomanTileManager,
        ui: &mut egui::Ui,
        idx: usize,
        target: &RomanTarget,
        dl_req: &mut Option<(usize, usize)>,
        cancel_dl_req: &mut Option<String>,
    ) {
        if let Some(prog) = roman.active_downloads.get(target.id) {
            let dl = prog.downloaded.load(Ordering::Relaxed);
            let tot = prog.total.load(Ordering::Relaxed).max(1);
            let frac = (dl as f32 / tot as f32).clamp(0.0, 1.0);
            let label = match prog.stage {
                DownloadStage::Downloading => tf2(
                    "Downloading… {0}/{1} MB",
                    format!("{:.1}", dl as f64 / 1_048_576.0),
                    format!("{:.1}", tot as f64 / 1_048_576.0),
                ),
                DownloadStage::BuildingPyramid => t("Building mip pyramid…").to_string(),
            };
            row_from_right(ui, |ui| {
                if ui.small_button("×").on_hover_text(t("Cancel download")).clicked() {
                    *cancel_dl_req = Some(target.id.to_string());
                }
                ui.add(egui::ProgressBar::new(frac).text(label));
            });
        } else if let Some(meta) = roman.local_pyramids.get(target.id) {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "✔ {}×{} ({})",
                        meta.width, meta.height, meta.tier_id
                    ))
                    .size(10.0)
                    .color(egui::Color32::from_rgb(115, 235, 165)),
                );
                // Offer highest tier upgrade if not already on it
                let top_idx = target.jpeg_tiers.len().saturating_sub(1);
                let top_tier = &target.jpeg_tiers[top_idx];
                if meta.tier_id != top_tier.id && top_tier.width > meta.width {
                    if ui
                        .small_button(tf1("⬆ Full {0}MB", format!("{:.0}", top_tier.size_mb)))
                        .on_hover_text(format!(
                            "Upgrade to {} ({}×{})",
                            top_tier.label, top_tier.width, top_tier.height
                        ))
                        .clicked()
                    {
                        *dl_req = Some((idx, top_idx));
                    }
                }
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                let def_idx = if target.jpeg_tiers.len() > 1 { 1 } else { 0 };
                let hr = &target.jpeg_tiers[def_idx];
                if ui
                    .small_button(format!("⬇ {} ({:.1}MB)", hr.label, hr.size_mb))
                    .clicked()
                {
                    *dl_req = Some((idx, def_idx));
                }
                if target.jpeg_tiers.len() > 1 {
                    let pv = &target.jpeg_tiers[0];
                    if ui
                        .small_button(tf1("⬇ Fast ({0}MB)", format!("{:.1}", pv.size_mb)))
                        .clicked()
                    {
                        *dl_req = Some((idx, 0));
                    }
                }
            });
        }
    }

    fn draw_tab_explore(&mut self, ui: &mut egui::Ui, now: f64) {
        // --- Go To Sky Coordinates ---
        ui.label(
            egui::RichText::new(t("GO TO SKY COORDINATES (ICRS)"))
                .size(11.0)
                .strong()
                .color(egui::Color32::from_rgb(175, 198, 225)),
        );
        ui.horizontal(|ui| {
            ui.label("RA:");
            ui.add(
                egui::TextEdit::singleline(&mut self.goto_ra_str)
                    .hint_text("05:35:22 / 83.8")
                    .desired_width(94.0),
            );
            ui.label("Dec:");
            ui.add(
                egui::TextEdit::singleline(&mut self.goto_dec_str)
                    .hint_text("-05:24 / -5.4")
                    .desired_width(90.0),
            );
            if ui.button(t("Go")).clicked() {
                match (
                    parse_ra_input(&self.goto_ra_str),
                    parse_dec_input(&self.goto_dec_str),
                ) {
                    (Some(ra), Some(dec)) => {
                        self.goto_error = None;
                        self.animation = Some(CameraAnimation::new(
                            &self.camera,
                            ra,
                            dec,
                            self.camera.fov_deg.min(3.0),
                            now,
                            1.0,
                        ));
                    }
                    _ => self.goto_error = Some(t("Invalid RA/Dec format").to_string()),
                }
            }
        });
        if let Some(err) = &self.goto_error {
            ui.colored_label(egui::Color32::from_rgb(255, 130, 130), err);
        }

        ui.add_space(4.0);
        row_from_right(ui, |ui| {
            let apply = ui.button(t("Apply")).clicked();
            ui.add(
                egui::TextEdit::singleline(&mut self.paste_view_str)
                    .hint_text(t("Paste viewport string (ra=... fov=...)"))
                    .desired_width(f32::INFINITY),
            );
            if apply {
                let s = self.paste_view_str.clone();
                if self.apply_viewport_config(&s) {
                    self.goto_error = None;
                    self.toast_msg = Some((t("Applied viewport config").to_string(), now + 2.0));
                } else {
                    self.goto_error = Some(t("No valid ra/dec/fov keys found").to_string());
                }
            }
        });

        ui.add_space(6.0);
        ui.separator();
        ui.add_space(4.0);

        // --- Landmarks Search & Jump List ---
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(t("LANDMARKS"))
                    .size(11.0)
                    .strong()
                    .color(egui::Color32::from_rgb(255, 195, 225)),
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.landmark_search)
                    .hint_text(t("Filter landmarks…"))
                    .desired_width(ui.available_width() - 4.0),
            );
        });
        ui.add_space(3.0);

        let q = self.landmark_search.trim().to_ascii_lowercase();
        let mut lm_fly_req: Option<usize> = None;

        if !q.is_empty() {
            for (idx, lm) in self.landmarks.iter().enumerate() {
                if lm.name.to_ascii_lowercase().contains(&q)
                    || lm.note.to_ascii_lowercase().contains(&q)
                {
                    let btn = ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(format!("{} {}", lm.kind.glyph(), lm.name))
                                    .size(11.0)
                                    .color(lm.kind.color()),
                            )
                            .frame(false),
                        )
                        .on_hover_text(lm.note);
                    if btn.clicked() {
                        lm_fly_req = Some(idx);
                    }
                }
            }
        } else {
            let selected_id = self.selected_target.map(|i| self.targets[i].id);
            let selected_name = self
                .selected_target
                .map(|i| self.targets[i].name)
                .unwrap_or_else(|| t("Selected Field"));

            egui::CollapsingHeader::new(
                egui::RichText::new(tf1("IN FIELD: {0}", selected_name))
                    .size(10.5)
                    .strong()
                    .color(egui::Color32::from_rgb(255, 190, 225)),
            )
            .id_salt("landmarks_in_field")
            .default_open(true)
            .show(ui, |ui| {
                let mut any = false;
                for (idx, lm) in self.landmarks.iter().enumerate() {
                    if lm.roman_target == selected_id && selected_id.is_some() {
                        any = true;
                        let btn = ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(format!("{} {}", lm.kind.glyph(), lm.name))
                                        .size(11.0)
                                        .color(lm.kind.color()),
                                )
                                .frame(false),
                            )
                            .on_hover_text(lm.note);
                        if btn.clicked() {
                            lm_fly_req = Some(idx);
                        }
                    }
                }
                if !any {
                    ui.label(
                        egui::RichText::new(t("Select a Roman field (1–6) to see its interior landmarks."))
                            .size(10.0)
                            .color(egui::Color32::from_rgb(130, 145, 170)),
                    );
                }
            });

            egui::CollapsingHeader::new(
                egui::RichText::new(t("ALL-SKY HIGHLIGHTS"))
                    .size(10.5)
                    .strong()
                    .color(egui::Color32::from_rgb(255, 205, 125)),
            )
            .id_salt("landmarks_all_sky")
            .default_open(true)
            .show(ui, |ui| {
                for (idx, lm) in self.landmarks.iter().enumerate() {
                    if lm.roman_target.is_none() {
                        let btn = ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(format!("{} {}", lm.kind.glyph(), lm.name))
                                        .size(11.0)
                                        .color(lm.kind.color()),
                                )
                                .frame(false),
                            )
                            .on_hover_text(lm.note);
                        if btn.clicked() {
                            lm_fly_req = Some(idx);
                        }
                    }
                }
            });
        }

        if let Some(lm_idx) = lm_fly_req {
            self.fly_to_landmark(lm_idx, now);
        }

        ui.add_space(8.0);
        ui.separator();
        ui.label(
            egui::RichText::new(t(
                "Keys: Drag pan • Scroll zoom • Shift+Drag roll • 1–6 Roman • 7–8 Rubin • 9 Pillars • 0 Full Sky • Space/U/H toggle • S split • C copy view • Tab panel",
            ))
            .size(10.0)
            .color(egui::Color32::from_rgb(125, 140, 165)),
        );
    }

    fn draw_network_diagnostics_window(&mut self, ctx: &egui::Context, now: f64) {
        if !self.network_panel_open {
            return;
        }
        let mut open = self.network_panel_open;
        let mut do_retry = false;
        let mut do_retry_404 = false;
        let mut do_cancel_all_dl = false;
        let mut do_clear_log = false;
        let mut do_toggle_offline = false;
        let mut cancel_dl_id: Option<String> = None;

        egui::Window::new(t("🌐 Network Diagnostics & Retry"))
            .id(egui::Id::new("network_diagnostics_window"))
            .open(&mut open)
            .resizable(true)
            .default_width(470.0)
            .default_height(360.0)
            .show(ctx, |ui| {
                // Top quick-action bar
                ui.horizontal_wrapped(|ui| {
                    let off_lbl = if self.offline_mode {
                        t("▶ Resume All Downloads (Offline)")
                    } else {
                        t("⏸ Pause All Downloads (Offline Mode)")
                    };
                    if ui
                        .button(egui::RichText::new(off_lbl).color(if self.offline_mode {
                            egui::Color32::from_rgb(255, 198, 102)
                        } else {
                            egui::Color32::from_rgb(200, 220, 240)
                        }))
                        .on_hover_text("Pause all network fetches across 2D HiPS, DZI, and 3D Gaia to test offline/unloaded behavior while keeping disk cache active")
                        .clicked()
                    {
                        do_toggle_offline = true;
                    }
                    if ui
                        .button(t("↻ Retry & Reset Connections"))
                        .on_hover_text(
                            "Flush stale queues, rebuild HTTP connection pools (drops dead sockets), and retry all visible tiles immediately",
                        )
                        .clicked()
                    {
                        do_retry = true;
                    }
                    if ui
                        .button(t("Clear 404 Cache"))
                        .on_hover_text("Re-probe sparse Rubin/Hubble HiPS tiles that returned 404")
                        .clicked()
                    {
                        do_retry_404 = true;
                    }
                    if !self.roman.active_downloads.is_empty()
                        && ui.button(t("× Cancel JPEG Downloads")).clicked()
                    {
                        do_cancel_all_dl = true;
                    }
                    if ui.small_button(t("Clear Log")).clicked() {
                        do_clear_log = true;
                    }
                });

                ui.add_space(6.0);
                ui.separator();

                // HiPS Streamer status
                ui.label(
                    egui::RichText::new("ALL-SKY & RUBIN/HUBBLE HiPS STREAMER")
                        .size(10.5)
                        .strong()
                        .color(egui::Color32::from_rgb(110, 220, 255)),
                );
                let hips_mb = self.hips.cached_gpu_bytes() as f64 / (1024.0 * 1024.0);
                ui.label(
                    egui::RichText::new(format!(
                        "Active workers: {}/8  |  Queued: {}/160  |  Failed cooldown: {}",
                        self.hips.active_worker_count,
                        self.hips.queued_count,
                        self.hips.failed_count(),
                    ))
                    .monospace()
                    .size(11.0),
                );
                ui.label(
                    egui::RichText::new(format!(
                        "Net OK: {}  |  Disk hits: {}  |  404 empty: {}  |  Errors: {}  |  GPU: {} tiles ({:.0} MB)",
                        self.hips.total_net_ok,
                        self.hips.total_disk_hits,
                        self.hips.empty_404_count(),
                        self.hips.total_errors,
                        self.hips.cached_gpu_count(),
                        hips_mb,
                    ))
                    .monospace()
                    .size(10.5)
                    .color(egui::Color32::from_rgb(165, 180, 205)),
                );

                ui.add_space(6.0);

                // Roman / Hubble / JWST Tile & DZI Streamer status
                ui.label(
                    egui::RichText::new("ROMAN / HUBBLE / JWST TILE & DZI STREAMER")
                        .size(10.5)
                        .strong()
                        .color(egui::Color32::from_rgb(255, 198, 110)),
                );
                let roman_mb = self.roman.cached_gpu_bytes() as f64 / (1024.0 * 1024.0);
                ui.label(
                    egui::RichText::new(format!(
                        "Active workers: {}/8  |  Queued: {}/192  |  DZI in flight: {}  |  Failed: {}",
                        self.roman.active_worker_count,
                        self.roman.queued_count,
                        self.roman.dzi_in_flight,
                        self.roman.failed_count(),
                    ))
                    .monospace()
                    .size(11.0),
                );
                ui.label(
                    egui::RichText::new(format!(
                        "DZI Net OK: {}  |  Disk hits: {}  |  Errors: {}  |  GPU: {} tiles ({:.0} MB)",
                        self.roman.total_dzi_net_ok,
                        self.roman.total_disk_hits,
                        self.roman.total_errors,
                        self.roman.cached_gpu_count(),
                        roman_mb,
                    ))
                    .monospace()
                    .size(10.5)
                    .color(egui::Color32::from_rgb(165, 180, 205)),
                );

                // Active full-JPEG downloads
                if !self.roman.active_downloads.is_empty() {
                    ui.add_space(6.0);
                    ui.separator();
                    ui.label(
                        egui::RichText::new("ACTIVE HIGH-RES JPEG DOWNLOADS")
                            .size(10.5)
                            .strong()
                            .color(egui::Color32::from_rgb(115, 240, 175)),
                    );
                    for (tid, prog) in &self.roman.active_downloads {
                        let dl = prog.downloaded.load(Ordering::Relaxed);
                        let tot = prog.total.load(Ordering::Relaxed).max(1);
                        let secs = prog.started_at.elapsed().as_secs_f64().max(0.1);
                        let mb_s = (dl as f64 / 1_048_576.0) / secs;
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "{}: {:.1}/{:.1} MB ({:.1} MB/s, {:.0}s)",
                                    tid,
                                    dl as f64 / 1_048_576.0,
                                    tot as f64 / 1_048_576.0,
                                    mb_s,
                                    secs
                                ))
                                .monospace()
                                .size(10.5),
                            );
                            if ui.small_button(t("× Cancel")).clicked() {
                                cancel_dl_id = Some(tid.clone());
                            }
                        });
                    }
                }

                ui.add_space(6.0);
                ui.separator();

                // Recent errors / timeouts ring buffer
                let total_recent =
                    self.hips.recent_errors.len() + self.roman.recent_errors.len();
                ui.label(
                    egui::RichText::new(format!("RECENT NETWORK ERRORS & TIMEOUTS ({})", total_recent))
                        .size(10.5)
                        .strong()
                        .color(if total_recent > 0 {
                            egui::Color32::from_rgb(255, 145, 120)
                        } else {
                            egui::Color32::from_rgb(130, 185, 150)
                        }),
                );

                egui::ScrollArea::vertical()
                    .max_height(145.0)
                    .show(ui, |ui| {
                        if total_recent == 0 {
                            ui.label(
                                egui::RichText::new(t("No network errors recorded — all transfers healthy."))
                                    .size(10.5)
                                    .color(egui::Color32::from_rgb(125, 185, 145)),
                            );
                        } else {
                            let mut combined: Vec<(f32, &str, &str)> = Vec::new();
                            for e in &self.hips.recent_errors {
                                combined.push((e.elapsed_secs, e.source.as_str(), e.message.as_str()));
                            }
                            for e in &self.roman.recent_errors {
                                combined.push((e.elapsed_secs, e.source.as_str(), e.message.as_str()));
                            }
                            combined.sort_by(|a, b| {
                                b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal)
                            });
                            for (t, src, msg) in combined.into_iter().take(24) {
                                ui.label(
                                    egui::RichText::new(format!("[{:6.1}s] {} — {}", t, src, msg))
                                        .monospace()
                                        .size(10.0)
                                        .color(egui::Color32::from_rgb(255, 165, 145)),
                                );
                            }
                        }
                    });
            });

        self.network_panel_open = open;
        if do_toggle_offline {
            self.set_offline_mode(!self.offline_mode, now);
        }
        if do_retry {
            self.reset_all_network(false, now);
        }
        if do_retry_404 {
            self.reset_all_network(true, now);
        }
        if do_cancel_all_dl {
            self.roman.cancel_all_downloads();
        }
        if let Some(tid) = cancel_dl_id {
            self.roman.cancel_download(&tid);
        }
        if do_clear_log {
            self.hips.clear_error_log();
            self.roman.clear_error_log();
        }
    }
}

impl eframe::App for StarMapApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.frame_idx += 1;
        let now = ctx.input(|i| i.time);
        let frame_now = std::time::Instant::now();
        let mut recorded_dt_ms: Option<f32> = None;
        if let Some(prev) = self.last_frame_instant {
            let dt = frame_now.duration_since(prev).as_secs_f64();
            self.gaia3d.motion_blur_throttle.record_frame(dt, self.gaia3d.settings.fps_cap());
            let max_dt = if self.was_active_frame { 5.0 } else { 0.5 };
            if dt > 1e-4 && dt < max_dt {
                recorded_dt_ms = Some((dt * 1000.0) as f32);
            }
        }
        self.last_frame_instant = Some(frame_now);

        // Sync live HDR tone-mapping parameters & poll background HiPS & Roman tile uploads
        self.hips.set_hdr_settings(self.settings.hdr);
        let hips_updated = self.hips.poll_uploads(ctx, self.frame_idx);
        let roman_updated = self.roman.poll_uploads(ctx, self.frame_idx);
        let gaia3d_updated = self.gaia3d.poll_background(now);

        // Advance camera animation if active
        let animating_2d = if let Some(anim) = &self.animation {
            let still = anim.apply(&mut self.camera, now);
            if !still {
                self.animation = None;
            }
            still
        } else {
            false
        };
        let animating_3d = if let Some(anim) = &self.gaia3d.animation {
            let still = anim.apply(&mut self.gaia3d.camera, now);
            if !still {
                self.gaia3d.animation = None;
            }
            still
        } else {
            false
        };
        let animating = animating_2d || animating_3d;

        self.handle_hotkeys(ctx, now);

        // Bottom observatory telemetry bar
        let mut trigger_copy_view = false;
        egui::TopBottomPanel::bottom("telemetry_bar")
            .exact_height(26.0)
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    if ui
                        .small_button(if self.sidebar_open { t("◀ Panel") } else { t("▶ Panel") })
                        .clicked()
                    {
                        self.sidebar_open = !self.sidebar_open;
                    }
                    if let Some(new_lang) = i18n::language_selector(ui) {
                        i18n::save_desktop(&self.data_root, new_lang);
                    }
                    let mode_btn = if self.view_mode == ViewMode::Gaia3D {
                        t("🌌 2D Sky [V]")
                    } else {
                        t("★ 3D Gaia [V]")
                    };
                    if ui
                        .small_button(mode_btn)
                        .on_hover_text(t("Toggle between 2D Sky Map and 3D Gaia Star Map [V]"))
                        .clicked()
                    {
                        match self.view_mode {
                            ViewMode::Sky2D => self.enter_3d_mode(),
                            ViewMode::Gaia3D => self.view_mode = ViewMode::Sky2D,
                        }
                    }

                    if self.view_mode == ViewMode::Gaia3D {
                        let clicks = gaia3d_ui::status_bar(
                            ui,
                            &mut self.gaia3d,
                            self.offline_mode,
                            &mut self.toast_msg,
                            now,
                        );
                        trigger_copy_view |= clicks.copy_view;
                        if clicks.perfect_view {
                            self.start_perfect_view(ctx);
                        }
                        if clicks.toggle_offline {
                            self.set_offline_mode(!self.offline_mode, now);
                        }
                        return;
                    }

                    if ui
                        .small_button(t("Copy View [C]"))
                        .on_hover_text(t("Copy current RA, Dec, FOV, survey, and overlay settings to clipboard"))
                        .clicked()
                    {
                        trigger_copy_view = true;
                    }
                    ui.separator();

                    if let Some((msg, until)) = &self.toast_msg {
                        if now < *until {
                            ui.label(
                                egui::RichText::new(msg)
                                    .strong()
                                    .size(11.0)
                                    .color(egui::Color32::from_rgb(115, 245, 175)),
                            );
                            ui.separator();
                        }
                    }

                    let (ra, dec) = self
                        .cursor_radec
                        .unwrap_or((self.camera.ra_deg, self.camera.dec_deg));
                    ui.label(
                        egui::RichText::new(format!(
                            "ICRS  RA {}  |  Dec {}",
                            format_ra_hms(ra),
                            format_dec_dms(dec)
                        ))
                        .monospace()
                        .size(11.5)
                        .color(egui::Color32::from_rgb(190, 225, 255)),
                    );
                    ui.separator();

                    ui.label(
                        egui::RichText::new(format!("FOV {}", format_angle(self.camera.fov_deg)))
                            .monospace()
                            .size(11.5),
                    );
                    ui.separator();

                    let mut layer_badges: Vec<String> = Vec::new();
                    if let Some(lbl) = &self.last_stats.active_wcs_label {
                        layer_badges.push(lbl.clone());
                    }
                    if let Some(r_ord) = self.last_stats.rubin_order {
                        layer_badges.push(format!("RUBIN N{}/12", r_ord));
                    }
                    if let Some(e_ord) = self.last_stats.euclid_order {
                        layer_badges.push(format!("EUCLID N{}/12", e_ord));
                    }
                    if let Some(c_ord) = self.last_stats.chandra_order {
                        layer_badges.push(format!("CHANDRA N{}/11", c_ord));
                    }
                    if let Some(d_ord) = self.last_stats.desi_order {
                        layer_badges.push(format!("DESI N{}/11", d_ord));
                    }
                    if let Some(dc_ord) = self.last_stats.decaps_order {
                        layer_badges.push(format!("DECaPS N{}/11", dc_ord));
                    }
                    if let Some(h_ord) = self.last_stats.hubble_order {
                        layer_badges.push(format!("EPO HiPS N{}/14", h_ord));
                    }
                    if layer_badges.is_empty() {
                        layer_badges.push(t(self.surveys[self.active_survey].name).to_string());
                    }
                    let mode_text = format!(
                        "{} • {:.2}″/px",
                        layer_badges.join(" + "),
                        self.last_stats.screen_arcsec_per_phys_px
                    );
                    let mode_col = if let Some(lbl) = &self.last_stats.active_wcs_label {
                        if lbl.starts_with("JWST") {
                            rgb(COLOR_JWST)
                        } else if lbl.starts_with("HUBBLE") {
                            rgb(COLOR_HUBBLE)
                        } else {
                            rgb(COLOR_ROMAN)
                        }
                    } else if self.last_stats.chandra_order.is_some() {
                        rgb(COLOR_CHANDRA)
                    } else if self.last_stats.euclid_order.is_some() {
                        rgb(COLOR_EUCLID)
                    } else if self.last_stats.rubin_order.is_some() {
                        rgb(COLOR_RUBIN)
                    } else if self.last_stats.hubble_order.is_some() {
                        rgb(COLOR_HUBBLE)
                    } else {
                        egui::Color32::from_rgb(215, 200, 175)
                    };
                    ui.label(egui::RichText::new(mode_text).strong().size(11.0).color(mode_col));

                    let mut trigger_quick_retry = false;
                    let mut trigger_toggle_offline = false;
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (off_txt, off_col) = if self.offline_mode {
                            (t("⏸ OFFLINE"), egui::Color32::from_rgb(255, 198, 102))
                        } else {
                            (t("⏸ Pause Net"), egui::Color32::from_rgb(165, 185, 210))
                        };
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(off_txt)
                                        .monospace()
                                        .size(10.5)
                                        .color(off_col),
                                )
                                .selected(self.offline_mode),
                            )
                            .on_hover_text(t("Pause or resume ALL network downloads across 2D & 3D (offline test mode — disk cache still loads)"))
                            .clicked()
                        {
                            trigger_toggle_offline = true;
                        }

                        let active_w =
                            self.hips.active_worker_count + self.roman.active_worker_count;
                        let queued_w = self.hips.queued_count + self.roman.queued_count;
                        let err_count = self.hips.total_errors + self.roman.total_errors;

                        if (active_w + queued_w > 0 || err_count > 0)
                            && ui
                                .small_button("↻")
                                .on_hover_text(t("Reset connections & retry stalled tiles now"))
                                .clicked()
                        {
                            trigger_quick_retry = true;
                        }

                        let (net_text, net_col) = if active_w + queued_w > 0 {
                            (
                                format!("🌐 Net: {} act / {} q", active_w, queued_w),
                                if err_count > 0 {
                                    egui::Color32::from_rgb(255, 185, 95)
                                } else {
                                    egui::Color32::from_rgb(120, 220, 255)
                                },
                            )
                        } else if err_count > 0 {
                            (
                                format!("⚠ Net ({} err)", err_count),
                                egui::Color32::from_rgb(255, 145, 115),
                            )
                        } else {
                            (
                                t("🌐 Net OK").to_string(),
                                egui::Color32::from_rgb(120, 205, 155),
                            )
                        };
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(net_text)
                                        .monospace()
                                        .size(10.5)
                                        .color(net_col),
                                )
                                .frame(true),
                            )
                            .on_hover_text(t("Open Network Diagnostics & Retry window"))
                            .clicked()
                        {
                            self.network_panel_open = !self.network_panel_open;
                        }

                        let total_tiles =
                            self.hips.cached_gpu_count() + self.roman.cached_gpu_count();
                        let vram_mb = (self.hips.cached_gpu_bytes()
                            + self.roman.cached_gpu_bytes()) as f64
                            / (1024.0 * 1024.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "HiPS N{} • VRAM {:.0} MB ({} tiles)",
                                self.last_stats.hips_order, vram_mb, total_tiles
                            ))
                            .monospace()
                            .size(10.5)
                            .color(egui::Color32::from_rgb(140, 155, 180)),
                        );
                    });
                    if trigger_toggle_offline {
                        self.set_offline_mode(!self.offline_mode, now);
                    }
                    if trigger_quick_retry {
                        self.reset_all_network(false, now);
                    }
                });
            });

        if trigger_copy_view {
            self.copy_viewport_to_clipboard(ctx, now);
        }

        self.draw_network_diagnostics_window(ctx, now);
        if let Some(text) = self.gaia3d.all_stars.show(ctx, &self.data_root, &self.gaia3d.dr4.source, self.offline_mode) {
            self.toast_msg = Some((text, now + 20.0));
            self.gaia3d.use_all_stars();
        }

        if self.sidebar_open {
            self.draw_sidebar(ctx, now);
        }

        // Main interactive sky canvas (2D Sky Map OR 3D Gaia Star Map)
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                let rect = ui.available_rect_before_wrap();
                self.last_viewport_size = rect.size();

                if self.view_mode == ViewMode::Gaia3D {
                    self.gaia3d.ensure_default_loaded();
                    gaia3d_ui::map(ui, &mut self.gaia3d, now);
                    return;
                }

                let ppp = ctx.pixels_per_point();
                let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
                let view = self.camera.build_view(rect, ppp);

                // Track cursor celestial coordinates
                if let Some(hover) = response.hover_pos() {
                    self.cursor_radec = view
                        .unproject(hover.x as f64, hover.y as f64)
                        .map(vec_to_radec_deg);
                }

                // Handle Split-Screen Divider Dragging
                let split_x =
                    rect.left() + rect.width() * self.settings.split_fraction.clamp(0.02, 0.98);
                if self.settings.split_compare && self.settings.any_overlay_enabled() {
                    if let Some(pos) = response.interact_pointer_pos() {
                        if response.drag_started() && (pos.x - split_x).abs() < 18.0 {
                            self.dragging_split = true;
                        }
                    }
                    if self.dragging_split {
                        if let Some(pos) = response.interact_pointer_pos() {
                            self.settings.split_fraction =
                                ((pos.x - rect.left()) / rect.width()).clamp(0.03, 0.97);
                        }
                        if !response.dragged() {
                            self.dragging_split = false;
                        }
                    }
                } else {
                    self.dragging_split = false;
                }

                // Pan / Roll drag on sky canvas
                if response.dragged() && !self.dragging_split {
                    self.animation = None;
                    let delta = response.drag_delta();
                    let shift = ctx.input(|i| i.modifiers.shift);
                    if shift {
                        self.camera.roll_deg = (self.camera.roll_deg + delta.x as f64 * 0.25) % 360.0;
                    } else if delta.length_sq() > 0.0 {
                        self.camera
                            .pan_by_pixels(delta.x as f64, delta.y as f64, rect);
                    }
                }

                // Cursor-anchored smooth exponential mouse wheel zoom (or trackpad pinch)
                if response.hovered() {
                    let (scroll_y, zoom_delta, pointer_pos) = ctx.input(|i| {
                        (
                            i.smooth_scroll_delta.y,
                            i.zoom_delta(),
                            i.pointer.hover_pos(),
                        )
                    });
                    if scroll_y.abs() > 0.01 {
                        self.animation = None;
                        let factor = (-scroll_y as f64 * 0.0022).exp();
                        let p = pointer_pos.unwrap_or(rect.center());
                        self.camera
                            .zoom_at_pixel(factor, p.x as f64, p.y as f64, rect);
                    }
                    if (zoom_delta - 1.0).abs() > 0.001 {
                        self.animation = None;
                        let factor = 1.0 / (zoom_delta as f64);
                        let p = pointer_pos.unwrap_or(rect.center());
                        self.camera
                            .zoom_at_pixel(factor, p.x as f64, p.y as f64, rect);
                    }
                }

                // Double-click to zoom in smoothly toward clicked star
                if response.double_clicked() {
                    if let Some(pos) = response.interact_pointer_pos() {
                        if let Some(sky) = view.unproject(pos.x as f64, pos.y as f64) {
                            let (ra, dec) = vec_to_radec_deg(sky);
                            self.animation = Some(CameraAnimation::new(
                                &self.camera,
                                ra,
                                dec,
                                (self.camera.fov_deg * 0.35).max(SkyCamera::MIN_FOV_DEG),
                                now,
                                0.55,
                            ));
                        }
                    }
                }

                // Rebuild view after input updates for crisp 0-latency rendering
                let render_view = self.camera.build_view(rect, ppp);
                let survey = &self.surveys[self.active_survey];
                let painter = ui.painter();

                let extra_overlays = ExtraHipsOverlays {
                    euclid: &self.euclid_survey,
                    desi_dr10: &self.desi_dr10_survey,
                    decaps_dr2: &self.decaps_dr2_survey,
                    chandra: &self.chandra_survey,
                };

                let bright_patch_2d = if self.settings.patch_gaia_bright_stars
                    && matches!(survey.id, "gaia_dr3_color" | "gaia_dr3_hdr_rgb")
                    && !self.gaia3d.missing_bright_2d.is_empty()
                {
                    let sprite = self.gaia3d.ensure_star_sprite(ctx);
                    Some((self.gaia3d.missing_bright_2d.as_slice(), sprite))
                } else {
                    None
                };

                let stats = render_sky_viewport(
                    painter,
                    rect,
                    &render_view,
                    survey,
                    &self.rubin_survey,
                    &self.hubble_survey,
                    &extra_overlays,
                    &self.targets,
                    &self.rubin_fields,
                    &self.hubble_fields,
                    &self.landmarks,
                    &self.constellations,
                    &mut self.hips,
                    &mut self.roman,
                    bright_patch_2d,
                    &self.settings,
                    self.frame_idx,
                    self.selected_target,
                    response.hover_pos(),
                );

                // Check single-click on floating target badges or landmark annotations to fly directly!
                if response.clicked() && !self.dragging_split {
                    if let Some(click_pos) = response.interact_pointer_pos() {
                        let mut handled = false;
                        for &(t_idx, badge_rect) in &stats.clickable_badges {
                            if badge_rect.contains(click_pos) {
                                self.fly_to_target(t_idx, now);
                                handled = true;
                                break;
                            }
                        }
                        if !handled {
                            for &(r_idx, badge_rect) in &stats.clickable_rubin_badges {
                                if badge_rect.contains(click_pos) {
                                    let f = self.rubin_fields[r_idx].clone();
                                    self.fly_to_showcase(&f, now);
                                    handled = true;
                                    break;
                                }
                            }
                        }
                        if !handled {
                            for &(lm_idx, lm_rect) in &stats.clickable_landmarks {
                                if lm_rect.contains(click_pos) {
                                    self.fly_to_landmark(lm_idx, now);
                                    break;
                                }
                            }
                        }
                    }
                }

                self.last_stats = stats;
            });

        if self.view_mode == ViewMode::Gaia3D {
            self.gaia3d.light_up(ctx);
        } else {
            self.gaia3d.clear_over_menus();
        }

        let continuous_3d = self.view_mode == ViewMode::Gaia3D && self.gaia3d.settings.continuous_redraw;
        let want_repaint = animating
            || continuous_3d
            || hips_updated
            || roman_updated
            || gaia3d_updated
            || !self.gaia3d.loading_keys.is_empty()
            || !self.roman.active_downloads.is_empty()
            || self.hips.in_flight_count > 0
            || self.hips.has_stale_hdr_tiles()
            || self.roman.dzi_in_flight > 0
            || self.roman.active_worker_count > 0
            || self.roman.queued_count > 0;
        if want_repaint {
            ctx.request_repaint();
        }
        self.was_active_frame = want_repaint;

        let cpu_ms = frame_now.elapsed().as_secs_f32() * 1000.0;
        self.gaia3d.frame_perf.record(now, recorded_dt_ms, cpu_ms);
        self.fps_ema = self.gaia3d.frame_perf.avg_fps;
        self.gaia3d.measured_fps = self.fps_ema;

        // Optional FPS cap for previewing motion blur at low framerates (e.g. 5–30 fps).
        // Sleeping here lets OS pointer/keyboard events accumulate over the full frame interval
        // before eframe reads input for the next frame.
        let fps_cap = self.gaia3d.settings.fps_cap();
        if self.view_mode == ViewMode::Gaia3D && fps_cap > 0.0 {
            let target = std::time::Duration::from_secs_f64(1.0 / fps_cap as f64);
            let elapsed = frame_now.elapsed();
            if elapsed < target {
                std::thread::sleep((target - elapsed).min(std::time::Duration::from_millis(250)));
            }
        }
    }
}
