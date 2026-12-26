//! Star drawing for the 3D map: Data Viz sprites and the Realistic Night-Sky HDR image.
//!
//! Both work the same way. [`visible_stars`] first drops everything that cannot appear in this frame:
//! whole bricks outside the view, and in each remaining brick the stars too faint to be seen even
//! from its nearest corner. The rest is processed on all cores in fixed-size batches whose results
//! are combined in batch order, so the image does not depend on thread timing.

use crate::gaia3d::{
    transverse_jitter_offset, ErrorBarMode, Gaia3DFrameStats, Gaia3DSettings, Gaia3DState, Star3D,
    View3D, LAYER_CELL,
};
use crate::star_bricks::{Aabb, StarBrick};
use crate::star_gpu::{sprite_color, star_sprite, StarSprite};
use crate::wcs::Vec3;
use rayon::prelude::*;
use std::sync::Arc;

/// Stars per parallel batch.
const BATCH: usize = 8_192;
const MAX_ERROR_BARS: usize = 9_000;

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
struct Jitter {
    seed: u64,
    scale: f32,
}

impl Jitter {
    fn from_settings(s: &Gaia3DSettings) -> Option<Self> {
        (s.transverse_jitter_experiment && s.transverse_jitter_scale > 0.0)
            .then_some(Self { seed: s.transverse_jitter_seed, scale: s.transverse_jitter_scale })
    }

    fn offset(self, star: &Star3D) -> (f32, f32, f32) {
        let id = if star.catalog_id != 0 {
            star.catalog_id
        } else {
            ((star.x.to_bits() as u64) << 32) | star.y.to_bits() as u64
        };
        transverse_jitter_offset(star, id as usize, self.seed, self.scale)
    }
}

/// Smallest camera depth any point of the box can have.
fn min_depth(view: &View3D, ((x0, x1), (y0, y1), (z0, z1)): Aabb) -> f64 {
    let f = view.forward;
    let near = |f: f64, lo: f64, hi: f64| (f * lo).min(f * hi);
    near(f.x, x0, x1) + near(f.y, y0, y1) + near(f.z, z0, z1) - f.dot(view.eye)
}

/// Loaded bricks that can show a star brighter than apparent magnitude `mag_limit` within `pad_px`
/// of the viewport, each with the number of leading (intrinsically brightest) stars to look at.
fn visible_bricks(
    state: &mut Gaia3DState,
    view: &View3D,
    pad_px: f32,
    mag_limit: f32,
) -> Vec<(Arc<StarBrick>, usize)> {
    let wide = View3D { rect: view.rect.expand(pad_px), ..*view };
    let settings = &state.settings;
    let pivot = state.camera.target;
    // Jitter moves stars out of their brick's box by an unbounded amount.
    let jittered = Jitter::from_settings(settings).is_some();
    state.bricks.visible_bricks(state.cache_backend, |b| {
        if !b.may_pass_cutoff(settings, pivot) && !jittered {
            0
        } else if jittered {
            b.stars.len()
        } else if !wide.aabb_in_frustum(b.aabb) {
            0
        } else {
            let nearest = min_depth(view, b.aabb).max(0.05) as f32;
            b.count_brighter_than(mag_limit + 5.0 - 5.0 * nearest.log10() + 0.01)
        }
    })
}

/// Base catalog stars and visible brick stars, cut into batches.
fn batches<'a>(base: &'a [Star3D], bricks: &'a [(Arc<StarBrick>, usize)]) -> Vec<&'a [Star3D]> {
    base.chunks(BATCH)
        .chain(bricks.iter().flat_map(|(b, n)| b.stars[..*n].chunks(BATCH)))
        .collect()
}

