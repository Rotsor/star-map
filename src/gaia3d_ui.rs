//! Controls of the 3D map that the desktop app and the web version share: the side panel, hotkeys, the
//! status bar, the mouse, and views as text.

use crate::controls;
use crate::dr4_store::Dr4Distances;
use crate::gaia3d::{
    render_gaia_3d_viewport, CacheBackend3D, Camera3D, Camera3DAnimation, ErrorBarMode, Gaia3DState,
    Landmark3DKind, MissingDataVizMode, MAX_HAZE_QUALITY, NIGHT_MAG_LIMITS, NO_DOTS,
};
use crate::i18n::{t, tf1, tf2, tf3, tf4, tf5};
use crate::night_sky::{
    StarGlow, Tone, CONTRASTS, DOT_PEAK, FLUX_ONE_MAG, GLOW_STARTS, MAX_COLOR, MAX_GLOW_STRENGTH, MAX_SKY_GLOW, SPILL_GROWTHS, STAR_BLURS,
};

/// Where the stars are that need no download.
const KEPT: &str = if cfg!(target_arch = "wasm32") { "loaded" } else { "on disk" };
const PAUSE_HELP: &str = if cfg!(target_arch = "wasm32") {
    "Pause or resume all downloads. Stars that this browser has kept still load"
} else {
    "Pause or resume ALL network downloads across 2D & 3D (offline test mode — disk cache still loads)"
};
const CYAN: egui::Color32 = egui::Color32::from_rgb(90, 215, 255);
const GREEN: egui::Color32 = egui::Color32::from_rgb(72, 232, 165);

