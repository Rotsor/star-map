//! Controls of the 3D map that the desktop app and the web version share: the side panel, hotkeys, the
//! status bar, the mouse, and views as text.

use crate::controls;
use crate::dr4_catalog::{self, ReleaseEntry};
use crate::dr4_store::Dr4Distances;
use crate::gaia3d::{
    render_gaia_3d_viewport, CacheBackend3D, Camera3D, Camera3DAnimation, ErrorBarMode, Gaia3DFrameStats, Gaia3DSettings, Gaia3DState,
    MagLimit, MissingDataVizMode, MAX_HAZE_QUALITY, NIGHT_MAG_LIMITS, NO_DOTS, PC_TO_LY,
};
use crate::i18n::{t, tf1, tf2, tf3, tf4};
use crate::night_sky::{
    StarGlow, Tone, CONTRASTS, DOT_PEAK, FLUX_ONE_MAG, GLOW_STARTS, MAX_COLOR, MAX_GLOW_STRENGTH, MAX_SKY_GLOW, SPILL_GROWTHS, STAR_BLURS,
};
use crate::strain::{JERKY_MS, GpuTimes, Look, Moment, Relief, Trouble};
use crate::panel::{buttons, checkbox, choice, heading, notice_with, open_section, range_slider, slider_with_cost, with_height, row, row_from_right, slider, Section, BAD, BUSY, BUTTON_HEIGHT, DIM, GOOD, TEXT, WARN};
use crate::visits;
use egui::{Color32, RichText, Slider, Ui};

/// Where the stars are that need no download.
const KEPT: &str = if cfg!(target_arch = "wasm32") { "loaded" } else { "on disk" };
pub const PAUSE_HELP: &str = if cfg!(target_arch = "wasm32") {
    "Pause or resume all downloads. Stars that this browser has kept still load"
} else {
    "Pause or resume ALL network downloads across 2D & 3D (offline test mode — disk cache still loads)"
};
const ISOLATE_HELP: &str = "Only stars around the middle of the view, for example to see the shape of a cluster. Again for all stars";
/// The largest limit of the distance from the Sun, in parsecs.
const FARTHEST_PC: f32 = 12_000.0;
const CYAN: Color32 = Color32::from_rgb(90, 215, 255);
const GOLD: Color32 = Color32::from_rgb(255, 214, 108);
const GREEN: Color32 = Color32::from_rgb(155, 232, 190);

/// Whether any of these fields of two settings differ.
macro_rules! differ {
    ($a:expr, $b:expr; $($field:ident),* $(,)?) => { $($a.$field != $b.$field)||* };
}

/// Magnitudes that one step of exposure adds, see [`Gaia3DSettings::limiting_mag`].
const EV_IN_MAGNITUDES: f32 = 0.752575;
const EXPOSURES: (f32, f32) = (-3.0, 8.0);
const VIZ_LIMITS: (f32, f32) = (6.5, 13.5);

/// Copy these fields from other settings.
macro_rules! copy {
    ($to:expr, $from:expr; $($field:ident),* $(,)?) => { $($to.$field = $from.$field;)* };
}

/// The top of the side panel: what most people need. It has no settings that only experts know.
pub fn basics(ui: &mut Ui, gaia3d: &mut Gaia3DState, now: f64) {
    crate::star_search::show(ui, gaia3d, now);
    ui.add_space(4.0);
    let places = [
        (t("👁 From Earth"), "Stands inside the Solar System (0.02 pc) in Night Sky linear HDR mode (+3 EV) — press [K] to toggle constellations", GREEN, false),
        (t("☀ Near the Sun"), "Full 3D neighborhood around the Solar System (0–500 pc) in Data Viz mode with Galactic rings & curated landmarks", GOLD, false),
    ];
    match buttons(ui, &places) {
        Some(0) => gaia3d.apply_preset_view_from_earth(now),
        Some(_) => gaia3d.apply_preset_solar_neighborhood(now),
        None => {}
    }
    let places = [
        (t("Overview [0]"), "Overview from outside", TEXT, false),
        (t("▶ Show me around"), "Fly to interesting places one after the other, with a short story about each", CYAN, false),
    ];
    match buttons(ui, &places) {
        Some(0) => fly_to_overview(gaia3d, now),
        Some(_) => visits::start(gaia3d, 0, true, now),
        None => {}
    }

    #[cfg(target_arch = "wasm32")]
    {
        let is_2d = gaia3d.sky.active;
        let views = [
            (t("3D Map"), "Fly among the stars. From the 2D sky, it goes back to where you came from, or to the place in the middle", CYAN, !is_2d),
            (t("2D Sky"), "The sky from Earth with photos of telescopes. It keeps what is in the middle of the view, as large as it is [V]", CYAN, is_2d),
        ];
        if buttons(ui, &views).is_some_and(|i| (i == 1) != is_2d) {
            gaia3d.switch_sky(now);
        }
    }

    ui.add_space(4.0);
    ui.separator();
    let is_night = gaia3d.settings.realistic_photometry;
    let on = |is_on| if is_on { Color32::WHITE } else { DIM };
    let looks = [
        (t("Night Sky"), "True exponential photon flux (10^-0.4m) with a real limiting-magnitude cutoff and no dim-star boost — stars fainter than m_lim genuinely vanish!", on(is_night), is_night),
        (t("Data Viz"), "Compresses stellar dynamic range & keeps a dim-star visibility floor so faint cluster members stay visible from far away", on(!is_night), !is_night),
    ];
    ui.scope(|ui| {
        // So that the label is in the middle.
        ui.spacing_mut().interact_size.y = BUTTON_HEIGHT;
        row(ui, "Style [N]", "How stars are drawn: as you would see them, or so that you can see where they are", |ui| {
            if let Some(i) = buttons(ui, &looks) {
                gaia3d.settings.realistic_photometry = i == 0;
            }
        });
    });
    let s = &mut gaia3d.settings;
    let costly = gaia3d.strain.costly_from();
    if s.realistic_photometry {
        let from_ev = (costly - 6.5) / EV_IN_MAGNITUDES;
        // With a lower cap, exposure costs nothing.
        let costs = s.night_mag_limit.most.is_none_or(|most| most > costly + 0.01);
        let from = egui::emath::inverse_lerp(EXPOSURES.0..=EXPOSURES.1, from_ev).filter(|_| costs);
        slider_with_cost(
            ui,
            "Exposure (EV)",
            "True linear photographic exposure (2^EV flux): +1 EV = 2× photons = +0.75 mag deeper. 0.0 EV ≈ dark-sky naked eye",
            Slider::new(&mut s.exposure_ev, EXPOSURES.0..=EXPOSURES.1).fixed_decimals(1),
            from,
        );
    } else {
        slider_with_cost(
            ui,
            "Mag Limit",
            "Apparent magnitude cutoff from the 3D camera in Data Viz mode — controls faint-star visibility, which unloaded blocks show '?', and which 40 pc Gaia cells stream",
            Slider::new(&mut s.viz_mag_limit, VIZ_LIMITS.0..=VIZ_LIMITS.1).fixed_decimals(1),
            egui::emath::inverse_lerp(VIZ_LIMITS.0..=VIZ_LIMITS.1, costly),
        );
    }
    ui.add_space(2.0);
    ui.columns(2, |columns| {
        let s = &mut gaia3d.settings;
        checkbox(&mut columns[0], &mut s.show_constellations, "Constellations [K]", "");
        checkbox(&mut columns[1], &mut s.show_landmarks, "Landmarks [L]", "");
        checkbox(&mut columns[0], &mut s.show_galactic_grid, "Grid [G]", "Galactic grid");
        // Only the web version has photos in its map.
        #[cfg(target_arch = "wasm32")]
        let dust_column = {
            checkbox(&mut columns[1], &mut gaia3d.sky.hints, "Photo marks", "Small pictures on the map. Click one to see the photo in the 2D sky");
            0
        };
        #[cfg(not(target_arch = "wasm32"))]
        let dust_column = 1;
        dust_checkbox(&mut columns[dust_column], gaia3d);
    });
    ui.add_space(4.0);
}

/// Say that the map is slow or will be, and offer what helps most.
pub fn trouble_notice(ui: &mut Ui, gaia3d: &mut Gaia3DState) {
    let gpu = gaia3d.gpu_times();
    let (Some(trouble), Some(relief)) = (gaia3d.strain.trouble(), gaia3d.strain.relief(gpu)) else { return };
    let text = match trouble {
        Trouble::SlowFrames(ms) => tf1("The map is slow here: {0} frames per second", format!("{:.0}", 1000.0 / ms)),
        Trouble::SlowLoading => t("The stars of this view take long to load").to_string(),
        Trouble::Expected => t("So many stars can be slow to load and to draw").to_string(),
    };
    let (label, help) = match relief {
        Relief::Limit(limit) => (
            tf1("Only stars to {0} mag", format!("{limit:.1}")),
            if gaia3d.settings.realistic_photometry && gaia3d.no_haze_because().is_none() {
                "Fainter stars are no dots then. Their light joins the haze, so the sky stays as bright"
            } else {
                "Fainter stars are not shown then"
            },
        ),
        Relief::Haze(quality) => (tf1("Haze quality {0}", format!("{quality:.1}")), "The haze gets blurrier, but keeps its light"),
    };
    notice_with(ui, text, WARN, |ui| {
        ui.horizontal_wrapped(|ui| {
            if ui.small_button(label).on_hover_text(t(help)).clicked() {
                relieve(&mut gaia3d.settings, relief);
            }
            if ui.small_button(t("Settings")).on_hover_text(t("Open the section Performance")).clicked() {
                open_section(ui.ctx(), "Performance");
            }
        });
    });
}

fn relieve(s: &mut Gaia3DSettings, relief: Relief) {
    match relief {
        Relief::Limit(limit) if s.realistic_photometry => {
            // Only a cap, so that a lower exposure still draws fewer stars. To undo that, `limit` is as before the cap.
            s.night_mag_limit.most = None;
            if limit < s.usual_limiting_mag() - 0.001 {
                s.night_mag_limit.most = Some(limit);
            }
        }
        Relief::Limit(limit) => s.viz_mag_limit = limit,
        Relief::Haze(quality) => s.night_haze_quality = quality,
    }
}

/// Keep an eye on how fast the map is, and make it faster if the user wants that.
fn watch_speed(gaia3d: &mut Gaia3DState, now: f64) {
    let s = &gaia3d.settings;
    let is_night = s.realistic_photometry;
    let has_haze = is_night && gaia3d.no_haze_because().is_none();
    let look = Look {
        is_night,
        without_dust: gaia3d.cache_backend == CacheBackend3D::Dr4 && gaia3d.dr4.wants_no_dust(),
        limit: if is_night { s.usual_limiting_mag() } else { s.viz_mag_limit },
        haze: if has_haze { s.night_haze_quality } else { 0.0 },
    };
    let c = &gaia3d.camera;
    let moment = Moment {
        now,
        look,
        // With a limit, frames are slow on purpose.
        frame: gaia3d.frame_perf.last().filter(|_| s.fps_cap() <= 0.0),
        is_loading: !gaia3d.offline_mode && gaia3d.active_queue_len() + gaia3d.active_tiered_jobs_count() > 0,
        camera: [c.target.x, c.target.y, c.target.z, c.distance, c.yaw, c.pitch],
    };
    let gpu = gaia3d.gpu_times();
    gaia3d.strain.watch(&moment, gpu);
    gaia3d.strain.note_motion(now, moment.camera, gaia3d.frame_perf.avg_fps, gaia3d.frame_perf.p95_ms);
    if gaia3d.settings.tunes_itself {
        if let Some(relief) = gaia3d.strain.tune(gpu) {
            relieve(&mut gaia3d.settings, relief);
        }
    }
}

