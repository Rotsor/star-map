//! `--verify-gpu-stars`: draw the same views with stars projected on the GPU and on the CPU, and
//! compare the images pixel by pixel. Uses the local cache only.
//!
//! This needs a real window, because the two paths share nothing below the GPU driver's level.

use crate::bench3d::for_each_tour_view;
use crate::gaia_boxes::BoxKey;
use crate::gaia_box_jobs::plan_box_jobs;
use crate::gaia3d::{
    render_gaia_3d_viewport, CacheBackend3D, ErrorBarMode, Gaia3DSettings, Gaia3DState,
    MissingDataVizMode, Star3D, NIGHT_MAG_LIMITS, NO_DOTS,
};
use crate::night_sky::{StarGlow, Tone, GLOW_STARTS, MAX_GLOW_STRENGTH};
use crate::wcs::Vec3;
use anyhow::{anyhow, Result};
use std::path::{Path, PathBuf};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Channel difference (of 255) that rounding and blending order can explain for sprites.
const SPRITE_TOLERANCE: u8 = 8;
/// The same for the night sky, where order does not matter.
const NIGHT_TOLERANCE: u8 = 2;
/// Share of pixels allowed beyond that, for stars falling on the other side of a pixel border.
const MAX_BAD_PIXELS: f64 = 1e-4;

#[derive(Clone, Copy)]
enum Place {
    At(Vec3),
    /// The most distant star in memory.
    FarthestStar,
    /// The Sun, with the night sky's brightest star just above the view.
    BelowBrightestStar,
}

struct Case {
    label: &'static str,
    target: Place,
    distance: f64,
    adjust: fn(&mut Gaia3DSettings),
}

/// Realistic Night-Sky mode at this exposure.
fn night(s: &mut Gaia3DSettings, exposure_ev: f32, limit: Option<f32>, glow: StarGlow) {
    s.realistic_photometry = true;
    (s.exposure_ev, s.night_mag_limit, s.night_glow) = (exposure_ev, limit, glow);
}

/// Labels cover light that spills over menus, which only the GPU takes into account.
fn without_labels(s: &mut Gaia3DSettings) {
    (s.show_landmarks, s.show_constellations, s.always_show_sun) = (false, false, false);
    (s.show_galactic_grid, s.show_cutoff_rings, s.show_m7_guide) = (false, false, false);
    (s.show_data_end, s.missing_viz_mode) = (false, MissingDataVizMode::Off);
}