/// The cards of the side panel about the view. Returns right ascension, declination and field of view if the
/// user wants to see that place on the 2D map.
pub fn view_cards(
    ui: &mut egui::Ui,
    gaia3d: &mut Gaia3DState,
    now: f64,
) -> Option<(f64, f64, f64)> {
    #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
    let mut jump_2d_coords: Option<(f64, f64, f64)> = None;

    crate::star_search::card(ui, gaia3d, now);

    // 1. Curated 3D View Presets Card
    layer_card(ui, true, CYAN, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(t("3D VIEW PRESETS"))
                    .strong()
                    .size(11.0)
                    .color(CYAN),
            );
            #[cfg(not(target_arch = "wasm32"))]
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button(t("M7 in 2D →"))
                    .on_hover_text(t("Switch back to 2D Sky Map centered on M7 (Ptolemy's Cluster)"))
                    .clicked()
                {
                    jump_2d_coords = Some((268.463, -34.793, 2.4));
                }
            });
        });
        ui.add_space(4.0);

        // Preset 1: Just M7 (isolated cluster, no constellations, Sun anchor & sightline visible, Data Viz)
        if ui
            .add_sized(
                [ui.available_width(), 26.0],
                egui::Button::new(
                    egui::RichText::new(t("★ Just M7 Cluster  [M]"))
                        .strong()
                        .size(11.5)
                        .color(CYAN),
                ),
            )
            .on_hover_text(t(
                "Isolates M7 (Ptolemy's Cluster, 38 pc sphere) in Data Viz mode — no constellations, minimal landmarks (only M7 & Solar System position/sightline)",
            ))
            .clicked()
        {
            gaia3d.apply_preset_just_m7(now);
        }
        ui.add_space(3.0);

        // Preset 2: Solar System & Local Neighborhood (Data Viz mode)
        if ui
            .add_sized(
                [ui.available_width(), 26.0],
                egui::Button::new(
                    egui::RichText::new(t("☀ Solar Neighborhood  (Data Viz)"))
                        .strong()
                        .size(11.5)
                        .color(egui::Color32::from_rgb(255, 214, 108)),
                ),
            )
            .on_hover_text(t(
                "Full 3D neighborhood around the Solar System (0–500 pc) in Data Viz mode with Galactic rings & curated landmarks",
            ))
            .clicked()
        {
            gaia3d.apply_preset_solar_neighborhood(now);
        }
        ui.add_space(3.0);

        // Preset 3: View from Earth (Realistic Night-Sky linear HDR mode, clean sky)
        if ui
            .add_sized(
                [ui.available_width(), 26.0],
                egui::Button::new(
                    egui::RichText::new(t("👁 View from Earth  (Night-Sky)"))
                        .strong()
                        .size(11.5)
                        .color(egui::Color32::from_rgb(155, 232, 190)),
                ),
            )
            .on_hover_text(t(
                "Stands inside the Solar System (0.02 pc) in Realistic Night-Sky linear HDR mode (+3 EV) — press [K] to toggle constellations",
            ))
            .clicked()
        {
            gaia3d.apply_preset_view_from_earth(now);
        }
    });

    // 2. Distance Cutoff Card
    layer_card(ui, true, egui::Color32::from_rgb(255, 206, 110), |ui| {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(t("DISTANCE CUTOFF (FROM SOLAR SYSTEM)"))
                    .strong()
                    .size(11.0)
                    .color(egui::Color32::from_rgb(255, 206, 110)),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let lbl = if gaia3d.settings.use_light_years {
                    t("ly")
                } else {
                    t("pc")
                };
                if ui
                    .small_button(lbl)
                    .on_hover_text(t("Toggle distance units between parsecs (pc) and light-years (ly)"))
                    .clicked()
                {
                    gaia3d.settings.use_light_years =
                        !gaia3d.settings.use_light_years;
                }
            });
        });

        ui.checkbox(
            &mut gaia3d.settings.use_dist_cutoff,
            t("Enable Sun Distance Slice"),
        )
        .on_hover_text(t(
            "Optional 3D tomography slice from the Solar System (off by default so stars are shown at every distance)",
        ));

        if gaia3d.settings.use_dist_cutoff {
            // Max heliocentric distance (logarithmic slider)
            ui.add(
                egui::Slider::new(&mut gaia3d.settings.max_dist_pc, 15.0..=12000.0)
                    .logarithmic(true)
                    .text(t("Max (pc)"))
                    .fixed_decimals(0),
            )
            .on_hover_text(t("Hide all stars farther than this distance from the Solar System"));

            // Min heliocentric distance
            let min_upper = (gaia3d.settings.max_dist_pc - 5.0).max(0.0);
            if gaia3d.settings.min_dist_pc > min_upper {
                gaia3d.settings.min_dist_pc = min_upper;
            }
            ui.add(
                egui::Slider::new(&mut gaia3d.settings.min_dist_pc, 0.0..=min_upper.max(1.0))
                    .text(t("Min (pc)"))
                    .fixed_decimals(0),
            )
            .on_hover_text(t("Hide foreground stars closer than this distance from the Solar System"));

            ui.label(
                egui::RichText::new(tf4(
                    "Active slice: {0}  →  {1}  ({2} / {3} stars)",
                    gaia3d
                        .settings
                        .format_dist(gaia3d.settings.min_dist_pc as f64),
                    gaia3d
                        .settings
                        .format_dist(gaia3d.settings.max_dist_pc as f64),
                    gaia3d.last_stats.stars_in_cutoff,
                    gaia3d.last_stats.stars_total,
                ))
                .monospace()
                .size(10.0)
                .color(egui::Color32::from_rgb(168, 195, 224)),
            );
        } else {
            ui.label(
                egui::RichText::new(tf1(
                    "No distance limit • {0} stars in RAM",
                    gaia3d.last_stats.stars_in_cutoff,
                ))
                .monospace()
                .size(10.0)
                .color(egui::Color32::from_rgb(145, 210, 175)),
            );
        }

        ui.add_space(3.0);
        ui.horizontal_wrapped(|ui| {
            if ui.small_button(t("All (No Slice)")).clicked() {
                gaia3d.settings.use_dist_cutoff = false;
                gaia3d.settings.use_focus_cutoff = false;
            }
            if ui.small_button(format!("100 {}", t("pc"))).clicked() {
                gaia3d.settings.use_dist_cutoff = true;
                gaia3d.settings.min_dist_pc = 0.0;
                gaia3d.settings.max_dist_pc = 100.0;
                gaia3d.settings.use_focus_cutoff = false;
            }
            if ui.small_button(format!("350 {}", t("pc"))).clicked() {
                gaia3d.settings.use_dist_cutoff = true;
                gaia3d.settings.min_dist_pc = 0.0;
                gaia3d.settings.max_dist_pc = 350.0;
                gaia3d.settings.use_focus_cutoff = false;
            }
            if ui
                .small_button(t("M7 Shell"))
                .on_hover_text(t("245–315 pc shell around M7"))
                .clicked()
            {
                gaia3d.settings.use_dist_cutoff = true;
                gaia3d.settings.min_dist_pc = 245.0;
                gaia3d.settings.max_dist_pc = 315.0;
                gaia3d.settings.use_focus_cutoff = false;
            }
            if ui
                .small_button(t("M7 Core"))
                .on_hover_text(t("36 pc sphere around current focus"))
                .clicked()
            {
                gaia3d.focus_and_isolate_m7(now, true);
            }
        });

        ui.add_space(4.0);
        ui.checkbox(
            &mut gaia3d.settings.use_focus_cutoff,
            t("Focus sphere cutoff around camera pivot"),
        )
        .on_hover_text(t("Keep only stars inside a 3D sphere centered on your current orbit target (e.g. M7)"));
        if gaia3d.settings.use_focus_cutoff {
            ui.add(
                egui::Slider::new(&mut gaia3d.settings.focus_radius_pc, 5.0..=600.0)
                    .logarithmic(true)
                    .text(t("Radius (pc)"))
                    .fixed_decimals(0),
            );
        }

        ui.add_space(4.0);
        ui.separator();
        ui.label(
            egui::RichText::new(t("PARALLAX UNCERTAINTY & ERROR BARS [P]"))
                .strong()
                .size(10.5)
                .color(egui::Color32::from_rgb(135, 225, 255)),
        );
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(t("Bars:")).size(10.5));
            for mode in [
                ErrorBarMode::Off,
                ErrorBarMode::HoverOnly,
                ErrorBarMode::AllVisible,
            ] {
                ui.selectable_value(
                    &mut gaia3d.settings.error_bar_mode,
                    mode,
                    mode.label(),
                );
            }
        });
        if gaia3d.settings.error_bar_mode != ErrorBarMode::Off {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(t("Scale:")).size(10.5));
                for &(sig, lbl) in &[(1.0_f32, "1σ"), (2.0, "2σ"), (3.0, "3σ"), (5.0, "5σ")] {
                    ui.selectable_value(
                        &mut gaia3d.settings.error_bar_sigma,
                        sig,
                        lbl,
                    );
                }
            });
        }
        ui.add(
            egui::Slider::new(&mut gaia3d.settings.max_plx_rel_err_pct, 0.5..=20.0)
                .logarithmic(true)
                .text(t("Max parallax error (%)"))
                .fixed_decimals(1),
        )
        .on_hover_text(t("Filter out stars with noisy Gaia parallaxes (e.g. set to 2% to keep only razor-sharp distances!)"));

        ui.add_space(4.0);
        ui.checkbox(
            &mut gaia3d.settings.transverse_jitter_experiment,
            t("Transverse σ_r jitter experiment [J]"),
        )
        .on_hover_text(t(
            "Adds independent random Gaussian offsets on the two axes perpendicular to the Sun–star line using each star's own 1σ radial parallax uncertainty — lets you visually test if cluster 'stretchiness' disappears!",
        ));
        if gaia3d.settings.transverse_jitter_experiment {
            ui.horizontal(|ui| {
                ui.add(
                    egui::Slider::new(
                        &mut gaia3d.settings.transverse_jitter_scale,
                        0.0..=2.0,
                    )
                    .text("× σ_r")
                    .fixed_decimals(2),
                );
                if ui
                    .small_button(t("Reseed"))
                    .on_hover_text(t("Draw a new independent random transverse realization"))
                    .clicked()
                {
                    gaia3d.settings.transverse_jitter_seed =
                        gaia3d.settings.transverse_jitter_seed.wrapping_add(1);
                }
            });
        }
    });

    // 3. Visual & Guide Toggles Card
    layer_card(ui, true, egui::Color32::from_rgb(140, 185, 230), |ui| {
        ui.label(
            egui::RichText::new(t("3D DISPLAY & PHOTOMETRY [N]"))
                .strong()
                .size(11.0)
                .color(egui::Color32::from_rgb(175, 210, 245)),
        );
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(
                &mut gaia3d.settings.realistic_photometry,
                false,
                t("Data Viz (Lift Dim)"),
            )
            .on_hover_text(t(
                "Compresses stellar dynamic range & keeps a dim-star visibility floor so faint cluster members stay visible from far away",
            ));
            ui.selectable_value(
                &mut gaia3d.settings.realistic_photometry,
                true,
                t("Realistic Night-Sky"),
            )
            .on_hover_text(t(
                "True exponential photon flux (10^-0.4m) with a real limiting-magnitude cutoff and no dim-star boost — stars fainter than m_lim genuinely vanish!",
            ));
        });

        if gaia3d.settings.realistic_photometry {
            ui.add(
                egui::Slider::new(&mut gaia3d.settings.exposure_ev, -3.0..=8.0)
                    .text(t("Exposure (EV)"))
                    .fixed_decimals(1),
            )
            .on_hover_text(t(
                "True linear photographic exposure (2^EV flux): +1 EV = 2× photons = +0.75 mag deeper. 0.0 EV ≈ dark-sky naked eye",
            ));
            ui.add(
                egui::Slider::new(&mut gaia3d.settings.night_glow_strength, 0.0..=MAX_GLOW_STRENGTH)
                    .text(t("Bright-Star Glow"))
                    .fixed_decimals(2),
            )
            .on_hover_text(t(
                "Light around very bright stars. Every star has the same glow in proportion to its brightness, but only bright ones have enough for it to show. The light is taken from the star itself, so its total stays right. 0.0 = bare dots",
            ));
            ui.add(
                egui::Slider::new(
                    &mut gaia3d.settings.night_glow_start,
                    GLOW_STARTS.0..=GLOW_STARTS.1,
                )
                .text(t("Glow Starts At (pt)"))
                .fixed_decimals(2),
            )
            .on_hover_text(t(
                "How far from the star its glow begins to fade. At 1.25, the glow is bright right next to the star, so brighter stars look larger. At 3.0, stars are small sharp dots in a faint haze",
            ));
            ui.add(
                egui::Slider::new(&mut gaia3d.settings.night_star_blur, STAR_BLURS.0..=STAR_BLURS.1)
                    .text(t("Star Blur (pt)"))
                    .fixed_decimals(1),
            )
            .on_hover_text(t(
                "Stars as large as on a coarser screen, with pixels of this many points. They look the same on every screen then. Rays and spikes stay as sharp as this screen can show them. 0.0 = the sharpest stars",
            ));
            ui.add(
                egui::Slider::new(&mut gaia3d.settings.night_motion_blur, 0.0..=1.0)
                    .text(t("Motion Blur"))
                    // Short, because a wide value pushes the label out of the panel.
                    .custom_formatter(|v, _| format!("{:.0}°", v * 360.0))
                    .custom_parser(|text| Some(text.trim().trim_end_matches('°').parse::<f64>().ok()? / 360.0)),
            )
            .on_hover_text(t(
                "Analytic line-segment motion blur: draws each moving star as a flux-conserving Gaussian streak from the previous frame. 180° (0.50) is cinema shutter; 360° (1.00) connects consecutive frames seamlessly",
            ));
            let small_label = |text: &str| {
                egui::RichText::new(text)
                    .size(10.0)
                    .color(egui::Color32::from_rgb(155, 175, 200))
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(small_label(t("Shutter:")));
                for (val, label) in [(0.0, t("Off")), (0.5, "180°"), (1.0, "360°")] {
                    let active = (gaia3d.settings.night_motion_blur - val).abs() < 0.01;
                    if ui.selectable_label(active, egui::RichText::new(label).size(10.0)).clicked() {
                        gaia3d.settings.night_motion_blur = val;
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(small_label(t("FPS limit:")));
                for (limit, label) in [
                    (0.0, t("Off")),
                    (60.0, "60"),
                    (30.0, "30"),
                    (24.0, "24"),
                    (15.0, "15"),
                    (10.0, "10"),
                    (5.0, "5"),
                ] {
                    let active = (gaia3d.settings.fps_limit - limit).abs() < 0.1;
                    if ui
                        .selectable_label(active, egui::RichText::new(label).size(10.0))
                        .on_hover_text(t("Cap the framerate to preview how motion blur looks at lower FPS"))
                        .clicked()
                    {
                        gaia3d.settings.fps_limit = limit;
                    }
                }
                if ui
                    .selectable_label(
                        gaia3d.settings.continuous_redraw,
                        egui::RichText::new(t("Always")).size(10.0),
                    )
                    .on_hover_text(t("Draw again and again, also while nothing changes, to measure the real speed. This needs more power"))
                    .clicked()
                {
                    gaia3d.settings.continuous_redraw = !gaia3d.settings.continuous_redraw;
                }
            });
            let perf = &gaia3d.frame_perf;
            if perf.avg_fps > 0.5 || perf.worst_cpu_ms > 0.05 {
                let worst_fps = if perf.worst_ms > 0.01 { 1000.0 / perf.worst_ms } else { 0.0 };
                let col = if perf.worst_ms > 40.0 {
                    egui::Color32::from_rgb(255, 130, 115)
                } else if perf.worst_ms > 18.0 {
                    egui::Color32::from_rgb(255, 200, 105)
                } else {
                    egui::Color32::from_rgb(125, 210, 175)
                };
                let has_cpu = perf.worst_cpu_ms > 0.001;
                let summary = match (perf.worst_ms > 0.01, has_cpu) {
                    (true, true) => format!(
                        "{:.1} fps  •  worst {:.1}ms ({:.0} fps)  •  cpu {:.1}ms",
                        perf.avg_fps, perf.worst_ms, worst_fps, perf.avg_cpu_ms
                    ),
                    (true, false) => format!(
                        "{:.1} fps  •  worst {:.1}ms ({:.0} fps)",
                        perf.avg_fps, perf.worst_ms, worst_fps
                    ),
                    (false, true) => format!("{:.1} fps  •  cpu {:.1}ms", gaia3d.measured_fps, perf.avg_cpu_ms),
                    (false, false) => format!("{:.1} fps", gaia3d.measured_fps),
                };
                let mut tip = format!(
                    "Rolling 1s window ({} frames):\n\
                     • Avg: {:.1} fps  ({:.2} ms/frame)\n\
                     • p95: {:.2} ms  ({:.1} fps)\n\
                     • Worst 1s: {:.2} ms  ({:.1} fps)",
                    perf.frames_1s,
                    perf.avg_fps,
                    perf.avg_ms,
                    perf.p95_ms,
                    if perf.p95_ms > 0.01 { 1000.0 / perf.p95_ms } else { 0.0 },
                    perf.worst_ms,
                    worst_fps,
                );
                if has_cpu {
                    tip.push_str(&format!(
                        "\n• CPU update(): avg {:.2} ms, worst {:.2} ms\n\
                         (High worst ms + low CPU ms = GPU/VSync wait; high CPU ms = CPU/UI work)",
                        perf.avg_cpu_ms, perf.worst_cpu_ms,
                    ));
                }
                ui.label(egui::RichText::new(summary).monospace().size(9.5).color(col))
                    .on_hover_text(tip);
            }
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut gaia3d.settings.night_star_colors, t("Colored Glow")).on_hover_text(t(
                    "Show the color of a bright star all over its glow. Otherwise the dim parts are gray, as dim light is for the eye",
                ));
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(small_label(t("Glow shape:")));
                for glow in StarGlow::ALL {
                    let tip = t(match glow {
                        StarGlow::Eye => "Uneven rays, as most people see around bright lights: from seams in the lens of the eye, eyelashes and small particles. Every star shows the same ones, because they come from the eye",
                        StarGlow::Round => "Soft round halo, as a perfectly even eye would see",
                        StarGlow::Hubble => "Four diffraction spikes, like in Hubble images",
                        StarGlow::Webb => "Six long and two short diffraction spikes, like in Webb images",
                    });
                    let text = egui::RichText::new(glow.label()).size(10.0);
                    ui.selectable_value(&mut gaia3d.settings.night_glow, glow, text)
                        .on_hover_text(tip);
                }
                if gaia3d.settings.night_glow == StarGlow::Eye {
                    let button = ui.small_button(egui::RichText::new(t("Another eye")).size(10.0));
                    if button.on_hover_text(t("Everyone sees other rays. Draw new ones")).clicked() {
                        let seed = &mut gaia3d.settings.night_eye_seed;
                        *seed = seed.wrapping_add(1);
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(small_label(t("Resolution:")));
                for (scale, label) in [(1.0, t("Full")), (0.75, "75%"), (0.5, "50%")] {
                    let text = egui::RichText::new(label).size(10.0);
                    ui.selectable_value(&mut gaia3d.settings.night_resolution, scale, text)
                        .on_hover_text(t(
                            "Night-Sky image pixels per screen pixel. Full is sharpest; lower is faster but blurs the stars",
                        ));
                }
            });
            haze_row(ui, gaia3d);
            // Without a change by the user, sliders still round.
            let auto_or_set = gaia3d.settings.limiting_mag();
            let mut limit = auto_or_set;
            let slider = egui::Slider::new(&mut limit, NO_DOTS..=NIGHT_MAG_LIMITS.1)
                .text(t("Faintest Star (mag)"))
                .custom_formatter(|v, _| {
                    if v < NIGHT_MAG_LIMITS.0 as f64 { t("None").to_string() } else { format!("{v:.1}") }
                });
            ui.add(slider).on_hover_text(t(FAINTEST_HELP));
            if (limit - auto_or_set).abs() > 0.06 {
                gaia3d.settings.night_mag_limit = Some(if limit < NIGHT_MAG_LIMITS.0 { NO_DOTS } else { limit });
            }
            let fade = egui::RichText::new(t("Fade at limit")).size(10.0);
            ui.checkbox(&mut gaia3d.settings.night_fade, fade).on_hover_text(t(FADE_HELP));
            ui.horizontal(|ui| {
                let text = egui::RichText::new(t("Auto limit (follows exposure)")).size(10.0);
                ui.selectable_value(&mut gaia3d.settings.night_mag_limit, None, text)
                    .on_hover_text(t("Stop where single stars become too dim to see: magnitude 6.5 at 0 EV, 0.75 more per EV"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button(t("👁 From Earth"))
                        .on_hover_text(t("Apply View from Earth preset (0.02 pc, +3 EV Night-Sky)"))
                        .clicked()
                    {
                        gaia3d.apply_preset_view_from_earth(now);
                    }
                });
            });
        } else {
            ui.add(
                egui::Slider::new(&mut gaia3d.settings.viz_mag_limit, 6.5..=13.5)
                    .text(t("Mag Limit"))
                    .suffix(" mag")
                    .fixed_decimals(1),
            )
            .on_hover_text(t(
                "Apparent magnitude cutoff from the 3D camera in Data Viz mode — controls faint-star visibility, which unloaded blocks show '?', and which 40 pc Gaia cells stream",
            ));
            ui.add(
                egui::Slider::new(&mut gaia3d.settings.brightness, 0.3..=2.4)
                    .text(t("Opacity Boost"))
                    .fixed_decimals(2),
            )
            .on_hover_text(t("Linearly scales sprite opacity (Data Viz mode; switch to Realistic Night-Sky for true photographic Exposure EV)"));
            ui.add(
                egui::Slider::new(&mut gaia3d.settings.star_size, 0.45..=2.2)
                    .text(t("Star Size"))
                    .fixed_decimals(2),
            )
            .on_hover_text(t("Scales scatter-plot star dot radius in screen pixels"));
        }
        #[cfg(not(target_arch = "wasm32"))]
        projection_row(ui, gaia3d);
        ui.horizontal_wrapped(|ui| {
            ui.toggle_value(&mut gaia3d.settings.show_landmarks, t("Landmarks [L]"));
            ui.toggle_value(&mut gaia3d.settings.show_constellations, t("Constellations [K]"));
            ui.toggle_value(&mut gaia3d.settings.show_galactic_grid, t("Grid [G]"));
            ui.toggle_value(&mut gaia3d.settings.show_m7_guide, t("M7 Guide"));
            ui.toggle_value(&mut gaia3d.settings.show_cutoff_rings, t("Cutoff Rings"));
            ui.toggle_value(&mut gaia3d.settings.always_show_sun, t("Pin Sun"));
            ui.toggle_value(&mut gaia3d.settings.stream_visible_cells, t("Live 3D Stream"))
                .on_hover_text(t("Download the stars that are visible from the camera, and keep them for next time"));
        });
    });

    // Only the night sky has this step.
    if gaia3d.settings.realistic_photometry {
        let exposure_ev = gaia3d.settings.exposure_ev;
        let settings = &mut gaia3d.settings;
        tone_card(ui, &mut settings.night_tone, exposure_ev);
        spill_card(
            ui,
            &mut settings.night_tone,
            &mut settings.night_lights_menus,
            &mut settings.night_cursor_occludes,
        );
    }

    // 3b. Missing Data Visualization Card
    let miss_enabled = gaia3d.settings.missing_viz_mode != MissingDataVizMode::Off;
    layer_card(
        ui,
        miss_enabled,
        egui::Color32::from_rgb(255, 198, 108),
        |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(t("MISSING DATA VISUALIZATION"))
                        .strong()
                        .size(11.0)
                        .color(egui::Color32::from_rgb(255, 206, 122)),
                );
                let n_unloaded = gaia3d.active_unloaded_count();
                let n_streaming = gaia3d.active_streaming_unloaded_count();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(if n_streaming > 0 {
                            tf2("{0} ({1} dl)", n_unloaded, n_streaming)
                        } else {
                            tf1("{0} blocks", n_unloaded)
                        })
                        .monospace()
                        .size(9.5)
                        .color(if n_unloaded > 0 {
                            egui::Color32::from_rgb(255, 198, 108)
                        } else {
                            egui::Color32::from_rgb(130, 195, 160)
                        }),
                    );
                });
            });

            ui.horizontal_wrapped(|ui| {
                let modes = [
                    (
                        MissingDataVizMode::Off,
                        "Hide unloaded-block indicators (show only loaded stars)",
                    ),
                    (
                        MissingDataVizMode::TranslucentCubes,
                        "Translucent 3D hatched/tinted wireframe cubes (or pieces of spherical shells for DR3) showing exact unloaded bounds",
                    ),
                    (
                        MissingDataVizMode::WholeCubeQuestionMarks,
                        "Fill everything that is not loaded with magnitude-calibrated '?' markers",
                    ),
                    (
                        MissingDataVizMode::VisiblePartsQuestionMarks,
                        "Fine 3×3×3 sub-grid: ONLY fill the parts of each cube where missing stars would actually be visible",
                    ),
                    (
                        MissingDataVizMode::FogOfWar,
                        "Soft volumetric amber/cyan 'fog of war' nebula mist (zero text clutter) that parts into crisp stars as batches arrive",
                    ),
                ];
                for (mode, tip) in modes {
                    ui.selectable_value(
                        &mut gaia3d.settings.missing_viz_mode,
                        mode,
                        mode.short_label(),
                    )
                    .on_hover_text(t(tip));
                }
            });

            ui.checkbox(&mut gaia3d.settings.show_data_end, t("× where Gaia's data ends"))
                .on_hover_text(t("Marks places where stars could be visible from the camera that are not in the map, because they are too faint or too far from the Sun for Gaia to measure their distance. Unlike '?', there is nothing to download."));

            if miss_enabled {
                ui.add(
                    egui::Slider::new(
                        &mut gaia3d.settings.missing_viz_opacity,
                        0.2..=2.0,
                    )
                    .text(t("Overlay Opacity"))
                    .fixed_decimals(2),
                )
                .on_hover_text(t("Scales visibility of amber (unloaded/offline) and cyan (streaming) missing-data indicators"));
            }
        },
    );

    // 4. Curated 3D Landmarks List
    layer_card(ui, true, GREEN, |ui| {
        ui.set_min_width(ui.available_width());
        let mut fly_idx: Option<usize> = None;
        let title = egui::RichText::new(t("3D LANDMARKS (CLICK TO FLY)"))
            .strong()
            .size(11.0)
            .color(GREEN);
        // Closed at first, because the list is longer than the rest of the panel.
        egui::CollapsingHeader::new(title).id_salt("landmarks_3d").show(ui, |ui| {
            // The search finds the thousands of other ones.
            for (idx, lm) in gaia3d.landmarks.iter().enumerate().filter(|(_, l)| l.priority > 0) {
                let is_sel = gaia3d.selected_landmark == Some(idx);

                ui.horizontal(|ui| {
                    let dist_txt = if lm.kind == Landmark3DKind::SolarSystem {
                        format!("0 {}", t("pc"))
                    } else {
                        gaia3d.settings.format_dist(lm.dist_pc)
                    };
                    let lbl = format!("{} {} ({})", lm.kind.glyph(), t(lm.short_name), dist_txt);
                    let rt = egui::RichText::new(lbl)
                        .size(11.0)
                        .color(if is_sel {
                            egui::Color32::WHITE
                        } else {
                            lm.kind.color()
                        });
                    let rt = if is_sel || lm.id == "m7" || lm.id == "solar_system" {
                        rt.strong()
                    } else {
                        rt
                    };
                    if ui
                        .add(egui::Button::new(rt).frame(is_sel))
                        .on_hover_text(format!("{}\n{}", t(lm.name), t(lm.note)))
                        .clicked()
                    {
                        fly_idx = Some(idx);
                    }
                });
            }
        });

        if let Some(idx) = fly_idx {
            gaia3d.fly_to_landmark(idx, now);
            // Gently ensure the target landmark isn't hidden by a tight slice
            if gaia3d.settings.use_dist_cutoff {
                let d = gaia3d.landmarks[idx].dist_pc as f32;
                if d > 0.0 && d > gaia3d.settings.max_dist_pc && d <= 11_500.0 {
                    gaia3d.settings.max_dist_pc = (d * 1.2).min(12_000.0);
                }
                if d > 0.0 && d < gaia3d.settings.min_dist_pc {
                    gaia3d.settings.min_dist_pc = (d * 0.85).max(0.0);
                }
            }
        }
    });
    jump_2d_coords
}

