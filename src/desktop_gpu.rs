//! Desktop 3D star renderer backed by the shared [`crate::web::gpu::StarGpu`] `wgpu` pipeline.
//!
//! Packs desktop [`StarBrick`]s into the same 16-byte GPU representation that the web version uses,
//! uploads them once to video memory, and delegates culling, sprites, error bars, night-sky dots,
//! analytic motion-blur streaks, bright-star glows, haze compositing, and light spill to `StarGpu`.

use crate::gaia3d::{
    Gaia3DSettings, Star3D, View3D, DISTANCE_FROM_SPECTRUM, DISTANCE_GUESSED, LAYER_REPLACED,
};
use crate::haze::desktop::HazeImage;
use crate::haze::stars::{palette, Frame, GpuBrick};
use crate::night_sky::{
    NightImage, Optics, FLUX_ONE_MAG, MAX_HALO_POINTS, MAX_SPIKE_POINTS,
};
use crate::star_bricks::StarBrick;
use crate::star_render::BRIGHT_LUM;
use crate::wcs::Vec3;
use crate::web::decode::{pack, BrickHeader, PlacedStar};
use crate::web::gpu::{
    ExternalHaze, Layer, NightImage as GpuNightImage, PassProfile, PassTimings, StarGpu,
    MODE_NIGHT, MODE_SPRITES,
};
use crate::web::timers::Timers;
use bytemuck::Zeroable;
use eframe::egui_wgpu::RenderState;
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};

/// Upload limit per frame, so a burst of new bricks never causes a visible hitch.
const UPLOAD_STARS_PER_FRAME: usize = 1 << 20;
/// 24-bit integer steps across each brick's bounding box.
const STEPS: f64 = ((1u32 << 24) - 1) as f64;
/// Bricks wider than this (in pc) are only split into local cells when the camera gets within
/// [`CLOSE_STAR_PC`] of a star inside them, keeping `gpu_bricks == nbricks` in normal views while
/// preserving sub-pixel 24-bit precision even at 0.05 pc from a star 10,000 pc away.
const MAX_SINGLE_BRICK_PC: f64 = 128.0;
const CLOSE_STAR_PC: f64 = 0.5;
const SPLIT_CELL_PC: f64 = 64.0;

struct ResidentPart {
    start: u32,
    header: BrickHeader,
    /// Original star indices within the parent `StarBrick` (sorted ascending); empty if unsplit.
    indices: Vec<usize>,
}

struct Resident {
    parts: Vec<ResidentPart>,
    is_split: bool,
    fades_late: bool,
    brick: Weak<StarBrick>,
}

fn needs_close_split(brick: &StarBrick, eye: Vec3) -> bool {
    if brick_extent(brick) <= MAX_SINGLE_BRICK_PC {
        return false;
    }
    let ((x0, x1), (y0, y1), (z0, z1)) = brick.aabb;
    let dx = eye.x - eye.x.clamp(x0, x1);
    let dy = eye.y - eye.y.clamp(y0, y1);
    let dz = eye.z - eye.z.clamp(z0, z1);
    if dx * dx + dy * dy + dz * dz >= CLOSE_STAR_PC * CLOSE_STAR_PC {
        return false;
    }
    let (ex, ey, ez) = (eye.x as f32, eye.y as f32, eye.z as f32);
    let r2 = (CLOSE_STAR_PC * CLOSE_STAR_PC) as f32;
    brick.stars.iter().any(|s| {
        let (dx, dy, dz) = (s.x - ex, s.y - ey, s.z - ez);
        dx * dx + dy * dy + dz * dz < r2
    })
}

fn star_gpu(state: &RenderState, ctx: &egui::Context) -> StarGpu {
    let mut gpu = StarGpu::new(state, ctx.clone(), u32::MAX, &palette());
    gpu.timers = Timers::new(&state.device, &state.queue);
    gpu
}

/// Shared `wgpu` star renderer for the desktop app.
pub struct DesktopStarGpu {
    gpu: StarGpu,
    render_state: RenderState,
    ctx: egui::Context,
    adapter_name: String,
    resident: HashMap<u64, Resident>,
    uploads_pending: bool,
    /// Bricks in view for which there was no room, so that they are not packed again for each frame.
    no_room: HashSet<u64>,
    frame_num: u64,
    last_counts: [usize; 2],
    failure: Arc<Mutex<Option<String>>>,
}

