//! 3D frame-time benchmark (`--bench-3d` and `--bench-3d-window`, each with `[dr3|dr4]`).
//!
//! Flies a scripted tour through the real on-disk Gaia cache with networking disabled, driving the
//! exact per-frame path of the app (`poll_background` -> `update_visible_cell_streaming` ->
//! `render_gaia_3d_viewport`). The tour accumulates loaded data on purpose, to expose slowdowns that
//! build up over a session.
//!
//! The headless variant reports CPU time including egui tessellation, with stars drawn as meshes. The
//! window variant opens a real window without vsync and reports the time from frame to frame, so it
//! includes the GPU. Add `--cpu-stars` to measure it with stars projected on the CPU.
//!
//! `--bench-populate` measures the other half: how long the live archive takes to fill an empty cache
//! for three views.

use crate::strain::GpuTimes;
use crate::dr4_packed::{Block, Part};
use crate::dr4_source::Dr4Reader;
use crate::dr4_store::Dr4Distances;
use crate::gaia3d::{render_gaia_3d_viewport, CacheBackend3D, Gaia3DSettings, Gaia3DState};
use crate::gaia3d_ui;
use crate::night_sky::{CONTRASTS, GLOW_STARTS, MAX_GLOW_STRENGTH, STAR_BLURS, Tone};
use crate::star_render::settle_haze;
use crate::wcs::Vec3;
use anyhow::{anyhow, Context, Result};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Instant;

const FRAMES_PER_STAGE: usize = 60;
/// A place in the Galactic plane, 2,000 pc from the Sun and 54 degrees from the Galactic centre.
const DISTANT_VIEW: (f64, f64, f64) = (1_180.0, 1_615.0, 20.0);

struct Stage {
    label: &'static str,
    target: Vec3,
    dist: f64,
    /// `Some(ev)` renders in Realistic Night-Sky mode at that exposure, `None` in Data Viz mode.
    exposure_ev: Option<f32>,
    night_mag_limit: Option<f32>,
    mag_limit: f32,
    yaw_step: f64,
    /// Load everything the stage shows before it starts, to measure drawing alone.
    preload: bool,
    /// Changes to the usual looks of stars.
    looks: fn(&mut Gaia3DSettings),
}

fn stages() -> Vec<Stage> {
    let sun = Vec3::new(0.0, 0.0, 0.0);
    let m7 = Vec3::new(278.4, -20.2, -21.9);
    let m6 = Vec3::new(480.0, -35.0, -10.0);
    let lagoon = Vec3::new(1240.0, 120.0, -25.0);
    let distant = Vec3::new(DISTANT_VIEW.0, DISTANT_VIEW.1, DISTANT_VIEW.2);
    let viz = |label, target, dist, mag_limit, yaw_step| Stage {
        label,
        target,
        dist,
        exposure_ev: None,
        night_mag_limit: None,
        mag_limit,
        yaw_step,
        preload: false,
        looks: |_| {},
    };
    let night = |label, exposure_ev, night_mag_limit| Stage {
        exposure_ev: Some(exposure_ev),
        night_mag_limit,
        preload: true,
        ..viz(label, sun, 0.02, 11.0, 0.05)
    };
    vec![
        viz("solar neighborhood", sun, 240.0, 11.0, 0.05),
        viz("M7 close-up", m7, 65.0, 11.0, 0.05),
        viz("M6 mid-range", m6, 140.0, 11.5, 0.05),
        viz("Lagoon", lagoon, 300.0, 11.5, 0.05),
        viz("2000 pc away", distant, 240.0, 11.0, 0.05),
        viz("3000 pc overview", sun, 3000.0, 11.0, 0.05),
        viz("deep neighborhood", sun, 240.0, 13.0, 0.05),
        Stage { preload: true, ..viz("faintest limit", sun, 240.0, 13.5, 0.05) },
        viz("back at the Sun", sun, 240.0, 11.0, 0.05),
        viz("Sun, camera still", sun, 240.0, 11.0, 0.0),
        Stage { preload: false, ..night("night sky +3 EV", 3.0, None) },
        night("night sky +6 EV", 6.0, None),
        night("+6 EV to mag 13", 6.0, Some(13.0)),
        Stage { target: m7, dist: 1244.0, ..night("night overview", 5.7, None) },
        Stage {
            looks: |s| {
                (s.night_glow_start, s.night_glow_strength) = (GLOW_STARTS.0, MAX_GLOW_STRENGTH);
            },
            ..night("+6 EV, tight glow", 6.0, None)
        },
        Stage { looks: |s| s.night_star_blur = 1.0, ..night("+6 EV, 1 pt blur", 6.0, None) },
        Stage { looks: |s| s.night_star_blur = STAR_BLURS.1, ..night("+6 EV, 4 pt blur", 6.0, None) },
        Stage { looks: |s| s.night_motion_blur = 0.5, ..night("+6 EV, mblur 180", 6.0, None) },
        Stage { looks: |s| s.night_motion_blur = 1.0, ..night("+6 EV, mblur 360", 6.0, None) },
        Stage {
            yaw_step: 0.006,
            looks: |s| s.night_motion_blur = 1.0,
            ..night("+6 EV, slow mblur", 6.0, None)
        },
        Stage { looks: |s| s.night_motion_blur = 0.5, ..night("mag 13, mblur 180", 6.0, Some(13.0)) },
        Stage { looks: |s| s.night_motion_blur = 1.0, ..night("mag 13, mblur 360", 6.0, Some(13.0)) },
        Stage { looks: |s| s.night_tone.contrast = CONTRASTS.0, ..night("+6 EV, low contrast", 6.0, None) },
        Stage { looks: |s| s.night_tone = Tone::SOFT, ..night("+6 EV, soft tone", 6.0, None) },
        // The only stage for the jitter experiment, which matters little by now.
        Stage {
            looks: |s| s.transverse_jitter_experiment = true,
            ..viz("jitter experiment", sun, 240.0, 11.0, 0.05)
        },
    ]
}

