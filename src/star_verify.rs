//! `--verify-gpu-stars`: draw the same views with stars projected on the GPU and on the CPU, and
//! compare the images pixel by pixel. Uses the local cache only.
//!
//! This needs a real window, because the two paths share nothing below the OpenGL driver's level.

use crate::gaia3d::{render_gaia_3d_viewport, ErrorBarMode, Gaia3DSettings, Gaia3DState};
use crate::wcs::Vec3;
use anyhow::{anyhow, Result};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Channel difference (of 255) that rounding and blending order can explain.
const TOLERANCE: u8 = 8;
/// Share of pixels allowed beyond that, for sprite edges falling on the other side of a pixel center.
const MAX_BAD_PIXELS: f64 = 1e-4;

struct Case {
    label: &'static str,
    /// `None` for the most distant star in memory.
    target: Option<Vec3>,
    distance: f64,
    adjust: fn(&mut Gaia3DSettings),
}

fn cases() -> Vec<Case> {
    let sun = Some(Vec3::new(0.0, 0.0, 0.0));
    let m7 = Some(Vec3::new(278.4, -20.2, -21.9));
    let case = |label, target, distance, adjust| Case { label, target, distance, adjust };
    vec![
        case("default view", sun, 240.0, |_| {}),
        case("faintest limit", sun, 240.0, |s| s.viz_mag_limit = 13.5),
        case("M7 close-up", m7, 65.0, |_| {}),
        case("far overview", sun, 3000.0, |_| {}),
        case("distance slice", sun, 700.0, |s| {
            (s.use_dist_cutoff, s.min_dist_pc, s.max_dist_pc) = (true, 200.0, 400.0);
        }),
        case("focus sphere", m7, 65.0, |s| (s.use_focus_cutoff, s.focus_radius_pc) = (true, 25.0)),
        case("parallax error limit", sun, 240.0, |s| s.max_plx_rel_err_pct = 1.0),
        case("large bright sprites", sun, 240.0, |s| (s.star_size, s.brightness) = (2.2, 2.4)),
        case("error bars", m7, 65.0, |s| s.error_bar_mode = ErrorBarMode::AllVisible),
        case("next to a distant star", None, 0.08, |_| {}),
    ]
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
            state.settings = Gaia3DSettings::default();
            (case.adjust)(&mut state.settings);
            let farthest = state
                .bricks
                .bricks(state.cache_backend)
                .flat_map(|b| b.stars.iter())
                .max_by(|a, b| a.dist_pc.total_cmp(&b.dist_pc))
                .map(|s| Vec3::new(s.x as f64, s.y as f64, s.z as f64));
            state.camera.target = case.target.or(farthest).unwrap_or_default();
            state.camera.distance = case.distance;
            (state.camera.yaw, state.camera.pitch) = (-0.78, 0.42);
        }
        state.settings.project_stars_on_gpu = self.phase != Phase::Cpu;
    }

    fn report(&mut self, cpu: &egui::ColorImage) {
        let label = self.cases[self.index].label;
        let cpu_count = self.state.last_stats.stars_drawn;
        let Some((gpu, gpu_count)) = self.gpu.take() else {
            return;
        };
        let (mut sum, mut bad, mut worst) = (0_u64, 0_usize, 0_u8);
        for (a, b) in gpu.pixels.iter().zip(&cpu.pixels) {
            let diff = (0..3).map(|i| a[i].abs_diff(b[i])).max().unwrap_or(0);
            sum += diff as u64;
            bad += (diff > TOLERANCE) as usize;
            worst = worst.max(diff);
        }
        let pixels = cpu.pixels.len().max(1) as f64;
        let ok = gpu.size == cpu.size
            && bad as f64 / pixels <= MAX_BAD_PIXELS
            && gpu_count == cpu_count
            && cpu_count > 0;
        println!(
            "{:<24} {:>8} stars (CPU {:>8}) | mean diff {:.3} | {:>5} px off by >{} | worst {:>3} | {}",
            label,
            gpu_count,
            cpu_count,
            sum as f64 / pixels,
            bad,
            TOLERANCE,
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
                let count = self.state.star_counter.count_now().unwrap_or(0);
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

        self.frames_in_phase += 1;
        let uploading = state.star_vram.as_ref().is_some_and(|v| v.uploads_pending());
        let settled = state.loading_keys.is_empty() && state.disk_loads_pending == 0 && !uploading;
        if self.phase == Phase::Load && settled && self.frames_in_phase > 10 {
            self.enter(Phase::Gpu);
        } else if self.phase != Phase::Load && self.frames_in_phase == 2 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        }
    }
}

pub fn run(data_root: &Path) -> Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1440.0, 900.0]),
        vsync: false,
        ..Default::default()
    };
    let data_root = data_root.to_path_buf();
    let failures: Arc<Mutex<Vec<String>>> = Arc::default();
    let found = failures.clone();
    eframe::run_native(
        "Roman Star Map GPU star check",
        options,
        Box::new(move |cc| {
            let mut state = Gaia3DState::new(&data_root, Some(cc.egui_ctx.clone()));
            state.set_offline_mode(true);
            state.ensure_default_loaded();
            state.enable_gpu_stars(cc);
            Ok(Box::new(Verify {
                state,
                cases: cases(),
                index: 0,
                phase: Phase::Load,
                frames_in_phase: 0,
                gpu: None,
                failures: found,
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