pub fn fly_to_overview(gaia3d: &mut Gaia3DState, now: f64) {
    let to = Camera3D::default();
    let flight = Camera3DAnimation::new(&gaia3d.camera, to.target, to.distance, to.yaw, to.pitch, now, 0.9);
    gaia3d.animation = Some(flight);
}

/// The closed sections of the side panel, except for those about data, which each version has for itself. Returns
/// right ascension, declination and field of view if the user wants to see that place on the 2D map.
pub fn sections(ui: &mut Ui, gaia3d: &mut Gaia3DState, now: f64) -> Option<(f64, f64, f64)> {
    let in_2d = landmarks_section(ui, gaia3d, now);
    distance_limits_section(ui, gaia3d);
    if gaia3d.settings.realistic_photometry {
        glow_section(ui, &mut gaia3d.settings);
        let exposure_ev = gaia3d.settings.exposure_ev;
        tone_section(ui, &mut gaia3d.settings.night_tone, exposure_ev);
    } else {
        dots_section(ui, &mut gaia3d.settings);
    }
    performance_section(ui, gaia3d);
    accuracy_section(ui, &mut gaia3d.settings);
    in_2d
}

/// The places that are worth a visit. The search finds the thousands of other ones.
fn landmarks_section(ui: &mut Ui, gaia3d: &mut Gaia3DState, now: f64) -> Option<(f64, f64, f64)> {
    #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
    let mut in_2d = None;
    let mut goes_to = None;
    Section::new("Places to Visit").state(visits::STOPS.len().to_string(), DIM).show(ui, |ui| {
        for (i, stop) in visits::STOPS.iter().enumerate() {
            let Some((_, place)) = stop.landmark(&gaia3d.landmarks) else { continue };
            let is_here = gaia3d.visit.as_ref().is_some_and(|v| v.stop == i);
            let mut text = format!("{} {}", place.kind.glyph(), t(place.short_name));
            if place.dist_pc > 0.0 && !place.kind.is_in_sky() {
                text += &format!("  {}", gaia3d.settings.format_dist(place.dist_pc));
            }
            let text = RichText::new(text).size(12.0).color(if is_here { Color32::WHITE } else { place.kind.color() });
            if ui.add(egui::Button::new(text).frame(is_here)).on_hover_text(t(stop.story)).clicked() {
                goes_to = Some(i);
            }
        }
        ui.label(RichText::new(t("The search finds thousands of other places")).size(11.0).color(DIM));
        #[cfg(not(target_arch = "wasm32"))]
        {
            let place = gaia3d.selected_landmark.map(|i| &gaia3d.landmarks[i]).filter(|l| l.dist_pc > 0.0);
            let button = egui::Button::new(match place {
                Some(place) => tf1("{0} in 2D →", t(place.short_name)),
                None => tf1("{0} in 2D →", "…"),
            });
            let help = "Show the place that you went to on the 2D map, with pictures of telescopes";
            if ui.add_enabled(place.is_some(), button.small()).on_hover_text(t(help)).on_disabled_hover_text(t(help)).clicked() {
                in_2d = place.map(|l| (l.ra_deg, l.dec_deg, (2.4 * (l.radius_pc / l.dist_pc).to_degrees()).clamp(0.3, 60.0)));
            }
        }
    });
    if let Some(i) = goes_to {
        visits::start(gaia3d, i, false, now);
    }
    in_2d
}

/// A slider for a distance in parsecs that shows it in the user's unit.
fn distance_slider(ui: &mut Ui, s: &mut Gaia3DSettings, label: [&'static str; 2], tip: &'static str, range: [f32; 2], value: fn(&mut Gaia3DSettings) -> &mut f32) {
    let (unit, label) = if s.use_light_years { (PC_TO_LY as f32, label[1]) } else { (1.0, label[0]) };
    let mut shown = *value(s) * unit;
    let step = if range[0] > 0.0 { Slider::new(&mut shown, range[0] * unit..=range[1] * unit).logarithmic(true) } else { Slider::new(&mut shown, 0.0..=range[1] * unit) };
    if slider(ui, label, tip, step.fixed_decimals(0)).changed() {
        *value(s) = (shown / unit).clamp(range[0], range[1]);
    }
}

/// Hide stars that are too close or too far away.
fn distance_limits_section(ui: &mut Ui, gaia3d: &mut Gaia3DState) {
    let s = &gaia3d.settings;
    let mut limits = Vec::new();
    if s.use_dist_cutoff {
        let max = s.format_dist(s.max_dist_pc as f64);
        limits.push(if s.min_dist_pc > 0.0 { format!("{}–{max}", s.format_dist(s.min_dist_pc as f64)) } else { format!("≤ {max}") });
    }
    if s.use_focus_cutoff {
        limits.push(format!("◎ {}", s.format_dist(s.focus_radius_pc as f64)));
    }
    let is_limited = !limits.is_empty();
    let state = if is_limited { limits.join(" • ") } else { t("Off").to_string() };
    let resets = Section::new("Distance Limits").settings(state, is_limited).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            // How far the middle of the view is from the Sun.
            let here = gaia3d.camera.target.norm() as f32;
            if ui.small_button(t("Only around here [I]")).on_hover_text(t(ISOLATE_HELP)).clicked() {
                gaia3d.toggle_isolation();
            }
            let s = &mut gaia3d.settings;
            let help = t("Only stars that are about as far from the Sun as the middle of the view");
            if ui.add_enabled(here > 10.0, egui::Button::new(t("As far as this")).small()).on_hover_text(help).clicked() {
                (s.use_dist_cutoff, s.use_focus_cutoff) = (true, false);
                (s.min_dist_pc, s.max_dist_pc) = (0.88 * here, (1.14 * here).min(FARTHEST_PC));
            }
            let (unit, rounds) = if s.use_light_years { (PC_TO_LY as f32, [300.0, 1000.0]) } else { (1.0, [100.0, 300.0]) };
            for max in rounds {
                if ui.small_button(format!("≤ {}", s.format_dist((max / unit) as f64))).clicked() {
                    (s.use_dist_cutoff, s.use_focus_cutoff) = (true, false);
                    (s.min_dist_pc, s.max_dist_pc) = (0.0, max / unit);
                }
            }
        });
        ui.add_space(3.0);
        let s = &mut gaia3d.settings;
        checkbox(ui, &mut s.use_dist_cutoff, "Limit the distance from the Sun", "Hide stars that are closer to the Sun or farther away than you want. Without all stars, there is no haze");
        if s.use_dist_cutoff {
            let tip = "Hide all stars farther than this distance from the Solar System";
            distance_slider(ui, s, ["Max (pc)", "Max (ly)"], tip, [15.0, FARTHEST_PC], |s| &mut s.max_dist_pc);
            let most = (s.max_dist_pc - 5.0).max(1.0);
            s.min_dist_pc = s.min_dist_pc.min(most);
            let tip = "Hide foreground stars closer than this distance from the Solar System";
            distance_slider(ui, s, ["Min (pc)", "Min (ly)"], tip, [0.0, most], |s| &mut s.min_dist_pc);
        }
        checkbox(ui, &mut s.use_focus_cutoff, "Limit the distance from the middle of the view", ISOLATE_HELP);
        if s.use_focus_cutoff {
            distance_slider(ui, s, ["Radius (pc)", "Radius (ly)"], "", [5.0, 600.0], |s| &mut s.focus_radius_pc);
        }
        if s.use_dist_cutoff || s.use_focus_cutoff {
            checkbox(ui, &mut s.show_cutoff_rings, "Rings at the limits", "Circles on the map that show where the limits are");
            let inside = gaia3d.count_stars_in_cutoff();
            let text = tf2("{0} of {1} loaded stars are within the limits", grouped(inside), grouped(gaia3d.loaded_star_count()));
            ui.label(RichText::new(text).size(11.0).color(DIM));
        }
    });
    if resets {
        (gaia3d.settings.use_dist_cutoff, gaia3d.settings.use_focus_cutoff, gaia3d.settings.show_cutoff_rings) = (false, false, true);
    }
}

/// A number with thin spaces between thousands.
fn grouped(number: usize) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            text.push('\u{2009}');
        }
        text.push(digit);
    }
    text
}

/// The dots of Data Viz.
fn dots_section(ui: &mut Ui, s: &mut Gaia3DSettings) {
    let usual = Gaia3DSettings::default();
    let is_changed = differ!(s, usual; brightness, star_size);
    let resets = Section::new("Star Dots").settings("", is_changed).show(ui, |ui| {
        slider(
            ui,
            "Star Size",
            "Scales scatter-plot star dot radius in screen pixels",
            Slider::new(&mut s.star_size, 0.45..=2.2).fixed_decimals(2),
        );
        slider(
            ui,
            "Opacity Boost",
            "Linearly scales sprite opacity (Data Viz mode; switch to Night Sky for true photographic Exposure EV)",
            Slider::new(&mut s.brightness, 0.3..=2.4).fixed_decimals(2),
        );
    });
    if resets {
        copy!(s, usual; brightness, star_size);
    }
}

/// How bright stars look in the night sky, and stars that move.
fn glow_section(ui: &mut Ui, s: &mut Gaia3DSettings) {
    let usual = Gaia3DSettings::default();
    let has_usual_spill = (s.night_tone.spill, s.night_tone.spill_growth) == (usual.night_tone.spill, usual.night_tone.spill_growth);
    let is_changed = !has_usual_spill
        || differ!(
            s, usual;
            night_glow_strength, night_glow_start, night_glow, night_eye_seed, night_star_colors, night_star_blur,
            night_motion_blur, night_lights_menus, night_cursor_occludes,
        );
    let resets = Section::new("Glow & Motion Blur").settings(s.night_glow.label(), is_changed).show(ui, |ui| {
        glow_rows(ui, s);
        spill_rows(ui, &mut s.night_tone, &mut s.night_lights_menus, &mut s.night_cursor_occludes);
        heading(ui, "Moving Stars");
        motion_rows(ui, s);
    });
    if resets {
        copy!(
            s, usual;
            night_glow_strength, night_glow_start, night_glow, night_eye_seed, night_star_colors, night_star_blur,
            night_motion_blur, night_lights_menus, night_cursor_occludes,
        );
        copy!(s.night_tone, usual.night_tone; spill, spill_growth);
    }
}