impl Stage {
    fn aim(&self, state: &mut Gaia3DState) {
        state.camera.target = self.target;
        state.camera.distance = self.dist;
        state.camera.pitch = 0.42;
        state.camera.yaw = -0.78;
        let usual = Gaia3DSettings::default();
        let s = &mut state.settings;
        (s.night_glow_start, s.night_glow_strength) = (usual.night_glow_start, usual.night_glow_strength);
        (s.night_star_blur, s.night_tone) = (usual.night_star_blur, usual.night_tone);
        s.night_motion_blur = usual.night_motion_blur;
        s.transverse_jitter_experiment = usual.transverse_jitter_experiment;
        (self.looks)(s);
        state.settings.realistic_photometry = self.exposure_ev.is_some();
        state.settings.exposure_ev = self.exposure_ev.unwrap_or(0.0);
        state.settings.night_mag_limit = self.night_mag_limit.into();
        state.settings.viz_mag_limit = self.mag_limit;
    }
}

/// Point the camera at places along the whole tour of the benchmark, one after the other.
pub fn for_each_tour_view(state: &mut Gaia3DState, mut visit: impl FnMut(&mut Gaia3DState, &str)) {
    const STEP: usize = 5;
    for stage in stages() {
        stage.aim(state);
        for i in 0..=FRAMES_PER_STAGE / STEP {
            state.camera.yaw = -0.78 + stage.yaw_step * (i * STEP) as f64;
            visit(state, &format!("{} {}", stage.label, i));
        }
    }
}

fn quantile(values: &mut [f64], q: f64) -> f64 {
    values.sort_by(|a, b| a.total_cmp(b));
    if values.is_empty() {
        return 0.0;
    }
    values[((values.len() - 1) as f64 * q).round() as usize]
}

struct Tour {
    /// Text of Copy View to measure instead of the stages.
    view: Option<String>,
    ctx: egui::Context,
    state: Gaia3DState,
    stages: Vec<Stage>,
    frame: usize,
    viewport: egui::Rect,
    upd_ms: Vec<f64>,
    draw_ms: Vec<f64>,
    all_ms: Vec<f64>,
}