/// Whether the CPU or the GPU projects the stars.
#[cfg(not(target_arch = "wasm32"))]
fn projection_row(ui: &mut egui::Ui, gaia3d: &mut Gaia3DState) {
    let on_gpu = gaia3d.settings.project_stars_on_gpu;
    ui.horizontal_wrapped(|ui| {
        ui.label(
            egui::RichText::new(t("Star projection:"))
                .size(10.0)
                .color(egui::Color32::from_rgb(155, 175, 200)),
        );
        let choices = [
            (true, "GPU", "Keep stars in video memory and project them in a shader (fastest). Takes about 300 MB of video memory for 12 million stars, and Night-Sky up to about 60 MB more"),
            (false, "CPU", "Project stars on the CPU every frame. Slower with many stars — use it if stars look wrong or the graphics driver has trouble. Start with --cpu-stars to never use the GPU projection"),
        ];
        for (gpu, label, tip) in choices {
            if ui
                .selectable_label(on_gpu == gpu, egui::RichText::new(label).size(10.0))
                .on_hover_text(t(tip))
                .clicked()
            {
                gaia3d.set_project_stars_on_gpu(gpu);
            }
        }
        // Only when the CPU is used although the GPU is selected.
        if let Some(reason) = gaia3d.cpu_projection_reason().filter(|_| on_gpu) {
            ui.label(
                egui::RichText::new(tf1("using the CPU: {0}", reason))
                    .size(10.0)
                    .color(egui::Color32::from_rgb(255, 198, 108)),
            );
        }
    });
    if gaia3d.star_gpu.as_ref().is_some_and(|gpu| gpu.is_full()) {
        let text = t("This view has more stars than fit on the graphics card. Zoom in, or show fewer");
        ui.label(egui::RichText::new(text).size(10.0).color(egui::Color32::from_rgb(255, 145, 125)));
    }
}

