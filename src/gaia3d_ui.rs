//! Controls of the 3D map that the desktop app and the web version share: the side panel, hotkeys, the
//! status bar, the mouse, and views as text.

use crate::dr4_store::Dr4Distances;
use crate::gaia3d::{
    render_gaia_3d_viewport, CacheBackend3D, Camera3D, Camera3DAnimation, ErrorBarMode, Gaia3DState,
    Landmark3DKind, MissingDataVizMode, NIGHT_MAG_LIMITS,
};
use crate::night_sky::StarGlow;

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

    // 1. Curated 3D View Presets Card
    layer_card(ui, true, CYAN, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("3D VIEW PRESETS")
                    .strong()
                    .size(11.0)
                    .color(CYAN),
            );
            #[cfg(not(target_arch = "wasm32"))]
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button("M7 in 2D →")
                    .on_hover_text("Switch back to 2D Sky Map centered on M7 (Ptolemy's Cluster)")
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
                    egui::RichText::new("★ Just M7 Cluster  [M]")
                        .strong()
                        .size(11.5)
                        .color(CYAN),
                ),
            )
            .on_hover_text(
                "Isolates M7 (Ptolemy's Cluster, 38 pc sphere) in Data Viz mode — no constellations, minimal landmarks (only M7 & Solar System position/sightline)",
            )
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
                    egui::RichText::new("☀ Solar Neighborhood  (Data Viz)")
                        .strong()
                        .size(11.5)
                        .color(egui::Color32::from_rgb(255, 214, 108)),
                ),
            )
            .on_hover_text(
                "Full 3D neighborhood around the Solar System (0–500 pc) in Data Viz mode with Galactic rings & curated landmarks",
            )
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
                    egui::RichText::new("👁 View from Earth  (Night-Sky)")
                        .strong()
                        .size(11.5)
                        .color(egui::Color32::from_rgb(155, 232, 190)),
                ),
            )
            .on_hover_text(
                "Stands inside the Solar System (0.02 pc) in Realistic Night-Sky linear HDR mode (+2 EV) — press [K] to toggle constellations",
            )
            .clicked()
        {
            gaia3d.apply_preset_view_from_earth(now);
        }
    });

    // 2. Distance Cutoff Card
    layer_card(ui, true, egui::Color32::from_rgb(255, 206, 110), |ui| {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("DISTANCE CUTOFF (FROM SOLAR SYSTEM)")
                    .strong()
                    .size(11.0)
                    .color(egui::Color32::from_rgb(255, 206, 110)),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let lbl = if gaia3d.settings.use_light_years {
                    "ly"
                } else {
                    "pc"
                };
                if ui
                    .small_button(lbl)
                    .on_hover_text("Toggle distance units between parsecs (pc) and light-years (ly)")
                    .clicked()
                {
                    gaia3d.settings.use_light_years =
                        !gaia3d.settings.use_light_years;
                }
            });
        });

        ui.checkbox(
            &mut gaia3d.settings.use_dist_cutoff,
            "Enable Sun Distance Slice",
        )
        .on_hover_text(
            "Optional 3D tomography slice from the Solar System (off by default so stars are shown at every distance)",
        );

        if gaia3d.settings.use_dist_cutoff {
            // Max heliocentric distance (logarithmic slider)
            ui.add(
                egui::Slider::new(&mut gaia3d.settings.max_dist_pc, 15.0..=12000.0)
                    .logarithmic(true)
                    .text("Max (pc)")
                    .fixed_decimals(0),
            )
            .on_hover_text("Hide all stars farther than this distance from the Solar System");

            // Min heliocentric distance
            let min_upper = (gaia3d.settings.max_dist_pc - 5.0).max(0.0);
            if gaia3d.settings.min_dist_pc > min_upper {
                gaia3d.settings.min_dist_pc = min_upper;
            }
            ui.add(
                egui::Slider::new(&mut gaia3d.settings.min_dist_pc, 0.0..=min_upper.max(1.0))
                    .text("Min (pc)")
                    .fixed_decimals(0),
            )
            .on_hover_text("Hide foreground stars closer than this distance from the Solar System");

            ui.label(
                egui::RichText::new(format!(
                    "Active slice: {}  →  {}  ({} / {} stars)",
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
                egui::RichText::new(format!(
                    "No distance limit • {} stars in RAM",
                    gaia3d.last_stats.stars_in_cutoff,
                ))
                .monospace()
                .size(10.0)
                .color(egui::Color32::from_rgb(145, 210, 175)),
            );
        }

        ui.add_space(3.0);
        ui.horizontal_wrapped(|ui| {
            if ui.small_button("All (No Slice)").clicked() {
                gaia3d.settings.use_dist_cutoff = false;
                gaia3d.settings.use_focus_cutoff = false;
            }
            if ui.small_button("100 pc").clicked() {
                gaia3d.settings.use_dist_cutoff = true;
                gaia3d.settings.min_dist_pc = 0.0;
                gaia3d.settings.max_dist_pc = 100.0;
                gaia3d.settings.use_focus_cutoff = false;
            }
            if ui.small_button("350 pc").clicked() {
                gaia3d.settings.use_dist_cutoff = true;
                gaia3d.settings.min_dist_pc = 0.0;
                gaia3d.settings.max_dist_pc = 350.0;
                gaia3d.settings.use_focus_cutoff = false;
            }
            if ui
                .small_button("M7 Shell")
                .on_hover_text("245–315 pc shell around M7")
                .clicked()
            {
                gaia3d.settings.use_dist_cutoff = true;
                gaia3d.settings.min_dist_pc = 245.0;
                gaia3d.settings.max_dist_pc = 315.0;
                gaia3d.settings.use_focus_cutoff = false;
            }
            if ui
                .small_button("M7 Core")
                .on_hover_text("36 pc sphere around current focus")
                .clicked()
            {
                gaia3d.focus_and_isolate_m7(now, true);
            }
        });

        ui.add_space(4.0);
        ui.checkbox(
            &mut gaia3d.settings.use_focus_cutoff,
            "Focus sphere cutoff around camera pivot",
        )
        .on_hover_text("Keep only stars inside a 3D sphere centered on your current orbit target (e.g. M7)");
        if gaia3d.settings.use_focus_cutoff {
            ui.add(
                egui::Slider::new(&mut gaia3d.settings.focus_radius_pc, 5.0..=600.0)
                    .logarithmic(true)
                    .text("Radius (pc)")
                    .fixed_decimals(0),
            );
        }

        ui.add_space(4.0);
        ui.separator();
        ui.label(
            egui::RichText::new("PARALLAX UNCERTAINTY & ERROR BARS [P]")
                .strong()
                .size(10.5)
                .color(egui::Color32::from_rgb(135, 225, 255)),
        );
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Bars:").size(10.5));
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
                ui.label(egui::RichText::new("Scale:").size(10.5));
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
                .text("Max parallax error (%)")
                .fixed_decimals(1),
        )
        .on_hover_text("Filter out stars with noisy Gaia parallaxes (e.g. set to 2% to keep only razor-sharp distances!)");

        ui.add_space(4.0);
        ui.checkbox(
            &mut gaia3d.settings.transverse_jitter_experiment,
            "Transverse σ_r jitter experiment [J]",
        )
        .on_hover_text(
            "Adds independent random Gaussian offsets on the two axes perpendicular to the Sun–star line using each star's own 1σ radial parallax uncertainty — lets you visually test if cluster 'stretchiness' disappears!",
        );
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
                    .small_button("Reseed")
                    .on_hover_text("Draw a new independent random transverse realization")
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
            egui::RichText::new("3D DISPLAY & PHOTOMETRY [N]")
                .strong()
                .size(11.0)
                .color(egui::Color32::from_rgb(175, 210, 245)),
        );
        ui.horizontal(|ui| {
            ui.selectable_value(
                &mut gaia3d.settings.realistic_photometry,
                false,
                "Data Viz (Lift Dim)",
            )
            .on_hover_text(
                "Compresses stellar dynamic range & keeps a dim-star visibility floor so faint cluster members stay visible from far away",
            );
            ui.selectable_value(
                &mut gaia3d.settings.realistic_photometry,
                true,
                "Realistic Night-Sky",
            )
            .on_hover_text(
                "True exponential photon flux (10^-0.4m) with a real limiting-magnitude cutoff and no dim-star boost — stars fainter than m_lim genuinely vanish!",
            );
        });

        if gaia3d.settings.realistic_photometry {
            ui.add(
                egui::Slider::new(&mut gaia3d.settings.exposure_ev, -3.0..=6.0)
                    .text("Exposure (EV)")
                    .fixed_decimals(1),
            )
            .on_hover_text(
                "True linear photographic exposure (2^EV flux): +1 EV = 2× photons = +0.75 mag deeper. 0.0 EV ≈ dark-sky naked eye",
            );
            ui.add(
                egui::Slider::new(&mut gaia3d.settings.night_glow_strength, 0.0..=2.2)
                    .text("Bright-Star Glow")
                    .fixed_decimals(2),
            )
            .on_hover_text(
                "Light around very bright stars. Every star has the same glow in proportion to its brightness, but only bright ones have enough for it to show. 0.0 = bare dots",
            );
            let small_label = |text: &str| {
                egui::RichText::new(text)
                    .size(10.0)
                    .color(egui::Color32::from_rgb(155, 175, 200))
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(small_label("Glow shape:"));
                for glow in StarGlow::ALL {
                    let tip = match glow {
                        StarGlow::Eye => "Uneven rays, as most people see around bright lights: from seams in the lens of the eye, eyelashes and small particles. Every star shows the same ones, because they come from the eye",
                        StarGlow::Round => "Soft round halo, as a perfectly even eye would see",
                        StarGlow::Hubble => "Four diffraction spikes, like in Hubble images",
                        StarGlow::Webb => "Six long and two short diffraction spikes, like in Webb images",
                    };
                    let text = egui::RichText::new(glow.label()).size(10.0);
                    ui.selectable_value(&mut gaia3d.settings.night_glow, glow, text)
                        .on_hover_text(tip);
                }
                if gaia3d.settings.night_glow == StarGlow::Eye {
                    let button = ui.small_button(egui::RichText::new("Another eye").size(10.0));
                    if button.on_hover_text("Everyone sees other rays. Draw new ones").clicked() {
                        let seed = &mut gaia3d.settings.night_eye_seed;
                        *seed = seed.wrapping_add(1);
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(small_label("Resolution:"));
                for (scale, label) in [(1.0, "Full"), (0.75, "75%"), (0.5, "50%")] {
                    let text = egui::RichText::new(label).size(10.0);
                    ui.selectable_value(&mut gaia3d.settings.night_resolution, scale, text)
                        .on_hover_text(
                            "Night-Sky image pixels per screen pixel. Full is sharpest; lower is faster but blurs the stars",
                        );
                }
            });
            // Without a change by the user, sliders still round.
            let auto_or_set = gaia3d.settings.limiting_mag();
            let mut limit = auto_or_set;
            let slider = egui::Slider::new(&mut limit, NIGHT_MAG_LIMITS.0..=NIGHT_MAG_LIMITS.1)
                .text("Faintest Star (mag)")
                .fixed_decimals(1);
            ui.add(slider)
                .on_hover_text(
                    "Stars fainter than this are neither loaded nor drawn. Far beyond Auto they are too dim to see one by one, but add up to the haze of the Milky Way. Every magnitude more loads two to three times as many stars",
                );
            if (limit - auto_or_set).abs() > 0.06 {
                gaia3d.settings.night_mag_limit = Some(limit);
            }
            ui.horizontal(|ui| {
                let text = egui::RichText::new("Auto limit (follows exposure)").size(10.0);
                ui.selectable_value(&mut gaia3d.settings.night_mag_limit, None, text)
                    .on_hover_text("Stop where single stars become too dim to see: magnitude 6.5 at 0 EV, 0.75 more per EV");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button("👁 From Earth")
                        .on_hover_text("Apply View from Earth preset (0.02 pc, +2 EV Night-Sky)")
                        .clicked()
                    {
                        gaia3d.apply_preset_view_from_earth(now);
                    }
                });
            });
        } else {
            ui.add(
                egui::Slider::new(&mut gaia3d.settings.viz_mag_limit, 6.5..=13.5)
                    .text("Mag Limit")
                    .suffix(" mag")
                    .fixed_decimals(1),
            )
            .on_hover_text(
                "Apparent magnitude cutoff from the 3D camera in Data Viz mode — controls faint-star visibility, which unloaded blocks show '?', and which 40 pc Gaia cells stream",
            );
            ui.add(
                egui::Slider::new(&mut gaia3d.settings.brightness, 0.3..=2.4)
                    .text("Opacity Boost")
                    .fixed_decimals(2),
            )
            .on_hover_text("Linearly scales sprite opacity (Data Viz mode; switch to Realistic Night-Sky for true photographic Exposure EV)");
            ui.add(
                egui::Slider::new(&mut gaia3d.settings.star_size, 0.45..=2.2)
                    .text("Star Size")
                    .fixed_decimals(2),
            )
            .on_hover_text("Scales scatter-plot star dot radius in screen pixels");
        }
        #[cfg(not(target_arch = "wasm32"))]
        projection_row(ui, gaia3d);
        ui.horizontal_wrapped(|ui| {
            ui.toggle_value(&mut gaia3d.settings.show_landmarks, "Landmarks [L]");
            ui.toggle_value(&mut gaia3d.settings.show_constellations, "Constellations [K]");
            ui.toggle_value(&mut gaia3d.settings.show_galactic_grid, "Grid [G]");
            ui.toggle_value(&mut gaia3d.settings.show_m7_guide, "M7 Guide");
            ui.toggle_value(&mut gaia3d.settings.show_cutoff_rings, "Cutoff Rings");
            ui.toggle_value(&mut gaia3d.settings.always_show_sun, "Pin Sun");
            ui.toggle_value(&mut gaia3d.settings.stream_visible_cells, "Live 3D Stream")
                .on_hover_text("Download the stars that are visible from the camera, and keep them for next time");
        });
    });

    // 3b. Missing Data Visualization Card
    let miss_enabled = gaia3d.settings.missing_viz_mode != MissingDataVizMode::Off;
    layer_card(
        ui,
        miss_enabled,
        egui::Color32::from_rgb(255, 198, 108),
        |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("MISSING DATA VISUALIZATION")
                        .strong()
                        .size(11.0)
                        .color(egui::Color32::from_rgb(255, 206, 122)),
                );
                let n_unloaded = gaia3d.active_unloaded_count();
                let n_streaming = gaia3d.active_streaming_unloaded_count();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(if n_streaming > 0 {
                            format!("{} ({} dl)", n_unloaded, n_streaming)
                        } else {
                            format!("{} blocks", n_unloaded)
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
                    .on_hover_text(tip);
                }
            });

            ui.checkbox(&mut gaia3d.settings.show_data_end, "× where Gaia's data ends")
                .on_hover_text("Marks places where stars could be visible from the camera that are not in the map, because they are too faint or too far from the Sun for Gaia to measure their distance. Unlike '?', there is nothing to download.");

            if miss_enabled {
                ui.add(
                    egui::Slider::new(
                        &mut gaia3d.settings.missing_viz_opacity,
                        0.2..=2.0,
                    )
                    .text("Overlay Opacity")
                    .fixed_decimals(2),
                )
                .on_hover_text("Scales visibility of amber (unloaded/offline) and cyan (streaming) missing-data indicators");
            }
        },
    );

    // 4. Curated 3D Landmarks List
    layer_card(ui, true, GREEN, |ui| {
        ui.set_min_width(ui.available_width());
        let mut fly_idx: Option<usize> = None;
        let title = egui::RichText::new("3D LANDMARKS (CLICK TO FLY)")
            .strong()
            .size(11.0)
            .color(GREEN);
        // Closed at first, because the list is longer than the rest of the panel.
        egui::CollapsingHeader::new(title).id_salt("landmarks_3d").show(ui, |ui| {
            for (idx, lm) in gaia3d.landmarks.iter().enumerate() {
                let is_sel = gaia3d.selected_landmark == Some(idx);

                ui.horizontal(|ui| {
                    let dist_txt = if lm.kind == Landmark3DKind::SolarSystem {
                        "0 pc".to_string()
                    } else {
                        gaia3d.settings.format_dist(lm.dist_pc)
                    };
                    let lbl = format!("{} {} ({})", lm.kind.glyph(), lm.short_name, dist_txt);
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
                        .on_hover_text(format!("{}\n{}", lm.name, lm.note))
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
            egui::RichText::new("Star projection:")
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
                .on_hover_text(tip)
                .clicked()
            {
                gaia3d.set_project_stars_on_gpu(gpu);
            }
        }
        // Only when the CPU is used although the GPU is selected.
        if let Some(reason) = gaia3d.cpu_projection_reason().filter(|_| on_gpu) {
            ui.label(
                egui::RichText::new(format!("using the CPU: {}", reason))
                    .size(10.0)
                    .color(egui::Color32::from_rgb(255, 198, 108)),
            );
        }
    });
}

/// Which stars of Gaia DR4 to show.
pub fn distances_row(ui: &mut egui::Ui, gaia3d: &mut Gaia3DState) {
    let small = |text: &str| egui::RichText::new(text).size(9.5);
    let mut chosen = gaia3d.dr4.distances;
    ui.horizontal(|ui| {
        ui.label(small("Distances:"));
        for (d, help) in Dr4Distances::CHOICES.into_iter().zip([
            "Only stars whose parallax is known to better than 20%, the same rule as for DR3",
            "Also stars whose distance Gaia estimated from their spectrum and brightness",
            "Also stars whose parallax is uncertain, or marked as unreliable by ESA. Their distances are rough guesses! Millions of distant stars are wrongly shown close to the Sun, as a cloud around it that does not exist.",
        ]) {
            ui.selectable_value(&mut chosen, d, small(d.label())).on_hover_text(help);
        }
    });
    gaia3d.set_dr4_distances(chosen);
}

/// The current view as text, see [`apply_view`].
pub fn format_view(gaia3d: &Gaia3DState, offline_mode: bool, viewport: egui::Vec2, dpi: f32) -> String {
    let c = &gaia3d.camera;
    let s = &gaia3d.settings;
    format!(
        "mode=3d tx={:.3} ty={:.3} tz={:.3} dist={:.3} yaw={:.4} pitch={:.4} fov={:.2} viz={} ev={:.2} nlim={} glow={} glare={:.2} res={:.2} mlim={:.1} slice={} dmin={:.1} dmax={:.1} focus={} fr={:.1} miss={} end={} jitter={} cache={} dr4d={} offline={} size={}x{} dpi={:.2}",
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
        match s.night_glow {
            StarGlow::Eye => format!("eye:{}", s.night_eye_seed),
            glow => glow.config_key().to_string(),
        },
        s.night_glow_strength,
        s.night_resolution,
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
                        v.parse::<f32>().ok().map(|m| m.clamp(NIGHT_MAG_LIMITS.0, NIGHT_MAG_LIMITS.1));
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
                "res" => if let Ok(val) = v.parse::<f32>() { gaia3d.settings.night_resolution = val.clamp(0.25, 1.0); },
                "mlim" => if let Ok(val) = v.parse::<f32>() { gaia3d.settings.viz_mag_limit = val; },
                "slice" => gaia3d.settings.use_dist_cutoff = b,
                "dmin" => if let Ok(val) = v.parse::<f32>() { gaia3d.settings.min_dist_pc = val; },
                "dmax" => if let Ok(val) = v.parse::<f32>() { gaia3d.settings.max_dist_pc = val; },
                "focus" => gaia3d.settings.use_focus_cutoff = b,
                "fr" => if let Ok(val) = v.parse::<f32>() { gaia3d.settings.focus_radius_pc = val; },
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
    ctx.input(|i| {
        if i.key_pressed(egui::Key::Tab) {
            *sidebar_open = !*sidebar_open;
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
        if i.key_pressed(egui::Key::N) {
            gaia3d.settings.realistic_photometry =
                !gaia3d.settings.realistic_photometry;
        }
        if i.key_pressed(egui::Key::Escape) {
            gaia3d.selected_star = None;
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
    *toast_msg = Some((format!("Copied \"{}\" to clipboard!", copy_txt), now + 2.5));
    false
}

/// What the user clicked in [`status_bar`].
#[derive(Default)]
pub struct StatusClicks {
    pub copy_view: bool,
    pub toggle_offline: bool,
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
    if ui
        .small_button("Copy View [Shift+C]")
        .on_hover_text("Copy current 3D camera & display config to clipboard (pressing C with no hovered/pinned star also copies 3D view)")
        .clicked()
    {
        clicks.copy_view = true;
    }
    if ui
        .small_button("★ Just M7 [M]")
        .on_hover_text("Apply Just M7 Cluster preset")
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
            .small_button("Copy [C]")
            .on_hover_text(format!("Copy \"{}\" to clipboard", copy_txt))
            .clicked()
        {
            ctx.copy_text(copy_txt.clone());
            *toast_msg =
                Some((format!("Copied \"{}\" to clipboard!", copy_txt), now + 2.5));
        }
        if ui.small_button("✖").on_hover_text("Unpin star [Esc]").clicked() {
            gaia3d.selected_star = None;
        }
        ui.separator();
    }
    let p = gaia3d.camera.target;
    let p_dist = p.norm();
    ui.label(
        egui::RichText::new(format!(
            "Pivot Gal ({:+.0}, {:+.0}, {:+.0}) pc  |  r={}  |  Cam {}",
            p.x,
            p.y,
            p.z,
            gaia3d.settings.format_dist(p_dist),
            gaia3d
                .settings
                .format_dist(gaia3d.camera.distance),
        ))
        .monospace()
        .size(11.0)
        .color(egui::Color32::from_rgb(190, 225, 255)),
    );
    ui.separator();
    let slice_lbl = if gaia3d.settings.use_dist_cutoff {
        format!(
            "Slice {}–{}  •  {} stars",
            gaia3d
                .settings
                .format_dist(gaia3d.settings.min_dist_pc as f64),
            gaia3d
                .settings
                .format_dist(gaia3d.settings.max_dist_pc as f64),
            gaia3d.last_stats.stars_drawn,
        )
    } else {
        format!("No distance limit  •  {} stars", gaia3d.last_stats.stars_drawn)
    };
    ui.label(
        egui::RichText::new(slice_lbl)
            .monospace()
            .size(11.0)
            .color(egui::Color32::from_rgb(255, 212, 118)),
    );
    let active_batches = gaia3d.active_tiered_jobs_count();
    let active_leaves = gaia3d.in_flight_leaf_cells();
    let missing_vis = gaia3d.active_unloaded_count();
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let (btn_txt, btn_col) = if offline_mode {
            ("⏸ OFFLINE", egui::Color32::from_rgb(255, 198, 102))
        } else {
            ("⏸ Pause Net", egui::Color32::from_rgb(165, 185, 210))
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
            .on_hover_text(PAUSE_HELP)
            .clicked()
        {
            clicks.toggle_offline = true;
        }

        let disk_total = gaia3d.disk_cached_cells_count();
        if offline_mode || active_batches > 0 || missing_vis > 0 || disk_total > 0 {
            ui.separator();
            let (txt, col) = if offline_mode {
                (
                    format!(
                        "⚠ {} missing ('?') • {} {KEPT}",
                        missing_vis, disk_total
                    ),
                    egui::Color32::from_rgb(255, 198, 102),
                )
            } else if active_batches > 0 {
                (
                    format!(
                        "⏳ 3D: fetching {} / {} rem • {} {KEPT}",
                        active_leaves,
                        gaia3d.active_queue_len(),
                        disk_total
                    ),
                    egui::Color32::from_rgb(120, 225, 255),
                )
            } else if missing_vis > 0 {
                (
                    format!(
                        "⚠ {} missing ('?') • {} {KEPT}",
                        missing_vis, disk_total
                    ),
                    egui::Color32::from_rgb(255, 198, 102),
                )
            } else {
                (
                    format!("✔ {} cells {KEPT}", disk_total),
                    egui::Color32::from_rgb(125, 205, 160),
                )
            };
            ui.label(egui::RichText::new(txt).monospace().size(10.5).color(col));
        }
    });
    clicks
}

/// Draw the 3D map in the rest of the window, and let the mouse and keyboard move the camera.
pub fn map(ui: &mut egui::Ui, gaia3d: &mut Gaia3DState, now: f64) {
    let ctx = ui.ctx().clone();
    let rect = ui.available_rect_before_wrap();
    let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());

    // Orbit (left drag) or Pan pivot (right/middle/shift+left drag, or two fingers)
    let shift = ctx.input(|i| i.modifiers.shift);
    let fingers = ctx.multi_touch().filter(|_| response.dragged());
    if response.dragged_by(egui::PointerButton::Secondary)
        || response.dragged_by(egui::PointerButton::Middle)
        || (response.dragged_by(egui::PointerButton::Primary) && shift)
        || fingers.is_some()
    {
        gaia3d.animation = None;
        // The first finger also counts as the pointer, which a pinch moves.
        let delta = fingers.map_or(response.drag_delta(), |f| f.translation_delta);
        let (_, right, up, _) = gaia3d.camera.basis();
        let scale = (gaia3d.camera.distance * 0.0018).max(0.01);
        let camera = &mut gaia3d.camera;
        let moved = right.scale(-delta.x as f64 * scale).add(up.scale(delta.y as f64 * scale));
        camera.target = camera.target.add(moved);
    } else if response.dragged_by(egui::PointerButton::Primary) {
        gaia3d.animation = None;
        let delta = response.drag_delta();
        gaia3d.camera.yaw -= delta.x as f64 * 0.0065;
        gaia3d.camera.pitch += delta.y as f64 * 0.0065;
        gaia3d.camera.clamp();
    }

    // Smooth exponential zoom on scroll / pinch
    if response.hovered() {
        let (scroll_y, zoom_delta) =
            ctx.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
        if scroll_y.abs() > 0.01 {
            gaia3d.animation = None;
            let factor = (-scroll_y as f64 * 0.0022).exp();
            gaia3d.camera.distance *= factor;
            gaia3d.camera.clamp();
        }
        if (zoom_delta - 1.0).abs() > 0.001 {
            gaia3d.animation = None;
            gaia3d.camera.distance /= zoom_delta as f64;
            gaia3d.camera.clamp();
        }
    }

    // Smooth WASD / QE free-fly pivot nudge
    if !ctx.wants_keyboard_input() {
        let dt = ctx.input(|i| i.stable_dt).clamp(0.001, 0.05) as f64;
        let (fw, bk, lf, rt, up_k, dn_k) = ctx.input(|i| {
            (
                i.key_down(egui::Key::W),
                i.key_down(egui::Key::S),
                i.key_down(egui::Key::A),
                i.key_down(egui::Key::D),
                i.key_down(egui::Key::E),
                i.key_down(egui::Key::Q),
            )
        });
        if fw || bk || lf || rt || up_k || dn_k {
            gaia3d.animation = None;
            let (_, right, up, forward) = gaia3d.camera.basis();
            let speed = (gaia3d.camera.distance * 0.85).max(3.0) * dt;
            if fw {
                gaia3d.camera.target =
                    gaia3d.camera.target.add(forward.scale(speed));
            }
            if bk {
                gaia3d.camera.target =
                    gaia3d.camera.target.add(forward.scale(-speed));
            }
            if rt {
                gaia3d.camera.target =
                    gaia3d.camera.target.add(right.scale(speed));
            }
            if lf {
                gaia3d.camera.target =
                    gaia3d.camera.target.add(right.scale(-speed));
            }
            if up_k {
                gaia3d.camera.target =
                    gaia3d.camera.target.add(up.scale(speed));
            }
            if dn_k {
                gaia3d.camera.target =
                    gaia3d.camera.target.add(up.scale(-speed));
            }
            ctx.request_repaint();
        }
    }

    let painter = ui.painter();
    gaia3d.update_visible_cell_streaming(rect, now);
    let stats3d = render_gaia_3d_viewport(
        &ctx,
        painter,
        rect,
        gaia3d,
        response.hover_pos(),
    );

    if response.clicked() {
        if let Some(cp) = response.interact_pointer_pos() {
            let mut hit_landmark = false;
            for &(lm_idx, lm_rect) in &stats3d.clickable_landmarks {
                if lm_rect.contains(cp) {
                    gaia3d.fly_to_landmark(lm_idx, now);
                    hit_landmark = true;
                    break;
                }
            }
            if !hit_landmark {
                // Click a star to pin it (for easy Copy [C]); click empty space to unpin
                gaia3d.selected_star = stats3d.hovered_star;
            }
        }
    }
    gaia3d.last_stats = stats3d;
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
