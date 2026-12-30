//! What to draw of the loaded stars, for [`crate::gaia3d::render_gaia_3d_viewport`]. `src/star_render.rs` does
//! the same in the desktop app.

use super::decode::{pack, BrickHeader, Identity, PlacedStar};
use super::gpu::{Found, Layer, NightImage, MODE_COUNT, MODE_NIGHT, MODE_SPRITES};
use super::hipparcos::HipparcosStar;
use super::state::{star_key, Brick, Gaia3DState, StarKey};
use crate::dr4_store::{abs_mag, bp_rp, distance_range, kind_of, Aabb, Dr4Cube, NEARBY_PC};
use crate::gaia3d::{
    bp_rp_to_rgb, ErrorBarMode, Gaia3DFrameStats, Gaia3DSettings, Star3D, View3D, DISTANCE_FROM_SPECTRUM,
    DISTANCE_GUESSED, LAYER_CURATED, LAYER_DR4, LAYER_DR4_NEARBY, NEARBY_EXTRA_MAG, SPRITE_PAD,
};
use crate::haze::gpu::HazeView;
use crate::haze::stars::{Frame, GpuBrick};
use crate::night_sky::{pixels_around, Optics, FLUX_ONE_MAG, MAX_HALO_POINTS, MAX_SPIKE_POINTS};
use crate::wcs::Vec3;
use bytemuck::Zeroable;
use std::collections::{HashMap, VecDeque};

/// Stars from this many magnitudes above the visibility limit on are drawn on top of all others.
const BRIGHT_LUM: f32 = 5.2;
/// Parallax errors of Hipparcos stars count these steps, in mas.
const HIPPARCOS_ERR_STEP: f32 = 1e-3;
/// The jitter experiment moves no star by more than this many standard deviations: that is where the
/// random numbers of `stars.wgsl` end.
const MAX_JITTER_SIGMA: f64 = 6.0;
/// Frames whose results may still be on their way.
const KEEP_FRAMES: usize = 6;
const SUN: Vec3 = Vec3 { x: 0.0, y: 0.0, z: 0.0 };

/// The star under the mouse pointer.
#[derive(Clone, Copy)]
pub struct StarHit {
    pub star: Star3D,
    /// Displacement by the jitter experiment that the star was drawn with.
    pub offset: (f32, f32, f32),
}

/// A star that the graphics card found under the pointer.
#[derive(Clone)]
pub struct PickedStar {
    /// Its catalog number is 0 as long as it is unknown.
    pub star: Star3D,
    /// How it is stored in video memory.
    pub words: [u32; 4],
    /// The chunk that it is in, unless there is nothing to look up.
    pub chunk: Option<Dr4Cube>,
    offset: (f32, f32, f32),
}

impl PickedStar {
    /// The star with everything that is known about it.
    pub fn identified(&self, identities: &HashMap<StarKey, Option<Identity>>, without_dust: bool) -> Star3D {
        let mut star = self.star;
        if let Some(Some(known)) = identities.get(&star_key(&star)) {
            (star.catalog_id, star.g_mag) = (known.source_id, known.g_mag);
            // It may have been picked before the user changed this.
            let (mag, color) = known.looks[without_dust as usize];
            (star.abs_mag, star.bp_rp) = (abs_mag(mag) as f32, bp_rp(color));
            star.color_rgb = bp_rp_to_rgb(star.bp_rp);
            if star.plx_err_mas >= 0.0 {
                star.plx_err_mas = known.plx_err_mas;
            }
        }
        star
    }
}

/// Which stars are in a brick.
#[derive(Clone, Copy)]
enum BrickId {
    Hipparcos,
    Chunk(Dr4Cube),
}

/// The bricks of the last frames, which the graphics card names by their numbers.
#[derive(Default)]
pub struct Frames {
    next: u64,
    bricks: VecDeque<(u64, Vec<BrickId>)>,
    /// Stars drawn in the newest frame that is known.
    drawn: usize,
}

/// Whether any stars in a box can pass the cutoffs.
pub fn passes_cutoffs(settings: &Gaia3DSettings, pivot: Vec3, aabb: Aabb) -> bool {
    let (near, far) = distance_range(aabb, SUN);
    (!settings.use_dist_cutoff
        || (far >= settings.min_dist_pc as f64 && near <= settings.max_dist_pc as f64))
        && (!settings.use_focus_cutoff
            || distance_range(aabb, pivot).0 <= settings.focus_radius_pc as f64)
}