impl Tour {
    fn new(data_root: &Path, backend: &str, ctx: Option<egui::Context>) -> Result<Self> {
        let backend = CacheBackend3D::from_cli_name(backend)
            .ok_or_else(|| anyhow!("Unknown cache backend '{}'", backend))?;
        let start = Instant::now();
        let mut state = Gaia3DState::new(data_root, ctx.clone());
        let ctx = ctx.unwrap_or_default();
        state.set_offline_mode(true);
        state.set_cache_backend(backend);
        state.ensure_default_loaded();
        state.wait_for_dr4();
        let args: Vec<String> = std::env::args().collect();
        // Which DR4 stars to show: 0, 1 or 2, like `dr4d=` in `--view`.
        let choice = args.iter().position(|a| a == "--dr4-distances").and_then(|i| args.get(i + 1));
        if let Some(i) = choice.and_then(|v| v.parse::<usize>().ok()) {
            state.set_dr4_distances(*Dr4Distances::CHOICES.get(i).context("no such choice")?);
        }
        if let Some(i) = args.iter().position(|a| a == "--haze") {
            state.settings.night_haze_quality =
                args.get(i + 1).and_then(|v| v.parse().ok()).context("--haze needs a quality from 0 to 5")?;
            state.enable_haze(&ctx);
        }
        if let Some(i) = args.iter().position(|a| a == "--resolution") {
            state.settings.night_resolution =
                args.get(i + 1).and_then(|v| v.parse().ok()).context("--resolution needs a number from 0.25 to 1")?;
        }
        let view = args.iter().position(|a| a == "--view").and_then(|i| args.get(i + 1)).cloned();
        // Only stages with this in their names.
        let only = args.iter().position(|a| a == "--stages").and_then(|i| args.get(i + 1));
        println!(
            "Startup: {:.0} ms with {} files",
            start.elapsed().as_secs_f64() * 1e3,
            state.disk_cached_cells_count()
        );
        println!("3D bench: backend={} frames/stage={}", backend.cli_name(), FRAMES_PER_STAGE);
        println!(
            "{:<20} {:>9} {:>8} | {:>8} {:>8} | {:>8} {:>8} | {:>8} {:>8} {:>8}",
            "stage (ms)", "in RAM", "drawn", "upd p50", "upd max", "draw p50", "draw max",
            "all p50", "all p95", "all max"
        );
        Ok(Self {
            view: view.clone(),
            ctx,
            state,
            stages: stages()
                .into_iter()
                .take(if view.is_some() { 1 } else { usize::MAX })
                .filter(|s| only.is_none_or(|only| s.label.contains(only.as_str())))
                .map(|s| Stage { preload: s.preload || args.iter().any(|a| a == "--preload"), ..s })
                .collect(),
            frame: 0,
            viewport: egui::Rect::NOTHING,
            upd_ms: Vec::new(),
            draw_ms: Vec::new(),
            all_ms: Vec::new(),
        })
    }

    fn done(&self) -> bool {
        self.frame >= self.stages.len() * FRAMES_PER_STAGE
    }

    fn start_stage(&mut self) {
        let st = &self.stages[self.frame / FRAMES_PER_STAGE];
        let state = &mut self.state;
        state.prev_view = None;
        st.aim(state);
        if let Some(view) = &self.view {
            crate::gaia3d_ui::apply_view(state, view);
        }
        if st.preload {
            let yaw = state.camera.yaw;
            let start = Instant::now();
            for _ in 0..FRAMES_PER_STAGE {
                state.camera.yaw += st.yaw_step;
                state.update_visible_cell_streaming(self.viewport, 1.0);
                while state.disk_loads_pending > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                    state.poll_background(1.0);
                    state.update_visible_cell_streaming(self.viewport, 1.0);
                }
            }
            state.camera.yaw = yaw;
            if state.haze.is_some() && state.settings.realistic_photometry {
                // One view after the other needs little more.
                for _ in 0..FRAMES_PER_STAGE / 10 {
                    state.camera.yaw += 10.0 * st.yaw_step;
                    state.update_visible_cell_streaming(self.viewport, 1.0);
                    let (_, is_complete) = settle_haze(&self.ctx, &state.camera.build_view(self.viewport), state);
                    if !is_complete {
                        println!("  not all of the haze is there: {:?}", state.no_haze_because());
                    }
                }
                state.camera.yaw = yaw;
            }
            println!("  loaded in {:.0} ms", start.elapsed().as_secs_f64() * 1e3);
        }
    }

    fn draw_frame(&mut self, ctx: &egui::Context, painter: &egui::Painter, rect: egui::Rect) {
        self.viewport = rect;
        if self.frame == 0 {
            self.start_stage();
        }
        let now = 1.0 + self.frame as f64 / 60.0;
        let st = &self.stages[self.frame / FRAMES_PER_STAGE];
        let state = &mut self.state;
        state.camera.yaw += st.yaw_step;
        let start = Instant::now();
        state.poll_background(now);
        state.update_visible_cell_streaming(rect, now);
        let updated = Instant::now();
        state.last_stats = render_gaia_3d_viewport(ctx, painter, rect, state, None);
        self.upd_ms.push((updated - start).as_secs_f64() * 1e3);
        self.draw_ms.push(updated.elapsed().as_secs_f64() * 1e3);
    }

    /// Record the total time of the frame just drawn, and report at the end of each stage.
    fn end_frame(&mut self, total_ms: f64) {
        self.all_ms.push(total_ms);
        let label = self.stages[self.frame / FRAMES_PER_STAGE].label;
        self.frame += 1;
        if self.frame % FRAMES_PER_STAGE != 0 {
            return;
        }
        println!(
            "{:<20} {:>9} {:>8} | {:>8.2} {:>8.2} | {:>8.2} {:>8.2} | {:>8.2} {:>8.2} {:>8.2}{}",
            label,
            self.state.last_stats.stars_total,
            self.state.star_counter.count_now().unwrap_or(self.state.last_stats.stars_drawn),
            quantile(&mut self.upd_ms, 0.5),
            quantile(&mut self.upd_ms, 1.0),
            quantile(&mut self.draw_ms, 0.5),
            quantile(&mut self.draw_ms, 1.0),
            quantile(&mut self.all_ms, 0.5),
            quantile(&mut self.all_ms, 0.95),
            quantile(&mut self.all_ms, 1.0),
            match self.state.gpu_times() {
                GpuTimes { haze, stars: Some(stars) } => {
                    format!(" | GPU: stars {stars:.2}, haze {:.2}", haze.unwrap_or(0.0))
                }
                _ => String::new(),
            }
        );
        for v in [&mut self.upd_ms, &mut self.draw_ms, &mut self.all_ms] {
            v.clear();
        }
        if !self.done() {
            self.start_stage();
        }
    }
}