fn cases() -> Vec<Case> {
    use StarGlow::{Eye, Hubble, Round, Webb};
    let sun = Place::At(Vec3::new(0.0, 0.0, 0.0));
    let m7 = Place::At(Vec3::new(278.4, -20.2, -21.9));
    let far = Place::FarthestStar;
    let below = Place::BelowBrightestStar;
    let case = |label, target, distance, adjust| Case { label, target, distance, adjust };
    vec![
        case("default view", sun, 240.0, |_| {}),
        case("faintest limit", sun, 240.0, |s| s.viz_mag_limit = 13.5),
        case("M7 close-up", m7, 65.0, |_| {}),
        case("far overview", sun, 3000.0, |_| {}),
        case("2000 pc away", Place::At(Vec3::new(1_180.0, 1_615.0, 20.0)), 240.0, |_| {}),
        case("distance slice", sun, 700.0, |s| {
            (s.use_dist_cutoff, s.min_dist_pc, s.max_dist_pc) = (true, 200.0, 400.0);
        }),
        case("focus sphere", m7, 65.0, |s| (s.use_focus_cutoff, s.focus_radius_pc) = (true, 25.0)),
        case("parallax error limit", sun, 240.0, |s| s.max_plx_rel_err_pct = 1.0),
        case("large bright sprites", sun, 240.0, |s| (s.star_size, s.brightness) = (2.2, 2.4)),
        case("error bars", m7, 65.0, |s| s.error_bar_mode = ErrorBarMode::AllVisible),
        case("next to a distant star", far, 0.08, |_| {}),
        case("night 0 EV", sun, 0.02, |s| night(s, 0.0, None, Eye)),
        case("night +3 EV, Hubble", sun, 0.02, |s| night(s, 3.0, None, Hubble)),
        case("night +6 EV, Webb", sun, 0.02, |s| night(s, 6.0, None, Webb)),
        case("night +6 EV to mag 13", sun, 0.02, |s| night(s, 6.0, Some(13.0), Round)),
        case("night +4 EV, another eye", sun, 0.02, |s| {
            night(s, 4.0, None, Eye);
            s.night_eye_seed = 7;
        }),
        case("night faintest limit", sun, 0.02, |s| {
            night(s, 6.0, Some(NIGHT_MAG_LIMITS.1), Eye);
        }),
        case("night next to a star", far, 0.08, |s| night(s, 6.0, None, Webb)),
        case("night at 50%", sun, 0.02, |s| {
            night(s, 6.0, None, Webb);
            s.night_resolution = 0.5;
        }),
        case("night at 75%", sun, 0.02, |s| {
            night(s, 3.0, None, Eye);
            s.night_resolution = 0.75;
        }),
        case("night below Sirius", below, 0.02, |s| {
            night(s, 3.0, None, Webb);
            s.night_glow_strength = 2.2;
        }),
        case("night, tight strong glow", sun, 0.02, |s| {
            night(s, 3.0, None, Round);
            (s.night_glow_start, s.night_glow_strength) = (GLOW_STARTS.0, MAX_GLOW_STRENGTH);
            (s.night_star_colors, s.night_tone.dither) = (true, true);
        }),
        case("night, tight glow, Eye", sun, 0.02, |s| {
            night(s, 6.0, None, Eye);
            (s.night_glow_start, s.night_star_colors) = (GLOW_STARTS.0, true);
        }),
        case("night, blurred, Webb", sun, 0.02, |s| {
            night(s, 5.0, None, Webb);
            (s.night_star_blur, s.night_star_colors, s.night_tone.dither) = (2.5, true, true);
        }),
        case("night, crisp tone", sun, 0.02, |s| {
            night(s, 4.0, None, Eye);
            s.night_tone = Tone::CRISP;
        }),
        case("night, other tone", sun, 0.02, |s| {
            night(s, 6.0, None, Round);
            s.night_tone = Tone {
                contrast: 0.8,
                hard_whites: 0.2,
                colored_whites: 0.8,
                gray_dark: 0.3,
                sky_glow: 3.0,
                ..Tone::SOFT
            };
        }),
        case("night, usual look", sun, 0.02, |s| {
            night(s, 3.0, None, Eye);
            (s.night_star_colors, s.night_tone) = (true, Tone::USUAL);
        }),
        case("night, vivid look", sun, 0.02, |s| {
            night(s, 5.0, None, Eye);
            (s.night_star_colors, s.night_tone) = (true, Tone::VIVID);
        }),
        case("night, spilled light", sun, 0.02, |s| {
            night(s, 6.0, None, Eye);
            s.night_tone = Tone { spill: 1.0, ..Tone::CRISP };
        }),
        case("night, spill at 75%", sun, 0.02, |s| {
            night(s, 5.0, None, Round);
            s.night_resolution = 0.75;
            s.night_tone = Tone { spill: 0.8, spill_growth: 0.9, colored_whites: 0.6, ..Tone::SOFT };
        }),
        case("night, light on menus", sun, 0.02, |s| {
            night(s, 6.0, None, Eye);
            (s.night_lights_menus, s.night_star_colors) = (true, true);
            s.night_tone = Tone { spill: 1.0, spill_growth: 0.8, ..Tone::VIVID };
            without_labels(s);
        }),
        case("night, menus at 75%", sun, 0.02, |s| {
            night(s, 5.0, None, Round);
            (s.night_lights_menus, s.night_resolution) = (true, 0.75);
            s.night_tone = Tone { spill: 0.8, spill_growth: 0.9, colored_whites: 0.6, ..Tone::SOFT };
            without_labels(s);
        }),
        case("night distance slice", sun, 0.02, |s| {
            night(s, 6.0, None, Hubble);
            (s.use_dist_cutoff, s.min_dist_pc, s.max_dist_pc) = (true, 200.0, 400.0);
        }),
        // Only with chunk files of DR4. Others have no haze.
        case("haze", sun, 0.02, |s| {
            night(s, 6.0, Some(8.0), Eye);
            s.night_haze_quality = 2.0;
        }),
        case("haze without dots", sun, 0.02, |s| {
            night(s, 5.0, Some(NO_DOTS), Eye);
            s.night_haze_quality = 5.0;
        }),
        case("haze at 75%, spill", sun, 0.02, |s| {
            night(s, 8.0, Some(7.0), Round);
            (s.night_haze_quality, s.night_resolution) = (1.0, 0.75);
            s.night_tone = Tone { spill: 0.8, spill_growth: 0.9, ..Tone::SOFT };
        }),
        case("haze, light on menus", sun, 0.02, |s| {
            night(s, 7.0, None, Eye);
            (s.night_haze_quality, s.night_lights_menus) = (3.0, true);
            s.night_tone = Tone { spill: 1.0, spill_growth: 0.8, ..Tone::VIVID };
            without_labels(s);
        }),
        case("strong jitter", sun, 240.0, |s| {
            (s.transverse_jitter_experiment, s.transverse_jitter_scale) = (true, 3.0);
        }),
        case("night far from the Sun", far, 1500.0, |s| night(s, 6.0, Some(13.0), Webb)),
        case("sprites after night sky", sun, 240.0, |_| {}),
    ]
}