/// Which stars of Gaia DR4 to show. The public files have distances from parallaxes and spectra. Other releases, which
/// only the desktop app can open, can have those of the catalogue `gdr4distvel`.
pub fn distances_row(ui: &mut egui::Ui, gaia3d: &mut Gaia3DState) {
    let small = |text: &str| egui::RichText::new(text).size(9.5);
    let mut chosen = gaia3d.dr4.distances;
    ui.horizontal_wrapped(|ui| {
        ui.label(small(t("Distances:")));
        if chosen == Dr4Distances::Parallax {
            ui.selectable_value(&mut chosen, Dr4Distances::Parallax, small(Dr4Distances::Parallax.ui_label()))
                .on_hover_text(t("Only stars whose parallax is known to better than 20%, the same rule as for DR3"));
        }
        #[cfg(not(target_arch = "wasm32"))]
        let is_distvel = gaia3d.dr4.active_release_entry().is_some_and(|r| r.recipe.distvel_mode == "prefer-kinegeo");
        #[cfg(target_arch = "wasm32")]
        let is_distvel = false;
        let help = if is_distvel {
            [
                "Stars whose measurement ESA does not mark as unreliable, at the distance from gdr4distvel. If the parallax is much too uncertain, that is mostly where a model of the Milky Way expects them",
                "Also stars that ESA marks as unreliable, and stars without any distance, on a sphere of 110 kpc around the Sun",
            ]
        } else {
            [
                "Stars whose distance is known to better than 20% from their parallax, or that Gaia estimated from their spectrum and brightness",
                "Also stars whose parallax is uncertain, or marked as unreliable by ESA. Their distances are rough guesses! Millions of distant stars are wrongly shown close to the Sun, as a cloud around it that does not exist.",
            ]
        };
        for (d, help) in Dr4Distances::UI_CHOICES.into_iter().zip(help) {
            ui.selectable_value(&mut chosen, d, small(t(d.ui_label()))).on_hover_text(t(help));
        }
    });
    gaia3d.set_dr4_distances(chosen);
    #[cfg(not(target_arch = "wasm32"))]
    if gaia3d.settings.realistic_photometry && gaia3d.settings.night_haze_quality > 0.0 {
        if let Some(reason) = gaia3d.no_haze_because() {
            if chosen == Dr4Distances::Parallax {
                ui.label(
                    egui::RichText::new(format!("⚠ {reason}"))
                        .size(9.5)
                        .color(egui::Color32::from_rgb(255, 198, 108)),
                );
            }
        }
    }
}