/// The records for the graphics card are added to `out`.
pub fn hipparcos_brick(stars: &[HipparcosStar], out: &mut Vec<u8>) -> BrickHeader {
    const STEPS: f64 = ((1u32 << 24) - 1) as f64;
    let (mut lo, mut hi) = ([0f64; 3], [0f64; 3]);
    for s in stars {
        for (i, v) in s.position.into_iter().enumerate() {
            (lo[i], hi[i]) = (lo[i].min(v as f64), hi[i].max(v as f64));
        }
    }
    let step = ((0..3).map(|i| hi[i] - lo[i]).fold(0.0, f64::max) / STEPS).max(1e-9);
    let place = |s: &HipparcosStar| {
        let position = Vec3::new(s.position[0] as f64, s.position[1] as f64, s.position[2] as f64);
        let abs_mag = s.g_mag as f64 - 5.0 * position.norm().max(0.01).log10() + 5.0;
        PlacedStar {
            steps: std::array::from_fn(|i| {
                ((s.position[i] as f64 - lo[i]) / step).round().clamp(0.0, STEPS) as u32
            }),
            mag: ((abs_mag + 20.0) * 1000.0).round() as u16,
            color: ((s.bp_rp + 1.0) * 36.0).clamp(1.0, 255.0) as u8,
            // A distance from a parallax.
            quality: 1 << 6,
            err: (s.plx_err_mas / HIPPARCOS_ERR_STEP).round() as u16,
        }
    };
    let mut placed: Vec<PlacedStar> = stars.iter().map(place).collect();
    placed.sort_by_key(|s| s.mag);
    pack(&placed, lo, step, HIPPARCOS_ERR_STEP, true, out)
}

impl Gaia3DState {
    fn jitter_scale(&self) -> f32 {
        let s = &self.settings;
        if s.transverse_jitter_experiment { s.transverse_jitter_scale.max(0.0) } else { 0.0 }
    }

    /// Everything that is drawn at the moment, wherever it is.
    fn bricks(&self) -> impl Iterator<Item = (BrickId, &Brick)> {
        let distances = self.dr4.distances as usize;
        let chunks = self.shown_chunks().filter(move |(_, brick)| brick.header.kind <= distances);
        let hipparcos = self.hipparcos_brick.iter().map(|brick| (BrickId::Hipparcos, brick));
        hipparcos.chain(chunks.map(|(cube, brick)| (BrickId::Chunk(*cube), brick)))
    }

    /// The first stars of all bricks for which `count` says how many are needed.
    fn choose_bricks(
        &self,
        eye: Vec3,
        count: impl Fn(&Brick, Aabb) -> usize,
    ) -> (Vec<BrickId>, Vec<GpuBrick>) {
        let jitter = self.jitter_scale() as f64;
        let mut chosen = (Vec::new(), Vec::new());
        for (id, brick) in self.bricks() {
            let h = &brick.header;
            let aabb = h.aabb();
            if !passes_cutoffs(&self.settings, self.camera.target, aabb) {
                continue;
            }
            let reach = h.max_sigma as f64 * jitter * MAX_JITTER_SIGMA;
            let wider = |(lo, hi): (f64, f64)| (lo - reach, hi + reach);
            let num_stars = count(brick, (wider(aabb.0), wider(aabb.1), wider(aabb.2)));
            if num_stars == 0 {
                continue;
            }
            chosen.0.push(id);
            chosen.1.push(GpuBrick::new(h, eye, brick.start, num_stars, brick.is_hipparcos));
        }
        chosen
    }