/// Stars that pass the user's cutoffs and lie within `bounds` on screen, as
/// `(star, jitter offset, x, y, apparent magnitude from the camera)`.
fn projected<'a>(
    stars: &'a [Star3D],
    settings: &'a Gaia3DSettings,
    view: &'a View3D,
    pivot: Vec3,
    bounds: egui::Rect,
) -> impl Iterator<Item = (&'a Star3D, (f32, f32, f32), f32, f32, f32)> {
    let jitter = Jitter::from_settings(settings);
    stars.iter().filter_map(move |star| {
        if !settings.star_passes_cutoff(star, pivot) {
            return None;
        }
        let offset = jitter.map_or((0.0, 0.0, 0.0), |j| j.offset(star));
        let (sx, sy, cz) =
            view.project_f32(star.x + offset.0, star.y + offset.1, star.z + offset.2)?;
        if !bounds.contains(egui::pos2(sx, sy)) {
            return None;
        }
        // Physical apparent magnitude as seen from the 3D camera's current eye position!
        let app_mag = star.abs_mag + 5.0 * cz.max(0.05).log10() - 5.0;
        Some((star, offset, sx, sy, app_mag))
    })
}

// =========================================================================
// DATA VIZ SPRITES
// =========================================================================

#[derive(Default)]
struct SpriteBatch {
    dim: Vec<StarSprite>,
    bright: Vec<StarSprite>,
    bars: Vec<egui::Shape>,
    drawn: usize,
    hit: Option<StarHit>,
}

/// Textured quads for the sprites, where [`crate::star_gpu`] is not available.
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

/// Draw all visible stars as tinted sprites, dimmer ones first, and pick the star under the pointer.
pub fn render_star_sprites(
    ctx: &egui::Context,
    painter: &egui::Painter,
    view: &View3D,
    state: &mut Gaia3DState,
    hover_pos: Option<egui::Pos2>,
    stats: &mut Gaia3DFrameStats,
) -> Option<StarHit> {
    const PAD: f32 = 28.0;
    let bricks = visible_bricks(state, view, PAD, state.settings.viz_mag_limit + 0.6);
    let settings = &state.settings;
    let pivot = state.camera.target;
    let bounds = view.rect.expand(PAD);
    let viz_lim = settings.viz_mag_limit;
    let (brightness, size_mult) = (settings.brightness, settings.star_size);
    let all_bars = settings.error_bar_mode == ErrorBarMode::AllVisible;

    let draw_batch = |stars: &&[Star3D]| -> SpriteBatch {
        let mut out = SpriteBatch::default();
        for (star, offset, sx, sy, app_mag) in projected(stars, settings, view, pivot, bounds) {
            // Smoothly fade faint stars past `viz_mag_limit` (streamed chunks fade gently so loaded
            // regions never show hard borders; Realistic HDR handles this physically).
            let vis_fade = if star.layer == LAYER_CELL {
                ((viz_lim + 0.6 - app_mag) / 2.2).clamp(0.0, 1.0)
            } else if app_mag > viz_lim + 0.2 {
                (viz_lim + 1.2 - app_mag).clamp(0.0, 1.0)
            } else {
                1.0
            };
            if vis_fade <= 0.015 {
                continue;
            }
            let [r0, g0, b0] = star.color_rgb;
            let lum = ((viz_lim + 0.5) - app_mag).clamp(0.2, 13.5);
            let radius = ((0.65 + 0.125 * lum * lum) * size_mult).clamp(1.2, 15.0);
            let alpha_f = ((0.18 + 0.085 * lum) * brightness).clamp(0.08, 1.0) * vis_fade;
            let alpha = (alpha_f * 255.0).round() as u8;

            let core_lift = ((lum - 6.0) / 8.0).clamp(0.0, 0.55);
            let lift = |c: u8| (c as f32 + (255.0 - c as f32) * core_lift).round() as u8;
            let col = egui::Color32::from_rgba_unmultiplied(lift(r0), lift(g0), lift(b0), alpha);

            if all_bars && out.bars.len() < MAX_ERROR_BARS {
                let bar_a = ((0.22 + 0.045 * lum) * brightness * 255.0).clamp(32.0, 150.0) as u8;
                let bar = error_bar_shape(view, star, offset, settings.error_bar_sigma, bar_a);
                out.bars.extend(bar);
            }

            let layer = if lum >= 5.2 { &mut out.bright } else { &mut out.dim };
            layer.push(star_sprite(sx, sy, radius, col));
            out.drawn += 1;

            if let Some(hp) = hover_pos {
                let d2 = (sx - hp.x) * (sx - hp.x) + (sy - hp.y) * (sy - hp.y);
                let pick_r = (radius + 5.0).max(8.0);
                if d2 <= pick_r * pick_r {
                    let hit = StarHit { score: d2 - lum * 2.0, star: *star, offset };
                    out.hit = StarHit::better(out.hit, Some(hit));
                }
            }
        }
        out
    };
    let done: Vec<SpriteBatch> =
        batches(&state.stars, &bricks).par_iter().map(draw_batch).collect();

    let mut hit = None;
    let (mut dim, mut bright, mut bars) = (Vec::new(), Vec::new(), Vec::new());
    for b in done {
        stats.stars_drawn += b.drawn;
        hit = StarHit::better(hit, b.hit);
        dim.push(b.dim);
        bright.push(b.bright);
        bars.extend(b.bars);
    }
    // Bars go behind the stars.
    painter.extend(bars.into_iter().take(MAX_ERROR_BARS));
    let mut layers = dim;
    layers.extend(bright);
    layers.retain(|sprites| !sprites.is_empty());
    match state.gpu_stars {
        Some(gpu) => {
            painter.add(gpu.shape(view.rect, layers));
        }
        None => {
            let texture = state.ensure_star_sprite(ctx);
            let meshes: Vec<egui::Mesh> =
                layers.par_iter().map(|sprites| sprite_mesh(texture, sprites)).collect();
            painter.extend(meshes.into_iter().map(egui::Shape::mesh));
        }
    }
    hit
}

