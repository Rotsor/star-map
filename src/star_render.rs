//! Star drawing for the 3D map: Data Viz sprites and the Realistic Night-Sky HDR image.
//!
//! Both work the same way. [`visible_bricks`] first drops everything that cannot appear in this frame:
//! whole bricks outside the view, and in each remaining brick the stars too faint to be seen even
//! from its nearest corner. Normally [`crate::desktop_gpu::DesktopStarGpu`] draws the rest on the GPU
//! using the shared `wgpu` + WGSL pipeline (`src/web/gpu.rs`). When `--cpu-stars` is enabled or no GPU
//! is available, this module falls back to parallel CPU projection + egui meshes/textures.

use crate::desktop_gpu::{wgsl_jitter_offset, BrickPackingMap};
use crate::gaia3d::{
    ErrorBarMode, Gaia3DFrameStats, Gaia3DSettings, Gaia3DState, Star3D, View3D, NEARBY_EXTRA_MAG,
    SPRITE_PAD,
};
use crate::haze::desktop::HazeImage;
use crate::night_sky::{self, exposed_flux, unit_luminance_color, NightImage, Optics, PointLight};
use crate::star_bricks::{Aabb, StarBrick};
use crate::wcs::Vec3;
use crossbeam_channel::{bounded, Receiver, TryRecvError};
use rayon::prelude::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Center `x, y` and radius in screen points, then the premultiplied color's 4 bytes.
type StarSprite = [f32; 4];

fn star_sprite(x: f32, y: f32, radius: f32, color: egui::Color32) -> StarSprite {
    [x, y, radius, f32::from_bits(u32::from_ne_bytes(color.to_array()))]
}

fn sprite_color(s: &StarSprite) -> egui::Color32 {
    let [r, g, b, a] = s[3].to_bits().to_ne_bytes();
    egui::Color32::from_rgba_premultiplied(r, g, b, a)
}

/// Stars per parallel batch.
const BATCH: usize = 8_192;
const MAX_ERROR_BARS: usize = 9_000;
/// Stars from this [`SpriteLook::lum`] on are drawn on top of all others.
pub const BRIGHT_LUM: f32 = 5.2;

/// The star under the mouse pointer.
#[derive(Clone, Copy)]
pub struct StarHit {
    score: f32,
    pub star: Star3D,
    /// Transverse jitter displacement the star was drawn with.
    pub offset: (f32, f32, f32),
}

impl StarHit {
    fn better(a: Option<Self>, b: Option<Self>) -> Option<Self> {
        match (a, b) {
            (Some(x), Some(y)) if y.score < x.score => Some(y),
            (None, y) => y,
            (x, _) => x,
        }
    }
}

/// Optional transverse jitter experiment. Each star keeps its offset while others stream in.
#[derive(Clone, Copy)]
pub struct Jitter {
    pub seed: u64,
    pub scale: f32,
}

impl Jitter {
    pub fn from_settings(s: &Gaia3DSettings) -> Option<Self> {
        (s.transverse_jitter_experiment && s.transverse_jitter_scale > 0.0)
            .then_some(Self { seed: s.transverse_jitter_seed, scale: s.transverse_jitter_scale })
    }
}

/// Distance from the camera to the nearest point of the box.
pub fn min_distance(view: &View3D, ((x0, x1), (y0, y1), (z0, z1)): Aabb) -> f64 {
    let gap = |eye: f64, lo: f64, hi: f64| eye - eye.clamp(lo, hi);
    Vec3::new(gap(view.eye.x, x0, x1), gap(view.eye.y, y0, y1), gap(view.eye.z, z0, z1)).norm()
}

/// Loaded bricks that can show a star brighter than apparent magnitude `mag_limit` within `area` on
/// screen (in either `view` or `prev_view`, when motion blur is active), each with the number of leading
/// (intrinsically brightest) stars to look at.
fn visible_bricks_motion(
    state: &mut Gaia3DState,
    view: &View3D,
    prev_view: Option<&View3D>,
    area: egui::Rect,
    mag_limit: f32,
) -> Vec<(Arc<StarBrick>, usize)> {
    let settings = &state.settings;
    let pivot = state.camera.target;
    let shown = view.frustum_of(area);
    let prev_shown = prev_view.map(|pv| pv.frustum_of(area));
    let jitter = Jitter::from_settings(settings);
    if let Some(Jitter { seed, .. }) = jitter {
        // Takes a moment for millions of stars, but only once for each seed.
        let bricks: Vec<_> = state.bricks.bricks(state.cache_backend).collect();
        bricks.par_iter().for_each(|b| {
            b.jitter_reach(seed);
        });
    }
    state.bricks.visible_bricks(state.cache_backend, |b| {
        if !b.may_pass_cutoff(settings, pivot) {
            return 0;
        }
        let aabb = drawn_aabb(b, jitter);
        let in_curr = shown.touches(aabb);
        let in_prev = prev_shown.as_ref().is_some_and(|ps| ps.touches(aabb));
        if !in_curr && !in_prev {
            return 0;
        }
        let n_curr = if in_curr { count_visible(view, b, jitter, mag_limit) } else { 0 };
        let n_prev = match prev_view {
            Some(pv) if in_prev => count_visible(pv, b, jitter, mag_limit),
            _ => 0,
        };
        n_curr.max(n_prev)
    })
}