    /// What all modes need. Positions on the target are in its pixels.
    fn frame(&self, mode: u32) -> Frame {
        let (s, pivot) = (&self.settings, self.camera.target);
        let focus = if s.use_focus_cutoff { s.focus_radius_pc.powi(2) } else { 1e30 };
        Frame {
            focus: [pivot.x as f32, pivot.y as f32, pivot.z as f32, focus],
            dist_range: if s.use_dist_cutoff { [s.min_dist_pc, s.max_dist_pc] } else { [0.0, 1e30] },
            max_plx_rel_err_pct: s.plx_err_limit_pct().unwrap_or(1e30),
            max_kind: self.dr4.distances as u32,
            jitter_scale: self.jitter_scale(),
            jitter_seed: (s.transverse_jitter_seed ^ s.transverse_jitter_seed >> 32) as u32,
            mode,
            // Far away from all stars.
            pointer_px: [-1e6; 2],
            bar_sigma: s.error_bar_sigma,
            px_per_point: 1.0,
            ..Frame::zeroed()
        }
    }

    /// What the haze needs, or `None` for views that have none. `area` is a bit more than what is in view.
    fn haze_view(&mut self, view: &View3D, faintest_mag: f32, area: egui::Rect) -> Option<HazeView> {
        let quality = self.settings.night_haze_quality;
        if quality <= 0.0 || self.no_haze_because().is_some() || self.gpu.haze().is_none() {
            return None;
        }
        let shown = view.frustum_of(area);
        let (_, bricks) = self.choose_bricks(view.eye, |brick, aabb| {
            if brick.is_hipparcos && shown.touches(aabb) { brick.header.stars } else { 0 }
        });
        // Wherever they are, because blobs that reach into the view can be of chunks that do not.
        let (ids, with_dots) = self.choose_bricks(view.eye, |brick, aabb| {
            let has_dots = !brick.is_hipparcos && count_visible(view, brick, aabb, faintest_mag, 0.0) > 0;
            if has_dots { brick.header.stars } else { 0 }
        });
        let with_dots = ids.into_iter().zip(with_dots).filter_map(|(id, brick)| match id {
            BrickId::Chunk(cube) => Some((cube.chunk_number()?, brick)),
            BrickId::Hipparcos => None,
        });
        let eye = [view.eye.x, view.eye.y, view.eye.z].map(|v| v as f32);
        Some(HazeView { eye, quality, bricks, with_dots: with_dots.collect() })
    }

    /// Let the graphics card count the stars that pass the cutoffs. Returns whether there will be an answer.
    pub(super) fn start_count(&mut self) -> bool {
        let (_, bricks) = self.choose_bricks(SUN, |brick, _| brick.header.stars);
        let frame = self.frame(MODE_COUNT);
        self.gpu.count(frame, bricks)
    }

    /// Fill in the camera and draw. `night` is the image to add up light in.
    #[allow(clippy::too_many_arguments)]
    fn draw(
        &mut self,
        mut frame: Frame,
        view: &View3D,
        bricks: (Vec<BrickId>, Vec<GpuBrick>),
        origin: egui::Pos2,
        size_px: [f32; 2],
        px_per_point: f32,
        [near, far]: [egui::Rect; 2],
        pointer: Option<egui::Pos2>,
        night: Option<(NightImage, &Optics)>,
    ) {
        let px = |p: egui::Pos2| ((p - origin) * px_per_point).into();
        let area = |r: egui::Rect| -> [f32; 4] {
            let ([left, top], [right, bottom]): ([f32; 2], [f32; 2]) = (px(r.min), px(r.max));
            [left, top, right, bottom]
        };
        let f32s = |v: Vec3| [v.x as f32, v.y as f32, v.z as f32];
        (frame.right, frame.up, frame.forward) = (f32s(view.right), f32s(view.up), f32s(view.forward));
        frame.focal_px = (view.focal_px * px_per_point as f64) as f32;
        (frame.px_per_point, frame.center_px, frame.target_px) = (px_per_point, px(view.center), size_px);
        (frame.bounds, frame.glow_bounds) = (area(near), area(far));
        if let Some(pointer) = pointer {
            frame.pointer_px = px(pointer);
        }
        let haze_area = view.rect.expand(16.0);
        let haze = night.is_some().then(|| self.haze_view(view, frame.faintest_mag, haze_area)).flatten();
        let number = self.frames.next;
        if self.gpu.draw(frame, bricks.1, night, haze.as_ref(), number) {
            self.frames.next += 1;
            self.frames.bricks.push_back((number, bricks.0));
            if self.frames.bricks.len() > KEEP_FRAMES {
                self.frames.bricks.pop_front();
            }
        }
    }