impl DesktopStarGpu {
    /// Set up the shared `wgpu` star pipeline on `eframe`'s `RenderState`. `None` if there is no graphics card that
    /// would be faster than the processor.
    pub fn new(cc: &eframe::CreationContext<'_>) -> Option<Self> {
        let render_state = cc.wgpu_render_state.clone()?;
        let info = render_state.adapter.get_info();
        if info.device_type == wgpu::DeviceType::Cpu {
            return None;
        }
        let adapter_name = format!("{} ({:?})", info.name, info.backend);
        let failure: Arc<Mutex<Option<String>>> = Arc::default();
        let on_err = failure.clone();
        render_state.device.on_uncaptured_error(Box::new(move |e| {
            let msg = e.to_string();
            eprintln!("wgpu error in star renderer: {msg}");
            on_err.lock().unwrap().get_or_insert(msg);
        }));
        let gpu = star_gpu(&render_state, &cc.egui_ctx);
        Some(Self {
            gpu,
            render_state,
            ctx: cc.egui_ctx.clone(),
            adapter_name,
            resident: HashMap::new(),
            uploads_pending: false,
            no_room: HashSet::new(),
            frame_num: 0,
            last_counts: [0; 2],
            failure,
        })
    }

    pub fn device_and_queue(&self) -> (wgpu::Device, wgpu::Queue) {
        let (d, q) = self.gpu.device();
        (d.clone(), q.clone())
    }

    pub fn enable_pass_profile(&mut self) -> bool {
        let (d, q) = self.gpu.device();
        self.gpu.pass_profile = PassProfile::new(d, q);
        self.gpu.pass_profile.is_some()
    }

    pub fn take_pass_timings(&mut self) -> PassTimings {
        self.gpu.device().0.poll(wgpu::Maintain::Wait);
        for (_, found) in self.gpu.found() {
            self.last_counts = found.counts;
        }
        self.gpu.pass_profile.as_ref().map(|p| p.take_timings()).unwrap_or_default()
    }

    /// How long the graphics card takes for the stars of a frame, in milliseconds.
    pub fn star_time(&self) -> Option<f32> {
        self.gpu.timers.as_ref()?.times().recent.stars
    }