/// Which stars are dots, and the light of all others.
fn faint_rows(ui: &mut Ui, gaia3d: &mut Gaia3DState) {
    let s = &mut gaia3d.settings;
    // One step beyond the range means that there is no such bound.
    const NO_CAP: f32 = NIGHT_MAG_LIMITS.1 + 0.3;
    let now = s.usual_limiting_mag();
    let limit = &mut s.night_mag_limit;
    let most = limit.most.unwrap_or(NO_CAP);
    // A cap from a suggestion can be below the other bound.
    let mut bounds = [limit.least.unwrap_or(NO_DOTS).min(most), most];
    let text = |i, v: f32| match i {
        0 if v < NIGHT_MAG_LIMITS.0 => t("Off").to_string(),
        1 if v < NIGHT_MAG_LIMITS.0 => t("None").to_string(),
        1 if v > NIGHT_MAG_LIMITS.1 + 0.01 => t("Auto").to_string(),
        _ => format!("{:.1}", v.min(NIGHT_MAG_LIMITS.1)),
    };
    if range_slider(ui, "Faintest Star (mag)", [AT_LEAST_HELP, FAINTEST_HELP, NOW_HELP], NO_DOTS..=NO_CAP, &mut bounds, now, text) {
        let [least, most] = bounds;
        limit.least = (least >= NIGHT_MAG_LIMITS.0).then_some(least.min(NIGHT_MAG_LIMITS.1));
        limit.most = (most <= NIGHT_MAG_LIMITS.1).then_some(if most < NIGHT_MAG_LIMITS.0 { NO_DOTS } else { most });
    }
    checkbox(ui, &mut s.night_fade, "Fade at limit", FADE_HELP);

    let why_not = gaia3d.no_haze_because();
    let quality = Slider::new(&mut gaia3d.settings.night_haze_quality, 0.0..=MAX_HAZE_QUALITY)
        .step_by(0.5)
        .custom_formatter(|v, _| if v == 0.0 { t("Off").to_string() } else { format!("{v:.1}") });
    ui.add_enabled_ui(why_not.is_none(), |ui| slider(ui, "Haze Quality", HAZE_HELP, quality));
    if let Some(reason) = why_not {
        ui.label(RichText::new(reason).size(11.0).color(WARN));
    }
}

fn glow_rows(ui: &mut Ui, s: &mut Gaia3DSettings) {
    slider(
        ui,
        "Bright-Star Glow",
        "Light around very bright stars. Every star has the same glow in proportion to its brightness, but only bright ones have enough for it to show. The light is taken from the star itself, so its total stays right. 0.0 = bare dots",
        Slider::new(&mut s.night_glow_strength, 0.0..=MAX_GLOW_STRENGTH).fixed_decimals(2),
    );
    row(ui, "Glow shape:", "", |ui| {
        for glow in StarGlow::ALL {
            let tip = t(match glow {
                StarGlow::Eye => "Uneven rays, as most people see around bright lights: from seams in the lens of the eye, eyelashes and small particles. Every star shows the same ones, because they come from the eye",
                StarGlow::Round => "Soft round halo, as a perfectly even eye would see",
                StarGlow::Hubble => "Four diffraction spikes, like in Hubble images",
                StarGlow::Webb => "Six long and two short diffraction spikes, like in Webb images",
            });
            ui.selectable_value(&mut s.night_glow, glow, choice(glow.label())).on_hover_text(tip);
        }
        if s.night_glow == StarGlow::Eye
            && ui.small_button(t("Another eye")).on_hover_text(t("Everyone sees other rays. Draw new ones")).clicked()
        {
            s.night_eye_seed = s.night_eye_seed.wrapping_add(1);
        }
    });
    slider(
        ui,
        "Glow Starts At (pt)",
        "How far from the star its glow begins to fade. At 1.25, the glow is bright right next to the star, so brighter stars look larger. At 3.0, stars are small sharp dots in a faint haze",
        Slider::new(&mut s.night_glow_start, GLOW_STARTS.0..=GLOW_STARTS.1).fixed_decimals(2),
    );
    slider(
        ui,
        "Star Blur (pt)",
        "Stars as large as on a coarser screen, with pixels of this many points. They look the same on every screen then. Rays and spikes stay as sharp as this screen can show them. 0.0 = the sharpest stars",
        Slider::new(&mut s.night_star_blur, STAR_BLURS.0..=STAR_BLURS.1).fixed_decimals(1),
    );
    checkbox(
        ui,
        &mut s.night_star_colors,
        "Colored Glow",
        "Show the color of a bright star all over its glow. Otherwise the dim parts are gray, as dim light is for the eye",
    );
}

/// Light that is too bright for its pixel. This works with every tone.
fn spill_rows(ui: &mut Ui, tone: &mut Tone, lights_menus: &mut bool, _cursor_occludes: &mut bool) {
    const HELP: &str = "Light that is too bright for its pixel goes to the pixels around it. So the brightest stars become larger instead of all being equally white. Everything that the screen can show stays sharp";
    heading(ui, "Spill").on_hover_text(t(HELP));
    row(ui, "Preset", HELP, |ui| {
        let usual = (Tone::USUAL.spill, Tone::USUAL.spill_growth);
        let mut chosen = (tone.spill, tone.spill_growth);
        for (preset, label, tip) in [
            ((0.0, tone.spill_growth), "Off", "Every star is as small as the screen allows"),
            (usual, "Medium", "The brightest stars are clearly larger than others, so that constellations stand out"),
            ((1.0, 0.9), "Large", "The brightest stars become large discs"),
        ] {
            ui.selectable_value(&mut chosen, preset, choice(t(label))).on_hover_text(t(tip));
        }
        (tone.spill, tone.spill_growth) = chosen;
    });
    unit_slider(ui, &mut tone.spill, 0.0..=1.0, "Amount", "How much of the light beyond full white goes to the pixels around it. At 0, it is lost. With hard whites, more light is beyond that");
    ui.add_enabled_ui(tone.spill > 0.0, |ui| {
        unit_slider(ui, &mut tone.spill_growth, SPILL_GROWTHS.0..=SPILL_GROWTHS.1, "Growth", "How much larger stars get with more light. At 1, nearly all of their light is shown, and the brightest ones are huge. At 0.5, a star with 16 times the light has 4 times the area");
        checkbox(ui, lights_menus, "Over Menus and Labels", "Let the light spill over labels and menus too, as if it did that in your eyes. Stars behind them do not spill any");
        #[cfg(target_arch = "wasm32")]
        checkbox(ui, _cursor_occludes, "Cursor Blocks Light", "Use a custom pointer whose shape is known, so stars behind it do not spill light");
    });
}

/// How light becomes shades of the screen in the night sky.
fn tone_section(ui: &mut Ui, tone: &mut Tone, exposure_ev: f32) {
    // Spilling is a choice of its own.
    let keep_spill = |preset: Tone, tone: &Tone| Tone { spill: tone.spill, spill_growth: tone.spill_growth, ..preset };
    let presets = [
        (Tone::SOFT, "Soft", "As the eye does it: bright light is compressed smoothly, and dim light has little color"),
        (Tone::NATURAL, "Natural", "A little more contrast than Soft, white sooner, and more color in dim light"),
        (Tone::CRISP, "Crisp", "Clear constellations: bright stars are crisp, and faint ones stay in the background"),
        (Tone::VIVID, "Vivid", "Strong colors and more contrast"),
    ]
    .map(|(preset, label, tip)| (keep_spill(preset, tone), label, tip));
    let usual = keep_spill(Tone::USUAL, tone);
    let name = presets.iter().find(|p| p.0 == *tone).map_or("Custom", |p| p.1);
    let resets = Section::new("Tone & Color").settings(t(name), *tone != usual).show(ui, |ui| {
        row(ui, "Preset", "How the light of the stars becomes shades of your screen. The light itself stays the same", |ui| {
            for (preset, label, tip) in presets {
                ui.selectable_value(tone, preset, choice(t(label))).on_hover_text(t(tip));
            }
        });
        tone_curve(ui, tone, exposure_ev, Color32::from_rgb(200, 170, 255));
        unit_slider(ui, &mut tone.contrast, CONTRASTS.0..=CONTRASTS.1, "Contrast", "Above 1, bright stars stand out more from faint ones. Below 1, faint ones come forward. With high contrast, sharp stars can flicker a little as they move. Star Blur helps against that");
        unit_slider(ui, &mut tone.color, 0.0..=MAX_COLOR, "Color", "How colorful stars are. At 1, as real stars are to the eye, if they are bright enough. At 2, blue and orange stars are much easier to tell apart. At 0, everything is gray");
        unit_slider(ui, &mut tone.sky_glow, 0.0..=MAX_SKY_GLOW, "Sky Glow", "Brightness of the sky between the stars. At 0, it is black");
        unit_slider(ui, &mut tone.gray_dark, 0.0..=1.0, "Gray Dark", "How much color dim light loses. At 1, as much as in the eye, which sees no color in the dark. At 0, faint stars are as colorful as bright ones");
        unit_slider(ui, &mut tone.hard_whites, 0.0..=1.0, "Hard Whites", "How soon bright light is fully white. At 0, very late, so that there are brighter shades left for bright stars. At 1, everything as bright as the screen is white, so bright stars become discs with a clear edge");
        unit_slider(ui, &mut tone.colored_whites, 0.0..=1.0, "Colored Whites", "No screen can show a strong color at full brightness. At 0, bright light keeps its brightness and fades to white. At 1, it keeps its color and gets less bright");
        checkbox(ui, &mut tone.dither, "Smooth Shades", "Hide the rings in dark glows, which come from the few dark shades that a screen has, with a very fine pattern");
    });
    if resets {
        *tone = usual;
    }
}

fn unit_slider(ui: &mut Ui, value: &mut f32, range: std::ops::RangeInclusive<f32>, label: &'static str, tip: &'static str) {
    slider(ui, label, tip, Slider::new(value, range).fixed_decimals(2));
}

/// In which unit distances are, and how well they are known.
fn accuracy_section(ui: &mut Ui, s: &mut Gaia3DSettings) {
    let usual = Gaia3DSettings::default();
    let limit = s.plx_err_limit_pct().map(|limit| format!("≤ {limit:.1}%"));
    let jitter = s.transverse_jitter_experiment.then(|| "σ_r".to_string());
    let unit = t(if s.use_light_years { "ly" } else { "pc" }).to_string();
    let state = std::iter::once(unit).chain(limit).chain(jitter).collect::<Vec<_>>().join(" • ");
    let is_changed = differ!(s, usual; use_light_years, max_plx_rel_err_pct, error_bar_mode, error_bar_sigma, transverse_jitter_experiment);
    let resets = Section::new("Distance Units & Accuracy").settings(state, is_changed).show(ui, |ui| {
        row(ui, "Distances in", "Toggle distance units between parsecs (pc) and light-years (ly)", |ui| {
            ui.selectable_value(&mut s.use_light_years, true, choice(t("ly")));
            ui.selectable_value(&mut s.use_light_years, false, choice(t("pc")));
        });
        let mut hides = s.plx_err_limit_pct().is_some();
        let tip = "Hide stars whose distance is uncertain. The haze cannot leave them out, so there is no haze then, and the light of faint stars is missing";
        if checkbox(ui, &mut hides, "Hide uncertain distances", tip).changed() {
            s.max_plx_rel_err_pct = if hides { 5.0 } else { usual.max_plx_rel_err_pct };
        }
        if hides {
            let range = Slider::new(&mut s.max_plx_rel_err_pct, 0.5..=19.9).logarithmic(true).fixed_decimals(1);
            slider(ui, "Largest error (%)", "How large the error of a star's parallax may be, as a part of it", range);
        }
        row(ui, "Error Bars [P]", "Error bars of distances: at the pointer, for all stars, or off", |ui| {
            for mode in [ErrorBarMode::Off, ErrorBarMode::HoverOnly, ErrorBarMode::AllVisible] {
                ui.selectable_value(&mut s.error_bar_mode, mode, choice(mode.label()));
            }
        });
        if s.error_bar_mode != ErrorBarMode::Off {
            row(ui, "Scale:", "", |ui| {
                for (sigma, label) in [(1.0, "1σ"), (2.0, "2σ"), (3.0, "3σ"), (5.0, "5σ")] {
                    ui.selectable_value(&mut s.error_bar_sigma, sigma, choice(label));
                }
            });
        }
        ui.add_space(3.0);
        checkbox(
            ui,
            &mut s.transverse_jitter_experiment,
            "Transverse σ_r jitter experiment [J]",
            "Adds independent random Gaussian offsets on the two axes perpendicular to the Sun–star line using each star's own 1σ radial parallax uncertainty — lets you visually test if cluster 'stretchiness' disappears!",
        );
        if s.transverse_jitter_experiment {
            slider(ui, "× σ_r", "", Slider::new(&mut s.transverse_jitter_scale, 0.0..=2.0).fixed_decimals(2));
            let button = ui.small_button(t("Reseed"));
            if button.on_hover_text(t("Draw a new independent random transverse realization")).clicked() {
                s.transverse_jitter_seed = s.transverse_jitter_seed.wrapping_add(1);
            }
        }
    });
    if resets {
        copy!(s, usual; use_light_years, max_plx_rel_err_pct, error_bar_mode, error_bar_sigma, transverse_jitter_experiment);
    }
}