pub const BASELINE_HELP: &str = "The current stars, with distances from their parallax or their spectrum";
pub const UPCOMING_HELP: &str = "Better distances by Bailer-Jones and Malhan, which also use how stars move and where the Milky Way has its stars. Not ready yet";

const HAZE_HELP: &str = "The light of all stars that are too faint for a dot, which is what makes the Milky Way glow. It is drawn as soft blobs, and each step allows only half their size: sharper, but more to download and to draw. 0 is off";

/// How finely to draw the haze of the Milky Way.
fn haze_row(ui: &mut egui::Ui, gaia3d: &mut Gaia3DState) {
    let why_not = gaia3d.no_haze_because();
    let has_haze = why_not.is_none();
    let quality = &mut gaia3d.settings.night_haze_quality;
    let slider = egui::Slider::new(quality, 0.0..=MAX_HAZE_QUALITY)
        .text(t("Haze Quality"))
        .step_by(0.5)
        .custom_formatter(|v, _| if v == 0.0 { t("Off").to_string() } else { format!("{v:.1}") });
    ui.add_enabled(has_haze, slider)
        .on_hover_text(t(HAZE_HELP))
        .on_disabled_hover_text(why_not.unwrap_or_default());
    // The web version shows these with its other messages.
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut help_anchor: Option<egui::Pos2> = None;
        if has_haze && gaia3d.settings.night_haze_quality > 0.0 {
            ui.horizontal(|ui| {
                ui.checkbox(&mut gaia3d.settings.debug_haze_blocks, "Debug haze blocks")
                    .on_hover_text("Draw 3D ±√3σ boxes of the active haze blobs chosen by the GPU, color-coded by tree level, with hover metrics");
                ui.checkbox(&mut gaia3d.settings.freeze_selection, "Freeze selection")
                    .on_hover_text("Freeze the currently loaded star chunks and chosen haze blobs so you can fly around and inspect them in 3D");
                let btn = ui
                    .add(
                        egui::Button::new(egui::RichText::new("?").strong().size(10.0))
                            .selected(gaia3d.settings.show_haze_debug_help)
                            .min_size(egui::vec2(18.0, 16.0)),
                    )
                    .on_hover_text("Open reference card: debug legend, terminology, and haze rendering algorithm");
                help_anchor = Some(egui::pos2(btn.rect.right() + 18.0, (btn.rect.top() - 40.0).max(24.0)));
                if btn.clicked() {
                    gaia3d.settings.show_haze_debug_help = !gaia3d.settings.show_haze_debug_help;
                }
            });
        } else {
            ui.horizontal(|ui| {
                ui.checkbox(&mut gaia3d.settings.freeze_selection, "Freeze loaded stars")
                    .on_hover_text("Freeze the currently loaded star chunks so you can fly around and inspect them in 3D");
                let btn = ui
                    .add(
                        egui::Button::new(egui::RichText::new("?").strong().size(10.0))
                            .selected(gaia3d.settings.show_haze_debug_help)
                            .min_size(egui::vec2(18.0, 16.0)),
                    )
                    .on_hover_text("Open reference card: debug legend, terminology, and haze rendering algorithm");
                help_anchor = Some(egui::pos2(btn.rect.right() + 18.0, (btn.rect.top() - 40.0).max(24.0)));
                if btn.clicked() {
                    gaia3d.settings.show_haze_debug_help = !gaia3d.settings.show_haze_debug_help;
                }
            });
        }
        if gaia3d.settings.show_haze_debug_help {
            draw_haze_debug_help_window(
                ui.ctx(),
                &mut gaia3d.settings.show_haze_debug_help,
                help_anchor.unwrap_or_else(|| egui::pos2(360.0, 140.0)),
            );
        }
        let warn = |ui: &mut egui::Ui, text: String| {
            ui.label(egui::RichText::new(text).size(10.0).color(egui::Color32::from_rgb(255, 198, 108)));
        };
        if let Some(e) = gaia3d.haze_error() {
            warn(ui, e.to_string());
        }
        let quality = gaia3d.settings.night_haze_quality;
        if let Some(fits) = gaia3d.haze_stats().and_then(|s| s.fits).filter(|_| quality > 0.0) {
            warn(ui, tf1("More haze than fits on the graphics card, so it is shown at quality {0}", format!("{fits:.1}")));
        }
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

const FAINTEST_HELP: &str = "Stars fainter than this are not drawn as dots, and their light joins the haze. At the lower end, no star is a dot, and all light is haze. Every magnitude more loads two to three times as many stars";

const FADE_HELP: &str = "Let stars fade out within half a magnitude of the limit on both sides. While you fly, they then appear slowly instead of all at once";

const DUST_HELP: &str = "Show stars with the brightness and color that they would have without the dust in front of them, as Gaia estimates it. Stars without an estimate stay as they are. Many more stars become bright enough, so views need more data";
const NO_DUST_DATA: &str = "Only the newer DR4 files (chunk files) know which stars become bright enough without dust";

/// Whether to take away the dust in front of the stars of Gaia DR4.
pub fn dust_row(ui: &mut egui::Ui, gaia3d: &mut Gaia3DState) {
    let mut without = gaia3d.dr4.wants_no_dust();
    let text = egui::RichText::new(t("Remove dust [X]")).size(9.5);
    ui.add_enabled(gaia3d.dr4.knows_dust(), egui::Checkbox::new(&mut without, text))
        .on_hover_text(t(DUST_HELP))
        .on_disabled_hover_text(t(NO_DUST_DATA));
    if gaia3d.dr4.knows_dust() {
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

/// The card for how light becomes shades of the screen in the night sky.
fn tone_card(ui: &mut egui::Ui, tone: &mut Tone, exposure_ev: f32) {
    let color = egui::Color32::from_rgb(200, 170, 255);
    layer_card(ui, true, color, |ui| {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(t("TONE MAPPING")).strong().size(11.0).color(color))
                .on_hover_text(t("How the light of the stars becomes shades of your screen. The light itself stays the same"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // From right to left.
                for (preset, label, tip) in [
                    (Tone::VIVID, "Vivid", "Strong colors and more contrast"),
                    (Tone::CRISP, "Crisp", "Clear constellations: bright stars are crisp, and faint ones stay in the background"),
                    (Tone::NATURAL, "Natural", "A little more contrast than Soft, white sooner, and more color in dim light"),
                    (Tone::SOFT, "Soft", "As the eye does it: bright light is compressed smoothly, and dim light has little color"),
                ] {
                    // Spilling is a choice of its own.
                    let preset = Tone { spill: tone.spill, spill_growth: tone.spill_growth, ..preset };
                    let text = egui::RichText::new(t(label)).size(10.0);
                    ui.selectable_value(tone, preset, text).on_hover_text(t(tip));
                }
            });
        });
        tone_curve(ui, tone, exposure_ev, color);
        slider(ui, &mut tone.contrast, CONTRASTS.0..=CONTRASTS.1, "Contrast", "Above 1, bright stars stand out more from faint ones. Below 1, faint ones come forward. With high contrast, sharp stars can flicker a little as they move. Star Blur helps against that");
        slider(ui, &mut tone.hard_whites, 0.0..=1.0, "Hard Whites", "How soon bright light is fully white. At 0, very late, so that there are brighter shades left for bright stars. At 1, everything as bright as the screen is white, so bright stars become discs with a clear edge");
        slider(ui, &mut tone.sky_glow, 0.0..=MAX_SKY_GLOW, "Sky Glow", "Brightness of the sky between the stars. At 0, it is black");
        slider(ui, &mut tone.color, 0.0..=MAX_COLOR, "Color", "How colorful stars are. At 1, as real stars are to the eye, if they are bright enough. At 2, blue and orange stars are much easier to tell apart. At 0, everything is gray");
        slider(ui, &mut tone.gray_dark, 0.0..=1.0, "Gray Dark", "How much color dim light loses. At 1, as much as in the eye, which sees no color in the dark. At 0, faint stars are as colorful as bright ones");
        slider(ui, &mut tone.colored_whites, 0.0..=1.0, "Colored Whites", "No screen can show a strong color at full brightness. At 0, bright light keeps its brightness and fades to white. At 1, it keeps its color and gets less bright");
        ui.checkbox(&mut tone.dither, t("Smooth Shades")).on_hover_text(t(
            "Hide the rings in dark glows, which come from the few dark shades that a screen has, with a very fine pattern",
        ));
    });
}