pub fn run_headless(data_root: &Path, backend: &str) -> Result<()> {
    let ctx = egui::Context::default();
    let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1440.0, 900.0));
    let mut tour = Tour::new(data_root, backend, None)?;
    while !tour.done() {
        let input = egui::RawInput { screen_rect: Some(rect), ..Default::default() };
        let start = Instant::now();
        let out = ctx.run(input, |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            tour.draw_frame(ctx, &painter, rect);
        });
        let _ = ctx.tessellate(out.shapes, out.pixels_per_point);
        tour.end_frame(start.elapsed().as_secs_f64() * 1e3);
    }
    Ok(())
}

struct WindowBench {
    tour: Tour,
    last_frame: Option<Instant>,
}

impl eframe::App for WindowBench {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(last) = self.last_frame.replace(Instant::now()).filter(|_| !self.tour.done()) {
            self.tour.end_frame(last.elapsed().as_secs_f64() * 1e3);
            // Leave out the time to report one stage and prepare the next.
            self.last_frame = Some(Instant::now());
        }
        if self.tour.done() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        let painter = ctx.layer_painter(egui::LayerId::background());
        self.tour.draw_frame(ctx, &painter, ctx.screen_rect());
        self.tour.state.light_up(ctx);
        ctx.request_repaint();
    }
}

pub fn run_in_window(data_root: &Path, backend: &str) -> Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1440.0, 900.0]),
        vsync: false,
        wgpu_options: crate::wgpu_options(false),
        ..Default::default()
    };
    let (data_root, backend) = (data_root.to_path_buf(), backend.to_string());
    eframe::run_native(
        "Star Map 3D benchmark",
        options,
        Box::new(move |cc| {
            let mut tour = Tour::new(&data_root, &backend, Some(cc.egui_ctx.clone()))?;
            tour.state.enable_gpu_stars(cc);
            if tour.state.haze.is_some() {
                // On the same device as the stars, like in the app.
                tour.state.enable_haze(&cc.egui_ctx);
            }
            tour.state.settings.project_stars_on_gpu = !crate::cpu_stars_requested();
            match tour.state.cpu_projection_reason() {
                None => println!(
                    "Stars projected on the GPU ({})",
                    tour.state.star_gpu.as_ref().map_or("unknown", |g| g.adapter_name())
                ),
                Some(reason) => println!("Stars projected on the CPU: {}", reason),
            }
            Ok(Box::new(WindowBench { tour, last_frame: None }))
        }),
    )
    .map_err(|e| anyhow!("eframe error: {}", e))
}

/// Switches between the cache layouts while drawing, and reports how long frames take.
struct SwitchBench {
    state: Gaia3DState,
    /// Layouts, and for how long to show each.
    steps: Vec<(CacheBackend3D, f64)>,
    step: usize,
    step_start: Instant,
    last_frame: Option<Instant>,
    frames_ms: Vec<f64>,
}