    pub fn last_counts(&self) -> [usize; 2] {
        self.last_counts
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    pub fn failure(&self) -> Option<String> {
        self.failure.lock().unwrap().clone()
    }

    /// Start again after a failure. Nothing from before is used any more, because a buffer or texture that could not
    /// be made stays broken.
    pub fn retry(&mut self) {
        self.gpu = star_gpu(&self.render_state, &self.ctx);
        self.resident.clear();
        self.no_room.clear();
        self.uploads_pending = false;
        // Dropping the old one can report something too.
        *self.failure.lock().unwrap() = None;
    }

    /// Whether some stars in view are missing because they do not fit into video memory.
    pub fn is_full(&self) -> bool {
        !self.no_room.is_empty()
    }

    pub fn uploads_pending(&self) -> bool {
        self.uploads_pending
    }

    pub fn is_allocated(&self) -> bool {
        !self.resident.is_empty()
    }

    /// Free uploaded star bricks (for example when switching to CPU projection).
    pub fn release_all(&mut self) {
        self.resident.clear();
        self.no_room.clear();
        self.gpu.free_stars();
        self.uploads_pending = false;
        self.gpu.clear_over_menus();
    }

    /// Spill night-sky light over labels and menus after everything in the frame has been painted.
    pub fn light_up(&mut self, ctx: &egui::Context) {
        self.gpu.light_up(ctx);
    }

    pub fn clear_over_menus(&mut self) {
        self.gpu.clear_over_menus();
    }

    fn reclaim_dropped(&mut self) {
        let before = self.resident.len();
        let gpu = &mut self.gpu;
        self.resident.retain(|_, r| {
            let alive = r.brick.strong_count() > 0;
            if !alive {
                for p in &r.parts {
                    gpu.release(p.start, p.header.stars);
                }
            }
            alive
        });
        if self.resident.len() < before {
            self.no_room.clear();
        }
    }

    /// Ensure visible bricks are uploaded and return their GPU descriptors.
    /// `base_id` is the ID of the base catalog brick (`state.stars`), whose stars always fade late;
    /// streamed bricks rely on `stars.wgsl`'s per-star distance check (`dist <= 66.67 pc`).
    fn sync_bricks(
        &mut self,
        ctx: &egui::Context,
        bricks: &[(&Arc<StarBrick>, usize)],
        base_id: u64,
        eye: Vec3,
    ) -> Vec<GpuBrick> {
        if self.frame_num % 64 == 0 {
            self.reclaim_dropped();
        }

        if !self.no_room.is_empty() {
            // Worth another try once the view has changed so much that others can go or are no longer needed.
            let visible: HashSet<u64> = bricks.iter().map(|(b, _)| b.id).collect();
            self.no_room.retain(|id| visible.contains(id));
            if self.resident.keys().any(|id| !visible.contains(id)) {
                self.no_room.clear();
            }
        }

        // Fast scan: check if any visible brick still needs uploading or needs close-up precision split.
        self.uploads_pending = false;
        let any_missing = bricks.iter().any(|&(b, len)| {
            if len == 0 || b.stars.is_empty() {
                return false;
            }
            match self.resident.get(&b.id) {
                None => !self.no_room.contains(&b.id),
                Some(r) => !r.is_split && needs_close_split(b, eye),
            }
        });
        if any_missing {
            self.reclaim_dropped();
            let mut uploaded_stars = 0usize;
            let mut missing: Vec<(&Arc<StarBrick>, bool)> = Vec::new();
            let mut seen = HashSet::new();
            for &(brick, len) in bricks {
                if len == 0
                    || brick.stars.is_empty()
                    || self.no_room.contains(&brick.id)
                    || !seen.insert(brick.id)
                {
                    continue;
                }
                let want_split = needs_close_split(brick, eye);
                if self.resident.get(&brick.id).is_some_and(|r| !want_split || r.is_split) {
                    continue;
                }
                if uploaded_stars > 0 && uploaded_stars + brick.stars.len() > UPLOAD_STARS_PER_FRAME
                {
                    self.uploads_pending = true;
                    break;
                }
                // Upgrade this single close brick to a split high-precision upload.
                if let Some(old) = self.resident.remove(&brick.id) {
                    for p in old.parts {
                        self.gpu.release(p.start, p.header.stars);
                    }
                }
                uploaded_stars += brick.stars.len();
                missing.push((brick, want_split));
            }
            if !missing.is_empty() {
                let packed: Vec<Vec<(BrickHeader, Vec<u8>, Vec<usize>)>> = missing
                    .par_iter()
                    .map(|&(b, split)| pack_brick_parts(b, split))
                    .collect();
                let visible_ids: HashSet<u64> = bricks.iter().map(|(b, _)| b.id).collect();
                for ((brick, is_split), parts_data) in missing.into_iter().zip(packed) {
                    let mut uploaded_parts = Vec::with_capacity(parts_data.len());
                    let mut ok = true;
                    for (header, data, indices) in parts_data {
                        let start = match self.gpu.upload(&data, &[], u32::MAX, true) {
                            Some(start) => Some(start),
                            None => {
                                let gpu = &mut self.gpu;
                                self.resident.retain(|id, r| {
                                    let keep = visible_ids.contains(id);
                                    if !keep {
                                        for p in &r.parts {
                                            gpu.release(p.start, p.header.stars);
                                        }
                                    }
                                    keep
                                });
                                self.gpu.upload(&data, &[], u32::MAX, true)
                            }
                        };
                        if let Some(start) = start {
                            uploaded_parts.push(ResidentPart { start, header, indices });
                        } else {
                            ok = false;
                            break;
                        }
                    }
                    if ok && !uploaded_parts.is_empty() {
                        self.resident.insert(
                            brick.id,
                            Resident {
                                parts: uploaded_parts,
                                is_split,
                                fades_late: brick.id == base_id,
                                brick: Arc::downgrade(brick),
                            },
                        );
                    } else {
                        for p in uploaded_parts {
                            self.gpu.release(p.start, p.header.stars);
                        }
                        self.no_room.insert(brick.id);
                    }
                }
                if self.uploads_pending {
                    ctx.request_repaint();
                }
            }
        }

        let mut out = Vec::with_capacity(bricks.len());
        for &(brick, len) in bricks {
            let Some(r) = self.resident.get(&brick.id) else {
                continue;
            };
            for part in &r.parts {
                let n = if part.indices.is_empty() || len >= brick.stars.len() {
                    len.min(part.header.stars)
                } else {
                    part.indices.partition_point(|&idx| idx < len)
                };
                if n > 0 {
                    out.push(GpuBrick::new(&part.header, eye, part.start, n, r.fades_late));
                }
            }
        }
        out
    }

    fn base_frame(settings: &Gaia3DSettings, pivot: Vec3, mode: u32) -> Frame {
        let focus = if settings.use_focus_cutoff {
            settings.focus_radius_pc.powi(2)
        } else {
            1e30
        };
        let jitter_scale = if settings.transverse_jitter_experiment {
            settings.transverse_jitter_scale.max(0.0)
        } else {
            0.0
        };
        Frame {
            focus: [pivot.x as f32, pivot.y as f32, pivot.z as f32, focus],
            dist_range: if settings.use_dist_cutoff {
                [settings.min_dist_pc, settings.max_dist_pc]
            } else {
                [0.0, 1e30]
            },
            max_plx_rel_err_pct: settings.plx_err_limit_pct().unwrap_or(1e30),
            // Desktop already filters loaded DR4 bricks by distance quality; allow all loaded stars.
            max_kind: 2,
            jitter_scale,
            jitter_seed: (settings.transverse_jitter_seed ^ (settings.transverse_jitter_seed >> 32))
                as u32,
            mode,
            pointer_px: [-1e6; 2],
            bar_sigma: settings.error_bar_sigma,
            px_per_point: 1.0,
            ..Frame::zeroed()
        }
    }

    /// Cull and draw Data Viz sprites.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_sprites(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        view: &View3D,
        settings: &Gaia3DSettings,
        pivot: Vec3,
        bounds: egui::Rect,
        bricks: &[(&Arc<StarBrick>, usize)],
        base_id: u64,
    ) {
        let gpu_bricks = self.sync_bricks(ctx, bricks, base_id, view.eye);
        let ppp = ctx.pixels_per_point();
        let size_px: [f32; 2] = (ctx.screen_rect().size() * ppp).round().into();
        let px = |p: egui::Pos2| -> [f32; 2] { (p.to_vec2() * ppp).into() };
        let area = |r: egui::Rect| -> [f32; 4] {
            let ([l, t], [r_, b]) = (px(r.min), px(r.max));
            [l, t, r_, b]
        };
        let f32s = |v: Vec3| [v.x as f32, v.y as f32, v.z as f32];
        let frame = Frame {
            right: f32s(view.right),
            up: f32s(view.up),
            forward: f32s(view.forward),
            focal_px: (view.focal_px * ppp as f64) as f32,
            px_per_point: ppp,
            center_px: px(view.center),
            target_px: size_px,
            bounds: area(bounds),
            glow_bounds: area(bounds),
            mag_limit: settings.viz_mag_limit,
            brightness: settings.brightness,
            star_size: settings.star_size,
            bright_lum: BRIGHT_LUM,
            ..Self::base_frame(settings, pivot, MODE_SPRITES)
        };
        self.gpu.set_external_haze(None);
        if settings.continuous_redraw {
            self.gpu.draw_again();
        }
        let _ = self.gpu.found();
        self.frame_num += 1;
        let _ = self.gpu.draw(frame, gpu_bricks, None, None, self.frame_num);
        painter.add(self.gpu.layer(view.rect, Layer::Sprites));
    }