/// Set up the camera and the settings of a view. With a folder for lists of stars, "the farthest star" is
/// the one found in the first run with that folder, so that different versions show the same views.
fn aim(state: &mut Gaia3DState, case: &Case, ids_dir: Option<&Path>) {
    state.settings = Gaia3DSettings::default();
    // Most cases are about the light itself, where a plain tone hides less.
    (state.settings.night_star_colors, state.settings.night_tone) = (false, Tone::SOFT);
    // The CPU cannot do this.
    state.settings.night_lights_menus = false;
    // Most are about the stars themselves.
    state.settings.night_haze_quality = 0.0;
    (case.adjust)(&mut state.settings);
    (state.camera.yaw, state.camera.pitch) = (-0.78, 0.42);
    let position = |s: &Star3D| Vec3::new(s.x as f64, s.y as f64, s.z as f64);
    state.camera.target = match case.target {
        Place::At(target) => target,
        Place::FarthestStar => {
            let file = ids_dir.map(|dir| dir.join("farthest_star.txt"));
            let known = file.as_ref().and_then(|f| std::fs::read_to_string(f).ok());
            let known: Option<Vec<f64>> =
                known.map(|text| text.split_whitespace().filter_map(|n| n.parse().ok()).collect());
            if let Some([x, y, z]) = known.as_deref() {
                Vec3::new(*x, *y, *z)
            } else {
                let bricks = state.bricks.bricks(state.cache_backend);
                let place = bricks
                    .flat_map(|b| b.stars.iter())
                    .max_by(|a, b| a.dist_pc.total_cmp(&b.dist_pc))
                    .map(position)
                    .unwrap_or_default();
                if let Some(file) = file {
                    let _ = std::fs::write(file, format!("{} {} {}", place.x, place.y, place.z));
                }
                place
            }
        }
        Place::BelowBrightestStar => {
            let app_mag = |s: &Star3D| s.abs_mag + 5.0 * s.dist_pc.log10() - 5.0;
            // Without the Sun itself.
            let stars = state.stars.stars.iter().filter(|s| s.dist_pc > 0.1);
            if let Some(star) = stars.min_by(|a, b| app_mag(a).total_cmp(&app_mag(b))) {
                let to = position(star).normalize();
                let outside = (state.camera.fov_deg * 0.5 + 1.5).to_radians();
                state.camera.yaw = to.y.atan2(to.x);
                state.camera.pitch = outside - to.z.asin();
            }
            Vec3::default()
        }
    };
    state.camera.distance = case.distance;
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    /// Draw on the GPU until every visible star is loaded and uploaded.
    Load,
    Gpu,
    Cpu,
}

struct Verify {
    state: Gaia3DState,
    cases: Vec<Case>,
    index: usize,
    phase: Phase,
    frames_in_phase: usize,
    gpu: Option<(Arc<egui::ColorImage>, usize)>,
    failures: Arc<Mutex<Vec<String>>>,
    /// Where to write the IDs of the stars in each view (`--ids <folder>`).
    ids_dir: Option<PathBuf>,
}

impl Verify {
    fn enter(&mut self, phase: Phase) {
        self.phase = phase;
        self.frames_in_phase = 0;
    }