impl eframe::App for SwitchBench {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(last) = self.last_frame.replace(Instant::now()) {
            self.frames_ms.push(last.elapsed().as_secs_f64() * 1e3);
        }
        if self.step_start.elapsed().as_secs_f64() > self.steps[self.step].1 {
            let all = &mut self.frames_ms;
            println!(
                "{:<7} {:>5} frames, median {:>6.1} ms, p95 {:>6.1} ms, longest {:>7.1} ms",
                self.steps[self.step].0.cli_name(),
                all.len(),
                quantile(all, 0.5),
                quantile(all, 0.95),
                quantile(all, 1.0)
            );
            all.clear();
            self.step += 1;
            let Some((backend, _)) = self.steps.get(self.step) else {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                self.step -= 1;
                return;
            };
            self.step_start = Instant::now();
            self.state.set_cache_backend(*backend);
        }
        let now = ctx.input(|i| i.time);
        self.state.poll_background(now);
        let rect = ctx.screen_rect();
        self.state.update_visible_cell_streaming(rect, now);
        let painter = ctx.layer_painter(egui::LayerId::background());
        self.state.last_stats = render_gaia_3d_viewport(ctx, &painter, rect, &mut self.state, None);
        self.state.light_up(ctx);
        ctx.request_repaint();
    }
}

/// `--bench-3d-switch`: like a user who switches between DR3 and DR4.
pub fn run_switch(data_root: &Path, _backend: &str) -> Result<()> {
    use CacheBackend3D::{Dr3, Dr4};
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1440.0, 900.0]),
        wgpu_options: crate::wgpu_options(false),
        ..Default::default()
    };
    let data_root = data_root.to_path_buf();
    eframe::run_native(
        "Star Map switch benchmark",
        options,
        Box::new(move |cc| {
            let mut state = Gaia3DState::new(&data_root, Some(cc.egui_ctx.clone()));
            state.set_offline_mode(true);
            state.ensure_default_loaded();
            state.enable_gpu_stars(cc);
            Ok(Box::new(SwitchBench {
                state,
                steps: vec![(Dr3, 4.0), (Dr4, 5.0), (Dr3, 8.0), (Dr4, 4.0)],
                step: 0,
                step_start: Instant::now(),
                last_frame: None,
                frames_ms: Vec::new(),
            }))
        }),
    )
    .map_err(|e| anyhow!("eframe error: {}", e))
}

/// Fill an empty scratch cache from the live ESA archive, or for `dr4` from the server in `--dr4-source`, for
/// three views, and report how fast missing chunks arrive. Only the small base catalogs are copied over from `data_root`.
pub fn run_populate(data_root: &Path, backend: &str) -> Result<()> {
    const TIME_LIMIT_S: f64 = 90.0;
    let backend = CacheBackend3D::from_cli_name(backend)
        .ok_or_else(|| anyhow!("Unknown cache backend '{}'", backend))?;
    let scratch = std::env::temp_dir().join(format!("populate_bench_{}", std::process::id()));
    std::fs::create_dir_all(scratch.join("gaia3d"))?;
    for entry in std::fs::read_dir(data_root.join("gaia3d"))?.flatten() {
        if entry.path().extension().is_some_and(|e| e == "bin") {
            std::fs::copy(entry.path(), scratch.join("gaia3d").join(entry.file_name()))?;
        }
    }
    let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1440.0, 900.0));
    let mut state = Gaia3DState::new(&scratch, None);
    state.set_cache_backend(backend);
    state.ensure_default_loaded();
    state.wait_for_dr4();
    let source = match backend {
        CacheBackend3D::Dr4 => state.dr4.source.to_string(),
        _ => "live ESA archive".to_string(),
    };
    println!("Populate bench: backend={}, empty cache, {source}", backend.cli_name());
    let clock = Instant::now();
    for (label, target, dist) in [
        ("solar neighborhood", Vec3::new(0.0, 0.0, 0.0), 240.0),
        ("M7 close-up", Vec3::new(278.4, -20.2, -21.9), 65.0),
        ("2000 pc away", Vec3::new(DISTANT_VIEW.0, DISTANT_VIEW.1, DISTANT_VIEW.2), 240.0),
    ] {
        state.camera.target = target;
        state.camera.distance = dist;
        let start = Instant::now();
        let (mut at_first, mut most_missing, mut seconds) = (None, 0, 0.0);
        let mut left = usize::MAX;
        while left > 0 && seconds < TIME_LIMIT_S {
            let now = 10.0 + clock.elapsed().as_secs_f64();
            state.poll_background(now);
            state.update_visible_cell_streaming(rect, now);
            left = state.active_unloaded_count();
            most_missing = most_missing.max(left);
            seconds = start.elapsed().as_secs_f64();
            if left < most_missing {
                at_first.get_or_insert(seconds);
            }
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        println!(
            "{:<20} {:>4} chunks missing | first arrived {:>5.1} s | {} of {} after {:.1} s | {} files",
            label,
            most_missing,
            at_first.unwrap_or(f64::NAN),
            most_missing - left,
            most_missing,
            seconds,
            state.disk_cached_cells_count()
        );
    }
    let log = std::fs::read_to_string(scratch.join("gaia3d").join("tap_query.log"));
    println!("{} queries completed", log.map_or(0, |l| l.matches("status=OK").count()));
    for e in state.failed_messages.values().chain(&state.dr4.problem()) {
        println!("error: {}", e);
    }
    let _ = std::fs::remove_dir_all(&scratch);
    Ok(())
}