/// How fast the map is, and all settings that decide that.
fn performance_section(ui: &mut Ui, gaia3d: &mut Gaia3DState) {
    let usual = Gaia3DSettings::default();
    let s = &gaia3d.settings;
    let is_night = s.realistic_photometry;
    let mut state = Vec::new();
    if is_night {
        let limit = s.usual_limiting_mag();
        state.push(if limit < NIGHT_MAG_LIMITS.0 { t("None").to_string() } else { format!("≤ {limit:.1} mag") });
        if s.night_haze_quality != usual.night_haze_quality {
            state.push(tf1("Haze quality {0}", format!("{:.1}", s.night_haze_quality)));
        }
        if s.night_resolution < 1.0 {
            state.push(format!("{:.0}%", s.night_resolution * 100.0));
        }
    }
    if s.fps_cap() > 0.0 {
        state.push(format!("{:.0} fps", s.fps_cap()));
    }
    let is_changed = s.continuous_redraw
        || s.tunes_itself
        || (is_night
            && differ!(
                s, usual;
                night_mag_limit, night_fade, night_haze_quality, night_resolution, fps_limit, debug_haze_blocks, freeze_selection,
            ));
    let mut section = Section::new("Performance").settings(state.join(" • "), is_changed);
    // The closed section says so too when the map is not smooth, unless it is slow on purpose.
    let now = ui.input(|i| i.time);
    if let Some((rest, fps, ms)) = gaia3d.strain.jerky(now).filter(|_| s.fps_cap() <= 0.0) {
        let color = if ms > 2.0 * JERKY_MS { BAD } else { WARN };
        section = section.state(format!("⚠ {fps:.0} fps • {ms:.0} ms"), color);
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(rest + 0.01));
    }
    let resets = section.show(ui, |ui| {
        with_height(ui, 20.0, |ui| frame_times(ui, gaia3d));
        checkbox(
            ui,
            &mut gaia3d.settings.tunes_itself,
            "Tune automatically",
            "While the map is slow, lower what takes the most time, step by step: how many stars are dots, or the haze. A step that does not help is undone. Reset undoes all",
        );
        if is_night {
            faint_rows(ui, gaia3d);
            speed_rows(ui, &mut gaia3d.settings);
        }
        checkbox(
            ui,
            &mut gaia3d.settings.continuous_redraw,
            "Draw all the time",
            "Draw again and again, also while nothing changes, to measure the real speed. This needs more power",
        );
        #[cfg(not(target_arch = "wasm32"))]
        projection_row(ui, gaia3d);
        #[cfg(not(target_arch = "wasm32"))]
        if is_night {
            debug_rows(ui, gaia3d);
        }
    });
    if resets {
        copy!(
            gaia3d.settings, usual;
            night_mag_limit, night_fade, night_haze_quality, night_resolution, fps_limit, continuous_redraw, tunes_itself,
            debug_haze_blocks, freeze_selection,
        );
    }
}

fn motion_rows(ui: &mut Ui, s: &mut Gaia3DSettings) {
    slider(
        ui,
        "Motion Blur",
        "Analytic line-segment motion blur: draws each moving star as a flux-conserving Gaussian streak from the previous frame. 180° (0.50) is cinema shutter; 360° (1.00) connects consecutive frames seamlessly",
        Slider::new(&mut s.night_motion_blur, 0.0..=1.0)
            .custom_formatter(|v, _| format!("{:.0}°", v * 360.0))
            .custom_parser(|text| Some(text.trim().trim_end_matches('°').parse::<f64>().ok()? / 360.0)),
    );
    row(ui, "Shutter:", "", |ui| {
        for (value, label) in [(0.0, t("Off")), (0.5, "180°"), (1.0, "360°")] {
            let is_chosen = (s.night_motion_blur - value).abs() < 0.01;
            if ui.selectable_label(is_chosen, choice(label)).clicked() {
                s.night_motion_blur = value;
            }
        }
    });
}

fn speed_rows(ui: &mut Ui, s: &mut Gaia3DSettings) {
    row(ui, "FPS limit:", "Cap the framerate to preview how motion blur looks at lower FPS", |ui| {
        for limit in [0.0, 60.0, 30.0, 24.0, 15.0, 10.0, 5.0] {
            let label = if limit == 0.0 { t("Off").to_string() } else { format!("{limit:.0}") };
            ui.selectable_value(&mut s.fps_limit, limit, choice(&label));
        }
    });
    let help = "Night-Sky image pixels per screen pixel. Full is sharpest; lower is faster but blurs the stars";
    row(ui, "Resolution:", help, |ui| {
        for (scale, label) in [(1.0, t("Full")), (0.75, "75%"), (0.5, "50%")] {
            ui.selectable_value(&mut s.night_resolution, scale, choice(label)).on_hover_text(t(help));
        }
    });
}

/// How long the last frames took.
fn frame_times(ui: &mut Ui, gaia3d: &Gaia3DState) {
    let perf = &gaia3d.frame_perf;
    let color = if perf.worst_ms > 2.0 * JERKY_MS { BAD } else if perf.worst_ms > JERKY_MS { WARN } else { GOOD };
    row_from_right(ui, |ui| {
        let help = "Copy all of these numbers, your settings and this view, to tell somebody about a slow map";
        if ui.small_button(t("Copy report")).on_hover_text(t(help)).clicked() {
            ui.ctx().copy_text(perf_report(ui.ctx(), gaia3d));
        }
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            let mut text = format!("{:.0} fps", perf.avg_fps);
            if perf.worst_ms > 0.0 {
                text += &tf1(" • slowest frame {0} ms", format!("{:.0}", perf.worst_ms));
            }
            let text = RichText::new(text).size(11.5).color(color);
            ui.add(egui::Label::new(text).truncate()).on_hover_ui(|ui| {
                egui::Grid::new("frame_times").num_columns(2).spacing([18.0, 3.0]).show(ui, |ui| {
                    for (name, value) in perf_numbers(gaia3d) {
                        ui.label(RichText::new(t(name)).color(DIM));
                        ui.label(RichText::new(value).monospace());
                        ui.end_row();
                    }
                });
            });
        });
    });
}

/// What is known about the speed. The names are in English.
fn perf_numbers(gaia3d: &Gaia3DState) -> Vec<(&'static str, String)> {
    let perf = &gaia3d.frame_perf;
    let ms = |ms: f32| format!("{ms:.1} ms");
    let mut rows = vec![
        ("Usual frame", ms(perf.avg_ms)),
        ("Slow frames (1 in 20)", ms(perf.p95_ms)),
        ("Slowest frame", ms(perf.worst_ms)),
    ];
    if perf.worst_whole_ms > 0.0 {
        rows.push(("From start to picture", format!("{} (≤ {})", ms(perf.avg_whole_ms), ms(perf.worst_whole_ms))));
        rows.push(("• behind earlier pictures", ms(perf.avg_waited_ms)));
    }
    if perf.worst_cpu_ms > 0.001 {
        rows.push(("Processor: map", format!("{} (≤ {})", ms(perf.avg_map_ms), ms(perf.worst_map_ms))));
        rows.push(("Processor: panels", ms((perf.avg_cpu_ms - perf.avg_map_ms).max(0.0))));
    }
    let GpuTimes { haze, stars } = gaia3d.gpu_times();
    let s = &gaia3d.settings;
    if let Some(stars) = stars.filter(|_| s.realistic_photometry) {
        rows.push(("Graphics card: stars", format!("{stars:.2} ms")));
        let has_haze = s.night_haze_quality > 0.0 && gaia3d.no_haze_because().is_none();
        rows.push(("Graphics card: haze", haze.filter(|_| has_haze).map_or("–".to_string(), |haze| format!("{haze:.2} ms"))));
    }
    rows.push(("Stars in view", grouped(gaia3d.last_stats.stars_drawn)));
    rows.push(("Stars loaded", grouped(gaia3d.last_stats.stars_total)));
    rows
}

/// In English, for whoever works on the map.
fn perf_report(ctx: &egui::Context, gaia3d: &Gaia3DState) -> String {
    let mut text = format!(
        "Star Map {} performance ({}, {} {}{})\n",
        env!("CARGO_PKG_VERSION"),
        if cfg!(target_arch = "wasm32") { "web" } else { "desktop" },
        std::env::consts::OS,
        std::env::consts::ARCH,
        if cfg!(debug_assertions) { ", debug build: slow!" } else { "" },
    );
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(gpu) = &gaia3d.star_gpu {
        text += &format!("{:<24} {}\n", "Graphics card", gpu.adapter_name());
    }
    text += &format!("{:<24} {:.1}, {} frames in the last second\n", "Frames per second", gaia3d.frame_perf.avg_fps, gaia3d.frame_perf.frames_1s);
    for (name, value) in perf_numbers(gaia3d) {
        text += &format!("{name:<24} {value}\n");
    }
    let waiting = gaia3d.active_queue_len() + gaia3d.active_tiered_jobs_count();
    text += &format!("{:<24} {waiting} to load, {} missing\n", "Data", gaia3d.active_unloaded_count());
    text += &format!("{:<24} {}\n", "View", format_view(gaia3d, gaia3d.offline_mode, ctx.screen_rect().size(), ctx.pixels_per_point()));
    text
}

/// Whether the CPU or the GPU projects the stars.
#[cfg(not(target_arch = "wasm32"))]
fn projection_row(ui: &mut Ui, gaia3d: &mut Gaia3DState) {
    let on_gpu = gaia3d.settings.project_stars_on_gpu;
    row(ui, "Star projection:", "", |ui| {
        let choices = [
            (true, "GPU", "Keep stars in video memory and project them in a shader (fastest). Takes about 300 MB of video memory for 12 million stars, and Night-Sky up to about 60 MB more"),
            (false, "CPU", "Project stars on the CPU every frame. Slower with many stars — use it if stars look wrong or the graphics driver has trouble. Start with --cpu-stars to never use the GPU projection"),
        ];
        for (gpu, label, tip) in choices {
            if ui.selectable_label(on_gpu == gpu, choice(label)).on_hover_text(t(tip)).clicked() {
                gaia3d.set_project_stars_on_gpu(gpu);
            }
        }
    });
}

/// Tools to look into how the map chooses its stars and its haze.
#[cfg(not(target_arch = "wasm32"))]
fn debug_rows(ui: &mut Ui, gaia3d: &mut Gaia3DState) {
    let has_haze = gaia3d.no_haze_because().is_none() && gaia3d.settings.night_haze_quality > 0.0;
    heading(ui, "Debugging");
    let s = &mut gaia3d.settings;
    if has_haze {
        ui.checkbox(&mut s.debug_haze_blocks, choice("Debug haze blocks"))
            .on_hover_text("Draw 3D ±√3σ boxes of the active haze blobs chosen by the GPU, color-coded by tree level, with hover metrics");
    }
    let (label, tip) = if has_haze {
        ("Freeze selection", "Freeze the currently loaded star chunks and chosen haze blobs so you can fly around and inspect them in 3D")
    } else {
        ("Freeze loaded stars", "Freeze the currently loaded star chunks so you can fly around and inspect them in 3D")
    };
    ui.checkbox(&mut s.freeze_selection, choice(label)).on_hover_text(tip);
    let guide = ui
        .add(egui::Button::new(choice("Haze debug guide")).small().selected(s.show_haze_debug_help))
        .on_hover_text("Open reference card: debug legend, terminology, and haze rendering algorithm");
    if guide.clicked() {
        s.show_haze_debug_help = !s.show_haze_debug_help;
    }
}