/// The card for light that is too bright for its pixel. This works with every tone.
fn spill_card(ui: &mut egui::Ui, tone: &mut Tone, lights_menus: &mut bool, _cursor_occludes: &mut bool) {
    let color = egui::Color32::from_rgb(255, 214, 150);
    layer_card(ui, tone.spill > 0.0, color, |ui| {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(t("SPILL")).strong().size(11.0).color(color)).on_hover_text(t(
                "Light that is too bright for its pixel goes to the pixels around it. So the brightest stars become larger instead of all being equally white. Everything that the screen can show stays sharp",
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let usual = (Tone::USUAL.spill, Tone::USUAL.spill_growth);
                let mut chosen = (tone.spill, tone.spill_growth);
                // From right to left.
                for (preset, label, tip) in [
                    ((1.0, 0.9), "Large", "The brightest stars become large discs"),
                    (usual, "Medium", "The brightest stars are clearly larger than others, so that constellations stand out"),
                    ((0.0, tone.spill_growth), "Off", "Every star is as small as the screen allows"),
                ] {
                    let text = egui::RichText::new(t(label)).size(10.0);
                    ui.selectable_value(&mut chosen, preset, text).on_hover_text(t(tip));
                }
                (tone.spill, tone.spill_growth) = chosen;
            });
        });
        slider(ui, &mut tone.spill, 0.0..=1.0, "Amount", "How much of the light beyond full white goes to the pixels around it. At 0, it is lost. With hard whites, more light is beyond that");
        ui.add_enabled_ui(tone.spill > 0.0, |ui| {
            slider(ui, &mut tone.spill_growth, SPILL_GROWTHS.0..=SPILL_GROWTHS.1, "Growth", "How much larger stars get with more light. At 1, nearly all of their light is shown, and the brightest ones are huge. At 0.5, a star with 16 times the light has 4 times the area");
            ui.checkbox(lights_menus, t("Over Menus and Labels")).on_hover_text(t(
                "Let the light spill over labels and menus too, as if it did that in your eyes. Stars behind them do not spill any",
            ));
            #[cfg(target_arch = "wasm32")]
            ui.checkbox(_cursor_occludes, t("Cursor Blocks Light")).on_hover_text(t(
                "Use a custom pointer whose shape is known, so stars behind it do not spill light",
            ));
        });
    });
}