/// `--measure-dr4`: how much of the DR4 files each view of the tour needs. The second row of each view is for
/// the whole turn of the camera there. Neighbouring blocks count as one run.
pub fn measure_dr4(data_root: &Path) -> Result<()> {
    let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1440.0, 900.0));
    let mut state = Gaia3DState::new(data_root, None);
    state.set_offline_mode(true);
    state.set_cache_backend(CacheBackend3D::Dr4);
    state.ensure_default_loaded();
    state.wait_for_dr4();
    if let Some(e) = &state.dr4.error {
        return Err(anyhow!("{e}"));
    }
    let looks: &[bool] = if state.dr4.knows_dust() { &[false, true] } else { &[false] };
    let choices = Dr4Distances::CHOICES.into_iter().flat_map(|d| looks.iter().map(move |&l| (d, l)));
    for (distances, without_dust) in choices {
        state.set_dr4_distances(distances);
        state.set_without_dust(without_dust);
        state.wait_for_dr4();
        let open = state.dr4.open.clone().context("DR4 is not open")?;
        let Dr4Reader::Packed(files) = &open.reader else {
            return Err(anyhow!("only files in a folder can be measured"));
        };
        if without_dust {
            println!("Without dust:");
        }
        println!(
            "{:<12} {:<20} {:>7} {:>7} {:>7} {:>9} {:>9} | {:>9} {:>9}",
            distances.label(), "", "cubes", "blocks", "runs", "stars", "chosen", "render MB", "detail MB"
        );
        let night = |label, exposure_ev| {
            let sun = Vec3::new(0.0, 0.0, 0.0);
            Stage {
                label,
                target: sun,
                dist: 0.02,
                exposure_ev: Some(exposure_ev),
                night_mag_limit: None,
                mag_limit: 11.0,
                yaw_step: 0.05,
                preload: true,
                looks: |_| {},
            }
        };
        let nights = [night("first view, +3 EV", 3.0), night("night sky +8 EV", 8.0)];
        for stage in nights.into_iter().chain(stages()) {
            stage.aim(&mut state);
            let mut turn = BTreeSet::new();
            for i in 0..=FRAMES_PER_STAGE {
                state.camera.yaw = -0.78 + stage.yaw_step * i as f64;
                let view = state.camera.build_view(rect);
                let cubes = state.dr4_cubes_in_view(&view, state.settings.streaming_mag_limit());
                turn.extend(cubes.into_iter().map(|(_, cube)| cube));
                if i != 0 && i != FRAMES_PER_STAGE {
                    continue;
                }
                let blocks: BTreeSet<usize> =
                    turn.iter().flat_map(|&cube| files.contents.blocks_of(cube)).collect();
                let runs = blocks.iter().filter(|&&b| b == 0 || !blocks.contains(&(b - 1))).count();
                let blocks: Vec<&Block> = blocks.iter().map(|&b| &files.contents.blocks[b]).collect();
                let megabytes = |part| {
                    let bytes = |b: &&Block| b.range(part).end - b.range(part).start;
                    blocks.iter().map(bytes).sum::<u64>() as f64 / 1e6
                };
                let chosen: u64 = turn.iter().map(|&c| open.index.stars_in(c, distances)).sum();
                println!(
                    "{:<12} {:<20} {:>7} {:>7} {:>7} {:>9} {:>9} | {:>9.1} {:>9.1}",
                    "",
                    if i == 0 { stage.label } else { "  whole turn" },
                    turn.len(),
                    blocks.len(),
                    runs,
                    blocks.iter().map(|b| b.stars as u64).sum::<u64>(),
                    chosen,
                    megabytes(Part::Render),
                    megabytes(Part::Detail)
                );
            }
        }
    }
    Ok(())
}