    /// Remember what the graphics card found in one of the last frames.
    pub(super) fn take_in_frame(&mut self, found: &Found, now: f64) {
        // In Night-Sky mode, stars with a glow are in both lists.
        let [first, second] = found.counts;
        self.frames.drawn = if self.settings.realistic_photometry { first } else { first + second };
        let bricks = self.frames.bricks.iter().find(|(number, _)| *number == found.frame);
        let picked = found.picked.and_then(|picked| {
            let id = *bricks?.1.get(picked.brick)?;
            let (brick, chunk) = match id {
                BrickId::Hipparcos => (self.hipparcos_brick.as_ref()?, None),
                BrickId::Chunk(cube) => (self.chunks.get(&cube)?, Some(cube)),
            };
            let [x, y, z] = picked.offset;
            Some(self.read_star(brick, chunk, picked.star, (x, y, z)))
        });
        self.hovered = picked.map(|picked| {
            let before = self.hovered.take();
            let is_same = |b: &(PickedStar, f64)| star_key(&b.0.star) == star_key(&picked.star);
            let since = before.filter(is_same).map_or(now, |(_, since)| since);
            (picked, since)
        });
    }

    /// Turn a star in video memory back into one like in the desktop app.
    fn read_star(
        &self,
        brick: &Brick,
        chunk: Option<Dr4Cube>,
        words: [u32; 4],
        offset: (f32, f32, f32),
    ) -> PickedStar {
        let h = &brick.header;
        let at = |i: usize| h.corner[i] + (words[i] & 0xff_ffff) as f64 * h.step;
        let position = Vec3::new(at(0), at(1), at(2));
        if brick.is_hipparcos {
            let distance = |s: &HipparcosStar| {
                let [x, y, z] = s.position.map(|v| v as f64);
                Vec3::new(x, y, z).sub(position).norm()
            };
            let nearest = self.hipparcos.iter().min_by(|a, b| distance(a).total_cmp(&distance(b)));
            if let Some(s) = nearest {
                let [x, y, z] = s.position;
                let dist_pc = Vec3::new(x as f64, y as f64, z as f64).norm() as f32;
                let star = Star3D {
                    catalog_id: s.hip,
                    x,
                    y,
                    z,
                    dist_pc,
                    plx_err_mas: s.plx_err_mas,
                    abs_mag: s.g_mag - 5.0 * dist_pc.log10() + 5.0,
                    g_mag: s.g_mag,
                    bp_rp: s.bp_rp,
                    color_rgb: bp_rp_to_rgb(s.bp_rp),
                    layer: LAYER_CURATED,
                };
                return PickedStar { star, words, chunk: None, offset };
            }
        }
        let distance = position.norm();
        let abs_mag = abs_mag(words[3] as u16) as f32;
        let bp_rp = bp_rp((words[0] >> 24) as u8);
        let star = Star3D {
            catalog_id: 0,
            x: position.x as f32,
            y: position.y as f32,
            z: position.z as f32,
            dist_pc: distance as f32,
            plx_err_mas: match kind_of((words[1] >> 24) as u8) {
                // 0 if the errors are not loaded yet. Then none is shown.
                0 => (words[3] >> 16) as f32 * h.err_step,
                1 => DISTANCE_FROM_SPECTRUM,
                _ => DISTANCE_GUESSED,
            },
            abs_mag,
            g_mag: abs_mag + 5.0 * distance.max(0.01).log10() as f32 - 5.0,
            bp_rp,
            color_rgb: bp_rp_to_rgb(bp_rp),
            layer: if distance <= NEARBY_PC { LAYER_DR4_NEARBY } else { LAYER_DR4 },
        };
        PickedStar { star, words, chunk, offset }
    }

    fn hit(&self, pointer: Option<egui::Pos2>) -> Option<StarHit> {
        pointer?;
        let (picked, _) = self.hovered.as_ref()?;
        Some(StarHit { star: picked.identified(&self.identities, self.dr4.is_without_dust()), offset: picked.offset })
    }

    /// Error bars of all visible stars, if the user wants them.
    fn add_error_bars(&mut self, painter: &egui::Painter, view: &View3D) {
        if self.settings.error_bar_mode == ErrorBarMode::AllVisible {
            painter.add(self.gpu.layer(view.rect, Layer::ErrorBars));
        }
    }
}