    /// Cull and render Realistic Night-Sky (dots or analytic motion streaks, glows, haze, spill, tone map).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_night_sky(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        view: &View3D,
        prev_view: Option<View3D>,
        shutter: f32,
        settings: &Gaia3DSettings,
        pivot: Vec3,
        image: &NightImage,
        optics: &Optics,
        near: egui::Rect,
        far: egui::Rect,
        bricks: &[(&Arc<StarBrick>, usize)],
        base_id: u64,
        haze: Option<&Arc<HazeImage>>,
    ) {
        let gpu_bricks = self.sync_bricks(ctx, bricks, base_id, view.eye);
        let screen_ppp = ctx.pixels_per_point();
        let origin_px = (image.origin.to_vec2() * screen_ppp).round();
        let ppp = image.px_per_point;
        let size_u32 = image.size.map(|n| n as u32);
        let size_px = image.size.map(|n| n as f32);
        let gpu_image = GpuNightImage {
            origin_px: origin_px.into(),
            size: size_u32,
            scale: ppp / screen_ppp,
            around: image.around.map(|a| a.map(|n| n as u32)),
            tone: settings.night_tone,
            evenness: 0.0,
            cursor: None,
        };

        let px = |p: egui::Pos2| -> [f32; 2] { ((p - image.origin) * ppp).into() };
        let area = |r: egui::Rect| -> [f32; 4] {
            let ([l, t], [r_, b]) = (px(r.min), px(r.max));
            [l, t, r_, b]
        };
        let f32s = |v: Vec3| [v.x as f32, v.y as f32, v.z as f32];
        let faintest_mag = settings.faintest_night_mag();
        let glow_mag = optics.glow_mag(settings).min(faintest_mag);
        let shutter = shutter.clamp(0.0, 1.0);
        let (prev_right, prev_up, prev_forward, prev_focal_px, prev_center_px, eye_delta, motion_shutter) =
            if let Some(prev) = prev_view.filter(|&p| p != *view && shutter > 0.0) {
                let delta = [
                    (view.eye.x - prev.eye.x) as f32,
                    (view.eye.y - prev.eye.y) as f32,
                    (view.eye.z - prev.eye.z) as f32,
                ];
                let pc: [f32; 2] = ((prev.center - image.origin) * ppp).into();
                (
                    f32s(prev.right),
                    f32s(prev.up),
                    f32s(prev.forward),
                    (prev.focal_px * ppp as f64) as f32,
                    pc,
                    delta,
                    shutter,
                )
            } else {
                ([0.0; 3], [0.0; 3], [0.0; 3], 0.0, [0.0; 2], [0.0; 3], 0.0)
            };
        let sigma_eff = (optics.dot.sigma_px * optics.dot.sigma_px + 1.0 / 12.0).sqrt();

        let mut frame = Frame {
            right: f32s(view.right),
            up: f32s(view.up),
            forward: f32s(view.forward),
            focal_px: (view.focal_px * ppp as f64) as f32,
            px_per_point: ppp,
            center_px: px(view.center),
            target_px: size_px,
            bounds: area(near),
            glow_bounds: area(far),
            faintest_mag,
            fade_steepness: settings.night_fade_steepness(),
            flux_one_mag: FLUX_ONE_MAG,
            exposure_ev: settings.exposure_ev,
            invisible: optics.invisible,
            glow_mag,
            halo_peak: optics.halo_peak,
            halo_scale_px: optics.halo_scale_px,
            max_halo_px: MAX_HALO_POINTS * ppp,
            eye_max: optics.eye_max,
            hidden_radius2: optics.hidden_radius2,
            spike_scale_px: optics.spike_scale_px,
            max_spike_px: MAX_SPIKE_POINTS * ppp,
            num_spikes: optics.spike_lines.len() as u32,
            has_eye: optics.eye.is_some() as u32,
            dot_reach: optics.dot.max_reach as u32,
            star_colors: optics.star_colors as u32,
            prev_right,
            prev_focal_px,
            prev_up,
            motion_shutter,
            prev_forward,
            sigma_eff,
            eye_delta,
            prev_center_px,
            ..Self::base_frame(settings, pivot, MODE_NIGHT)
        };
        for (to, line) in frame.spikes.iter_mut().zip(&optics.spike_lines) {
            *to = [line.cos, line.sin, line.peak, line.share];
        }

        let ext_haze = haze.and_then(|h| {
            Some(ExternalHaze {
                view: h.texture_view.clone()?,
                texture_id: h.texture_id,
                number: h.number,
                cell_px: h.cell_px,
                exposure: h.exposure,
            })
        });
        self.gpu.set_external_haze(ext_haze);
        if settings.continuous_redraw {
            self.gpu.draw_again();
        }
        for (_, found) in self.gpu.found() {
            self.last_counts = found.counts;
        }
        self.frame_num += 1;
        let _ = self.gpu.draw(frame, gpu_bricks, Some((gpu_image, optics)), None, self.frame_num);
        painter.add(self.gpu.layer(view.rect, Layer::NightSky));
    }
}