    fn set_up(&mut self) {
        let case = &self.cases[self.index];
        let state = &mut self.state;
        if self.phase == Phase::Load && self.frames_in_phase == 0 {
            aim(state, case, self.ids_dir.as_deref());
        }
        state.settings.project_stars_on_gpu = self.phase != Phase::Cpu;
    }

    fn report(&mut self, cpu: &egui::ColorImage) {
        let label = self.cases[self.index].label;
        let cpu_count = self.state.last_stats.stars_drawn;
        let Some((gpu, gpu_count)) = self.gpu.take() else {
            return;
        };
        let night_sky = self.state.settings.realistic_photometry;
        let tolerance = if night_sky { NIGHT_TOLERANCE } else { SPRITE_TOLERANCE };
        let (mut sum, mut bad, mut worst) = (0_u64, 0_usize, 0_u8);
        // There is always some text at the top and at the bottom, which then covers light.
        let rows = if self.state.settings.night_lights_menus { cpu.size[1] / 10 } else { 0 };
        let shown = |image: &egui::ColorImage| {
            let end = image.pixels.len() - rows * image.size[0];
            image.pixels[rows * image.size[0]..end].to_vec()
        };
        for (a, b) in shown(&gpu).iter().zip(&shown(cpu)) {
            let diff = (0..3).map(|i| a[i].abs_diff(b[i])).max().unwrap_or(0);
            sum += diff as u64;
            bad += (diff > tolerance) as usize;
            worst = worst.max(diff);
        }
        let pixels = cpu.pixels.len().max(1) as f64;
        let ok = gpu.size == cpu.size
            && bad as f64 / pixels <= MAX_BAD_PIXELS
            && gpu_count == cpu_count
            && (cpu_count > 0 || self.state.settings.has_no_dots());
        println!(
            "{:<24} {:>8} stars (CPU {:>8}) | mean diff {:.3} | {:>5} px off by >{} | worst {:>3} | {}",
            label,
            gpu_count,
            cpu_count,
            sum as f64 / pixels,
            bad,
            tolerance,
            worst,
            if ok { "ok" } else { "FAILED" }
        );
        if !ok {
            self.failures.lock().unwrap().push(label.to_string());
        }
    }
}

impl eframe::App for Verify {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.request_repaint();
        let screenshot = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(image) = screenshot {
            if self.phase == Phase::Gpu {
                if let Some(reason) = self.state.cpu_projection_reason() {
                    println!("The GPU path is not in use: {}", reason);
                    self.failures.lock().unwrap().push(reason);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                let mut ids = self.state.star_counter.drawn_ids();
                let count = ids.len();
                ids.sort_unstable();
                let twice = ids.windows(2).filter(|w| w[0] == w[1] && w[0].1 != 0).count();
                if twice > 0 {
                    let label = self.cases[self.index].label;
                    println!("{}: {} stars are drawn twice", label, twice);
                    self.failures.lock().unwrap().push(format!("{} (stars drawn twice)", label));
                }
                if let Some(dir) = &self.ids_dir {
                    let bytes: Vec<u8> = ids.iter().flat_map(|(_, id)| id.to_le_bytes()).collect();
                    let name = self.cases[self.index].label.replace([' ', '%', '+', ','], "_");
                    if let Err(e) = std::fs::write(dir.join(name + ".ids"), bytes) {
                        println!("Cannot write the list of stars: {}", e);
                    }
                }
                self.gpu = Some((image, count));
                self.enter(Phase::Cpu);
            } else {
                self.report(&image);
                self.index += 1;
                self.enter(Phase::Load);
            }
        }
        if self.index >= self.cases.len() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        self.set_up();
        let rect = ctx.screen_rect();
        let state = &mut self.state;
        state.poll_background(1.0);
        state.update_visible_cell_streaming(rect, 1.0);
        let painter = ctx.layer_painter(egui::LayerId::background());
        state.last_stats = render_gaia_3d_viewport(ctx, &painter, rect, state, None);
        state.light_up(ctx);

        self.frames_in_phase += 1;
        let uploading = state.star_gpu.as_ref().is_some_and(|g| g.uploads_pending());
        let has_haze = state.settings.realistic_photometry
            && state.settings.night_haze_quality > 0.0
            && state.no_haze_because().is_none();
        let uploading = uploading || has_haze && !state.is_haze_settled();
        let settled = state.loading_keys.is_empty() && state.disk_loads_pending == 0 && !uploading;
        if self.phase == Phase::Load && settled && self.frames_in_phase > 10 {
            self.enter(Phase::Gpu);
        } else if self.phase != Phase::Load && self.frames_in_phase == 2 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        }
    }
}