/// How the panel calls a version of the stars. Only those that we have published have a translated name.
pub fn release_label(release: &ReleaseEntry) -> String {
    dr4_catalog::known_label(&release.id).map_or_else(|| release.label.clone(), |label| t(label).to_string())
}

/// The versions of the stars to choose from.
pub fn catalog_row(ui: &mut Ui, gaia3d: &mut Gaia3DState) {
    let Some(catalog) = gaia3d.dr4.catalog.clone() else { return };
    let mut chosen = gaia3d.dr4.release().to_string();
    row(ui, "Catalog:", "", |ui| {
        for release in &catalog.releases {
            let label = choice(&release_label(release));
            let button = ui.selectable_value(&mut chosen, release.id.clone(), label);
            let help = match &release.id[..] {
                dr4_catalog::MAIN => BASELINE_HELP,
                "before-corrections" => UNCORRECTED_HELP,
                "milky-way-model" => MODEL_HELP,
                "with-members" => MEMBERS_HELP,
                _ => continue,
            };
            button.on_hover_text(t(help));
        }
    });
    gaia3d.choose_dr4_release(&chosen);
}

/// Which stars of Gaia DR4 to show. Some versions have distances from parallaxes and spectra, and others those of the
/// catalogue `gdr4distvel`.
pub fn distances_row(ui: &mut Ui, gaia3d: &mut Gaia3DState) {
    let mut chosen = gaia3d.dr4.distances;
    let recipe = gaia3d.dr4.recipe();
    let (is_distvel, has_members) = (recipe == "prefer-kinegeo" || recipe == "kinegeo-members", recipe == "kinegeo-members");
    row(ui, "Distances:", "", |ui| {
        if chosen == Dr4Distances::Parallax {
            ui.selectable_value(&mut chosen, Dr4Distances::Parallax, choice(Dr4Distances::Parallax.ui_label()))
                .on_hover_text(t("Only stars whose parallax is known to better than 20%, the same rule as for DR3"));
        }
        let help = if is_distvel {
            [
                "Stars whose measurement ESA does not mark as unreliable, at the distance from gdr4distvel. If the parallax is much too uncertain, that is mostly where a model of the Milky Way expects them",
                "Also stars whose measurement is unreliable, and stars without any distance, on a sphere of 110 kpc around the Sun",
            ]
        } else {
            [
                "Stars whose distance is known to better than 20% from their parallax, or that Gaia estimated from their spectrum and brightness",
                "Also stars whose parallax is uncertain, or marked as unreliable by ESA. Their distances are rough guesses! Millions of distant stars are wrongly shown close to the Sun, as a cloud around it that does not exist.",
            ]
        };
        for (d, help) in Dr4Distances::UI_CHOICES.into_iter().zip(help) {
            let button = ui.selectable_value(&mut chosen, d, choice(t(d.ui_label()))).on_hover_text(t(help));
            if has_members {
                button.on_hover_text(t(MEMBERS_HELP));
            }
        }
    });
    gaia3d.set_dr4_distances(chosen);
}

/// How the map shows that stars are missing, and whether it may load them.
pub fn missing_rows(ui: &mut Ui, s: &mut Gaia3DSettings) {
    heading(ui, "Missing Stars");
    row(ui, "Show as", "", |ui| {
        let modes = [
            (MissingDataVizMode::Off, "Hide unloaded-block indicators (show only loaded stars)"),
            (MissingDataVizMode::TranslucentCubes, "Translucent 3D hatched/tinted wireframe cubes (or pieces of spherical shells for DR3) showing exact unloaded bounds"),
            (MissingDataVizMode::WholeCubeQuestionMarks, "Fill everything that is not loaded with magnitude-calibrated '?' markers"),
            (MissingDataVizMode::VisiblePartsQuestionMarks, "Fine 3×3×3 sub-grid: ONLY fill the parts of each cube where missing stars would actually be visible"),
            (MissingDataVizMode::FogOfWar, "Soft volumetric amber/cyan 'fog of war' nebula mist (zero text clutter) that parts into crisp stars as batches arrive"),
        ];
        for (mode, tip) in modes {
            ui.selectable_value(&mut s.missing_viz_mode, mode, choice(mode.short_label())).on_hover_text(t(tip));
        }
    });
    if s.missing_viz_mode != MissingDataVizMode::Off {
        slider(
            ui,
            "Overlay Opacity",
            "Scales visibility of amber (unloaded/offline) and cyan (streaming) missing-data indicators",
            Slider::new(&mut s.missing_viz_opacity, 0.2..=2.0).fixed_decimals(2),
        );
    }
    checkbox(
        ui,
        &mut s.show_data_end,
        "× where Gaia's data ends",
        "Marks places where stars could be visible from the camera that are not in the map, because they are too faint or too far from the Sun for Gaia to measure their distance. Unlike '?', there is nothing to download.",
    );
}

/// The section about where the stars are from and how far loading them is, with that in its header.
pub fn data_section(gaia3d: &Gaia3DState, offline: bool) -> Section {
    let missing = gaia3d.active_unloaded_count();
    let left = gaia3d.active_queue_len() + gaia3d.active_tiered_jobs_count();
    let (state, color) = if offline {
        (tf1("⏸ OFFLINE • {0} missing ('?')", missing), WARN)
    } else if left > 0 {
        (tf1("⏳ {0} left", left), BUSY)
    } else if missing > 0 {
        (tf1("⚠ {0} missing ('?')", missing), WARN)
    } else {
        (t("✔ Complete").to_string(), GOOD)
    };
    Section::new("Star Data & Downloads").state(state, color)
}

/// Returns whether to pause or resume downloads.
pub fn pause_button(ui: &mut Ui, offline: bool) -> bool {
    let (label, color) = if offline { (t("▶ Resume Net"), WARN) } else { (t("⏸ Pause All"), TEXT) };
    ui.small_button(RichText::new(label).color(color)).on_hover_text(t(PAUSE_HELP)).clicked()
}

const BASELINE_HELP: &str = "Only what Gaia itself knows: distances from the parallax or the spectrum of a star";
const MEMBERS_HELP: &str = "Distances by Bailer-Jones and Malhan, but stars on published lists of the Magellanic Clouds and of globular clusters are there. These have their published shapes, and the depth of each single star in them is simulated";
const UNCORRECTED_HELP: &str = "The same without ESA's corrections of known mistakes, as this map was until 31 December 2026";
const MODEL_HELP: &str = "Distances by Bailer-Jones and Malhan, which also use how stars move and where the Milky Way has its stars. Star clusters and other galaxies are often much too close with them";

const HAZE_HELP: &str = "The light of all stars that are too faint for a dot, which is what makes the Milky Way glow. It is drawn as soft blobs, and each step allows only half their size: sharper, but more to download and to draw. 0 is off";

/// Trouble that the user should see even if all sections are closed. The web version has its own.
#[cfg(not(target_arch = "wasm32"))]
pub fn notices(ui: &mut Ui, gaia3d: &mut Gaia3DState) {
    use crate::panel::{notice, BAD};
    if gaia3d.settings.project_stars_on_gpu {
        // The CPU is used although the GPU is selected.
        if let Some(reason) = gaia3d.cpu_projection_reason() {
            notice(ui, tf1("using the CPU: {0}", reason), WARN);
        }
    }
    if gaia3d.star_gpu.as_ref().is_some_and(|gpu| gpu.is_full()) {
        notice(ui, t("This view has more stars than fit on the graphics card. Zoom in, or show fewer"), BAD);
    }
    let quality = gaia3d.settings.night_haze_quality;
    if gaia3d.settings.realistic_photometry && quality > 0.0 {
        if let Some(e) = gaia3d.haze_error() {
            notice(ui, e.to_string(), WARN);
        }
        if let Some(fits) = gaia3d.haze_stats().and_then(|s| s.fits) {
            notice(ui, tf1("More haze than fits on the graphics card, so it is shown at quality {0}", format!("{fits:.1}")), WARN);
        }
    }
    if gaia3d.settings.show_haze_debug_help {
        let place = egui::pos2(ui.max_rect().right() + 18.0, 140.0);
        draw_haze_debug_help_window(ui.ctx(), &mut gaia3d.settings.show_haze_debug_help, place);
    }
}