/// Number of leading stars of a brick that can appear brighter than `mag_limit`.
fn count_visible(view: &View3D, brick: &Brick, aabb: Aabb, mag_limit: f32, extra: f32) -> usize {
    let nearest = distance_range(aabb, view.eye).0.max(0.05);
    let fades_late = brick.is_hipparcos || distance_range(brick.header.aabb(), SUN).0 <= NEARBY_PC;
    let mag_limit = (mag_limit + if fades_late { extra } else { 0.0 }) as f64;
    brick.header.count_brighter_than(mag_limit + 5.0 - 5.0 * nearest.log10() + 0.01)
}

/// Draw all visible stars as tinted sprites, dimmer ones first, and pick the star under the pointer.
pub fn render_star_sprites(
    ctx: &egui::Context,
    painter: &egui::Painter,
    view: &View3D,
    state: &mut Gaia3DState,
    hover_pos: Option<egui::Pos2>,
    stats: &mut Gaia3DFrameStats,
) -> Option<StarHit> {
    if state.frame_gate.holding {
        state.add_error_bars(painter, view);
        painter.add(state.gpu.layer(view.rect, Layer::Sprites));
        stats.stars_drawn += state.frames.drawn;
        return state.hit(hover_pos);
    }
    // The camera can go anywhere until the night sky is shown again.
    state.prev_view = None;
    let bounds = view.rect.expand(SPRITE_PAD);
    let shown = view.frustum_of(bounds);
    let mag_limit = state.settings.viz_mag_limit + 0.6;
    let bricks = state.choose_bricks(view.eye, |brick, aabb| {
        if !shown.touches(aabb) {
            return 0;
        }
        count_visible(view, brick, aabb, mag_limit, NEARBY_EXTRA_MAG)
    });
    let s = &state.settings;
    let frame = Frame {
        mag_limit: s.viz_mag_limit,
        brightness: s.brightness,
        star_size: s.star_size,
        bright_lum: BRIGHT_LUM,
        ..state.frame(MODE_SPRITES)
    };
    // Sprites go straight to the screen.
    let ppp = ctx.pixels_per_point();
    let size = (ctx.screen_rect().size() * ppp).round().into();
    let areas = [bounds, bounds];
    state.draw(frame, view, bricks, egui::Pos2::ZERO, size, ppp, areas, hover_pos, None);

    // Bars go behind the stars.
    state.add_error_bars(painter, view);
    painter.add(state.gpu.layer(view.rect, Layer::Sprites));
    stats.stars_drawn += state.frames.drawn;
    state.hit(hover_pos)
}

/// Error bars of all visible stars, on top of the realistic sky.
pub fn draw_realistic_error_bars(painter: &egui::Painter, view: &View3D, state: &mut Gaia3DState) {
    state.add_error_bars(painter, view);
}