/// Quantization parameters for a single packed GPU brick or spatial sub-cell.
#[derive(Clone, Copy)]
pub struct BrickPacking {
    pub lo: [f64; 3],
    pub step: f64,
    pub err_step: f32,
}

fn brick_extent(brick: &StarBrick) -> f64 {
    let ((x0, x1), (y0, y1), (z0, z1)) = brick.aabb;
    (x1 - x0).max(y1 - y0).max(z1 - z0)
}

fn cell_key(s: &Star3D) -> [i32; 3] {
    [
        (s.x as f64 / SPLIT_CELL_PC).floor() as i32,
        (s.y as f64 / SPLIT_CELL_PC).floor() as i32,
        (s.z as f64 / SPLIT_CELL_PC).floor() as i32,
    ]
}

fn packing_of_stars(stars: &[&Star3D]) -> BrickPacking {
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    let mut max_err = 0.0_f32;
    for s in stars {
        for (i, v) in [s.x as f64, s.y as f64, s.z as f64].into_iter().enumerate() {
            lo[i] = lo[i].min(v);
            hi[i] = hi[i].max(v);
        }
        max_err = max_err.max(s.plx_err_mas.max(0.0));
    }
    let step = ((0..3).map(|i| hi[i] - lo[i]).fold(0.0_f64, f64::max) / STEPS).max(1e-12);
    let err_step = if max_err > 0.0 { max_err / 65_535.0 } else { 0.0 };
    BrickPacking { lo, step, err_step }
}