/// `--ids <folder>`: where to write the IDs of the stars drawn in each view.
fn ids_dir() -> Option<PathBuf> {
    let args: Vec<String> = std::env::args().collect();
    args.iter().position(|a| a == "--ids").and_then(|i| args.get(i + 1)).map(PathBuf::from)
}

/// `--download-views`: download everything that [`run`] shows, without opening a window. With `--tour`,
/// download what the benchmark shows instead. With `--count-only`, only say how many queries are needed.
pub fn download_views(data_root: &Path) -> Result<()> {
    let flag = |name: &str| std::env::args().any(|a| a == name);
    let count_only = flag("--count-only");
    let mut state = Gaia3DState::new(data_root, None);
    state.set_offline_mode(count_only);
    state.ensure_default_loaded();
    let clock = Instant::now();
    let mut all_missing = BTreeSet::new();
    let mut visit = |state: &mut Gaia3DState, label: &str| {
        if count_only {
            state.update_visible_cell_streaming(VIEWPORT, clock.elapsed().as_secs_f64());
            all_missing.extend(state.direct_hpx_unloaded_visible.iter().map(|m| m.0));
        } else {
            download_view(state, label, clock);
        }
    };
    if flag("--tour") {
        for_each_tour_view(&mut state, visit);
    } else {
        for case in cases() {
            aim(&mut state, &case, ids_dir().as_deref());
            visit(&mut state, case.label);
        }
    }
    if count_only {
        let boxes: Vec<BoxKey> = all_missing.into_iter().collect();
        println!("{} boxes are missing: {} queries", boxes.len(), plan_box_jobs(&boxes).len());
    }
    Ok(())
}

const VIEWPORT: egui::Rect =
    egui::Rect { min: egui::Pos2::ZERO, max: egui::Pos2 { x: 1440.0, y: 900.0 } };

fn download_view(state: &mut Gaia3DState, label: &str, clock: Instant) {
    let start = Instant::now();
    let mut most_missing = 0;
    loop {
        let now = clock.elapsed().as_secs_f64();
        state.poll_background(now);
        state.update_visible_cell_streaming(VIEWPORT, now);
        let missing = state.active_unloaded_count();
        most_missing = most_missing.max(missing);
        if missing + state.disk_loads_pending + state.loading_keys.len() == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    println!(
        "{:<24} {:>5} boxes missing | {:>6.1} s | {:>9} stars in RAM, {} files",
        label,
        most_missing,
        start.elapsed().as_secs_f64(),
        state.loaded_star_count(),
        state.disk_cached_cells_count()
    );
}

pub fn run(data_root: &Path, backend: CacheBackend3D) -> Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1440.0, 900.0]),
        vsync: false,
        // egui_wgpu's interleaved-gradient-noise dithering adds fixed per-pixel noise before
        // premultiplied alpha blending, which compounds when dozens of faint CPU sprites overlap.
        dithering: false,
        wgpu_options: crate::wgpu_options(false),
        ..Default::default()
    };
    let data_root = data_root.to_path_buf();
    let ids_dir = ids_dir();
    let failures: Arc<Mutex<Vec<String>>> = Arc::default();
    let found = failures.clone();
    eframe::run_native(
        "Star Map GPU star check",
        options,
        Box::new(move |cc| {
            let mut state = Gaia3DState::new(&data_root, Some(cc.egui_ctx.clone()));
            state.set_offline_mode(true);
            state.ensure_default_loaded();
            state.set_cache_backend(backend);
            state.wait_for_dr4();
            state.enable_gpu_stars(cc);
            state.enable_haze(&cc.egui_ctx);
            Ok(Box::new(Verify {
                state,
                cases: cases(),
                index: 0,
                phase: Phase::Load,
                frames_in_phase: 0,
                gpu: None,
                failures: found,
                ids_dir,
            }))
        }),
    )
    .map_err(|e| anyhow!("eframe error: {}", e))?;
    let failures = failures.lock().unwrap();
    if failures.is_empty() {
        println!("GPU and CPU draw the same stars.");
        Ok(())
    } else {
        Err(anyhow!("GPU and CPU disagree: {}", failures.join(", ")))
    }
}