/// Loaded bricks that can show a star brighter than apparent magnitude `mag_limit` within `area` on
/// screen, each with the number of leading (intrinsically brightest) stars to look at.
fn visible_bricks(
    state: &mut Gaia3DState,
    view: &View3D,
    area: egui::Rect,
    mag_limit: f32,
) -> Vec<(Arc<StarBrick>, usize)> {
    visible_bricks_motion(state, view, None, area, mag_limit)
}

/// Box around the stars of a brick where they are drawn.
fn drawn_aabb(brick: &StarBrick, jitter: Option<Jitter>) -> Aabb {
    let Some(Jitter { seed, scale }) = jitter else {
        return brick.aabb;
    };
    let reach = (brick.jitter_reach(seed) * scale) as f64;
    let wider = |(lo, hi): (f64, f64)| (lo - reach, hi + reach);
    let (x, y, z) = brick.aabb;
    (wider(x), wider(y), wider(z))
}

/// Number of leading stars of a brick that can appear brighter than `mag_limit`.
fn count_visible(
    view: &View3D,
    brick: &StarBrick,
    jitter: Option<Jitter>,
    mag_limit: f32,
) -> usize {
    let nearest = min_distance(view, drawn_aabb(brick, jitter)).max(0.05) as f32;
    let extra = if brick.fades_late { NEARBY_EXTRA_MAG } else { 0.0 };
    brick.count_brighter_than(mag_limit + extra + 5.0 - 5.0 * nearest.log10() + 0.01)
}

/// Number of stars that a frame has to draw, by looking at every loaded star.
#[cfg(test)]
pub fn count_without_culling(state: &Gaia3DState, view: &View3D) -> usize {
    let settings = &state.settings;
    // As in `render_star_sprites` and `render_night_sky` at one pixel per point.
    let pad = if settings.realistic_photometry { 5.0 } else { SPRITE_PAD };
    let bounds = view.rect.expand(pad);
    std::iter::once(&state.stars)
        .chain(state.bricks.bricks(state.cache_backend))
        .flat_map(|brick| projected_brick(brick, &brick.stars, settings, view, state.camera.target, bounds))
        .filter(|&(star, .., app_mag)| {
            if settings.realistic_photometry {
                app_mag < settings.faintest_night_mag()
            } else {
                sprite_look(star, app_mag, settings).is_some()
            }
        })
        .count()
}

/// Base catalog stars and visible brick stars, cut into batches paired with their owning brick.
fn batches<'a>(
    base: &'a Arc<StarBrick>,
    bricks: &'a [(Arc<StarBrick>, usize)],
) -> Vec<(&'a StarBrick, &'a [Star3D])> {
    base.stars
        .chunks(BATCH)
        .map(|s| (base.as_ref(), s))
        .chain(
            bricks
                .iter()
                .flat_map(|(b, n)| b.stars[..*n].chunks(BATCH).map(move |s| (b.as_ref(), s))),
        )
        .collect()
}

/// Stars of `brick` that pass the user's cutoffs and lie within `bounds` on screen, as
/// `(star, jitter offset, x, y, apparent magnitude from the camera)`.
fn projected_brick<'a>(
    brick: &StarBrick,
    stars: &'a [Star3D],
    settings: &'a Gaia3DSettings,
    view: &'a View3D,
    pivot: Vec3,
    bounds: egui::Rect,
) -> impl Iterator<Item = (&'a Star3D, (f32, f32, f32), f32, f32, f32)> {
    let jitter = Jitter::from_settings(settings);
    let packing: Option<BrickPackingMap> = jitter.map(|_| BrickPackingMap::of(brick));
    stars.iter().filter_map(move |star| {
        if !settings.star_passes_cutoff(star, pivot) {
            return None;
        }
        let offset = match (jitter, &packing) {
            (Some(j), Some(p)) => wgsl_jitter_offset(star, &p.for_star(star), j.seed, j.scale),
            _ => (0.0, 0.0, 0.0),
        };
        let (x, y, z) = (star.x + offset.0, star.y + offset.1, star.z + offset.2);
        let (sx, sy, _) = view.project_f32(x, y, z)?;
        if !bounds.contains(egui::pos2(sx, sy)) {
            return None;
        }
        Some((star, offset, sx, sy, view.app_mag(star.abs_mag, x, y, z)))
    })
}