/// Floating help card next to the haze debug controls explaining the color legend,
/// HUD/hover terminology, and a concise expert reminder of the GPU haze algorithm.
#[cfg(not(target_arch = "wasm32"))]
fn draw_haze_debug_help_window(ctx: &egui::Context, open: &mut bool, anchor: egui::Pos2) {
    let header_col = egui::Color32::from_rgb(130, 215, 255);
    let muted = egui::Color32::from_rgb(165, 178, 198);
    let body = egui::Color32::from_rgb(225, 232, 242);
    let code_col = egui::Color32::from_rgb(255, 224, 150);

    let swatch_row = |ui: &mut egui::Ui, color: egui::Color32, label: &str, desc: &str| {
        ui.horizontal_wrapped(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().rect_filled(rect, 2.0, color);
            ui.label(egui::RichText::new(label).strong().size(10.5).color(color));
            ui.label(egui::RichText::new("—").size(10.0).color(muted));
            ui.label(egui::RichText::new(desc).size(10.0).color(body));
        });
    };

    let term_row = |ui: &mut egui::Ui, term: &str, desc: &str| {
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(term).monospace().strong().size(10.0).color(code_col));
            ui.label(egui::RichText::new(desc).size(10.0).color(body));
        });
    };

    egui::Window::new("Haze Debug & Algorithm Guide")
        .id(egui::Id::new("haze_debug_help_window"))
        .open(open)
        .default_pos(anchor)
        .default_width(430.0)
        .max_height(560.0)
        .resizable(true)
        .collapsible(true)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                // 1. Color Legend
                ui.label(egui::RichText::new("OVERLAY LEGEND").strong().size(10.5).color(header_col));
                ui.add_space(2.0);
                swatch_row(
                    ui,
                    egui::Color32::from_rgb(80, 220, 255),
                    "4-star leaf  (Leaf 4★)",
                    "Deepest k-d tree node (≤ 4 faint stars). Cannot subdivide further.",
                );
                swatch_row(
                    ui,
                    egui::Color32::from_rgb(110, 235, 140),
                    "Below internal  (Below)",
                    "Internal k-d node inside a single star chunk, between chunk root and 4-star leaves.",
                );
                swatch_row(
                    ui,
                    egui::Color32::from_rgb(255, 195, 85),
                    "Whole chunk  (Chunk)",
                    "Root blob of one star chunk (already meets tol, or finer pieces are still streaming).",
                );
                swatch_row(
                    ui,
                    egui::Color32::from_rgb(235, 120, 255),
                    "Above chunks  (Above)",
                    "Coarse upper-tree node spanning multiple star chunks (distant Milky Way glow).",
                );
                swatch_row(
                    ui,
                    egui::Color32::from_rgb(255, 245, 160),
                    "Live chunk (dots)  (Live)",
                    "GPU-rebuilt per-chunk tree containing only non-dot stars so dot stars aren't double-counted.",
                );
                swatch_row(
                    ui,
                    egui::Color32::from_rgb(255, 175, 70),
                    "FROZEN CAM",
                    "3D frustum of the camera pose captured when Freeze selection was enabled.",
                );
                swatch_row(
                    ui,
                    egui::Color32::from_rgb(150, 170, 210),
                    "Star chunk AABB",
                    "Exact 3D bounding box of each frozen loaded star chunk (shown when both debug & freeze are on).",
                );
                ui.label(
                    egui::RichText::new("Hover a block: thick 3D box (±√3σ) + 3 orthogonal 1σ ellipsoid rings (XY, XZ, YZ).")
                        .size(9.5)
                        .italics()
                        .color(muted),
                );

                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);

                // 2. Terminology
                ui.label(egui::RichText::new("TERMINOLOGY (HUD & HOVER)").strong().size(10.5).color(header_col));
                ui.add_space(2.0);
                term_row(
                    ui,
                    "3D box (±√3σ):",
                    "Approximate k-d spatial cell reconstructed from GPU Node center & σ. Nodes omit exact min/max corners to stay ~5 B/node; a uniform 3D box has half-width √3·σ ≈ 1.732·σ.",
                );
                term_row(
                    ui,
                    "tol:",
                    "Screen blur-error budget set by Haze Quality (each +1.0 step halves allowed blur width; lower tol forces deeper descent).",
                );
                term_row(
                    ui,
                    "mip L0..L7 / L0=Npx:",
                    "Pyramid level the blob splats into. L0 is the 1/4-res base grid (e.g. 4 px cells); each level doubles cell size so every splat stays ~1–2 cells wide.",
                );
                term_row(
                    ui,
                    "1σ / 2.8σ reach:",
                    "Projected angular width of the Gaussian splat. Truncated smoothly at REACH = 2.8σ and renormalized (NORM) so total light is conserved.",
                );
                term_row(
                    ui,
                    "Screen-filling (>50%):",
                    "Blobs whose 2.8σ diameter covers >50% of the view — usually nearby 4-star leaves whose light smears thinly across the screen.",
                );
                term_row(
                    ui,
                    "flux / peak @ ±EV:",
                    "Integrated apparent light (light / (r² + s²), attenuated behind camera) and brightest linear pixel after ×2^EV (< 0.004 is < 1/255 sRGB, effectively black).",
                );

                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);

                // 3. Expert Reminder
                ui.label(egui::RichText::new("EXPERT REMINDER: GPU RENDERING ALGO (haze.wgsl)").strong().size(10.5).color(header_col));
                ui.add_space(2.0);
                term_row(
                    ui,
                    "1. BFS descent (prepare/descend):",
                    "Walks k-d tree roots on GPU. Swaps IS_CHUNK nodes to own_nodes (chunk_haze.wgsl) whenever a chunk has loaded dots. Frustum-culls at reach, then evaluates blur = (light/d²)·(s²/d²)·focal_pts² with s² = |σ|²/3, d² = |rel|² + s². Emits to chosen if blur ≤ tol or leaf — except ABOVE_CHUNKS nodes whose brightest star could beat faintest_mag, which force descent to avoid double-counting. Missing sub-pieces log into wanted for async streaming.",
                );
                term_row(
                    ui,
                    "2. Mip splat (blob/blob_fragment):",
                    "Widens 3D variance var3 = 1.5·σ² (WIDER = 1.5 closes inter-box seams), projects via perspective Jacobian to 2D covariance cov, picks mip L = floor(0.5·log2(λ_min)), adjusts cov (+0.2 at L0, -0.3 at L>0 to pre-compensate upsample blur), and additively splats a truncated 2.8σ Gaussian across 2×4 = 8 fp16 atlas copies (COPIES) to prevent fp16 rounding loss under heavy overdraw.",
                );
                term_row(
                    ui,
                    "3. Combine (rest → add_copies → add_levels):",
                    "Loaded non-dot stars outside live blobs splat bilinearly into L0 (rest). add_copies sums the 8 fp16 copies in fp32; add_levels sums L0 + cubic B-spline upsampled L1..Ln into the HDR Night-Sky buffer before glare & tone mapping.",
                );
                term_row(
                    ui,
                    "4. Freeze mode (draw_frozen):",
                    "Freezes loaded star bricks and the chosen blob buffer (skips prepare/descend & streaming) while re-running blob/add_copies/add_levels from the live flying camera.",
                );
            });
        });
}

const FAINTEST_HELP: &str = "Stars fainter than this are never dots, and their light joins the haze. Below it, the limit follows the exposure: magnitude 6.5 at 0 EV, 0.75 more per EV. Every magnitude more loads two to three times as many stars. At the left end, all light is haze";

const AT_LEAST_HELP: &str = "Draw stars at least down to this magnitude as dots, also at a low exposure that would leave them out";

const NOW_HELP: &str = "The limit at this exposure. Drag it to have the same one at every exposure";

const FADE_HELP: &str = "Let stars fade out within half a magnitude of the limit on both sides. While you fly, they then appear slowly instead of all at once";

const DUST_HELP: &str = "Show stars with the brightness and color that they would have without the dust in front of them, as Gaia estimates it. Stars without an estimate stay as they are. Many more stars become bright enough, so views need more data";
const NO_DUST_DATA: &str = "Only the newer DR4 files (chunk files) know which stars become bright enough without dust";

/// Whether to take away the dust in front of the stars of Gaia DR4.
fn dust_checkbox(ui: &mut Ui, gaia3d: &mut Gaia3DState) {
    let knows_dust = gaia3d.cache_backend == CacheBackend3D::Dr4 && gaia3d.dr4.knows_dust();
    let mut without = gaia3d.dr4.wants_no_dust();
    ui.add_enabled_ui(knows_dust, |ui| {
        checkbox(ui, &mut without, "Remove dust [X]", DUST_HELP).on_disabled_hover_text(t(NO_DUST_DATA));
    });
    if knows_dust {
        gaia3d.set_without_dust(without);
    }
}

/// [`Tone`] in the text of a view: all its settings in their order.
fn format_tone(t: &Tone) -> String {
    let parts = [t.contrast, t.hard_whites, t.colored_whites, t.gray_dark, t.sky_glow, t.spill, t.spill_growth];
    let parts = parts.map(|v| format!("{v:.2}")).join(":");
    format!("{parts}:{}:{:.2}", t.dither as u8, t.color)
}

fn parse_tone(text: &str) -> Option<Tone> {
    let mut parts: Vec<f32> = text.split(':').map(|v| v.parse().ok()).collect::<Option<_>>()?;
    if parts.len() == 8 {
        // From before there was a choice.
        parts.push(MAX_COLOR);
    }
    let &[contrast, hard_whites, colored_whites, gray_dark, sky_glow, spill, spill_growth, dither, color] =
        parts.as_slice()
    else {
        return None;
    };
    Some(Tone {
        contrast: contrast.clamp(CONTRASTS.0, CONTRASTS.1),
        hard_whites: hard_whites.clamp(0.0, 1.0),
        colored_whites: colored_whites.clamp(0.0, 1.0),
        gray_dark: gray_dark.clamp(0.0, 1.0),
        sky_glow: sky_glow.clamp(0.0, MAX_SKY_GLOW),
        spill: spill.clamp(0.0, 1.0),
        spill_growth: spill_growth.clamp(SPILL_GROWTHS.0, SPILL_GROWTHS.1),
        dither: dither != 0.0,
        color: color.clamp(0.0, MAX_COLOR),
    })
}

/// Draw how bright the screen is for how much light, compared to [`Tone::SOFT`].
fn tone_curve(ui: &mut egui::Ui, tone: &Tone, exposure_ev: f32, color: egui::Color32) {
    // Powers of two of the light.
    const LIGHTS: std::ops::RangeInclusive<f32> = -11.0..=7.0;
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 84.0), egui::Sense::hover());
    response.on_hover_text(t(
        "Light from left to right, doubling at each step, and shade on the screen from bottom to top. The thin line is Soft. The marks are sharp stars of these magnitudes at this exposure",
    ));
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, egui::Color32::from_black_alpha(90));
    let plot = rect.shrink2(egui::vec2(4.0, 6.0));
    let place = |light: f32, shade: f32| {
        egui::pos2(egui::remap(light, LIGHTS, plot.x_range()), egui::lerp(plot.bottom()..=plot.top(), shade))
    };
    let faint = egui::Color32::from_white_alpha(70);
    for mag in [0, 2, 4, 6, 8, 10] {
        let light = DOT_PEAK.log2() + exposure_ev - 0.4 * 10.0_f32.log2() * (mag as f32 - FLUX_ONE_MAG);
        if LIGHTS.contains(&light) {
            let line = [place(light, 0.0), place(light, 1.0)];
            painter.line_segment(line, egui::Stroke::new(1.0_f32, egui::Color32::from_white_alpha(18)));
            let text = egui::FontId::proportional(9.0);
            painter.text(line[1], egui::Align2::CENTER_TOP, mag.to_string(), text, faint);
        }
    }
    let curve = |tone: &Tone, stroke: egui::Stroke| {
        let steps = 0..=90;
        let points = steps.map(|i| egui::lerp(LIGHTS, i as f32 / 90.0)).map(|x| place(x, tone.shade(x.exp2())));
        painter.add(egui::Shape::line(points.collect(), stroke));
    };
    curve(&Tone::SOFT, egui::Stroke::new(1.0_f32, faint));
    curve(tone, egui::Stroke::new(1.8_f32, color));
}

/// The current view as text, see [`apply_view`].
pub fn format_view(gaia3d: &Gaia3DState, offline_mode: bool, viewport: egui::Vec2, dpi: f32) -> String {
    let c = &gaia3d.camera;
    let s = &gaia3d.settings;
    #[cfg(target_arch = "wasm32")]
    let sky = gaia3d.sky_link();
    #[cfg(not(target_arch = "wasm32"))]
    let sky = "";
    format!(
        "{sky}mode=3d tx={:.3} ty={:.3} tz={:.3} dist={:.3} yaw={:.4} pitch={:.4} fov={:.2} viz={} ev={:.2} nlim={} fade={} glow={} glare={:.2} gstart={:.2} blur={:.2} mblur={:.2} gcolor={} tone={} menus={} res={:.2} haze={:.1} mlim={:.1} slice={} dmin={:.1} dmax={:.1} focus={} fr={:.1} miss={} end={} jitter={} cat={} cache={} dr4d={} nodust={} offline={} size={}x{} dpi={:.2}",
        c.target.x,
        c.target.y,
        c.target.z,
        c.distance,
        c.yaw,
        c.pitch,
        c.fov_deg,
        if s.realistic_photometry { "hdr" } else { "dataviz" },
        s.exposure_ev,
        s.night_mag_limit,
        s.night_fade as u8,
        match s.night_glow {
            StarGlow::Eye => format!("eye:{}", s.night_eye_seed),
            glow => glow.config_key().to_string(),
        },
        s.night_glow_strength,
        s.night_glow_start,
        s.night_star_blur,
        s.night_motion_blur,
        s.night_star_colors as u8,
        format_tone(&s.night_tone),
        s.night_lights_menus as u8,
        s.night_resolution,
        s.night_haze_quality,
        s.viz_mag_limit,
        if s.use_dist_cutoff { 1 } else { 0 },
        s.min_dist_pc,
        s.max_dist_pc,
        if s.use_focus_cutoff { 1 } else { 0 },
        s.focus_radius_pc,
        s.missing_viz_mode.config_key(),
        s.show_data_end as u8,
        if s.transverse_jitter_experiment {
            format!("{:.2}:{}", s.transverse_jitter_scale, s.transverse_jitter_seed)
        } else {
            "off".to_string()
        },
        gaia3d.dr4.release(),
        gaia3d.cache_backend.cli_name(),
        gaia3d.dr4.distances as u8,
        gaia3d.dr4.wants_no_dust() as u8,
        if offline_mode { 1 } else { 0 },
        viewport.x.round() as u32,
        viewport.y.round() as u32,
        dpi,
    )
}