/// Draw the stars as [`crate::night_sky`] sees them, and pick the star under the pointer.
pub fn render_night_sky(
    ctx: &egui::Context,
    painter: &egui::Painter,
    view: &View3D,
    state: &mut Gaia3DState,
    hover_pos: Option<egui::Pos2>,
    stats: &mut Gaia3DFrameStats,
) -> Option<StarHit> {
    if state.frame_gate.holding {
        painter.add(state.gpu.layer(view.rect, Layer::NightSky));
        stats.stars_drawn += state.frames.drawn;
        return state.hit(hover_pos);
    }
    let s = &state.settings;
    // One image pixel per screen pixel, lined up with them, unless the user wants less.
    let screen_ppp = ctx.pixels_per_point();
    let origin_px = (view.rect.min.to_vec2() * screen_ppp).floor();
    let origin = (origin_px / screen_ppp).to_pos2();
    let extent = view.rect.max - origin;
    let max_side = ctx.input(|i| i.max_texture_side) as f32;
    let resolution = s.night_resolution.clamp(0.1, 1.0);
    let ppp = (screen_ppp * resolution).min((max_side - 1.0) / extent.max_elem().max(1.0));
    let size = [extent.x, extent.y].map(|v| ((v * ppp).ceil() as u32).max(1));
    let around = s.spills_over_menus().then(|| {
        let size = size.map(|n| n as usize);
        pixels_around(ctx.screen_rect().size(), origin, size, ppp, max_side as usize).map(|n| n as u32)
    });
    let scale = ppp / screen_ppp;
    let cursor = (s.night_cursor_occludes
        && s.night_tone.spill > 0.0
        && !state.controls.is_touch
        && ctx.output(|o| o.cursor_icon) == egui::CursorIcon::Default)
        .then(|| {
            let pos = ctx.input(|i| i.pointer.interact_pos().or_else(|| i.pointer.hover_pos()))?;
            let dpr = web_sys::window()
                .map(|w| w.device_pixel_ratio() as f32)
                .filter(|&d| d > 0.0 && d.is_finite())
                .unwrap_or(screen_ppp);
            Some(([pos.x * screen_ppp, pos.y * screen_ppp], dpr))
        })
        .flatten();
    let image = NightImage { origin_px: origin_px.into(), size, scale, around, tone: s.night_tone, cursor };

    let fps_limit = s.fps_cap();
    let moved_from = view.moved_from(state.prev_view);
    let shutter = state.motion_blur_throttle.effective_shutter(s.night_motion_blur, fps_limit);
    let prev_view = moved_from.filter(|_| shutter > 0.0);
    let is_blurred = s.night_motion_blur > 0.0;
    let optics = Optics::new(s, ppp);
    let faintest_mag = s.faintest_night_mag();
    let near = view.rect.expand((optics.dot.max_reach + 1) as f32 / ppp);
    // Stars further out only matter if their glow reaches into the view.
    let far = view.rect.expand(optics.max_glow_points());
    let glow_mag = optics.glow_mag(s).min(faintest_mag);
    let (near_frustum, far_frustum) = (view.frustum_of(near), view.frustum_of(far));
    let prev_frustums = prev_view.map(|pv| (pv.frustum_of(near), pv.frustum_of(far)));
    let bricks = state.choose_bricks(view.eye, |brick, aabb| {
        let in_near = near_frustum.touches(aabb)
            || prev_frustums.as_ref().is_some_and(|(pn, _)| pn.touches(aabb));
        let in_far = far_frustum.touches(aabb)
            || prev_frustums.as_ref().is_some_and(|(_, pf)| pf.touches(aabb));
        let limit = if in_near {
            faintest_mag
        } else if in_far {
            glow_mag
        } else {
            return 0;
        };
        let n_curr = count_visible(view, brick, aabb, limit, 0.0);
        let n_prev = prev_view.map_or(0, |pv| count_visible(&pv, brick, aabb, limit, 0.0));
        n_curr.max(n_prev)
    });
    let f32s = |v: Vec3| [v.x as f32, v.y as f32, v.z as f32];
    let (prev_right, prev_up, prev_forward, prev_focal_px, prev_center_px, eye_delta, motion_shutter) =
        if let Some(prev) = prev_view {
            let delta = [
                (view.eye.x - prev.eye.x) as f32,
                (view.eye.y - prev.eye.y) as f32,
                (view.eye.z - prev.eye.z) as f32,
            ];
            let pc: [f32; 2] = ((prev.center - origin) * ppp).into();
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
        faintest_mag,
        fade_steepness: s.night_fade_steepness(),
        flux_one_mag: FLUX_ONE_MAG,
        exposure_ev: s.exposure_ev,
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
        ..state.frame(MODE_NIGHT)
    };
    for (to, line) in frame.spikes.iter_mut().zip(&optics.spike_lines) {
        *to = [line.cos, line.sin, line.peak, line.share];
    }
    let size = size.map(|v| v as f32);
    let night = Some((image, &optics));
    state.draw(frame, view, bricks, origin, size, ppp, [near, far], hover_pos, night);
    painter.add(state.gpu.layer(view.rect, Layer::NightSky));
    stats.stars_drawn += state.frames.drawn;
    state.prev_view = Some(*view);
    state.motion_blur_throttle.note_motion(moved_from.is_some());
    if moved_from.is_some() && is_blurred {
        // One more frame, so that streaks become sharp dots as soon as the camera stops. Also without streaks, or
        // the throttle would take the pause until the next motion for a slow frame.
        if fps_limit > 0.0 {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(1.0 / fps_limit as f64));
        } else {
            ctx.request_repaint();
        }
    }
    state.hit(hover_pos)
}