// =========================================================================
// DATA VIZ SPRITES
// =========================================================================

/// How a star looks in Data Viz mode. `sprite_look` in `src/web/stars.wgsl` does the same math.
struct SpriteLook {
    /// Magnitudes above the visibility limit, which size and opacity follow.
    lum: f32,
    radius: f32,
    alpha: f32,
}

/// `None` if the star is too faint to be drawn.
fn sprite_look(star: &Star3D, app_mag: f32, settings: &Gaia3DSettings) -> Option<SpriteLook> {
    let viz_lim = settings.viz_mag_limit;
    // Smoothly fade faint stars past `viz_mag_limit` (streamed chunks fade gently so loaded
    // regions never show hard borders; Realistic HDR handles this physically).
    let vis_fade = if !star.fades_late() {
        ((viz_lim + 0.6 - app_mag) / 2.2).clamp(0.0, 1.0)
    } else if app_mag > viz_lim + 0.2 {
        (viz_lim + 0.6 + NEARBY_EXTRA_MAG - app_mag).clamp(0.0, 1.0)
    } else {
        1.0
    };
    if vis_fade <= 0.015 {
        return None;
    }
    let lum = ((viz_lim + 0.5) - app_mag).clamp(0.2, 13.5);
    Some(SpriteLook {
        lum,
        radius: ((0.65 + 0.125 * lum * lum) * settings.star_size).clamp(1.2, 15.0),
        alpha: ((0.18 + 0.085 * lum) * settings.brightness).clamp(0.08, 1.0) * vis_fade,
    })
}

/// One frame drawn by the GPU: the camera, the settings and the stars that may be visible.
pub struct StarScene {
    pub view: View3D,
    /// Where on screen the centers of drawn stars are.
    bounds: egui::Rect,
    pub settings: Gaia3DSettings,
    pub pivot: Vec3,
    /// The base catalogs, then the visible bricks, in drawing order.
    pub bricks: Vec<VisibleBrick>,
}

pub struct VisibleBrick {
    pub brick: Arc<StarBrick>,
    /// Number of leading stars that can be visible.
    pub len: usize,
}

impl StarScene {
    fn new(
        state: &Gaia3DState,
        view: &View3D,
        bounds: egui::Rect,
        bricks: &[(Arc<StarBrick>, usize)],
    ) -> Self {
        let base = (state.stars.clone(), state.stars.stars.len());
        let bricks = std::iter::once(&base)
            .chain(bricks)
            .map(|(brick, len)| VisibleBrick { brick: brick.clone(), len: *len })
            .collect();
        let settings = state.settings.clone();
        Self { view: *view, bounds, settings, pivot: state.camera.target, bricks }
    }

    /// Whether both scenes draw the same stars.
    fn same_as(&self, other: &Self) -> bool {
        let stars = |scene: &Self| -> Vec<(u64, usize)> {
            scene.bricks.iter().map(|b| (b.brick.id, b.len)).collect()
        };
        self.view == other.view
            && self.bounds == other.bounds
            && self.pivot == other.pivot
            && self.settings == other.settings
            && stars(self) == stars(other)
    }

    fn is_drawn(&self, star: &Star3D, app_mag: f32) -> bool {
        if self.settings.realistic_photometry {
            app_mag < self.settings.faintest_night_mag()
        } else {
            sprite_look(star, app_mag, &self.settings).is_some()
        }
    }

    /// Number of stars drawn, on the calling thread only.
    fn count_drawn(&self) -> usize {
        self.drawn().count()
    }

    fn drawn(&self) -> impl Iterator<Item = &Star3D> {
        self.bricks
            .iter()
            .flat_map(|b| {
                let stars = &b.brick.stars[..b.len];
                projected_brick(&b.brick, stars, &self.settings, &self.view, self.pivot, self.bounds)
            })
            .filter(|(star, .., app_mag)| self.is_drawn(star, *app_mag))
            .map(|(star, ..)| star)
    }
}

/// Counts the stars the GPU draws, which it does not report. This reads every candidate star, so it
/// runs on one background thread and lags behind a moving camera.
#[derive(Default)]
pub struct StarCounter {
    latest: Option<Arc<StarScene>>,
    counted: Option<(Arc<StarScene>, Instant)>,
    running: Option<Receiver<usize>>,
    count: usize,
}