/// Whether a string from `Copy View` describes a view of the 3D map.
pub fn is_3d_view_config(cfg: &str) -> bool {
    cfg.split_whitespace()
        .any(|t| t == "mode=3d" || t.starts_with("tx=") || t.starts_with("yaw="))
}

/// Go to a view from [`format_view`]. Returns whether there was one, and whether it says to pause downloads.
pub fn apply_view(gaia3d: &mut Gaia3DState, cfg: &str) -> (bool, Option<bool>) {
    gaia3d.animation = None;
    gaia3d.visit = None;
    gaia3d.prev_view = None;
    #[cfg(target_arch = "wasm32")]
    gaia3d.sky.stop(&mut gaia3d.camera);
    let (mut applied_any, mut offline) = (false, None);
    for token in cfg.split_whitespace() {
        if let Some((k, v)) = token.split_once('=') {
            let b = v != "0" && v != "false";
            match k {
                "tx" => if let Ok(val) = v.parse::<f64>() { gaia3d.camera.target.x = val; applied_any = true; },
                "ty" => if let Ok(val) = v.parse::<f64>() { gaia3d.camera.target.y = val; applied_any = true; },
                "tz" => if let Ok(val) = v.parse::<f64>() { gaia3d.camera.target.z = val; applied_any = true; },
                "dist" => if let Ok(val) = v.parse::<f64>() { gaia3d.camera.distance = val; applied_any = true; },
                "yaw" => if let Ok(val) = v.parse::<f64>() { gaia3d.camera.yaw = val; applied_any = true; },
                "pitch" => if let Ok(val) = v.parse::<f64>() { gaia3d.camera.pitch = val; applied_any = true; },
                "fov" => if let Ok(val) = v.parse::<f64>() { gaia3d.camera.fov_deg = val.clamp(15.0, 110.0); applied_any = true; },
                "viz" => gaia3d.settings.realistic_photometry = v.eq_ignore_ascii_case("hdr"),
                "ev" => if let Ok(val) = v.parse::<f32>() { gaia3d.settings.exposure_ev = val; },
                "nlim" => {
                    gaia3d.settings.night_mag_limit = MagLimit::parse(v);
                }
                "glow" => {
                    let (key, seed) = v.split_once(':').unwrap_or((v, ""));
                    if let Some(glow) = StarGlow::from_config_key(key) {
                        gaia3d.settings.night_glow = glow;
                    }
                    if let Ok(seed) = seed.parse() {
                        gaia3d.settings.night_eye_seed = seed;
                    }
                }
                "glare" => if let Ok(val) = v.parse::<f32>() { gaia3d.settings.night_glow_strength = val; },
                "gstart" => if let Ok(val) = v.parse::<f32>() { gaia3d.settings.night_glow_start = val.clamp(GLOW_STARTS.0, GLOW_STARTS.1); },
                "blur" => if let Ok(val) = v.parse::<f32>() { gaia3d.settings.night_star_blur = val.clamp(STAR_BLURS.0, STAR_BLURS.1); },
                "mblur" => if let Ok(val) = v.parse::<f32>() { gaia3d.settings.night_motion_blur = val.clamp(0.0, 1.0); },
                "fade" => gaia3d.settings.night_fade = b,
                "gcolor" => gaia3d.settings.night_star_colors = b,
                "tone" => if let Some(tone) = parse_tone(v) { gaia3d.settings.night_tone = tone; },
                "menus" => gaia3d.settings.night_lights_menus = b,
                "res" => if let Ok(val) = v.parse::<f32>() { gaia3d.settings.night_resolution = val.clamp(0.25, 1.0); },
                "haze" => if let Ok(val) = v.parse::<f32>() { gaia3d.settings.night_haze_quality = val.clamp(0.0, MAX_HAZE_QUALITY); },
                "mlim" => if let Ok(val) = v.parse::<f32>() { gaia3d.settings.viz_mag_limit = val; },
                "slice" => gaia3d.settings.use_dist_cutoff = b,
                "dmin" => if let Ok(val) = v.parse::<f32>() { gaia3d.settings.min_dist_pc = val; },
                "dmax" => if let Ok(val) = v.parse::<f32>() { gaia3d.settings.max_dist_pc = val; },
                "focus" => gaia3d.settings.use_focus_cutoff = b,
                "fr" => if let Ok(val) = v.parse::<f32>() { gaia3d.settings.focus_radius_pc = val; },
                "lines" => gaia3d.settings.show_constellations = b,
                "miss" => {
                    if let Some(mode) = MissingDataVizMode::from_config_key(v) {
                        gaia3d.settings.missing_viz_mode = mode;
                    }
                }
                "end" => gaia3d.settings.show_data_end = b,
                // Scale and seed, or anything else to turn it off.
                "jitter" => {
                    let s = &mut gaia3d.settings;
                    let parts = v.split_once(':');
                    let parts = parts.map(|(scale, seed)| (scale.parse(), seed.parse()));
                    s.transverse_jitter_experiment = matches!(parts, Some((Ok(_), Ok(_))));
                    if let Some((Ok(scale), Ok(seed))) = parts {
                        (s.transverse_jitter_scale, s.transverse_jitter_seed) = (scale, seed);
                    }
                }
                "cat" => gaia3d.choose_dr4_release(v),
                "cache" => {
                    if let Some(b) = CacheBackend3D::from_cli_name(v) {
                        gaia3d.set_cache_backend(b);
                    }
                }
                "dr4d" => {
                    let i = v.parse::<usize>().ok();
                    if let Some(&d) = i.and_then(|i| Dr4Distances::CHOICES.get(i)) {
                        gaia3d.set_dr4_distances(d);
                    }
                }
                "nodust" => gaia3d.set_without_dust(b),
                "offline" => offline = Some(b),
                _ => {}
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    if applied_any && gaia3d.open_sky(cfg) {
        return (true, offline);
    }
    gaia3d.camera.clamp();
    (applied_any, offline)
}

/// Handle the keys of the 3D map. Returns whether to copy the view.
pub fn hotkeys(
    ctx: &egui::Context,
    gaia3d: &mut Gaia3DState,
    sidebar_open: &mut bool,
    toast_msg: &mut Option<(String, f64)>,
    now: f64,
) -> bool {
    if ctx.input(|i| crate::controls::has_command(&i.modifiers)) {
        return false;
    }
    ctx.input(|i| {
        if i.key_pressed(egui::Key::Tab) {
            *sidebar_open = !*sidebar_open;
        }
        if i.key_pressed(egui::Key::Slash) && !i.modifiers.shift {
            *sidebar_open = true;
            gaia3d.search.open();
        }
        if i.key_pressed(egui::Key::L) {
            gaia3d.settings.show_landmarks = !gaia3d.settings.show_landmarks;
        }
        if i.key_pressed(egui::Key::G) {
            gaia3d.settings.show_galactic_grid = !gaia3d.settings.show_galactic_grid;
        }
        if i.key_pressed(egui::Key::K) {
            gaia3d.settings.show_constellations = !gaia3d.settings.show_constellations;
        }
        if i.key_pressed(egui::Key::I) {
            gaia3d.toggle_isolation();
        }
        if i.key_pressed(egui::Key::P) {
            gaia3d.settings.error_bar_mode =
                gaia3d.settings.error_bar_mode.next();
        }
        if i.key_pressed(egui::Key::J) {
            gaia3d.settings.transverse_jitter_experiment =
                !gaia3d.settings.transverse_jitter_experiment;
        }
        if i.key_pressed(egui::Key::X) {
            if gaia3d.cache_backend == CacheBackend3D::Dr4 && gaia3d.dr4.knows_dust() {
                let without = !gaia3d.dr4.wants_no_dust();
                gaia3d.set_without_dust(without);
                let text = if without { t("Dust removed") } else { t("Dust is back") };
                *toast_msg = Some((text.to_string(), now + 2.0));
            } else {
                *toast_msg = Some((t(NO_DUST_DATA).to_string(), now + 4.0));
            }
        }
        if i.key_pressed(egui::Key::N) {
            gaia3d.settings.realistic_photometry =
                !gaia3d.settings.realistic_photometry;
        }
        if i.key_pressed(egui::Key::Escape) && !std::mem::take(&mut gaia3d.controls.show_list) {
            gaia3d.selected_star = None;
            gaia3d.selected_landmark = None;
            gaia3d.visit = None;
        }
        // In browsers, F1 opens the browser's own help.
        let is_f1 = cfg!(not(target_arch = "wasm32")) && i.key_pressed(egui::Key::F1);
        if i.key_pressed(egui::Key::Questionmark) || i.key_pressed(egui::Key::H) || is_f1 {
            gaia3d.controls.show_list = !gaia3d.controls.show_list;
        }
        if i.key_pressed(egui::Key::Num0) {
            fly_to_overview(gaia3d, now);
        }
        // The desktop app handles this key itself, because its 2D map is not part of this one.
        #[cfg(target_arch = "wasm32")]
        if i.key_pressed(egui::Key::V) {
            gaia3d.switch_sky(now);
        }
    });
    if gaia3d.search.is_opening() {
        // The key should not be typed into the field.
        ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Text(_))));
    }
    let (copy_c, shift_held) = ctx.input(|i| {
        (
            i.key_pressed(egui::Key::C) && !i.modifiers.ctrl && !i.modifiers.command,
            i.modifiers.shift,
        )
    });
    if !copy_c || shift_held {
        return copy_c;
    }
    let Some(star) = gaia3d.last_stats.hovered_star.or(gaia3d.selected_star) else {
        return true;
    };
    let (_, copy_txt) = star.identity_and_copy_text();
    ctx.copy_text(copy_txt.clone());
    *toast_msg = Some((tf1("Copied \"{0}\" to clipboard!", copy_txt), now + 2.5));
    false
}

/// What the user clicked in [`status_bar`].
#[derive(Default)]
pub struct StatusClicks {
    pub copy_view: bool,
    /// Only in the desktop app, because it needs files with all stars.
    pub perfect_view: bool,
    pub toggle_offline: bool,
}

/// Starts a perfect view, or shows how far it is, or the download of all stars for it. Returns whether to start one,
/// or to show the download.
#[cfg(not(target_arch = "wasm32"))]
fn perfect_view_button(
    ui: &mut egui::Ui,
    job: &mut Option<crate::perfect_view::Job>,
    downloaded: Option<f64>,
    toast_msg: &mut Option<(String, f64)>,
    now: f64,
) -> bool {
    if let Some(result) = job.as_ref().and_then(|j| j.result()) {
        let is_cancelled = job.take().is_some_and(|j| j.is_cancelled());
        *toast_msg = Some(match result {
            Ok(path) => (tf1("Saved {0}", path.display()), now + 20.0),
            Err(_) if is_cancelled => (t("Stopped the perfect view").to_string(), now + 2.5),
            Err(e) => (format!("{e:#}"), now + 20.0),
        });
    }
    let Some(job) = job else {
        if let Some(share) = downloaded {
            let text = tf1("All Stars {0}%", format!("{:.0}", (100.0 * share).floor()));
            return ui.small_button(text).on_hover_text(t("Downloading all stars for perfect views")).clicked();
        }
        return ui
            .small_button(t("Perfect View"))
            .on_hover_text(t(
                "Save this view with the light of every single star, however faint, as a JPEG file and as an OpenEXR file with the light before exposure and tone. This takes seconds up to a minute. It needs a download of all stars, about 18.5 GB, which it offers the first time. It does not limit distances to a slice or a focus.",
            ))
            .clicked();
    };
    let text = tf1("Perfect View {0}% ×", format!("{:.0}", 100.0 * job.progress.share()));
    if ui.small_button(text).on_hover_text(t("Stop")).clicked() {
        job.cancel();
    }
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
    false
}