fn slider(ui: &mut egui::Ui, value: &mut f32, range: std::ops::RangeInclusive<f32>, label: &'static str, tip: &'static str) {
    ui.add(egui::Slider::new(value, range).text(t(label)).fixed_decimals(2)).on_hover_text(t(tip));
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
    format!(
        "mode=3d tx={:.3} ty={:.3} tz={:.3} dist={:.3} yaw={:.4} pitch={:.4} fov={:.2} viz={} ev={:.2} nlim={} fade={} glow={} glare={:.2} gstart={:.2} blur={:.2} mblur={:.2} gcolor={} tone={} menus={} res={:.2} haze={:.1} mlim={:.1} slice={} dmin={:.1} dmax={:.1} focus={} fr={:.1} miss={} end={} jitter={} cache={} dr4d={} nodust={} offline={} size={}x{} dpi={:.2}",
        c.target.x,
        c.target.y,
        c.target.z,
        c.distance,
        c.yaw,
        c.pitch,
        c.fov_deg,
        if s.realistic_photometry { "hdr" } else { "dataviz" },
        s.exposure_ev,
        s.night_mag_limit.map_or("auto".to_string(), |m| format!("{m:.1}")),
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
    gaia3d.prev_view = None;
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
                    gaia3d.settings.night_mag_limit =
                        v.parse::<f32>().ok().map(|m| m.clamp(NO_DOTS, NIGHT_MAG_LIMITS.1));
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
        if i.key_pressed(egui::Key::M) {
            gaia3d.apply_preset_just_m7(now);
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
        }
        // In browsers, F1 opens the browser's own help.
        let is_f1 = cfg!(not(target_arch = "wasm32")) && i.key_pressed(egui::Key::F1);
        if i.key_pressed(egui::Key::Questionmark) || i.key_pressed(egui::Key::H) || is_f1 {
            gaia3d.controls.show_list = !gaia3d.controls.show_list;
        }
        if i.key_pressed(egui::Key::Num0) {
            let def = Camera3D::default();
            gaia3d.animation = Some(Camera3DAnimation::new(
                &gaia3d.camera,
                def.target,
                def.distance,
                def.yaw,
                def.pitch,
                now,
                0.9,
            ));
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
    if ui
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
    if ui
        .small_button(t("★ Just M7 [M]"))
        .on_hover_text(t("Apply Just M7 Cluster preset"))
        .clicked()
    {
        gaia3d.apply_preset_just_m7(now);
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
    let p = gaia3d.camera.target;
    let p_dist = p.norm();
    let pivot_lbl = tf5(
        "Pivot Gal ({0}, {1}, {2}) pc  |  r={3}  |  Cam {4}",
        format!("{:+.0}", p.x),
        format!("{:+.0}", p.y),
        format!("{:+.0}", p.z),
        gaia3d.settings.format_dist(p_dist),
        gaia3d
            .settings
            .format_dist(gaia3d.camera.distance),
    );
    let slice_lbl = if gaia3d.settings.use_dist_cutoff {
        tf3(
            "Slice {0}–{1}  •  {2} stars",
            gaia3d
                .settings
                .format_dist(gaia3d.settings.min_dist_pc as f64),
            gaia3d
                .settings
                .format_dist(gaia3d.settings.max_dist_pc as f64),
            gaia3d.last_stats.stars_drawn,
        )
    } else {
        tf1("No distance limit  •  {0} stars", gaia3d.last_stats.stars_drawn)
    };
    let active_batches = gaia3d.active_tiered_jobs_count();
    let active_leaves = gaia3d.in_flight_leaf_cells();
    let missing_vis = gaia3d.active_unloaded_count();
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let (btn_txt, btn_col) = if offline_mode {
            (t("⏸ OFFLINE"), egui::Color32::from_rgb(255, 198, 102))
        } else {
            (t("⏸ Pause Net"), egui::Color32::from_rgb(165, 185, 210))
        };
        if ui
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
                ui.add(info(pivot_lbl, egui::Color32::from_rgb(190, 225, 255)));
            }
            if ui.available_width() > 60.0 {
                ui.separator();
                ui.add(info(slice_lbl, egui::Color32::from_rgb(255, 212, 118)));
            }
        });
    });
    clicks
}