const DEFAULT_MBLUR_VIEW: &str = "tx=4117.271 ty=1228.799 tz=-12865.694 dist=13384.562 yaw=0.0260 pitch=1.3311 fov=60.00 viz=hdr ev=6.80 nlim=auto fade=0 glow=eye:1 glare=1.00 gstart=3.00 blur=0.00 mblur=0.50 gcolor=1 tone=1.00:0.00:0.00:1.00:1.00:1.00:0.55:0:1.00 menus=1 res=1.00 haze=2.0 mlim=11.0 slice=0 dmin=0.0 dmax=5000.0 focus=0 fr=40.0 miss=visible_q end=1 jitter=off dr4d=1 nodust=1";

struct MblurStage {
    label: &'static str,
    mblur: f32,
    yaw_step: f64,
    dist_mul: f64,
    glow: Option<crate::night_sky::StarGlow>,
}

struct MblurBench {
    state: Gaia3DState,
    base_view: String,
    stages: Vec<MblurStage>,
    stage_idx: usize,
    frame_in_stage: usize,
    frames_per_stage: usize,
    last_frame: Option<Instant>,
    all_ms: Vec<f64>,
    preloaded: bool,
    online: bool,
}

impl MblurBench {
    fn reset_stage(&mut self, rect: egui::Rect, ctx: &egui::Context) {
        let cfg = self.base_view.rsplit('#').next().unwrap_or(&self.base_view).replace('&', " ");
        gaia3d_ui::apply_view(&mut self.state, &cfg);
        self.state.wait_for_dr4();
        if !self.preloaded {
            self.preloaded = true;
            let start = Instant::now();
            self.state.set_offline_mode(!self.online);
            self.state.enable_haze(ctx);
            let mut steady = 0;
            loop {
                self.state.poll_background(1.0);
                self.state.update_visible_cell_streaming(rect, 1.0);
                let pending = if self.online {
                    self.state.disk_loads_pending
                        + self.state.active_tiered_jobs_count()
                        + self.state.active_queue_len()
                } else {
                    self.state.disk_loads_pending
                };
                let missing = self.state.active_unloaded_count();
                if pending == 0 && (!self.online || missing == 0) {
                    steady += 1;
                    if steady >= 5 {
                        break;
                    }
                } else {
                    steady = 0;
                }
                if start.elapsed().as_secs_f64() > 60.0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let _ = settle_haze(ctx, &self.state.camera.build_view(rect), &mut self.state);
            self.state.set_offline_mode(true);
            println!(
                "Preloaded in {:.0} ms: {} stars in RAM, {} bricks, {} missing",
                start.elapsed().as_secs_f64() * 1e3,
                self.state.loaded_star_count(),
                self.state.disk_cached_cells_count(),
                self.state.active_unloaded_count()
            );
            println!(
                "{:<22} {:>9} {:>8} | {:>7} {:>7} {:>7} | {:>7} {:>7} {:>7}",
                "stage (ms)", "dots", "glows", "cull50", "dots50", "glow50", "all50", "all95", "allmax"
            );
        }
        let st = &self.stages[self.stage_idx];
        self.state.settings.night_motion_blur = st.mblur;
        if let Some(glow) = st.glow {
            self.state.settings.night_glow = glow;
        }
        self.state.prev_view = None;
        self.all_ms.clear();
        if let Some(gpu) = self.state.star_gpu.as_mut() {
            let _ = gpu.take_pass_timings();
        }
    }
}

impl eframe::App for MblurBench {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.stage_idx >= self.stages.len() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        let rect = ctx.screen_rect();
        if self.stage_idx == 0 && self.frame_in_stage == 0 && !self.preloaded {
            self.reset_stage(rect, ctx);
        }
        if let Some(last) = self.last_frame.replace(Instant::now()) {
            // Skip warmup frames (frame 0 has prev_view=None; frame 1 may still upload bricks)
            if self.frame_in_stage >= 3 {
                self.all_ms.push(last.elapsed().as_secs_f64() * 1e3);
            }
        }
        if self.frame_in_stage >= self.frames_per_stage {
            let mut timings = self
                .state
                .star_gpu
                .as_mut()
                .map(|g| g.take_pass_timings())
                .unwrap_or_default();
            let [dots_n, glows_n] = self
                .state
                .star_gpu
                .as_ref()
                .map(|g| g.last_counts())
                .unwrap_or([0, 0]);
            // Drop first 3 warmup frames from GPU timings as well
            let drop_n = timings.cull_ms.len().min(3);
            timings.cull_ms.drain(..drop_n);
            timings.dots_ms.drain(..drop_n);
            timings.glows_ms.drain(..drop_n);
            let label = self.stages[self.stage_idx].label;
            println!(
                "{:<22} {:>9} {:>8} | {:>7.2} {:>7.2} {:>7.2} | {:>7.2} {:>7.2} {:>7.2}",
                label,
                dots_n,
                glows_n,
                quantile(&mut timings.cull_ms, 0.5),
                quantile(&mut timings.dots_ms, 0.5),
                quantile(&mut timings.glows_ms, 0.5),
                quantile(&mut self.all_ms, 0.5),
                quantile(&mut self.all_ms, 0.95),
                quantile(&mut self.all_ms, 1.0),
            );
            self.stage_idx += 1;
            self.frame_in_stage = 0;
            if self.stage_idx >= self.stages.len() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            self.reset_stage(rect, ctx);
            self.last_frame = Some(Instant::now());
        }
        let st = &self.stages[self.stage_idx];
        // Alternate +step / -step every frame so every frame renders the exact same full-galaxy view!
        let dir = if self.frame_in_stage % 2 == 0 { 1.0 } else { -1.0 };
        self.state.camera.yaw += st.yaw_step * dir;
        if st.dist_mul != 1.0 {
            self.state.camera.distance *= if dir > 0.0 { st.dist_mul } else { 1.0 / st.dist_mul };
        }
        let now = 1.0 + self.frame_in_stage as f64 / 60.0;
        self.state.poll_background(now);
        self.state.update_visible_cell_streaming(rect, now);
        let painter = ctx.layer_painter(egui::LayerId::background());
        self.state.last_stats = render_gaia_3d_viewport(ctx, &painter, rect, &mut self.state, None);
        self.state.light_up(ctx);
        self.frame_in_stage += 1;
        ctx.request_repaint();
    }
}