// =========================================================================
// REALISTIC NIGHT SKY
// =========================================================================

/// Error bars of all visible stars, on top of the realistic sky.
pub fn draw_realistic_error_bars(painter: &egui::Painter, view: &View3D, state: &mut Gaia3DState) {
    if state.settings.error_bar_mode != ErrorBarMode::AllVisible {
        return;
    }
    let mag_limit = state.settings.limiting_mag() + 1.0;
    const PAD: f32 = 200.0;
    let bricks = visible_bricks(state, view, PAD, mag_limit);
    let bounds = view.rect.expand(PAD);
    let settings = &state.settings;
    let pivot = state.camera.target;
    let bars: Vec<Vec<egui::Shape>> = batches(&state.stars, &bricks)
        .par_iter()
        .map(|stars| {
            projected(stars, settings, view, pivot, bounds)
                .filter(|&(.., app_mag)| app_mag <= mag_limit)
                .filter_map(|(star, offset, ..)| {
                    error_bar_shape(view, star, offset, settings.error_bar_sigma, 85)
                })
                .take(MAX_ERROR_BARS)
                .collect()
        })
        .collect();
    painter.extend(bars.into_iter().flatten().take(MAX_ERROR_BARS));
}

/// Exact IEC 61966-2-1 linear RGB -> sRGB electro-optical transfer function.
#[inline]
fn linear_to_srgb_iec(c: f32) -> u8 {
    let v = c.clamp(0.0, 1.0);
    let s = if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Convert an sRGB `[u8; 3]` star color to luminance-normalized linear RGB (`0.2126 R + 0.7152 G + 0.0722 B = 1.0`)
/// so a star's visual magnitude flux strictly controls its total photopic energy regardless of hue.
#[inline]
fn srgb_u8_to_unit_lum_linear(rgb: [u8; 3]) -> [f32; 3] {
    #[inline]
    fn to_lin(u: u8) -> f32 {
        let s = u as f32 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    let lr = to_lin(rgb[0]);
    let lg = to_lin(rgb[1]);
    let lb = to_lin(rgb[2]);
    let lum = (0.2126 * lr + 0.7152 * lg + 0.0722 * lb).max(1e-5);
    [lr / lum, lg / lum, lb / lum]
}

/// One star's light in image coordinates.
struct Splat {
    x: f32,
    y: f32,
    radius: f32,
    core_r2: f32,
    peak_core: f32,
    peak_glare: f32,
    rgb: [f32; 3],
}

/// Physically-based linear-light `f32` HDR renderer for `Realistic Night-Sky` mode:
/// - True exponential flux `F = 10^(-0.4 * (m_app - m0)) * 2^EV`
/// - Universal energy-normalized 2-component CIE ocular PSF (sub-pixel Gaussian core + CIE `r^-2.5` veiling glare)
/// - Exact additive linear photon accumulation (no alpha-occlusion between overlapping cluster stars!)
/// - Purkinje scotopic rod-to-cone transition + Naka-Rushton retinal compression + exact IEC sRGB output
pub fn render_realistic_hdr_stars(
    ctx: &egui::Context,
    painter: &egui::Painter,
    view: &View3D,
    state: &mut Gaia3DState,
    hover_pos: Option<egui::Pos2>,
    stats: &mut Gaia3DFrameStats,
) -> Option<StarHit> {
    let rect = view.rect;
    // Render at logical viewport resolution (clamped to max 1920x1200 for locked 60+ FPS on 4K displays)
    let mut w = (rect.width().round() as usize).clamp(64, 1920);
    let mut h = (rect.height().round() as usize).clamp(64, 1200);
    if rect.width() > 1920.0 || rect.height() > 1200.0 {
        let s = (1920.0 / rect.width()).min(1200.0 / rect.height());
        w = ((rect.width() * s).round() as usize).clamp(64, 1920);
        h = ((rect.height() * s).round() as usize).clamp(64, 1200);
    }
    let scale_x = w as f32 / rect.width().max(1.0);
    let scale_y = h as f32 / rect.height().max(1.0);
    let px_scale = 0.5 * (scale_x + scale_y);

    // Universal CIE / Moffat human-eye optical PSF parameters (identical for EVERY star!)
    // - Core: fixed sub-pixel anti-aliasing Gaussian (sigma_c = 0.65 logical px) to prevent pixel-grid shimmer
    // - Veiling Glare: CIE power-law Moffat (beta = 1.25 -> r^-2.5 tail, exact analytic norm 0.25 / (pi * r_g^2))
    let sigma_c = 0.65_f32 * px_scale;
    let inv_2sig2 = 1.0 / (2.0 * sigma_c * sigma_c);
    let r_g = 2.2_f32 * px_scale;
    let inv_rg2 = 1.0 / (r_g * r_g);
    let f_glare = (0.18_f32 * state.settings.cie_glare_strength.clamp(0.0, 2.5)).clamp(0.0, 0.55);
    let core_norm = (1.0 - f_glare) / (2.0 * std::f32::consts::PI * sigma_c * sigma_c);
    let glare_norm = f_glare * 0.25 / (std::f32::consts::PI * r_g * r_g); // (beta - 1) = 0.25 for beta = 1.25

    // Linear flux reference: at EV = 0.0, m_0 = 2.5 gives Sirius (~24 px visible CIE glare veil) and
    // dark-sky naked-eye mag 6.5 stars cleanly around ~12–16/255 sRGB, smoothly fading to 0/255 with zero pop!
    let ev_mult = 2.0_f32.powf(state.settings.exposure_ev);
    const M0: f32 = 2.5;
    // Truncate PSF splat strictly below 0.0004 linear (~1/255 sRGB — mathematically invisible!)
    const EPS_LIN: f32 = 0.0004;
    const MAX_SPLAT_R: f32 = 96.0;

    // Faintest magnitude whose peak PSF radiance still reaches display quantization (1/255 sRGB).
    let mag_limit = M0 - 2.5 * (EPS_LIN / ((core_norm + glare_norm) * ev_mult)).log10();
    let pad = MAX_SPLAT_R / px_scale + 2.0;
    let bricks = visible_bricks(state, view, pad, mag_limit);
    let bounds = rect.expand(pad);
    let settings = &state.settings;
    let pivot = state.camera.target;

    // 1. Turn stars into splats.
    let splat_batch = |stars: &&[Star3D]| -> (Vec<Splat>, Option<StarHit>) {
        let mut splats = Vec::new();
        let mut hit = None;
        for (star, offset, sx, sy, app_mag) in projected(stars, settings, view, pivot, bounds) {
            let flux = 10.0_f32.powf(-0.4 * (app_mag - M0)) * ev_mult;
            let peak_core = flux * core_norm;
            let peak_glare = flux * glare_norm;
            if peak_core + peak_glare < EPS_LIN {
                continue;
            }
            // Exact analytical splat radius where core & CIE glare wings fall below EPS_LIN
            let r_core = if peak_core > EPS_LIN {
                sigma_c * (2.0 * (peak_core / EPS_LIN).ln()).sqrt()
            } else {
                0.0
            };
            let r_glare = if peak_glare > EPS_LIN {
                // Solve peak_glare * (1 + r^2/r_g^2)^(-1.25) = EPS_LIN  ->  (peak/eps)^0.8 - 1
                r_g * ((peak_glare / EPS_LIN).powf(0.8) - 1.0).max(0.0).sqrt()
            } else {
                0.0
            };
            let radius = r_core.max(r_glare).min(MAX_SPLAT_R);

            // Buffer coordinates (sub-pixel accurate!)
            let x = (sx - rect.left()) * scale_x;
            let y = (sy - rect.top()) * scale_y;
            if x + radius < 0.0
                || x - radius >= w as f32
                || y + radius < 0.0
                || y - radius >= h as f32
            {
                continue;
            }
            splats.push(Splat {
                x,
                y,
                radius,
                core_r2: (r_core + 0.5) * (r_core + 0.5),
                peak_core,
                peak_glare,
                rgb: srgb_u8_to_unit_lum_linear(star.color_rgb),
            });

            if let Some(hp) = hover_pos {
                let d2 = (sx - hp.x) * (sx - hp.x) + (sy - hp.y) * (sy - hp.y);
                let pick_r = (radius / px_scale).clamp(7.0, 16.0);
                if d2 <= pick_r * pick_r {
                    let score = d2 - (10.0 - app_mag).max(0.0) * 2.0;
                    hit = StarHit::better(hit, Some(StarHit { score, star: *star, offset }));
                }
            }
        }
        (splats, hit)
    };
    let done: Vec<(Vec<Splat>, Option<StarHit>)> =
        batches(&state.stars, &bricks).par_iter().map(splat_batch).collect();
    let mut best_hover = None;
    let mut splats = Vec::with_capacity(done.iter().map(|(s, _)| s.len()).sum());
    for (batch, hit) in done {
        splats.extend(batch);
        best_hover = StarHit::better(best_hover, hit);
    }
    stats.stars_drawn += splats.len();

    // 2. Add their light to the image, in horizontal bands that each see the splats in star order.
    const BAND_ROWS: usize = 16;
    let first_row = |s: &Splat| ((s.y - s.radius).floor() as isize).max(0) as usize;
    let last_row = |s: &Splat| ((s.y + s.radius).ceil() as isize).min(h as isize - 1) as usize;
    let mut by_band: Vec<Vec<u32>> = vec![Vec::new(); h.div_ceil(BAND_ROWS)];
    for (i, s) in splats.iter().enumerate() {
        for band in first_row(s) / BAND_ROWS..=last_row(s) / BAND_ROWS {
            by_band[band].push(i as u32);
        }
    }
    let mut buf = std::mem::take(&mut state.hdr_buf);
    buf.resize(w * h * 3, 0.0);
    buf.par_chunks_mut(BAND_ROWS * w * 3).zip(&by_band).enumerate().for_each(
        |(band, (rows, members))| {
            rows.fill(0.0);
            let top = band * BAND_ROWS;
            let bottom = top + rows.len() / (w * 3) - 1;
            for s in members.iter().map(|&i| &splats[i as usize]) {
                let r2_max = s.radius * s.radius;
                let has_glare = s.peak_glare > EPS_LIN * 0.25;
                let x0 = ((s.x - s.radius).floor() as isize).max(0) as usize;
                let x1 = ((s.x + s.radius).ceil() as isize).min(w as isize - 1) as usize;
                for iy in first_row(s).max(top)..=last_row(s).min(bottom) {
                    let dy = (iy as f32 + 0.5) - s.y;
                    let dy2 = dy * dy;
                    let row = (iy - top) * w * 3;
                    let pixels = rows[row + x0 * 3..row + (x1 + 1) * 3].chunks_exact_mut(3);
                    for (ix, px) in (x0..).zip(pixels) {
                        let dx = (ix as f32 + 0.5) - s.x;
                        let r2 = dx * dx + dy2;
                        if r2 > r2_max {
                            continue;
                        }
                        let mut w_psf = if r2 <= s.core_r2 {
                            s.peak_core * (-r2 * inv_2sig2).exp()
                        } else {
                            0.0
                        };
                        if has_glare {
                            // Exact (1 + r^2/r_g^2)^(-1.25) = t * sqrt(sqrt(t)) with ZERO powf!
                            let t = 1.0 / (1.0 + r2 * inv_rg2);
                            w_psf += s.peak_glare * t * t.sqrt().sqrt();
                        }
                        px[0] += s.rgb[0] * w_psf;
                        px[1] += s.rgb[1] * w_psf;
                        px[2] += s.rgb[2] * w_psf;
                    }
                }
            }
        },
    );
    state.hdr_buf = buf;

    // Parallel physiological photoreceptor tone-mapping (Purkinje scotopic + Naka-Rushton + exact IEC sRGB)
    let mut pixels = vec![egui::Color32::BLACK; w * h];
    let bg_r = 0.00055_f32;
    let bg_g = 0.00085_f32;
    let bg_b = 0.00210_f32;
    // Per-channel Naka-Rushton / Michaelis-Menten retinal compression: c' = c / (1 + c)
    // Preserves true hue in glare wings (c << 1) and naturally saturates super-bright cores to white (c >> 1)!
    let compress = |r: f32, g: f32, b: f32| {
        let [r, g, b] = [r, g, b].map(|c| linear_to_srgb_iec(c / (1.0 + c)));
        egui::Color32::from_rgb(r, g, b)
    };
    let empty_sky = compress(bg_r, bg_g, bg_b);

    pixels
        .par_chunks_mut(w)
        .enumerate()
        .for_each(|(y, out_row)| {
            let row_off = y * w * 3;
            for x in 0..w {
                let idx = row_off + x * 3;
                let mut r = state.hdr_buf[idx];
                let mut g = state.hdr_buf[idx + 1];
                let mut b = state.hdr_buf[idx + 2];
                if r == 0.0 && g == 0.0 && b == 0.0 {
                    out_row[x] = empty_sky;
                    continue;
                }

                // Purkinje / Scotopic rod-to-cone color transition (Ferwerda 1996):
                // Below cone threshold (L < ~0.045), rod vision renders dim stars silvery-achromatic;
                // brighter stars & glare halos engage cones for rich natural hue!
                let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                if lum > 1e-6 && lum < 0.12 {
                    let cone_weight = ((lum / 0.045).clamp(0.0, 1.0)).powf(0.65) * 0.75 + 0.25;
                    r = lum + (r - lum) * cone_weight;
                    g = lum + (g - lum) * cone_weight;
                    b = lum + (b - lum) * cone_weight;
                }

                // Add subtle linear night-sky floor
                r += bg_r;
                g += bg_g;
                b += bg_b;

                out_row[x] = compress(r, g, b);
            }
        });

    let color_img = egui::ColorImage {
        size: [w, h],
        pixels,
    };
    let tex = match &mut state.hdr_tex {
        Some(handle) => {
            handle.set(color_img, egui::TextureOptions::LINEAR);
            handle.id()
        }
        None => {
            let handle = ctx.load_texture("gaia3d_hdr_sky", color_img, egui::TextureOptions::LINEAR);
            let id = handle.id();
            state.hdr_tex = Some(handle);
            id
        }
    };
    painter.image(
        tex,
        rect,
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        egui::Color32::WHITE,
    );

    best_hover
}