/// Draw the 3D map in the rest of the window, and let the mouse and keyboard move the camera.
pub fn map(ui: &mut egui::Ui, gaia3d: &mut Gaia3DState, now: f64) {
    let ctx = ui.ctx().clone();
    let rect = ui.available_rect_before_wrap();
    let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());

    let hover_pos = controls::steer(ui, gaia3d, &response);

    let painter = ui.painter();
    let held_camera = gaia3d.begin_viewport_frame(&ctx, rect, now);
    gaia3d.update_visible_cell_streaming(rect, now);
    let stats3d = render_gaia_3d_viewport(
        &ctx,
        painter,
        rect,
        gaia3d,
        hover_pos,
    );
    gaia3d.end_viewport_frame(&ctx, held_camera, now);
    gaia3d.controls.draw_sticks(painter, rect);

    if response.clicked() {
        let clicked = response.interact_pointer_pos();
        if let Some(cp) = clicked.filter(|&p| !gaia3d.controls.covers(rect, p)) {
            let mut hit_landmark = false;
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
                gaia3d.selected_landmark = None;
            }
        }
    }
    gaia3d.last_stats = stats3d;
    controls::list_window(&ctx, &mut gaia3d.controls);
}

/// A row from right to left, for buttons followed by something that takes the rest of the width.
/// Content even slightly wider than the sidebar would make the sidebar grow with every frame.
pub fn row_from_right(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), add_contents);
    });
}

pub fn layer_card(
    ui: &mut egui::Ui,
    enabled: bool,
    accent: egui::Color32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let frame = egui::Frame::NONE
        .fill(if enabled {
            egui::Color32::from_rgb(17, 22, 36)
        } else {
            egui::Color32::from_rgb(13, 16, 26)
        })
        .stroke(egui::Stroke::new(
            if enabled { 1.2_f32 } else { 0.9_f32 },
            if enabled {
                accent.gamma_multiply(0.75)
            } else {
                egui::Color32::from_rgb(32, 40, 58)
            },
        ))
        .corner_radius(6.0)
        .inner_margin(7.0);
    frame.show(ui, add_contents);
    ui.add_space(4.0);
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