pub fn run_mblur_bench(data_root: &Path, view: Option<&str>) -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let online = args.iter().any(|a| a == "--online");
    let base_view = view.unwrap_or(DEFAULT_MBLUR_VIEW).to_string();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1440.0, 900.0]),
        vsync: false,
        wgpu_options: crate::wgpu_options(false),
        ..Default::default()
    };
    let data_root = data_root.to_path_buf();
    eframe::run_native(
        "Star Map motion blur benchmark",
        options,
        Box::new(move |cc| {
            let mut state = Gaia3DState::new(&data_root, Some(cc.egui_ctx.clone()));
            state.set_offline_mode(!online);
            state.set_cache_backend(CacheBackend3D::Dr4);
            state.ensure_default_loaded();
            state.wait_for_dr4();
            state.enable_gpu_stars(cc);
            let prof_ok = state.star_gpu.as_mut().is_some_and(|g| g.enable_pass_profile());
            println!(
                "GPU: {} (timestamp queries: {})",
                state.star_gpu.as_ref().map_or("none", |g| g.adapter_name()),
                prof_ok
            );
            let stages = vec![
                MblurStage { label: "mblur=0 still", mblur: 0.0, yaw_step: 0.0, dist_mul: 1.0, glow: None },
                MblurStage { label: "mblur=0 yaw=0.05", mblur: 0.0, yaw_step: 0.05, dist_mul: 1.0, glow: None },
                MblurStage { label: "mblur=0.5 yaw=0.005", mblur: 0.5, yaw_step: 0.005, dist_mul: 1.0, glow: None },
                MblurStage { label: "mblur=0.5 yaw=0.02", mblur: 0.5, yaw_step: 0.02, dist_mul: 1.0, glow: None },
                MblurStage { label: "mblur=0.5 yaw=0.05", mblur: 0.5, yaw_step: 0.05, dist_mul: 1.0, glow: None },
                MblurStage { label: "mblur=0.5 yaw=0.15", mblur: 0.5, yaw_step: 0.15, dist_mul: 1.0, glow: None },
                MblurStage { label: "mblur=1.0 yaw=0.05", mblur: 1.0, yaw_step: 0.05, dist_mul: 1.0, glow: None },
                MblurStage { label: "mblur=0.5 webb 0.05", mblur: 0.5, yaw_step: 0.05, dist_mul: 1.0, glow: Some(crate::night_sky::StarGlow::Webb) },
                MblurStage { label: "mblur=0.5 zoom 5%", mblur: 0.5, yaw_step: 0.0, dist_mul: 0.95, glow: None },
            ];
            Ok(Box::new(MblurBench {
                state,
                base_view,
                stages,
                stage_idx: 0,
                frame_in_stage: 0,
                frames_per_stage: 35,
                last_frame: None,
                all_ms: Vec::new(),
                preloaded: false,
                online,
            }))
        }),
    )
    .map_err(|e| anyhow!("eframe error: {}", e))
}