/// Quantization lookup for any star in a [`StarBrick`], matching [`pack_brick_parts`] bit-for-bit.
pub struct BrickPackingMap(BrickPacking);

impl BrickPackingMap {
    /// Unsplit 1:1 brick packing (used for all bricks in normal views).
    pub fn of(brick: &StarBrick) -> Self {
        let ((x0, x1), (y0, y1), (z0, z1)) = brick.aabb;
        let lo = [x0, y0, z0];
        let hi = [x1, y1, z1];
        let step = ((0..3).map(|i| hi[i] - lo[i]).fold(0.0_f64, f64::max) / STEPS).max(1e-12);
        let max_err = brick.stars.iter().map(|s| s.plx_err_mas.max(0.0)).fold(0.0_f32, f32::max);
        let err_step = if max_err > 0.0 { max_err / 65_535.0 } else { 0.0 };
        Self(BrickPacking { lo, step, err_step })
    }

    pub fn for_star(&self, _s: &Star3D) -> BrickPacking {
        self.0
    }
}

pub fn place_star(s: &Star3D, p: &BrickPacking) -> PlacedStar {
    let quant = |v: f32, i: usize| ((v as f64 - p.lo[i]) / p.step).round().clamp(0.0, STEPS) as u32;
    let (quality, err) = if s.plx_err_mas == DISTANCE_GUESSED {
        (3u8 << 6, 0u16)
    } else if s.plx_err_mas == DISTANCE_FROM_SPECTRUM {
        (2u8 << 6, 0u16)
    } else {
        let e = if p.err_step > 0.0 {
            (s.plx_err_mas.max(0.0) / p.err_step).round().clamp(0.0, 65_535.0) as u16
        } else {
            0
        };
        (1u8 << 6, e)
    };
    PlacedStar {
        steps: [quant(s.x, 0), quant(s.y, 1), quant(s.z, 2)],
        mag: ((s.abs_mag + 20.0) * 1000.0).round().clamp(0.0, 65_535.0) as u16,
        color: ((s.bp_rp + 1.0) * 36.0).floor().clamp(1.0, 255.0) as u8,
        quality,
        err,
        is_replaced: s.layer == LAYER_REPLACED,
    }
}