impl StarCounter {
    /// The newest count, which becomes exact shortly after the camera stops.
    fn update(&mut self, ctx: &egui::Context, scene: &Arc<StarScene>) -> usize {
        const INTERVAL: Duration = Duration::from_millis(250);
        self.latest = Some(scene.clone());
        if let Some(result) = &self.running {
            match result.try_recv() {
                Ok(count) => self.count = count,
                Err(TryRecvError::Empty) => return self.count,
                Err(TryRecvError::Disconnected) => {}
            }
            self.running = None;
        }
        if let Some((counted, start)) = &self.counted {
            if counted.same_as(scene) {
                return self.count;
            }
            let wait = INTERVAL.saturating_sub(start.elapsed());
            if !wait.is_zero() {
                ctx.request_repaint_after(wait);
                return self.count;
            }
        }
        let (tx, rx) = bounded(1);
        let (scene, ctx) = (scene.clone(), ctx.clone());
        self.counted = Some((scene.clone(), Instant::now()));
        self.running = Some(rx);
        rayon::spawn(move || {
            let _ = tx.send(scene.count_drawn());
            ctx.request_repaint();
        });
        self.count
    }

    /// Count the last frame's stars right now. `None` if the GPU did not draw it.
    pub fn count_now(&self) -> Option<usize> {
        self.latest.as_ref().map(|scene| scene.count_drawn())
    }

    /// Layer and catalog ID of every star in the last frame. Empty if the GPU did not draw it.
    pub fn drawn_ids(&self) -> Vec<(u8, u64)> {
        let stars = self.latest.iter().flat_map(|scene| scene.drawn());
        stars.map(|star| (star.layer, star.catalog_id)).collect()
    }
}

#[derive(Default)]
struct SpriteBatch {
    dim: Vec<StarSprite>,
    bright: Vec<StarSprite>,
}