/// What the bar below the 3D map shows.
pub fn status_bar(
    ui: &mut egui::Ui,
    gaia3d: &mut Gaia3DState,
    offline_mode: bool,
    toast_msg: &mut Option<(String, f64)>,
    now: f64,
) -> StatusClicks {
    let ctx = ui.ctx().clone();
    let mut clicks = StatusClicks::default();
    if ui.small_button(t("? Controls")).on_hover_text(t("List all mouse, touch and keyboard controls [?]")).clicked() {
        gaia3d.controls.show_list = !gaia3d.controls.show_list;
    }
    // There is no room for everything on phones. The panel has these buttons too.
    let is_narrow = ctx.screen_rect().width() < 600.0;
    if !is_narrow && ui
        .small_button(t("Copy View [Shift+C]"))
        .on_hover_text(t("Copy current 3D camera & display config to clipboard (pressing C with no hovered/pinned star also copies 3D view)"))
        .clicked()
    {
        clicks.copy_view = true;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        clicks.perfect_view = perfect_view_button(ui, &mut gaia3d.perfect_view, gaia3d.all_stars.share(), toast_msg, now);
    }
    ui.separator();
    if let Some((msg, until)) = &*toast_msg {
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
    if let Some(sel) = gaia3d.selected_star {
        let (disp, copy_txt) = sel.identity_and_copy_text();
        ui.label(
            egui::RichText::new(format!("📌 {}", disp))
                .strong()
                .size(11.0)
                .color(egui::Color32::from_rgb(255, 224, 130)),
        );
        if ui
            .small_button(t("Copy [C]"))
            .on_hover_text(tf1("Copy \"{0}\" to clipboard", &copy_txt))
            .clicked()
        {
            ctx.copy_text(copy_txt.clone());
            *toast_msg =
                Some((tf1("Copied \"{0}\" to clipboard!", copy_txt), now + 2.5));
        }
        if ui.small_button("×").on_hover_text(t("Unpin star [Esc]")).clicked() {
            gaia3d.selected_star = None;
        }
        ui.separator();
    }
    let c = &gaia3d.camera;
    #[cfg(target_arch = "wasm32")]
    let sky = gaia3d.sky.active.then(|| gaia3d.sky_text());
    #[cfg(not(target_arch = "wasm32"))]
    let sky = None;
    let place = if let Some(sky) = sky {
        sky
    } else if c.target.norm() + c.distance < 0.1 {
        t("Solar System").to_string()
    } else {
        let format = |pc| gaia3d.settings.format_dist(pc);
        tf2("Center {0} from the Sun • camera {1} away", format(c.target.norm()), format(c.distance))
    };
    let shown = tf1("{0} stars in view", grouped(gaia3d.last_stats.stars_drawn));
    let about_stars = star_counts(gaia3d);
    let active_batches = gaia3d.active_tiered_jobs_count();
    let active_leaves = gaia3d.in_flight_leaf_cells();
    let missing_vis = gaia3d.active_unloaded_count();
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let (btn_txt, btn_col) = if offline_mode {
            (t("⏸ OFFLINE"), egui::Color32::from_rgb(255, 198, 102))
        } else {
            (t("⏸ Pause Net"), egui::Color32::from_rgb(165, 185, 210))
        };
        if (!is_narrow || offline_mode) && ui
            .add(
                egui::Button::new(
                    egui::RichText::new(btn_txt)
                        .monospace()
                        .size(10.5)
                        .color(btn_col),
                )
                .selected(offline_mode),
            )
            .on_hover_text(t(PAUSE_HELP))
            .clicked()
        {
            clicks.toggle_offline = true;
        }

        let disk_total = gaia3d.disk_cached_cells_count();
        let kept = t(KEPT);
        if offline_mode || active_batches > 0 || missing_vis > 0 || disk_total > 0 {
            ui.separator();
            let (txt, col) = if offline_mode {
                (
                    tf3("⚠ {0} missing ('?') • {1} {2}", missing_vis, disk_total, kept),
                    egui::Color32::from_rgb(255, 198, 102),
                )
            } else if active_batches > 0 {
                (
                    tf4(
                        "⏳ 3D: fetching {0} / {1} rem • {2} {3}",
                        active_leaves,
                        gaia3d.active_queue_len(),
                        disk_total,
                        kept,
                    ),
                    egui::Color32::from_rgb(120, 225, 255),
                )
            } else if missing_vis > 0 {
                (
                    tf3("⚠ {0} missing ('?') • {1} {2}", missing_vis, disk_total, kept),
                    egui::Color32::from_rgb(255, 198, 102),
                )
            } else {
                (
                    tf2("✔ {0} cells {1}", disk_total, kept),
                    egui::Color32::from_rgb(125, 205, 160),
                )
            };
            ui.add(egui::Label::new(egui::RichText::new(txt).monospace().size(10.5).color(col)).truncate());
        }
        // Whatever room is left. Narrow windows and long translations have too little for all of it.
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            let info = |text: String, color| {
                egui::Label::new(egui::RichText::new(text).monospace().size(11.0).color(color)).truncate()
            };
            if ui.available_width() > 60.0 {
                ui.add(info(place, egui::Color32::from_rgb(190, 225, 255)));
            }
            if ui.available_width() > 60.0 {
                ui.separator();
                ui.add(info(shown, egui::Color32::from_rgb(255, 212, 118))).on_hover_text(about_stars);
            }
        });
    });
    clicks
}

/// What the number of stars in view means, and where the other ones are.
fn star_counts(gaia3d: &Gaia3DState) -> String {
    let has_haze = gaia3d.settings.realistic_photometry && gaia3d.settings.night_haze_quality > 0.0 && gaia3d.no_haze_because().is_none();
    let mut text = tf1("{0} stars have a dot in this view", grouped(gaia3d.last_stats.stars_drawn));
    text += "\n";
    text += &tf1("{0} are loaded, also those behind the camera and those that are too faint", grouped(gaia3d.last_stats.stars_total));
    if has_haze {
        text += "\n";
        text += t("The light of all fainter ones is in the haze");
    }
    text
}

/// Load what the camera sees, and draw it.
pub fn sky(
    ctx: &egui::Context,
    painter: &egui::Painter,
    rect: egui::Rect,
    gaia3d: &mut Gaia3DState,
    hover_pos: Option<egui::Pos2>,
    now: f64,
) -> Gaia3DFrameStats {
    // Browsers have no such clock.
    #[cfg(not(target_arch = "wasm32"))]
    let start = std::time::Instant::now();
    let held_camera = gaia3d.begin_viewport_frame(ctx, rect, now);
    gaia3d.update_visible_cell_streaming(rect, now);
    let stats = render_gaia_3d_viewport(ctx, painter, rect, gaia3d, hover_pos);
    gaia3d.end_viewport_frame(ctx, held_camera, now);
    #[cfg(not(target_arch = "wasm32"))]
    {
        gaia3d.frame_perf.map_ms = start.elapsed().as_secs_f32() * 1e3;
    }
    stats
}

/// Draw the 3D map in the rest of the window, and let the mouse and keyboard move the camera.
pub fn map(ui: &mut egui::Ui, gaia3d: &mut Gaia3DState, now: f64) {
    let ctx = ui.ctx().clone();
    let rect = ui.available_rect_before_wrap();
    let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());

    let before = (gaia3d.camera.target, gaia3d.camera.distance, gaia3d.camera.yaw, gaia3d.camera.pitch);
    let hover_pos = controls::steer(ui, gaia3d, &response);
    let c = &gaia3d.camera;
    let is_steered = before.0.sub(c.target).norm() > 0.0 || (before.1, before.2, before.3) != (c.distance, c.yaw, c.pitch);
    visits::step(&ctx, gaia3d, is_steered, now);

    let painter = ui.painter();
    let stats3d = sky(&ctx, painter, rect, gaia3d, hover_pos, now);
    gaia3d.controls.draw_sticks(painter, rect);
    watch_speed(gaia3d, now);

    if response.clicked() {
        let clicked = response.interact_pointer_pos();
        if let Some(cp) = clicked.filter(|&p| !gaia3d.controls.covers(rect, p)) {
            let mut hit_landmark = false;
            #[cfg(target_arch = "wasm32")]
            if let Some(photo) = gaia3d.sky.marks.iter().find(|(_, r)| r.contains(cp)).map(|m| m.0) {
                gaia3d.show_photo(photo, now);
                return end_map(&ctx, rect, gaia3d, stats3d, now);
            }
            for &(lm_idx, lm_rect) in &stats3d.clickable_landmarks {
                if lm_rect.contains(cp) {
                    gaia3d.fly_to_landmark(lm_idx, now);
                    hit_landmark = true;
                    break;
                }
            }
            if let Some((star, _)) = stats3d.clickable_stars.iter().find(|(_, r)| !hit_landmark && r.contains(cp)) {
                crate::star_search::show_star(gaia3d, *star, false, now);
                hit_landmark = true;
            }
            if !hit_landmark {
                // Click a star to pin it (for easy Copy [C]); click empty space to unpin
                gaia3d.selected_star = stats3d.hovered_star;
                #[cfg(target_arch = "wasm32")]
                if let Some(star) = gaia3d.selected_star.filter(|_| gaia3d.sky.active) {
                    gaia3d.sky.choose_distance(&mut gaia3d.camera, star.dist_pc as f64);
                }
                if gaia3d.visit.is_none() {
                    gaia3d.selected_landmark = None;
                }
            }
        }
    }
    end_map(&ctx, rect, gaia3d, stats3d, now);
}

/// What goes over the map.
fn end_map(ctx: &egui::Context, rect: egui::Rect, gaia3d: &mut Gaia3DState, stats3d: crate::gaia3d::Gaia3DFrameStats, now: f64) {
    gaia3d.last_stats = stats3d;
    visits::card(ctx, rect, gaia3d, now);
    controls::list_window(ctx, &mut gaia3d.controls);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tone_survives_being_copied_with_a_view() {
        let other = Tone { contrast: 1.25, colored_whites: 0.4, sky_glow: 3.5, spill: 0.35, color: 1.45, ..Tone::CRISP };
        for tone in [Tone::NATURAL, Tone::SOFT, Tone::CRISP, Tone::VIVID, other] {
            assert_eq!(parse_tone(&format_tone(&tone)), Some(tone));
        }
        assert_eq!(parse_tone("9:-1:2:0:0:0:1:1").map(|t| (t.contrast, t.hard_whites)), Some((CONTRASTS.1, 0.0)));
        assert_eq!(parse_tone("1:0:0"), None);
        // Views from before stars had a choice of colors keep the strong ones.
        let old = Tone { spill: 0.7, spill_growth: 0.5, ..Tone::VIVID };
        assert_eq!(parse_tone("1.20:0.50:0.00:0.50:1.00:0.70:0.50:1"), Some(old));
    }
}