/// Pack a desktop [`StarBrick`] into one 16-byte GPU brick, or local spatial cells when `split` is true.
fn pack_brick_parts(brick: &StarBrick, split: bool) -> Vec<(BrickHeader, Vec<u8>, Vec<usize>)> {
    if !split {
        let p = BrickPackingMap::of(brick).0;
        let placed: Vec<PlacedStar> = brick.stars.iter().map(|s| place_star(s, &p)).collect();
        let mut data = Vec::new();
        let header = pack(&placed, p.lo, p.step, p.err_step, true, &mut data);
        return vec![(header, data, Vec::new())];
    }
    let mut cells: BTreeMap<[i32; 3], (Vec<&Star3D>, Vec<usize>)> = BTreeMap::new();
    for (idx, s) in brick.stars.iter().enumerate() {
        let entry = cells.entry(cell_key(s)).or_default();
        entry.0.push(s);
        entry.1.push(idx);
    }
    cells
        .into_values()
        .map(|(stars, indices)| {
            let p = packing_of_stars(&stars);
            let placed: Vec<PlacedStar> = stars.iter().map(|s| place_star(s, &p)).collect();
            let mut data = Vec::new();
            let header = pack(&placed, p.lo, p.step, p.err_step, true, &mut data);
            (header, data, indices)
        })
        .collect()
}

fn pcg4d(mut v: [u32; 4]) -> [u32; 4] {
    for x in &mut v {
        *x = x.wrapping_mul(1664525).wrapping_add(1013904223);
    }
    v[0] = v[0].wrapping_add(v[1].wrapping_mul(v[3]));
    v[1] = v[1].wrapping_add(v[2].wrapping_mul(v[0]));
    v[2] = v[2].wrapping_add(v[0].wrapping_mul(v[1]));
    v[3] = v[3].wrapping_add(v[1].wrapping_mul(v[2]));
    for x in &mut v {
        *x ^= *x >> 16;
    }
    v[0] = v[0].wrapping_add(v[1].wrapping_mul(v[3]));
    v[1] = v[1].wrapping_add(v[2].wrapping_mul(v[0]));
    v[2] = v[2].wrapping_add(v[0].wrapping_mul(v[1]));
    v[3] = v[3].wrapping_add(v[1].wrapping_mul(v[2]));
    v
}

/// Exact CPU match for `jitter()` in `src/web/stars.wgsl`, so CPU and GPU jitter match pixel-for-pixel.
pub fn wgsl_jitter_offset(s: &Star3D, p: &BrickPacking, seed: u64, scale: f32) -> (f32, f32, f32) {
    if scale <= 0.0 || s.plx_err_mas <= 1e-6 || s.dist_pc <= 0.05 {
        return (0.0, 0.0, 0.0);
    }
    let placed = place_star(s, p);
    let pos = [
        (p.lo[0] + placed.steps[0] as f64 * p.step) as f32,
        (p.lo[1] + placed.steps[1] as f64 * p.step) as f32,
        (p.lo[2] + placed.steps[2] as f64 * p.step) as f32,
    ];
    let dist = (pos[0] * pos[0] + pos[1] * pos[1] + pos[2] * pos[2]).sqrt();
    if dist <= 0.05 {
        return (0.0, 0.0, 0.0);
    }
    let plx_err = placed.err as f32 * p.err_step;
    if plx_err <= 1e-6 {
        return (0.0, 0.0, 0.0);
    }
    let plx = 1000.0 / dist.max(0.01);
    let d_near = 1000.0 / (plx + plx_err);
    let d_far = 1000.0 / (plx - plx_err).max(plx * 0.25).max(0.05);
    let sigma = 0.5 * (d_far - d_near) * scale;
    let away = [pos[0] / dist, pos[1] / dist, pos[2] / dist];
    let axis = if away[2].abs() < 0.9 { [0.0_f32, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
    let cross = |a: [f32; 3], b: [f32; 3]| [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    let norm = |a: [f32; 3]| {
        let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
        [a[0] / l, a[1] / l, a[2] / l]
    };
    let t1 = norm(cross(away, axis));
    let t2 = cross(away, t1);
    let w = (placed.mag as u32) | ((placed.err as u32) << 16);
    let jseed = (seed ^ (seed >> 32)) as u32;
    let random = pcg4d([placed.steps[0], placed.steps[1], placed.steps[2], w ^ jseed]);
    let radius = (-2.0 * (((random[0] >> 8) as f32 + 0.5) / 16777216.0).ln()).sqrt();
    let angle = 6.28318530718_f32 * ((random[1] >> 8) as f32 / 16777216.0);
    let (s_a, c_a) = angle.sin_cos();
    let mag = radius * sigma;
    (
        (t1[0] * c_a + t2[0] * s_a) * mag,
        (t1[1] * c_a + t2[1] * s_a) * mag,
        (t1[2] * c_a + t2[2] * s_a) * mag,
    )
}