/// Textured quads for the sprites, when drawing on the CPU.
fn sprite_mesh(texture: egui::TextureId, sprites: &[StarSprite]) -> egui::Mesh {
    let mut mesh = egui::Mesh::with_texture(texture);
    mesh.vertices.reserve(sprites.len() * 4);
    mesh.indices.reserve(sprites.len() * 6);
    for s in sprites {
        let base = mesh.vertices.len() as u32;
        let (color, [sx, sy, radius, _]) = (sprite_color(s), *s);
        let corner = |dx: f32, dy: f32, u: f32, v: f32| egui::epaint::Vertex {
            pos: egui::pos2(sx + dx, sy + dy),
            uv: egui::pos2(u, v),
            color,
        };
        mesh.vertices.extend_from_slice(&[
            corner(-radius, -radius, 0.0, 0.0),
            corner(radius, -radius, 1.0, 0.0),
            corner(radius, radius, 1.0, 1.0),
            corner(-radius, radius, 0.0, 1.0),
        ]);
        mesh.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    mesh
}

/// Radial parallax error bar along the Solar System -> star sightline.
fn error_bar_shape(
    view: &View3D,
    star: &Star3D,
    (ox, oy, oz): (f32, f32, f32),
    sigma: f32,
    alpha: u8,
) -> Option<egui::Shape> {
    if star.plx_err_mas <= 1e-6 || star.dist_pc <= 0.05 {
        return None;
    }
    let (d_near, d_far) = star.dist_bounds_sigma(sigma);
    let at = |d: f32| {
        let s = d / star.dist_pc;
        view.project_f32(star.x * s + ox, star.y * s + oy, star.z * s + oz)
    };
    let ((nx, ny, _), (fx, fy, _)) = (at(d_near)?, at(d_far)?);
    let (dx, dy) = (fx - nx, fy - ny);
    let len2 = dx * dx + dy * dy;
    if !(2.5..=1800.0 * 1800.0).contains(&len2) {
        return None;
    }
    let [r, g, b] = star.color_rgb;
    Some(egui::Shape::line_segment(
        [egui::pos2(nx, ny), egui::pos2(fx, fy)],
        egui::Stroke::new(0.9_f32, egui::Color32::from_rgba_unmultiplied(r, g, b, alpha)),
    ))
}

/// Error bars of the first [`MAX_ERROR_BARS`] stars that have one.
fn first_error_bars(
    batches: &[(&StarBrick, &[Star3D])],
    bars_of: impl Fn(&StarBrick, &[Star3D]) -> Vec<egui::Shape> + Sync,
) -> Vec<egui::Shape> {
    let mut bars = Vec::new();
    for group in batches.chunks(64) {
        let found: Vec<Vec<egui::Shape>> =
            group.par_iter().map(|(brick, stars)| bars_of(brick, stars)).collect();
        bars.extend(found.into_iter().flatten());
        if bars.len() >= MAX_ERROR_BARS {
            bars.truncate(MAX_ERROR_BARS);
            break;
        }
    }
    bars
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
    state.recover_gpu();
    // The camera can go anywhere until the night sky is shown again.
    state.prev_view = None;
    let bounds = view.rect.expand(SPRITE_PAD);
    let bricks = visible_bricks(state, view, bounds, state.settings.viz_mag_limit + 0.6);

    // Bars go behind the stars.
    if state.settings.error_bar_mode == ErrorBarMode::AllVisible {
        let (settings, pivot) = (&state.settings, state.camera.target);
        painter.extend(first_error_bars(&batches(&state.stars, &bricks), |brick, stars| {
            projected_brick(brick, stars, settings, view, pivot, bounds)
                .filter_map(|(star, offset, .., app_mag)| {
                    let lum = sprite_look(star, app_mag, settings)?.lum;
                    let alpha = (0.22 + 0.045 * lum) * settings.brightness * 255.0;
                    let alpha = alpha.clamp(32.0, 150.0) as u8;
                    error_bar_shape(view, star, offset, settings.error_bar_sigma, alpha)
                })
                .collect()
        }));
    }

    if state.cpu_projection_reason().is_none() {
        let scene = Arc::new(StarScene::new(state, view, bounds, &bricks));
        stats.stars_drawn += state.star_counter.update(ctx, &scene);
        let settings = state.settings.clone();
        let pivot = state.camera.target;
        let base = state.stars.clone();
        let all_bricks: Vec<(&Arc<StarBrick>, usize)> = std::iter::once((&base, base.stars.len()))
            .chain(bricks.iter().map(|(b, n)| (b, *n)))
            .collect();
        if let Some(gpu) = state.star_gpu.as_mut() {
            gpu.draw_sprites(ctx, painter, view, &settings, pivot, bounds, &all_bricks, base.id);
        }
    } else {
        release_gpu_if_allocated(state);
        render_sprites_from_cpu(ctx, painter, view, state, &bricks, stats);
    }
    hover_pos.and_then(|pointer| pick_sprite(state, view, pointer))
}

fn release_gpu_if_allocated(state: &mut Gaia3DState) {
    state.star_counter = StarCounter::default();
    if let Some(gpu) = state.star_gpu.as_mut().filter(|g| g.is_allocated()) {
        gpu.release_all();
    }
}

/// Project the stars of all visible bricks on the CPU and draw them as egui meshes.
fn render_sprites_from_cpu(
    ctx: &egui::Context,
    painter: &egui::Painter,
    view: &View3D,
    state: &mut Gaia3DState,
    bricks: &[(Arc<StarBrick>, usize)],
    stats: &mut Gaia3DFrameStats,
) {
    let settings = &state.settings;
    let pivot = state.camera.target;
    let bounds = view.rect.expand(SPRITE_PAD);
    let draw_batch = |(brick, stars): &(&StarBrick, &[Star3D])| -> SpriteBatch {
        let mut out = SpriteBatch::default();
        for (star, _, sx, sy, app_mag) in projected_brick(brick, stars, settings, view, pivot, bounds) {
            let Some(SpriteLook { lum, radius, alpha }) = sprite_look(star, app_mag, settings)
            else {
                continue;
            };
            let [r0, g0, b0] = star.color_rgb;
            let alpha = (alpha * 255.0).round() as u8;
            let core_lift = ((lum - 6.0) / 8.0).clamp(0.0, 0.55);
            let lift = |c: u8| (c as f32 + (255.0 - c as f32) * core_lift).round() as u8;
            let col = egui::Color32::from_rgba_unmultiplied(lift(r0), lift(g0), lift(b0), alpha);
            let layer = if lum >= BRIGHT_LUM { &mut out.bright } else { &mut out.dim };
            layer.push(star_sprite(sx, sy, radius, col));
        }
        out
    };
    let done: Vec<SpriteBatch> =
        batches(&state.stars, bricks).par_iter().map(draw_batch).collect();

    let (mut layers, mut bright) = (Vec::new(), Vec::new());
    for b in done {
        stats.stars_drawn += b.dim.len() + b.bright.len();
        layers.push(b.dim);
        bright.push(b.bright);
    }
    layers.extend(bright);
    layers.retain(|sprites| !sprites.is_empty());
    let texture = state.ensure_star_sprite(ctx);
    let meshes: Vec<egui::Mesh> =
        layers.par_iter().map(|sprites| sprite_mesh(texture, sprites)).collect();
    painter.extend(meshes.into_iter().map(egui::Shape::mesh));
}

/// The drawn star closest to the pointer, with some preference for bright ones.
fn pick_sprite(state: &mut Gaia3DState, view: &View3D, pointer: egui::Pos2) -> Option<StarHit> {
    const TOLERANCE: f32 = 5.0;
    // The largest sprite has a radius of 15 points.
    let near = egui::Rect::from_center_size(pointer, egui::Vec2::splat(2.0 * (15.0 + TOLERANCE)));
    let mag_limit = state.settings.viz_mag_limit + 0.6;
    pick_star(state, view, pointer, near, mag_limit, |settings, star, app_mag| {
        let look = sprite_look(star, app_mag, settings)?;
        Some(((look.radius + TOLERANCE).max(8.0), look.lum * 2.0))
    })
}

/// The star within `near` with the lowest squared distance to the pointer minus bonus. `look` returns how
/// far from the pointer a star may be and its bonus, or `None` if it is not drawn.
fn pick_star(
    state: &mut Gaia3DState,
    view: &View3D,
    pointer: egui::Pos2,
    near: egui::Rect,
    mag_limit: f32,
    look: impl Fn(&Gaia3DSettings, &Star3D, f32) -> Option<(f32, f32)> + Sync,
) -> Option<StarHit> {
    let bricks = visible_bricks(state, view, near, mag_limit);
    let settings = &state.settings;
    let pivot = state.camera.target;
    let hits: Vec<Option<StarHit>> = batches(&state.stars, &bricks)
        .par_iter()
        .map(|(brick, stars)| {
            projected_brick(brick, stars, settings, view, pivot, near)
                .filter_map(|(star, offset, sx, sy, app_mag)| {
                    let (reach, bonus) = look(settings, star, app_mag)?;
                    let d2 = pointer.distance_sq(egui::pos2(sx, sy));
                    let hit = StarHit { score: d2 - bonus, star: *star, offset };
                    (d2 <= reach * reach).then_some(hit)
                })
                .fold(None, |best, hit| StarHit::better(best, Some(hit)))
        })
        .collect();
    hits.into_iter().fold(None, StarHit::better)
}

// =========================================================================
// REALISTIC NIGHT SKY
// =========================================================================

/// Error bars of all visible stars, on top of the realistic sky.
pub fn draw_realistic_error_bars(painter: &egui::Painter, view: &View3D, state: &mut Gaia3DState) {
    if state.settings.error_bar_mode != ErrorBarMode::AllVisible {
        return;
    }
    let mag_limit = state.settings.faintest_night_mag();
    let bounds = view.rect.expand(200.0);
    let bricks = visible_bricks(state, view, bounds, mag_limit);
    let settings = &state.settings;
    let pivot = state.camera.target;
    painter.extend(first_error_bars(&batches(&state.stars, &bricks), |brick, stars| {
        projected_brick(brick, stars, settings, view, pivot, bounds)
            .filter(|&(.., app_mag)| app_mag <= mag_limit)
            .filter_map(|(star, offset, ..)| {
                error_bar_shape(view, star, offset, settings.error_bar_sigma, 85)
            })
            .collect()
    }));
}

impl NightImage {
    /// One image pixel per screen pixel, lined up with them, unless the user wants less.
    fn new(ctx: &egui::Context, rect: egui::Rect, settings: &Gaia3DSettings) -> Self {
        let screen_ppp = ctx.pixels_per_point();
        let origin = ((rect.min.to_vec2() * screen_ppp).floor() / screen_ppp).to_pos2();
        let extent = rect.max - origin;
        let max_side = ctx.input(|i| i.max_texture_side) as f32;
        let resolution = settings.night_resolution.clamp(0.1, 1.0);
        let ppp = (screen_ppp * resolution).min((max_side - 1.0) / extent.max_elem().max(1.0));
        let size = [extent.x, extent.y].map(|v| ((v * ppp).ceil() as usize).max(1));
        Self {
            origin,
            size,
            px_per_point: ppp,
            is_full_resolution: ppp == screen_ppp,
            around: settings.spills_over_menus().then(|| {
                night_sky::pixels_around(ctx.screen_rect().size(), origin, size, ppp, max_side as usize)
            }),
        }
    }
}

/// Stars within `bounds` on screen and brighter than `mag_limit`, as `make` turns them into light. It also
/// gets the position on screen.
fn collect_lights<T: Send>(
    state: &Gaia3DState,
    view: &View3D,
    image: &NightImage,
    bounds: egui::Rect,
    bricks: &[(Arc<StarBrick>, usize)],
    mag_limit: f32,
    make: impl Fn(&mut Vec<T>, PointLight, egui::Pos2) + Sync,
) -> Vec<T> {
    let settings = &state.settings;
    let pivot = state.camera.target;
    let done: Vec<Vec<T>> = batches(&state.stars, bricks)
        .par_iter()
        .map(|(brick, stars)| {
            let mut out = Vec::new();
            for (star, _, sx, sy, app_mag) in
                projected_brick(brick, stars, settings, view, pivot, bounds)
            {
                if app_mag < mag_limit {
                    let light = PointLight {
                        x: (sx - image.origin.x) * image.px_per_point,
                        y: (sy - image.origin.y) * image.px_per_point,
                        flux: exposed_flux(app_mag, settings),
                        rgb: unit_luminance_color(star.color_rgb),
                    };
                    make(&mut out, light, egui::pos2(sx, sy));
                }
            }
            out
        })
        .collect();
    done.into_iter().flatten().collect()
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
    state.recover_gpu();
    let image = NightImage::new(ctx, view.rect, &state.settings);
    let ppp = image.px_per_point;
    let moved_from = view.moved_from(state.prev_view);
    let shutter = state
        .motion_blur_throttle
        .effective_shutter(state.settings.night_motion_blur, state.settings.fps_cap());
    let prev_view = moved_from.filter(|_| shutter > 0.0);
    let optics = Optics::new(&state.settings, ppp);
    let faintest_mag = state.settings.faintest_night_mag();
    let near = view.rect.expand((optics.dot.max_reach + 1) as f32 / ppp);
    let near_bricks = visible_bricks_motion(state, view, prev_view.as_ref(), near, faintest_mag);
    // Stars further out only matter if their glow reaches into the view.
    let far = view.rect.expand(optics.max_glow_points());
    let glow_mag = optics.glow_mag(&state.settings).min(faintest_mag);
    let far_bricks = visible_bricks_motion(state, view, prev_view.as_ref(), far, glow_mag);

    let hit = hover_pos.and_then(|pointer| {
        const MAX_REACH: f32 = 16.0;
        let around = egui::Rect::from_center_size(pointer, egui::Vec2::splat(2.0 * MAX_REACH));
        let around = around.intersect(near);
        pick_star(state, view, pointer, around, faintest_mag, |settings, _, app_mag| {
            let glow = optics.glow_radius_px(exposed_flux(app_mag, settings)) / ppp;
            let bonus = (10.0 - app_mag).max(0.0) * 2.0;
            (app_mag < faintest_mag).then_some((glow.clamp(7.0, MAX_REACH), bonus))
        })
    });

    let use_gpu = state.cpu_projection_reason().is_none();
    let haze = state.haze_image(view, &image, !use_gpu);
    if use_gpu {
        state.night_texture = None;
        let scene = Arc::new(StarScene::new(state, view, near, &near_bricks));
        stats.stars_drawn += state.star_counter.update(ctx, &scene);

        // Merge near + far brick lists (taking max star count per brick) for single-pass GPU culling.
        let mut merged: Vec<(&Arc<StarBrick>, usize)> = Vec::with_capacity(1 + near_bricks.len() + far_bricks.len());
        let mut index_by_id: HashMap<u64, usize> = HashMap::new();
        let base = state.stars.clone();
        merged.push((&base, base.stars.len()));
        index_by_id.insert(base.id, 0);
        for (brick, len) in near_bricks.iter().chain(&far_bricks) {
            if let Some(&idx) = index_by_id.get(&brick.id) {
                merged[idx].1 = merged[idx].1.max(*len);
            } else {
                index_by_id.insert(brick.id, merged.len());
                merged.push((brick, *len));
            }
        }

        let settings = state.settings.clone();
        let pivot = state.camera.target;
        if let Some(gpu) = state.star_gpu.as_mut() {
            gpu.draw_night_sky(
                ctx,
                painter,
                view,
                prev_view,
                shutter,
                &settings,
                pivot,
                &image,
                &optics,
                near,
                far,
                &merged,
                base.id,
                haze.as_ref(),
            );
        }
    } else {
        release_gpu_if_allocated(state);
        let add = |out: &mut Vec<PointLight>, light, _| out.push(light);
        let mut lights =
            collect_lights(state, view, &image, near, &near_bricks, faintest_mag, add);
        stats.stars_drawn += lights.len();
        let add_outside = |out: &mut Vec<PointLight>, light, pos| {
            if !near.contains(pos) {
                out.push(light);
            }
        };
        lights.extend(collect_lights(
            state, view, &image, far, &far_bricks, glow_mag, add_outside,
        ));
        let behind = haze.and_then(|haze| haze.enlarge(image.size));
        show_night_sky_from_cpu(ctx, painter, state, &image, &optics, behind.as_deref(), &lights);
    }
    state.prev_view = Some(*view);
    state.motion_blur_throttle.note_motion(moved_from.is_some());
    if moved_from.is_some() && state.settings.night_motion_blur > 0.0 {
        // One more frame, so that streaks become sharp dots as soon as the camera stops. Also without streaks, or
        // the throttle would take the pause until the next motion for a slow frame.
        ctx.request_repaint();
    }
    hit
}

/// For checks: load the haze of a view until nothing is missing. Returns it, and whether that is all.
pub fn settle_haze(
    ctx: &egui::Context,
    view: &View3D,
    state: &mut Gaia3DState,
) -> (Option<Arc<HazeImage>>, bool) {
    const TIME_LIMIT: Duration = Duration::from_secs(60);
    let image = NightImage::new(ctx, view.rect, &state.settings);
    let start = Instant::now();
    let mut calm = 0;
    loop {
        let made = state.haze_image(view, &image, true);
        // This also waits for the list of what is missing.
        let has_light = made.as_ref().is_some_and(|haze| haze.data().is_some());
        calm = if has_light && state.is_haze_settled() { calm + 1 } else { 0 };
        if calm > 5 || start.elapsed() > TIME_LIMIT || state.no_haze_because().is_some() {
            return (made, calm > 5);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// For checks: the light of each dot, with its position in points.
pub fn dots_in_view(ctx: &egui::Context, view: &View3D, state: &mut Gaia3DState) -> Vec<(PointLight, egui::Pos2)> {
    let image = NightImage::new(ctx, view.rect, &state.settings);
    let faintest_mag = state.settings.faintest_night_mag();
    let bricks = visible_bricks(state, view, view.rect, faintest_mag);
    let add = |out: &mut Vec<_>, light, pos| out.push((light, pos));
    collect_lights(state, view, &image, view.rect, &bricks, faintest_mag, add)
}

/// Draw the image on the CPU and show it as a texture.
fn show_night_sky_from_cpu(
    ctx: &egui::Context,
    painter: &egui::Painter,
    state: &mut Gaia3DState,
    image: &NightImage,
    optics: &Optics,
    behind: Option<&[[f32; 4]]>,
    lights: &[PointLight],
) {
    let pixels = night_sky::render_with(behind, lights, image.size, optics, &state.settings.night_tone);
    let color_image = egui::ColorImage { size: image.size, pixels };
    let filter = if image.is_full_resolution {
        egui::TextureOptions::NEAREST
    } else {
        egui::TextureOptions::LINEAR
    };
    let texture = match &mut state.night_texture {
        Some(handle) => {
            handle.set(color_image, filter);
            handle.id()
        }
        None => {
            let handle = ctx.load_texture("night_sky", color_image, filter);
            state.night_texture.insert(handle).id()
        }
    };
    let [width, height] = image.size.map(|v| v as f32);
    let mut mesh = egui::Mesh::with_texture(texture);
    mesh.add_rect_with_uv(
        egui::Rect::from_min_size(image.origin, egui::vec2(width, height) / image.px_per_point),
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        egui::Color32::WHITE,
    );
    painter.add(mesh);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gaia3d::LAYER_CELL;
    use crate::gaia3d::Camera3D;

    #[test]
    fn test_brightness_does_not_depend_on_the_place_on_screen() {
        let star = Star3D::from_icrs(1, 266.4, -29.0, 100.0, 0.6, 5.0, 0.0, LAYER_CELL);
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 900.0));
        let settings = Gaia3DSettings::default();
        let origin = Vec3::new(0.0, 0.0, 0.0);
        // The camera turns away from the star, but stays where it is.
        let brick = StarBrick::new(vec![star]);
        let seen: Vec<(f32, f32)> = [0.0, 0.2, 0.4, 0.6]
            .into_iter()
            .map(|yaw| {
                let view = Camera3D { target: origin, distance: 0.0, yaw, pitch: 0.0, fov_deg: 60.0, attitude: None }
                    .build_view(rect);
                let (_, _, sx, _, app_mag) =
                    projected_brick(&brick, &brick.stars, &settings, &view, origin, rect).next().unwrap();
                (sx, app_mag)
            })
            .collect();
        assert!((seen[0].0 - seen[3].0).abs() > 500.0, "{:?}", seen);
        assert!(seen.iter().all(|(_, app_mag)| (app_mag - 5.0).abs() < 1e-3), "{:?}", seen);
    }

    #[test]
    fn test_sprite_color_survives_packing() {
        for color in [
            egui::Color32::from_rgba_premultiplied(0, 0, 0, 0),
            egui::Color32::from_rgba_premultiplied(12, 34, 56, 78),
            egui::Color32::from_rgba_premultiplied(255, 255, 255, 255),
        ] {
            assert_eq!(sprite_color(&star_sprite(10.0, 20.0, 3.0, color)), color);
        }
    }
}
