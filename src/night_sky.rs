//! How Realistic Night-Sky mode turns starlight into an image.
//!
//! 1. Exposure comes first: [`exposed_flux`] gives the light of a star after EV and the limiting
//!    magnitude, and nothing after it knows about either. A star one EV fainter at one EV more
//!    exposure is therefore the same dot, down to the last pixel.
//! 2. Every star is a dot as sharp as the pixel grid allows, unless [`Gaia3DSettings::night_star_blur`]
//!    asks for the larger ones of a coarser screen.
//! 3. The [`StarGlow`] is the same for every star too, but so faint compared to the dot that only very
//!    bright stars show it. The dot gives up exactly the light that is drawn in the glow
//!    ([`Optics::glow_share`]).
//! 4. All light adds up linearly, and only the sum is compressed to what a screen can show. That step is
//!    [`Tone`], and it may change brightness and color in any way.
//! 5. Before that, light that is too bright for its pixel can go to the pixels around it ([`Tone::spill_over`]).
//!    This only moves light, and sees nothing but the sum. `docs/tone.md` has the rules that it must keep.
//!
//! **Dot and glow together always add exactly the flux of the star to the image**, whatever the settings
//! for its looks. Otherwise the haze of many faint stars would have the wrong brightness. An option that
//! cannot keep this does not belong here.
//!
//! [`render`] does this on the CPU, and `src/web/draw.wgsl` + `src/web/show.wgsl` do the same on the
//! GPU (shared by both desktop and web). Every change here has to be made in both.
//!
//! Light is measured per square *point*, so a star looks equally bright at every render resolution.

use crate::eye_pattern::EyePattern;
use crate::gaia3d::Gaia3DSettings;
#[cfg(not(target_arch = "wasm32"))]
use rayon::prelude::*;
use std::f32::consts::PI;
use std::sync::{Arc, Mutex};

/// Where the image of the night sky is on screen, for both ways of drawing it.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NightImage {
    /// Top left corner in points, on a whole pixel of the screen.
    pub origin: egui::Pos2,
    /// Width and height in pixels of the image.
    pub size: [usize; 2],
    /// Image pixels per point.
    pub px_per_point: f32,
    /// Whether image pixels are screen pixels. Any filtering could then only blur.
    pub is_full_resolution: bool,
    /// If light spills over labels and menus, how many pixels of the same size there are on the screen
    /// left of, above, right of and below the image.
    pub around: Option<[usize; 4]>,
}

/// Apparent magnitude of a star with flux 1 at 0 EV.
pub const FLUX_ONE_MAG: f32 = 2.5;
/// Pixel value that is too dark to matter: about 1/255 in sRGB.
pub const INVISIBLE: f32 = 0.0004;

/// Size of the sharpest dot, as the standard deviation in pixels of the image. The light is integrated
/// over each pixel, so dots neither flicker nor change brightness as they move across the pixel grid.
const DOT_SIGMA_PX: f32 = 0.5;
/// Larger dots would take too long to draw.
const MAX_DOT_SIGMA_PX: f32 = 8.0;
pub const SUBPIXELS: usize = 64;

/// Glow that ends within this many pixels of the star is hidden by the dot and not drawn.
const HIDDEN_GLOW_PX: f32 = 2.0;
/// The dot keeps at least the rest.
const MAX_GLOW_SHARE: f32 = 0.9;
/// Range of [`Gaia3DSettings::night_glow_start`] in points.
pub const GLOW_STARTS: (f32, f32) = (1.25, 3.0);
/// The same for halos and spikes in pixels, at least. Pixels take the light at their centers, and the sum
/// of narrower shapes would depend on where between them the star is.
const MIN_HALO_SCALE_PX: f32 = 1.25;
const MIN_SPIKE_SCALE_PX: f32 = 2.5;
/// Range of [`Gaia3DSettings::night_star_blur`] in points.
pub const STAR_BLURS: (f32, f32) = (0.0, 4.0);
/// Largest [`Gaia3DSettings::night_glow_strength`].
pub const MAX_GLOW_STRENGTH: f32 = 3.0;

pub const MAX_HALO_POINTS: f32 = 200.0;
pub const MAX_SPIKE_POINTS: f32 = 600.0;
pub const SPIKE_SIGMA_PX: f32 = 0.6;
/// Spikes are drawn up to this far from their line.
pub const SPIKE_HALF_WIDTH_PX: f32 = 3.0 * SPIKE_SIGMA_PX;

/// Faint natural glow of the night sky.
pub const SKY: [f32; 3] = [0.00055, 0.00085, 0.00210];
/// Luminance from which on colors are seen in full.
pub const FULL_COLOR_LUM: f32 = 0.045;

/// Adaptive frame-time guard for motion blur.
///
/// Motion blur has a positive-feedback loop on slower GPUs: a slow frame lets the camera move
/// further before the next frame, which makes streaks longer, which makes the next frame even
/// slower. Tracking consecutive moving frame times breaks that loop by proportionally capping
/// shutter duration once frames exceed budget, fading smoothly to zero on sustained low FPS,
/// and skipping blur immediately after a severe stall.
#[derive(Debug, Clone, Copy, Default)]
pub struct MotionBlurThrottle {
    ema_dt: f32,
    last_dt: f32,
    was_moving: bool,
    active: bool,
}

impl MotionBlurThrottle {
    /// Record elapsed wall time since the previous interactive frame.
    /// Idle gaps (when the camera was not moving on the previous frame) do not count as slow GPU frames.
    pub fn record_frame(&mut self, dt_s: f64, fps_limit: f32) {
        self.active = true;
        if !self.was_moving || !dt_s.is_finite() || dt_s <= 1e-4 {
            self.last_dt = 0.0;
            return;
        }
        let dt = dt_s.min(2.0) as f32;
        self.last_dt = dt;
        let budget = Self::budget_s(fps_limit);
        if self.ema_dt == 0.0 {
            self.ema_dt = budget + (dt - budget).max(0.0) * 0.45;
        } else {
            // Fast attack on slow frames (react in 1–2 frames), slow release on recovery (~0.5s).
            let alpha = if dt > self.ema_dt { 0.45 } else { 0.08 };
            self.ema_dt += (dt - self.ema_dt) * alpha;
        }
    }

    /// Inform the throttle whether the camera moved in the frame just rendered.
    pub fn note_motion(&mut self, moved: bool) {
        self.was_moving = moved;
    }

    fn budget_s(fps_limit: f32) -> f32 {
        let base = 1.0 / 30.0;
        if fps_limit > 0.0 { (1.0 / fps_limit).max(base) } else { base }
    }

    /// Scale factor in `[0, 1]` applied to the user's `night_motion_blur` shutter setting.
    pub fn scale(&self, fps_limit: f32) -> f32 {
        if !self.active {
            return 1.0;
        }
        let budget = Self::budget_s(fps_limit);
        // Single severe stall (> 3x budget and > 150 ms): skip blur for this frame to avoid a giant smear.
        if self.last_dt > (3.0 * budget).max(0.15) {
            return 0.0;
        }
        // Instant proportional cap: if the last frame took longer than budget, never let streaks
        // grow longer than a single budget frame (breaks the slow-frame -> long-streak spiral).
        let cap = if self.last_dt > budget * 1.2 {
            (budget * 1.2 / self.last_dt).clamp(0.0, 1.0)
        } else {
            1.0
        };
        // Sustained slow frames: ramp smoothly from 1.0 at 1.25x budget down to 0.0 at 2.5x budget.
        let lo = budget * 1.25;
        let hi = budget * 2.5;
        let sustained = if self.ema_dt <= lo {
            1.0
        } else if self.ema_dt >= hi {
            0.0
        } else {
            let t = (self.ema_dt - lo) / (hi - lo);
            1.0 - t * t * (3.0 - 2.0 * t)
        };
        let s = cap * sustained;
        if s < 0.04 { 0.0 } else { s }
    }

    /// Effective shutter in `[0, 1]` after applying adaptive frame-time throttling.
    pub fn effective_shutter(&self, requested: f32, fps_limit: f32) -> f32 {
        let req = requested.clamp(0.0, 1.0);
        if req <= 0.0 { 0.0 } else { req * self.scale(fps_limit) }
    }
}

/// How the finished sum of the light becomes colors of the screen: first [`Self::spill_over`] moves light between
/// pixels, then [`Self::apply`] is the same curve for all of them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tone {
    /// Exponent for the light. Above 1, light brighter than [`CONTRAST_PIVOT`] gets brighter and dimmer
    /// light gets dimmer.
    pub contrast: f32,
    /// How soon light becomes full white: from 0 for as late as at [`SOFTEST_WHITES`] to 1 for as soon as it is
    /// as bright as the screen, without any compression before.
    pub hard_whites: f32,
    /// What gives way when a color is too bright for the screen: from 0 for the color, so that it fades to
    /// white, to 1 for the brightness.
    pub colored_whites: f32,
    /// How strong the colors of stars are: 0 for none, 1 for those of real stars, 2 for the stronger ones of
    /// [`crate::gaia3d::bp_rp_to_rgb`]. See [`Self::color_matrix`].
    pub color: f32,
    /// How much of its color dim light loses, from 0 for nothing to 1 for as much as in the eye.
    pub gray_dark: f32,
    /// Brightness of the sky between the stars, relative to [`SKY`].
    pub sky_glow: f32,
    /// How much of the light that is too bright for its pixel goes to the pixels around it, from 0 to 1.
    /// So stars too bright for the screen become larger instead, and nothing else gets blurred.
    pub spill: f32,
    /// How the area of such a star grows with its light: with this power of it. At 1, nearly all the
    /// light is shown somewhere, but the brightest stars are huge.
    pub spill_growth: f32,
    /// Hide the steps between dark shades with a fine pattern.
    pub dither: bool,
}

/// Light that [`Tone::contrast`] leaves as it is.
pub const CONTRAST_PIVOT: f32 = 0.1;
/// Range of [`Tone::contrast`]. Lower ones would make the invisible light at the end of glows visible, or
/// need far more of them.
pub const CONTRASTS: (f32, f32) = (0.8, 2.0);
pub const MAX_SKY_GLOW: f32 = 5.0;
/// Largest [`Tone::color`].
pub const MAX_COLOR: f32 = 2.0;
/// How far red and blue are from gray in real stars, for how far they are in the palette of the app, both
/// for the same luminance: factors for red, for blue where there is less of it than in gray, and for blue
/// where there is more. Fitted to black bodies with the temperatures of main sequence stars.
///
/// The palette has twice as much color for warm stars, and turns red ones pink. This works for the sum of
/// many stars too, and so for the haze, whose files have the colors of the palette.
const REAL_COLORS: [[f32; 3]; 2] = [[0.269, -0.247, -0.208], [-0.225, 0.379, 1.041]];
/// How soon colors begin to fade before they are too bright for the screen. Higher is later.
pub const FADE_POWER: f32 = 4.0;
/// Range of [`Tone::spill_growth`].
pub const SPILL_GROWTHS: (f32, f32) = (0.3, 1.0);
/// Least [`Tone::hard_whites`] that has an effect. With this, light is full white from 10 times the brightness of
/// the screen on. It has to be somewhere, because only light beyond it can spill without making its pixel darker.
const SOFTEST_WHITES: f32 = 0.1;
/// Images that light spills in, each with half the resolution of the one before.
pub const SPILL_LEVELS: usize = 7;
/// Light that is left has to stay below infinity in half floats. In units of [`Tone::white_light`], as all light
/// that spills.
pub const MAX_SPILL: f32 = 60_000.0;
/// Less room than this in a pixel counts as this much, because half floats are not exact enough.
pub const MIN_ROOM: f32 = 1e-3;
/// Pixels of an image of the sky that would fit on the screen left of, above, right of and below it, up to
/// `max_side` in total. Light spills over labels and menus there.
pub fn pixels_around(
    screen: egui::Vec2,
    origin: egui::Pos2,
    [width, height]: [usize; 2],
    px_per_point: f32,
    max_side: usize,
) -> [usize; 4] {
    let beside = |screen: f32, origin: f32, size: usize| {
        let most = max_side.saturating_sub(size);
        let before = ((origin * px_per_point).ceil().max(0.0) as usize).min(most);
        let after = ((screen - origin) * px_per_point).ceil().max(0.0) as usize;
        (before, after.saturating_sub(size).min(most - before))
    };
    let (left, right) = beside(screen.x, origin.x, width);
    let (top, bottom) = beside(screen.y, origin.y, height);
    [left, top, right, bottom]
}

/// How much a pixel gets from four pixels in a row of the next level, on the way back. It is between the
/// middle two, a quarter of a pixel away from the third. The smooth one is a cubic B-spline: these pixels
/// are large on the screen, and lines between them would show.
pub const SPILL_SMOOTH: [f32; 4] = [1.0 / 384.0, 121.0 / 384.0, 235.0 / 384.0, 27.0 / 384.0];
/// The same for the full resolution, where straight lines do and most of the work is.
pub const SPILL_FINEST: [f32; 4] = [0.0, 0.25, 0.75, 0.0];

/// Shares of light for a pixel and its neighbors at 1, 2 and 3 pixels: a normal distribution.
pub fn spill_weights() -> [f32; 4] {
    let weights = [0, 1, 2, 3].map(|i| (-0.5 * (i as f32 / 1.2).powi(2)).exp());
    let sum = weights[0] + 2.0 * (weights[1] + weights[2] + weights[3]);
    weights.map(|w| w / sum)
}

impl Tone {
    /// As the eye does it: bright light is compressed smoothly, and dim light has little color.
    pub const SOFT: Self = Self {
        contrast: 1.0,
        hard_whites: 0.0,
        colored_whites: 0.0,
        color: 1.0,
        gray_dark: 1.0,
        sky_glow: 1.0,
        spill: 0.0,
        spill_growth: 0.55,
        dither: false,
    };
    /// What the map starts with: [`Self::SOFT`], but the brightest stars grow, so that constellations stand out.
    pub const USUAL: Self = Self { spill: 1.0, ..Self::SOFT };
    /// Clear constellations: bright stars are crisp white discs, and faint ones stay in the background.
    pub const CRISP: Self =
        Self { contrast: 1.35, hard_whites: 0.5, gray_dark: 0.5, dither: true, ..Self::SOFT };

    /// A little more contrast than [`Self::SOFT`], with an earlier but smooth way to white, and more color in dim
    /// light.
    pub const NATURAL: Self = Self {
        contrast: 1.1,
        hard_whites: 0.3,
        gray_dark: 0.7,
        dither: true,
        spill: 1.0,
        spill_growth: 0.55,
        ..Self::SOFT
    };
    /// Strong colors and more contrast.
    pub const VIVID: Self =
        Self { contrast: 1.2, hard_whites: 0.5, gray_dark: 0.5, color: MAX_COLOR, ..Self::NATURAL };

    /// Pixel value that is too dark to matter once this has been applied.
    fn invisible(&self) -> f32 {
        // High contrast hides more, but glows that end sooner would add their light less exactly.
        let contrast = self.contrast.clamp(CONTRASTS.0, 1.0);
        CONTRAST_PIVOT * (INVISIBLE / CONTRAST_PIVOT).powf(1.0 / contrast)
    }

    /// [`Self::hard_whites`] for [`Self::compress`].
    pub fn whites(&self) -> f32 {
        self.hard_whites.max(SOFTEST_WHITES)
    }

    /// From light to what the screen shows, both linear. At `hard_whites` 0, this is nearly the Naka-Rushton
    /// compression of the retina.
    #[inline]
    fn compress(&self, light: f32) -> f32 {
        (light * (1.0 + light * self.whites() * self.whites()) / (1.0 + light)).min(1.0)
    }

    /// The least light of a pixel that is full white on the screen, before any other step. More would look the
    /// same, so this is where [`Self::spill_over`] begins.
    pub fn white_light(&self) -> f32 {
        let exposed = 1.0 / self.whites();
        CONTRAST_PIVOT * (exposed / CONTRAST_PIVOT).powf(1.0 / self.contrast)
    }

    /// How far red and blue are from gray on the screen, for how far they are in the light, with the same
    /// three factors as in [`REAL_COLORS`]. Green follows from the luminance, which stays the same.
    pub fn color_matrix(&self) -> [[f32; 3]; 2] {
        const SAME: [[f32; 3]; 2] = [[1.0, 0.0, 0.0], [0.0, 1.0, 1.0]];
        let color = self.color.clamp(0.0, MAX_COLOR);
        std::array::from_fn(|i| {
            std::array::from_fn(|j| {
                let real = REAL_COLORS[i][j];
                if color <= 1.0 { real * color } else { real + (SAME[i][j] - real) * (color - 1.0) }
            })
        })
    }

    /// The light with contrast, colors and the sky, but still without any limit. The light has its color in
    /// the first three channels. The fourth one is the light of which the color is seen in any case.
    #[inline]
    pub fn expose(&self, [r, g, b, colored]: [f32; 4]) -> [f32; 3] {
        let lum = luminance([r, g, b]);
        let mut rgb = SKY.map(|c| c * self.sky_glow);
        if lum > 0.0 {
            let seen = color_vision(lum).max((colored / lum).min(1.0));
            let seen = 1.0 + (seen - 1.0) * self.gray_dark;
            let gain =
                if self.contrast == 1.0 { 1.0 } else { (lum / CONTRAST_PIVOT).powf(self.contrast - 1.0) };
            let (from_red, from_blue) = (r - lum, b - lum);
            let [red, blue] = self.color_matrix().map(|[of_red, less_blue, more_blue]| {
                of_red * from_red + less_blue * from_blue.min(0.0) + more_blue * from_blue.max(0.0)
            });
            let green = -(LUMINANCE[0] * red + LUMINANCE[2] * blue) / LUMINANCE[1];
            for (sum, c) in rgb.iter_mut().zip([red, green, blue]) {
                *sum += (lum + c * seen).max(0.0) * gain;
            }
        }
        rgb
    }

    /// Light from [`Self::expose`] as bright as the screen will show it. The color is still the same, so single
    /// channels can be above 1.
    ///
    /// Only the luminance is compressed. With each channel by itself, red would stop at its limit while the
    /// others still rise, which changes the hue of everything orange.
    #[inline]
    fn compress_color(&self, rgb: [f32; 3]) -> [f32; 3] {
        let lum = luminance(rgb);
        let gain = self.compress(lum) / lum.max(1e-9);
        rgb.map(|c| c * gain)
    }

    /// The nearest color that the screen has, from 0 to 1: with the same hue and, without
    /// [`Self::colored_whites`], the same luminance. Only the saturation gives way, and smoothly, so that no
    /// edge shows where a channel reaches its limit.
    #[inline]
    fn fit(&self, rgb: [f32; 3]) -> [f32; 3] {
        let most = |rgb: [f32; 3]| rgb[0].max(rgb[1]).max(rgb[2]);
        let peak = most(rgb);
        let dimmed = (1.0 + peak.powf(FADE_POWER)).powf(-self.colored_whites / FADE_POWER);
        let rgb = rgb.map(|c| c * dimmed);
        let lum = luminance(rgb);
        // How much more color there is than the screen has at this luminance.
        let excess = (peak * dimmed - lum) / (1.0 - lum).max(1e-6);
        // Too little to see any change.
        if excess < 0.1 {
            return rgb.map(|c| c.min(1.0));
        }
        let faded = fade_color(rgb, (1.0 + excess.powf(FADE_POWER)).powf(-1.0 / FADE_POWER));
        // The luminance as before, and what little is still too bright.
        let gain = lum.min(1.0) / luminance(faded).max(1e-9);
        let faded = faded.map(|c| c * gain);
        let lum = lum.min(1.0);
        let part = ((1.0 - lum) / (most(faded) - lum).max(1e-6)).min(1.0);
        faded.map(|c| (lum + (c - lum) * part).clamp(0.0, 1.0))
    }

    /// All steps from the light of a pixel to a linear color on the screen from 0 to 1. With
    /// [`Self::spill_over`], that comes first.
    #[inline]
    pub fn apply(&self, light: [f32; 4]) -> [f32; 3] {
        self.fit(self.compress_color(self.expose(light)))
    }

    /// What to multiply the light with that is too bright: first of all, then on the way to each next
    /// level of [`Self::spill_over`].
    ///
    /// To fill an area four times as large, light has to reach one more level. If a share `q` of it
    /// arrives, this takes `4 / q` times as much light, so the area grows with the power
    /// `ln 4 / ln(4 / q)` of the light. Unlike with a power of the light in each pixel, it does not matter
    /// how a star is spread over the pixels, so its disc does not pulse while it moves.
    pub fn spill_factors(&self, px_per_point: f32) -> [f32; SPILL_LEVELS] {
        let growth = self.spill_growth.clamp(SPILL_GROWTHS.0, SPILL_GROWTHS.1);
        let share = 4.0_f32.powf(1.0 - 1.0 / growth);
        // Counted from the level whose pixels are as large as a point, for the same discs on every screen.
        let first = px_per_point.log2();
        let arrived = |level: usize| share.powf((level as f32 - first).max(0.0));
        std::array::from_fn(|level| match level {
            0 => self.spill.clamp(0.0, 1.0).powi(2) * arrived(0),
            _ => arrived(level) / arrived(level - 1),
        })
    }

    /// The light that fits into the room, relative to the room, and the share of the room that is left.
    ///
    /// Room fills up gradually. If all light were used until there is no room left, large discs would get
    /// the corners of the few large pixels that they are made of.
    #[inline]
    fn fill(&self, light: [f32; 3], room: f32) -> ([f32; 3], f32) {
        let wanted = light.map(|c| c / room.max(MIN_ROOM));
        let whole = luminance(wanted);
        let used = 1.0 / (1.0 + whole * whole).sqrt();
        (wanted.map(|c| c * used), 1.0 - whole * used)
    }

    /// The light of each pixel after what is too bright for it has gone to the pixels around it. This comes before
    /// every other step, so [`Self::apply`] turns the result into colors as if it had always been there.
    ///
    /// Pixels keep up to [`Self::white_light`] and get no more than that. So light only goes from brighter to
    /// darker pixels, none is made up, and an even area stays as it is. This is why stars are never brighter
    /// than haze with the same light, and never darker than without this, see `docs/tone.md`.
    ///
    /// This is about how light on a screen looks, so stars outside the image do not matter, and light that
    /// spreads beyond its edge is gone.
    ///
    /// On each level, the light spreads by about a pixel. What does not fit there either goes on to the
    /// next level, which has half the resolution. So it always goes just as far as it has to.
    ///
    /// The way back uses shares of the room that is left, not light. Otherwise pixels next to a full one
    /// would get as little as it, and discs would have dark rings. Pixels with more room count more, so
    /// that the light still adds up.
    #[cfg(not(target_arch = "wasm32"))]
    fn spill_over(&self, light: &[[f32; 4]], [width, height]: [usize; 2], px_per_point: f32) -> Vec<[f32; 4]> {
        struct Level<T> {
            size: [usize; 2],
            px: Vec<T>,
        }
        impl<T: Copy + Send + Sync> Level<T> {
            fn new(size: [usize; 2], px: impl Fn(isize, isize) -> T + Sync) -> Self {
                let at = |i: usize| px((i % size[0]) as isize, (i / size[0]) as isize);
                let all = 0..size[0] * size[1];
                // Waiting for other threads takes longer than small images do, above all on a busy computer.
                let is_small = all.len() < 1 << 15;
                let px = if is_small { all.map(at).collect() } else { all.into_par_iter().map(at).collect() };
                Self { size, px }
            }
            /// The nearest pixel.
            fn at(&self, x: isize, y: isize) -> T {
                let [x, y] = [(x, self.size[0]), (y, self.size[1])].map(|(v, n)| v.clamp(0, n as isize - 1) as usize);
                self.px[y * self.size[0] + x]
            }
        }
        let weights = spill_weights();
        let light_at = |light: &Level<[f32; 3]>, x: isize, y: isize| {
            let inside = x >= 0 && y >= 0 && x < light.size[0] as isize && y < light.size[1] as isize;
            if inside { light.at(x, y) } else { [0.0; 3] }
        };
        let blur = |from: &Level<[f32; 3]>, dx: isize, dy: isize| {
            Level::new(from.size, |x, y| {
                let mut sum = from.at(x, y).map(|c| c * weights[0]);
                for (i, weight) in (1..).zip(&weights[1..]) {
                    let a = light_at(from, x - i * dx, y - i * dy);
                    let b = light_at(from, x + i * dx, y + i * dy);
                    (0..3).for_each(|c| sum[c] += weight * (a[c] + b[c]));
                }
                sum
            })
        };
        // Mean of the four pixels that make up one of the next level.
        const PARTS: [(isize, isize); 4] = [(0, 0), (1, 0), (0, 1), (1, 1)];
        let halved = |size: [usize; 2]| size.map(|n| n.div_ceil(2));
        let size = [width, height];
        let white = self.white_light();
        // From here on, 1 is the light of a white pixel.
        let own = |x: isize, y: isize| {
            let [r, g, b, _] = light[y as usize * width + x as usize];
            [r, g, b].map(|c| c / white)
        };
        // The light that has come to each level, and the room for it.
        let mut levels: Vec<(Level<[f32; 3]>, Level<f32>)> = Vec::new();
        for factor in self.spill_factors(px_per_point) {
            let limited = |c: f32| (c.max(0.0) * factor).min(MAX_SPILL);
            let (spread, room) = match levels.last() {
                None => (
                    Level::new(size, |x, y| {
                        let own = own(x, y);
                        let part = 1.0 - 1.0 / luminance(own).max(1.0);
                        own.map(|c| limited(c * part))
                    }),
                    Level::new(size, |x, y| 1.0 - luminance(own(x, y)).min(1.0)),
                ),
                Some((light, room)) => (
                    Level::new(halved(light.size), |x, y| {
                        let mut sum = [0.0; 3];
                        for (x, y) in PARTS.map(|(i, j)| (2 * x + i, 2 * y + j)) {
                            let (light, room) = (light_at(light, x, y), room.at(x, y));
                            let (share, _) = self.fill(light, room);
                            (0..3).for_each(|c| sum[c] += 0.25 * limited(light[c] - share[c] * room));
                        }
                        sum
                    }),
                    Level::new(halved(light.size), |x, y| {
                        let parts = PARTS.map(|(i, j)| (2 * x + i, 2 * y + j));
                        let left = |(x, y)| {
                            let room = room.at(x, y);
                            self.fill(light_at(light, x, y), room).1 * room
                        };
                        0.25 * parts.into_iter().map(left).sum::<f32>()
                    }),
                ),
            };
            levels.push((blur(&blur(&spread, 1, 0), 0, 1), room));
        }
        // Back to the full resolution, smoothly from level to level.
        let mut coarser: Option<(Level<[f32; 3]>, Level<f32>)> = None;
        while let Some((light, room)) = levels.pop() {
            let sum = Level::new(light.size, |x, y| {
                let room = room.at(x, y);
                let (mut share, left) = self.fill(light.at(x, y), room);
                if let Some((filled, rooms)) = &coarser {
                    // The middle of the pixel is a quarter of a coarser one away from the middle of that.
                    let (x0, y0) = ((x - 1).div_euclid(2), (y - 1).div_euclid(2));
                    let parts = if levels.is_empty() { SPILL_FINEST } else { SPILL_SMOOTH };
                    let [px, py] = [x, y].map(|v| {
                        let [a, b, c, d] = parts;
                        if v.rem_euclid(2) == 0 { [a, b, c, d] } else { [d, c, b, a] }
                    });
                    let (mut more, mut of) = ([0.0; 3], 0.0);
                    for (j, py) in (-1..).zip(py).filter(|(_, part)| *part > 0.0) {
                        for (i, px) in (-1..).zip(px).filter(|(_, part)| *part > 0.0) {
                            let (light, room) = (filled.at(x0 + i, y0 + j), rooms.at(x0 + i, y0 + j));
                            (0..3).for_each(|c| more[c] += px * py * light[c]);
                            of += px * py * room;
                        }
                    }
                    (0..3).for_each(|c| share[c] += left * more[c] / of.max(MIN_ROOM));
                }
                share.map(|c| c * room)
            });
            coarser = Some((sum, room));
        }
        let Some((more, _)) = coarser else { return light.to_vec() };
        let all = Level::new(size, |x, y| {
            let [r, g, b, colored] = light[y as usize * width + x as usize];
            let kept = (white / luminance([r, g, b]).max(1e-9)).min(1.0);
            let more = more.at(x, y).map(|c| c * white);
            // Light that spills comes from pixels that are bright enough to see all of its color.
            [r * kept + more[0], g * kept + more[1], b * kept + more[2], colored * kept + luminance(more)]
        });
        all.px
    }

    /// Shade of the screen from 0 to 1 for white light, as numbers in an sRGB image have it.
    pub fn shade(&self, light: f32) -> f32 {
        linear_to_srgb(luminance(self.apply([light; 4]))) / 255.0
    }
}

const LUMINANCE: [f32; 3] = [0.2126, 0.7152, 0.0722];

fn luminance([r, g, b]: [f32; 3]) -> f32 {
    LUMINANCE[0] * r + LUMINANCE[1] * g + LUMINANCE[2] * b
}

/// Linear light with this share of its color left, and the same hue as the eye sees it. Mixing it with white
/// instead would turn blue stars slightly purple.
///
/// This happens in the color space [Oklab](https://bottosson.github.io/posts/oklab/), where the distance from
/// gray can shrink without a change of the hue.
#[inline]
fn fade_color([r, g, b]: [f32; 3], share: f32) -> [f32; 3] {
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    let light = 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s;
    let [l, m, s] = [l, m, s].map(|c| (light + (c - light) * share).powi(3));
    [
        (4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s).max(0.0),
        (-1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s).max(0.0),
        (-0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s).max(0.0),
    ]
}

/// What very bright stars show around them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StarGlow {
    /// Light scattered in an eye with the usual imperfections, see [`crate::eye_pattern`].
    Eye,
    /// The same light evenly around the star.
    Round,
    /// The four vanes that hold Hubble's secondary mirror.
    Hubble,
    /// Six spikes from the edges of Webb's hexagonal mirrors and two short ones from a strut.
    Webb,
}

/// Halo falling off as `r^-3`, like the CIE glare formula below about one degree.
struct Halo {
    /// Share of the star's light in the halo if the falloff starts at [`GLOW_STARTS`]`.1` points. If it
    /// starts closer to the star, there is more light near the star and the same far from it.
    share: f32,
}

/// Diffraction spikes falling off as `r^-2`.
struct Spikes {
    share: f32,
    scale: f32,
    /// Lines through the star as `(angle in degrees, relative strength)`.
    lines: &'static [(f32, f32)],
}

impl StarGlow {
    pub const ALL: [Self; 4] = [Self::Eye, Self::Round, Self::Hubble, Self::Webb];

    pub fn label(self) -> &'static str {
        crate::i18n::t(match self {
            Self::Eye => "Eye",
            Self::Round => "Round",
            Self::Hubble => "Hubble",
            Self::Webb => "Webb",
        })
    }

    pub fn config_key(self) -> &'static str {
        match self {
            Self::Eye => "eye",
            Self::Round => "round",
            Self::Hubble => "hubble",
            Self::Webb => "webb",
        }
    }

    pub fn from_config_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|g| g.config_key().eq_ignore_ascii_case(key))
    }

    fn parts(self) -> (Halo, Option<Spikes>) {
        const CROSS: &[(f32, f32)] = &[(0.0, 1.0), (90.0, 1.0)];
        const HEXAGON: &[(f32, f32)] = &[(90.0, 1.0), (30.0, 1.0), (150.0, 1.0), (0.0, 0.25)];
        let telescope = |share, lines| {
            (Halo { share: 0.03 }, Some(Spikes { share, scale: 2.5, lines }))
        };
        match self {
            Self::Eye | Self::Round => (Halo { share: 0.08 }, None),
            Self::Hubble => telescope(0.05, CROSS),
            Self::Webb => telescope(0.06, HEXAGON),
        }
    }
}

/// Light of a star on the image, with exposure and limiting magnitude applied.
pub fn exposed_flux(app_mag: f32, settings: &Gaia3DSettings) -> f32 {
    // Stars fade out around the limiting magnitude, or end there. What is in memory beyond it depends on where the
    // user has been before, so it must not show.
    let t = ((settings.faintest_night_mag() - app_mag) * settings.night_fade_steepness()).clamp(0.0, 1.0);
    let fade = t * t * (3.0 - 2.0 * t);
    fade * 10.0_f32.powf(-0.4 * (app_mag - FLUX_ONE_MAG)) * 2.0_f32.powf(settings.exposure_ev)
}

pub struct PointLight {
    /// Position in pixels of the image.
    pub x: f32,
    pub y: f32,
    /// From [`exposed_flux`].
    pub flux: f32,
    /// Linear color with a luminance of 1.
    pub rgb: [f32; 3],
}

impl PointLight {
    /// What a light of 1 from this star adds to the image: its color, and how much of that color is seen.
    fn rgba(&self, optics: &Optics) -> [f32; 4] {
        let [r, g, b] = self.rgb;
        [r, g, b, optics.color_seen(self.flux)]
    }
}

/// How much of the color of light is seen. Dim light is seen by the color-blind rods of the eye
/// (Ferwerda 1996).
fn color_vision(lum: f32) -> f32 {
    if lum < FULL_COLOR_LUM { (lum / FULL_COLOR_LUM).powf(0.65) * 0.75 + 0.25 } else { 1.0 }
}
/// Brightest pixel of a sharp dot at one pixel per point, for a flux of 1.
pub const DOT_PEAK: f32 = 0.4;

pub struct SpikeLine {
    pub cos: f32,
    pub sin: f32,
    /// Pixel value at the center for a flux of 1.
    pub peak: f32,
    /// Share of the star's light, if none of it were cut off.
    pub share: f32,
}

/// Everything about drawing a star that is the same for all of them.
pub struct Optics {
    pub px_per_point: f32,
    /// [`Tone::invisible`]
    pub invisible: f32,
    /// Whether a star keeps its color all over its glow, see [`Gaia3DSettings::night_star_colors`].
    pub star_colors: bool,
    pub dot: Arc<Dot>,
    /// Pixel value at the center of the halo for a flux of 1.
    pub halo_peak: f32,
    pub halo_scale_px: f32,
    /// How the light of the halo is spread around the star, if not evenly.
    pub eye: Option<Arc<EyePattern>>,
    /// The largest factor in `eye`.
    pub eye_max: f32,
    /// Square of the radius up to which the halo of a star is not worth drawing. Subtracting it from the
    /// square of all radii lets halos grow from nothing, so that no light jumps between dot and halo.
    pub hidden_radius2: f32,
    pub spike_lines: Vec<SpikeLine>,
    pub spike_scale_px: f32,
}

/// The shape of dots of one size.
pub struct Dot {
    pub sigma_px: f32,
    /// The dot is drawn at most this many pixels from the one it is centered in.
    pub max_reach: usize,
    /// Rows of `2 * max_reach + 1` numbers, for the shaders as well:
    /// - for each subpixel position, the share of the light in the pixels around the central one,
    /// - for each subpixel position, what to multiply that with if only so many pixels to both sides are
    ///   drawn, so that they still get all of the light,
    /// - the largest share at each distance from the central pixel.
    pub table: Vec<f32>,
}

impl Dot {
    fn new(sigma_px: f32) -> Self {
        // Far enough for the brightest stars.
        let max_reach = (8.0 * sigma_px).ceil() as usize;
        let width = 2 * max_reach + 1;
        let mut table = Vec::with_capacity((2 * SUBPIXELS + 1) * width);
        for sub in 0..SUBPIXELS {
            let center = (sub as f64 + 0.5) / SUBPIXELS as f64 + max_reach as f64;
            let below: Vec<f64> =
                (0..=width).map(|edge| normal_cdf((edge as f64 - center) / sigma_px as f64)).collect();
            table.extend(below.windows(2).map(|w| (w[1] - w[0]) as f32));
        }
        for sub in 0..SUBPIXELS {
            for reach in 0..width {
                let reach = reach.min(max_reach);
                let row = &table[sub * width..][..width];
                table.push(1.0 / row[max_reach - reach..=max_reach + reach].iter().sum::<f32>());
            }
        }
        for d in 0..width {
            let d = d.min(max_reach);
            let shares = (0..SUBPIXELS).map(|sub| &table[sub * width..][..width]);
            let largest = shares.map(|row| row[max_reach - d].max(row[max_reach + d])).fold(0.0, f32::max);
            table.push(largest);
        }
        Self { sigma_px, max_reach, table }
    }

    /// The dot of this size. The last one is kept, because every frame asks for it.
    fn of(sigma_px: f32) -> Arc<Self> {
        static LAST: Mutex<Option<Arc<Dot>>> = Mutex::new(None);
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        match &*last {
            Some(dot) if dot.sigma_px == sigma_px => dot.clone(),
            _ => last.insert(Arc::new(Self::new(sigma_px))).clone(),
        }
    }

    pub fn width(&self) -> usize {
        2 * self.max_reach + 1
    }

    /// Shares of the pixels along one axis for a star at this subpixel position, and their factor.
    fn shares(&self, position: f32, reach: usize) -> (&[f32], f32) {
        let sub = ((position * SUBPIXELS as f32) as usize).min(SUBPIXELS - 1);
        let width = self.width();
        (&self.table[sub * width..][..width], self.table[(SUBPIXELS + sub) * width + reach])
    }

    /// Spread the light of each pixel like a star in its middle. Light that would leave the image stays at its edge.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn blur(&self, light: &[[f32; 4]], [width, height]: [usize; 2]) -> Vec<[f32; 4]> {
        let middle = self.max_reach as isize;
        // Half a subpixel off the center to each side, so that the result is not off to one.
        let half = SUBPIXELS / 2;
        let rows = [half - 1, half].map(|sub| &self.table[sub * self.width()..][..self.width()]);
        let sum: f32 = rows.iter().flat_map(|row| row.iter()).sum();
        let shares: Vec<f32> = rows[0].iter().zip(rows[1]).map(|(a, b)| (a + b) / sum).collect();
        let along = |from: &[[f32; 4]], dx: isize, dy: isize| -> Vec<[f32; 4]> {
            let (w, h) = (width as isize, height as isize);
            let at = |i: usize| {
                let (x, y) = (i as isize % w, i as isize / w);
                let mut out = [0.0; 4];
                for (d, share) in (-middle..).zip(&shares) {
                    let (x, y) = ((x + d * dx).clamp(0, w - 1), (y + d * dy).clamp(0, h - 1));
                    let px = from[(y * w + x) as usize];
                    (0..4).for_each(|c| out[c] += share * px[c]);
                }
                out
            };
            (0..from.len()).into_par_iter().map(at).collect()
        };
        along(&along(light, 1, 0), 0, 1)
    }

    /// Pixels to draw on each side of the central one.
    fn reach(&self, light: f32, invisible: f32) -> usize {
        let largest = &self.table[2 * SUBPIXELS * self.width()..];
        // `(2.0 * sigma_px).ceil()`. Narrower ones would be brighter in the middle.
        let first = self.max_reach.div_ceil(4);
        (first..self.max_reach).find(|&d| light * largest[d + 1] < invisible).unwrap_or(self.max_reach)
    }
}

impl Optics {
    pub fn new(settings: &Gaia3DSettings, px_per_point: f32) -> Self {
        let glow = settings.night_glow;
        let (halo, spikes) = glow.parts();
        let strength = settings.night_glow_strength.clamp(0.0, MAX_GLOW_STRENGTH);
        let per_px = px_per_point * px_per_point;

        // A star on a screen with pixels of `blur` points is `DOT_SIGMA_PX` wide plus one such pixel, whose
        // variance is 1/12. The smaller pixels of this image contribute their own.
        let blur_px = settings.night_star_blur.clamp(STAR_BLURS.0, STAR_BLURS.1) * px_per_point;
        let variance = blur_px * blur_px * (DOT_SIGMA_PX * DOT_SIGMA_PX + 1.0 / 12.0) - 1.0 / 12.0;
        let sigma_px = variance.max(DOT_SIGMA_PX * DOT_SIGMA_PX).sqrt().min(MAX_DOT_SIGMA_PX);

        let start = settings.night_glow_start.clamp(GLOW_STARTS.0, GLOW_STARTS.1);
        let start = start.max(MIN_HALO_SCALE_PX / px_per_point);
        let halo_share = strength * halo.share * GLOW_STARTS.1 / start;
        let spike_scale_px =
            spikes.as_ref().map_or(1.0, |s| (s.scale * px_per_point).max(MIN_SPIKE_SCALE_PX));
        // With another scale, the light far from the star stays the same.
        let spike_share =
            spikes.as_ref().map_or(0.0, |s| strength * s.share * s.scale * px_per_point / spike_scale_px);
        let limit = (MAX_GLOW_SHARE / (halo_share + spike_share).max(1e-6)).min(1.0);
        let halo_scale_px = start * px_per_point;
        // The integral of (1 + r²/s²)^-1.5 over the plane is 2πs².
        let halo_peak = per_px * limit * halo_share / (2.0 * PI * halo_scale_px.powi(2));
        let eye = (glow == StarGlow::Eye).then(|| EyePattern::of(settings.night_eye_seed));
        let eye_max = eye.as_ref().map_or(1.0, |eye| eye.max);
        let eye_brightest = eye.as_ref().map_or(1.0, |eye| {
            let is_hidden = |r: f32| r * px_per_point < HIDDEN_GLOW_PX;
            eye.brightest(|r| if is_hidden(r) { 0.0 } else { (1.0 + (r / start).powi(2)).powf(-1.5) })
        });
        // The radius for the longest ray when the brightest place outside the dot starts to be visible. Without
        // this, thousands of stars would get halos that nobody can see.
        let too_faint = (eye_max / eye_brightest).max(1.0).powf(2.0 / 3.0) - 1.0;
        let hidden_radius2 = (halo_scale_px.powi(2) * too_faint).max(HIDDEN_GLOW_PX * HIDDEN_GLOW_PX);
        let mut spike_lines = Vec::new();
        if let Some(spikes) = spikes {
            let total: f32 = spikes.lines.iter().map(|(_, weight)| weight).sum();
            // The integral of (1 + |r|/s)^-2 along the line is 2s.
            let area = 2.0 * spike_scale_px * SPIKE_SIGMA_PX * (2.0 * PI).sqrt();
            for &(degrees, weight) in spikes.lines {
                let (sin, cos) = degrees.to_radians().sin_cos();
                let share = limit * spike_share * weight / total;
                spike_lines.push(SpikeLine { cos, sin, peak: per_px * share / area, share });
            }
        }
        Self {
            px_per_point,
            invisible: settings.night_tone.invisible(),
            star_colors: settings.night_star_colors,
            dot: Dot::of(sigma_px),
            halo_peak,
            halo_scale_px,
            eye,
            eye_max,
            hidden_radius2,
            spike_lines,
            spike_scale_px,
        }
    }

    /// Smallest flux with a visible glow.
    pub fn glow_flux(&self) -> f32 {
        let hidden = (1.0 + self.hidden_radius2 / self.halo_scale_px.powi(2)).powf(1.5);
        let halo = hidden / (self.halo_peak * self.eye_max).max(1e-12);
        let spikes = self.spike_lines.iter().map(|l| 1.0 / l.peak.max(1e-12));
        self.invisible * spikes.fold(halo, f32::min)
    }

    /// Faintest apparent magnitude of stars with a visible glow.
    pub fn glow_mag(&self, settings: &Gaia3DSettings) -> f32 {
        FLUX_ONE_MAG - 2.5 * self.glow_flux().log10() + 2.5 * 2.0_f32.log10() * settings.exposure_ev
    }

    /// Upper limit of [`Self::glow_radius_px`] for this glow, in points.
    pub fn max_glow_points(&self) -> f32 {
        if self.spike_lines.is_empty() { MAX_HALO_POINTS } else { MAX_SPIKE_POINTS }
    }

    fn halo_radius_px(&self, flux: f32) -> f32 {
        // Up to the end of the longest ray.
        let above = flux * self.halo_peak * self.eye_max / self.invisible;
        let radius2 = self.halo_scale_px.powi(2) * (above.powf(2.0 / 3.0) - 1.0);
        let radius = (radius2 - self.hidden_radius2).max(0.0).sqrt();
        radius.min(MAX_HALO_POINTS * self.px_per_point)
    }

    fn spike_radius_px(&self, line: &SpikeLine, flux: f32) -> f32 {
        let radius = self.spike_scale_px * ((flux * line.peak / self.invisible).sqrt() - 1.0).max(0.0);
        radius.min(MAX_SPIKE_POINTS * self.px_per_point)
    }

    /// How far from the star its glow is visible, 0 for most stars.
    pub fn glow_radius_px(&self, flux: f32) -> f32 {
        let spikes = self.spike_lines.iter().map(|l| self.spike_radius_px(l, flux));
        spikes.fold(self.halo_radius_px(flux), f32::max)
    }

    /// Share of the star's light that is drawn in its glow, and so missing from its dot. This is the
    /// integral of what [`Band::add_halo`] and [`Band::add_spikes`] draw, with the falloff that is
    /// subtracted at the edge.
    pub fn glow_share(&self, flux: f32) -> f32 {
        let per_px = self.px_per_point * self.px_per_point;
        let halo = self.halo_peak * 2.0 * PI * self.halo_scale_px.powi(2) / per_px;
        let t = (1.0 + (self.halo_radius_px(flux) / self.halo_scale_px).powi(2)).sqrt().recip();
        let spikes = self.spike_lines.iter().map(|line| {
            let radius = self.spike_radius_px(line, flux);
            line.share * (radius / (radius + self.spike_scale_px)).powi(2)
        });
        halo * (1.0 - 1.5 * t + 0.5 * t * t * t) + spikes.sum::<f32>()
    }

    /// How much color is seen of a star with this flux anywhere in its glow, at least.
    fn color_seen(&self, flux: f32) -> f32 {
        if self.star_colors { color_vision(flux * DOT_PEAK) } else { 0.0 }
    }
}

/// Standard normal distribution function (Abramowitz & Stegun 7.1.26).
fn normal_cdf(x: f64) -> f64 {
    let z = x.abs() / std::f64::consts::SQRT_2;
    let t = 1.0 / (1.0 + 0.327_591_1 * z);
    let poly = [1.061_405_429, -1.453_152_027, 1.421_413_741, -0.284_496_736, 0.254_829_592];
    let tail = 0.5 * poly.iter().fold(0.0, |sum, c| (sum + c) * t) * (-z * z).exp();
    if x < 0.0 { tail } else { 1.0 - tail }
}

/// Rows `top..` of the image while light is being added.
struct Band<'a> {
    rows: &'a mut [f32],
    width: usize,
    top: isize,
}

impl Band<'_> {
    fn height(&self) -> isize {
        (self.rows.len() / (4 * self.width)) as isize
    }

    /// Rows of the band among the image rows `from..=to`.
    fn clip_rows(&self, from: isize, to: isize) -> std::ops::Range<isize> {
        from.max(self.top)..(to + 1).min(self.top + self.height())
    }

    /// Add `value(x)` times the color to the pixels from `from` to `to` of an image row.
    fn add(
        &mut self,
        y: isize,
        (from, to): (f32, f32),
        rgba: [f32; 4],
        value: impl Fn(f32) -> f32,
    ) {
        let first = from.floor().max(0.0) as usize;
        let last = to.floor().min(self.width as f32 - 1.0);
        if last < first as f32 {
            return;
        }
        let row = (y - self.top) as usize * self.width;
        let pixels = &mut self.rows[4 * (row + first)..4 * (row + last as usize + 1)];
        for (x, px) in (first..).zip(pixels.chunks_exact_mut(4)) {
            let v = value(x as f32 + 0.5);
            px.iter_mut().zip(rgba).for_each(|(px, c)| *px += c * v);
        }
    }

    fn add_dot(&mut self, optics: &Optics, star: &PointLight) {
        let light = star.flux * optics.px_per_point * optics.px_per_point;
        let light = light * (1.0 - optics.glow_share(star.flux));
        let (dot, rgba) = (&optics.dot, star.rgba(optics));
        let reach = dot.reach(light, optics.invisible);
        let (cx, cy) = (star.x.floor(), star.y.floor());
        let (across, across_factor) = dot.shares(star.x - cx, reach);
        let (down, down_factor) = dot.shares(star.y - cy, reach);
        let light = light * across_factor * down_factor;
        let (cx, cy) = (cx as isize, cy as isize);
        let (reach, middle) = (reach as isize, dot.max_reach as isize);
        let columns = (cx - reach).max(0)..(cx + reach + 1).min(self.width as isize);
        for y in self.clip_rows(cy - reach, cy + reach) {
            let light = light * down[(y - cy + middle) as usize];
            let row = (y - self.top) * self.width as isize;
            for x in columns.clone() {
                let v = light * across[(x - cx + middle) as usize];
                let at = 4 * (row + x) as usize;
                for (px, c) in self.rows[at..at + 4].iter_mut().zip(rgba) {
                    *px += c * v;
                }
            }
        }
    }

    fn add_halo(&mut self, optics: &Optics, star: &PointLight) {
        let radius = optics.halo_radius_px(star.flux);
        if radius <= 0.0 {
            return;
        }
        let peak = star.flux * optics.halo_peak;
        let inv_scale2 = optics.halo_scale_px.powi(-2);
        let falloff = |r2: f32| {
            let t = 1.0 / (1.0 + r2 * inv_scale2);
            peak * t * t.sqrt()
        };
        // Reach exactly zero at the edge, which would otherwise show as a faint disk.
        let edge = falloff(radius * radius);
        let rgba = star.rgba(optics);
        let around = |dx: f32, dy: f32| match &optics.eye {
            Some(eye) => eye.at(dx / optics.px_per_point, dy / optics.px_per_point),
            None => 1.0,
        };
        let (from, to) = ((star.y - radius).floor() as isize, (star.y + radius).floor() as isize);
        for y in self.clip_rows(from, to) {
            let dy = y as f32 + 0.5 - star.y;
            let dy2 = dy * dy;
            let half = (radius * radius - dy2).max(0.0).sqrt();
            self.add(y, (star.x - half, star.x + half), rgba, |x| {
                let dx = x - star.x;
                (falloff(dx * dx + dy2) - edge).max(0.0) * around(dx, dy)
            });
        }
    }

    fn add_spikes(&mut self, optics: &Optics, star: &PointLight) {
        let rgba = star.rgba(optics);
        let across = -0.5 / (SPIKE_SIGMA_PX * SPIKE_SIGMA_PX);
        for line in &optics.spike_lines {
            let radius = optics.spike_radius_px(line, star.flux);
            if radius <= 0.0 {
                continue;
            }
            let peak = star.flux * line.peak;
            let falloff = |r: f32| peak * (1.0 + r / optics.spike_scale_px).powi(-2);
            let edge = falloff(radius);
            let tall = radius * line.sin.abs() + SPIKE_HALF_WIDTH_PX;
            let wide = radius * line.cos.abs() + SPIKE_HALF_WIDTH_PX;
            let (from, to) = ((star.y - tall).floor() as isize, (star.y + tall).floor() as isize);
            for y in self.clip_rows(from, to) {
                let dy = y as f32 + 0.5 - star.y;
                // Where this row comes within `SPIKE_HALF_WIDTH_PX` of the line. Image rows go down.
                let (mut x0, mut x1) = (star.x - wide, star.x + wide);
                if line.sin.abs() > 1e-3 {
                    let middle = star.x - dy * line.cos / line.sin;
                    let half = SPIKE_HALF_WIDTH_PX / line.sin.abs();
                    (x0, x1) = (x0.max(middle - half), x1.min(middle + half));
                }
                self.add(y, (x0, x1), rgba, |x| {
                    let dx = x - star.x;
                    let along = (dx * line.cos - dy * line.sin).abs();
                    let off = dx * line.sin + dy * line.cos;
                    (falloff(along) - edge).max(0.0) * (off * off * across).exp()
                });
            }
        }
    }
}

/// Draw `stars` into an image of `width` x `height` pixels.
#[cfg(test)]
pub fn render(stars: &[PointLight], size: [usize; 2], optics: &Optics, tone: &Tone) -> Vec<egui::Color32> {
    render_with(None, stars, size, optics, tone)
}

/// Draw `stars` into an image of this many pixels, in front of other light. That is per square point, like all light, and exposed. Its fourth
/// number says how much light has its color seen in any case, see [`Tone::expose`].
#[cfg(not(target_arch = "wasm32"))]
pub fn render_with(
    behind: Option<&[[f32; 4]]>,
    stars: &[PointLight],
    [width, height]: [usize; 2],
    optics: &Optics,
    tone: &Tone,
) -> Vec<egui::Color32> {
    // Few enough rows for a band to stay in one core's cache.
    const BAND_ROWS: usize = 16;
    let bands = height.div_ceil(BAND_ROWS);
    let bands_between = |from: f32, to: f32| {
        let first = (from.max(0.0) as usize / BAND_ROWS).min(bands);
        let end = if to < 0.0 { 0 } else { (to as usize / BAND_ROWS + 1).min(bands) };
        first..end.max(first)
    };
    // Which stars each band has to draw, in the order given.
    let mut dots: Vec<Vec<u32>> = vec![Vec::new(); bands];
    let mut glows: Vec<Vec<u32>> = vec![Vec::new(); bands];
    let glow_flux = optics.glow_flux();
    let reach = optics.dot.max_reach as f32;
    for (i, star) in stars.iter().enumerate() {
        if star.x >= -reach && star.x < width as f32 + reach {
            for band in bands_between(star.y - reach, star.y + reach) {
                dots[band].push(i as u32);
            }
        }
        if star.flux > glow_flux {
            let radius = optics.glow_radius_px(star.flux) + 2.0;
            for band in bands_between(star.y - radius, star.y + radius) {
                glows[band].push(i as u32);
            }
        }
    }

    let bands = dots.into_iter().zip(glows).collect::<Vec<_>>();
    let add_up = |rows: &mut [f32], top: usize, (dots, glows): &(Vec<u32>, Vec<u32>)| {
        match behind {
            Some(light) => rows.copy_from_slice(light[top * width..][..rows.len() / 4].as_flattened()),
            None => rows.fill(0.0),
        }
        let mut band = Band { rows, width, top: top as isize };
        for i in dots {
            band.add_dot(optics, &stars[*i as usize]);
        }
        for i in glows {
            band.add_halo(optics, &stars[*i as usize]);
            band.add_spikes(optics, &stars[*i as usize]);
        }
    };
    let screen = ScreenColors::new();
    let color = |rgb: [f32; 3], x: usize, y: usize| {
        screen.color(rgb, if tone.dither { dither_step(x, y) } else { 0.0 })
    };
    let light_of = |px: &[f32]| [px[0], px[1], px[2], px[3]];

    if tone.spill > 0.0 {
        // Light goes from everywhere to everywhere, so it has to be complete first.
        let mut all = vec![[0.0_f32; 4]; width * height];
        all.par_chunks_mut(BAND_ROWS * width).zip(&bands).enumerate().for_each_init(
            || vec![0.0_f32; BAND_ROWS * width * 4],
            |light, (band, (out, stars))| {
                let rows = &mut light[..out.len() * 4];
                add_up(rows, band * BAND_ROWS, stars);
                out.iter_mut().zip(rows.chunks_exact(4)).for_each(|(px, light)| *px = light_of(light));
            },
        );
        let all = tone.spill_over(&all, [width, height], optics.px_per_point);
        let pixels = all.par_iter().enumerate();
        return pixels.map(|(i, light)| color(tone.apply(*light), i % width, i / width)).collect();
    }

    let mut image = vec![egui::Color32::BLACK; width * height];
    image.par_chunks_mut(BAND_ROWS * width).zip(&bands).enumerate().for_each_init(
        || vec![0.0_f32; BAND_ROWS * width * 4],
        |light, (band, (out, stars))| {
            let rows = &mut light[..out.len() * 4];
            let top = band * BAND_ROWS;
            add_up(rows, top, stars);
            for (i, (px, light)) in out.iter_mut().zip(rows.chunks_exact(4)).enumerate() {
                *px = color(tone.apply(light_of(light)), i % width, top + i / width);
            }
        },
    );
    image
}

/// Ordered dithering: what to add to a color of 0 to 255 at this pixel before rounding, from -0.5 to 0.5.
/// The mean over 8 x 8 pixels is 0. Only the shown image gets this, never the light.
fn dither_step(x: usize, y: usize) -> f32 {
    // The Bayer matrix, whose entries are the interleaved bits of `x ^ y` and `y`.
    let rank = (0..3).fold(0, |rank, bit| rank << 2 | ((x ^ y) >> bit & 1) << 1 | (y >> bit & 1));
    (rank as f32 + 0.5) / 64.0 - 0.5
}

/// Turns linear colors into those of the screen.
struct ScreenColors {
    /// sRGB from 0 to 255 of a linear value, by its square root.
    srgb: Vec<f32>,
}

impl ScreenColors {
    const STEPS: usize = 4096;

    fn new() -> Self {
        let srgb = (0..=Self::STEPS)
            .map(|i| linear_to_srgb((i as f32 / Self::STEPS as f32).powi(2)))
            .collect();
        Self { srgb }
    }

    #[inline]
    fn color(&self, rgb: [f32; 3], dither_step: f32) -> egui::Color32 {
        let [r, g, b] = rgb.map(|c| {
            let at = c.sqrt() * Self::STEPS as f32;
            let below = (at as usize).min(Self::STEPS - 1);
            let (a, b) = (self.srgb[below], self.srgb[below + 1]);
            // Conversion to `u8` stops at 0 and 255.
            (a + (b - a) * (at - below as f32) + dither_step + 0.5) as u8
        });
        egui::Color32::from_rgb(r, g, b)
    }
}

/// IEC 61966-2-1 transfer function, from 0 to 255.
fn linear_to_srgb(v: f32) -> f32 {
    let s = if v <= 0.0031308 { 12.92 * v } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    s * 255.0
}

/// Convert an sRGB star color to linear light with a luminance of 1, so that a star's magnitude alone
/// decides how bright it is.
pub fn unit_luminance_color(rgb: [u8; 3]) -> [f32; 3] {
    let [r, g, b] = rgb.map(|v| {
        let s = v as f32 / 255.0;
        if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    });
    let lum = (0.2126 * r + 0.7152 * g + 0.0722 * b).max(1e-5);
    [r / lum, g / lum, b / lum]
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: [f32; 3] = [1.0, 1.0, 1.0];

    fn settings(exposure_ev: f32) -> Gaia3DSettings {
        Gaia3DSettings { realistic_photometry: true, exposure_ev, ..Default::default() }
    }

    fn optics(night_glow: StarGlow, night_eye_seed: u32, night_glow_strength: f32, ppp: f32) -> Optics {
        let looks = Gaia3DSettings { night_glow, night_eye_seed, night_glow_strength, ..settings(0.0) };
        Optics::new(&looks, ppp)
    }

    /// All light in the image before tone mapping.
    fn light(stars: &[PointLight], size: usize, optics: &Optics) -> Vec<f32> {
        let mut rows = vec![0.0; size * size * 4];
        let mut band = Band { rows: &mut rows, width: size, top: 0 };
        for star in stars {
            band.add_dot(optics, star);
            band.add_halo(optics, star);
            band.add_spikes(optics, star);
        }
        rows.chunks_exact(4).map(|px| px[0]).collect()
    }

    #[test]
    fn test_exposure_only_shifts_magnitudes() {
        // Stars from super-bright to the limit, exposed by 6 EV or brighter by as much themselves.
        let shift = 2.5 * 2.0_f32.log10() * 6.0;
        for glow in StarGlow::ALL {
            let optics = optics(glow, 1, 1.0, 1.5);
            let image = |ev: f32, fainter: f32| {
                let stars: Vec<PointLight> = (0..60)
                    .map(|i| PointLight {
                        x: 20.3 + 37.7 * (i % 10) as f32,
                        y: 25.8 + 61.1 * (i / 10) as f32,
                        flux: exposed_flux(-1.5 + 0.14 * i as f32 + fainter, &settings(ev)),
                        rgb: unit_luminance_color([255, 200, 150]),
                    })
                    .collect();
                render(&stars, [400, 360], &optics, &Tone::SOFT)
            };
            let (low, high) = (image(0.0, 0.0), image(6.0, shift));
            assert!(low.iter().any(|px| px.r() > 250), "{:?}", glow);
            // Magnitudes are single precision, which can tip the rounding to 8 bits.
            for (a, b) in low.iter().zip(&high) {
                assert!((0..3).all(|c| a[c].abs_diff(b[c]) <= 1), "{:?}: {:?} vs {:?}", glow, a, b);
            }
        }
    }

    #[test]
    fn test_stars_beyond_the_limiting_magnitude_are_dark() {
        for ev in [0.0, 3.0, 6.0] {
            for night_mag_limit in [None, Some(5.0), Some(13.5)] {
                let s = Gaia3DSettings { night_mag_limit: night_mag_limit.into(), night_fade: true, ..settings(ev) };
                assert_eq!(exposed_flux(s.faintest_night_mag(), &s), 0.0);
                assert!(exposed_flux(s.limiting_mag(), &s) > 0.0);
                // Without the fade, they have all of their light up to the limit.
                let sharp = Gaia3DSettings { night_fade: false, ..s };
                let (below, above) = (s.limiting_mag() - 0.001, s.limiting_mag());
                assert_eq!(exposed_flux(above, &sharp), 0.0);
                let half = exposed_flux(below, &s) / exposed_flux(below, &sharp);
                assert!((half - 0.5).abs() < 0.01, "{half}");
            }
        }
    }

    #[test]
    fn test_the_limit_follows_the_exposure_between_its_bounds() {
        use crate::gaia3d::MagLimit;
        let limit = |text: &str, ev| {
            let night_mag_limit = MagLimit::parse(text);
            assert_eq!(night_mag_limit.to_string(), text);
            (Gaia3DSettings { night_mag_limit, ..settings(ev) }.limiting_mag() * 100.0).round() / 100.0
        };
        // A cap for speed never adds stars, and fewer are left at a lower exposure.
        assert_eq!([0.0, 2.0, 4.0, 8.0].map(|ev| limit("..9.0", ev)), [6.5, 8.01, 9.0, 9.0]);
        assert_eq!([0.0, 2.0, 4.0].map(|ev| limit("7.0..", ev)), [7.0, 8.01, 9.51]);
        assert_eq!([0.0, 2.0, 4.0].map(|ev| limit("7.0..9.0", ev)), [7.0, 8.01, 9.0]);
        assert_eq!([0.0, 8.0].map(|ev| limit("9.0", ev)), [9.0, 9.0]);
        assert_eq!(limit("auto", 0.0), 6.5);
        // Speed wins.
        assert_eq!(limit("9.0..8.0", 0.0), 8.0);
        assert_eq!(MagLimit::parse("nonsense"), MagLimit::default());
    }

    #[test]
    fn test_exposure_only_multiplies_light_at_a_fixed_limit() {
        let fixed = |ev| Gaia3DSettings { night_mag_limit: Some(13.0).into(), ..settings(ev) };
        for mag in [-1.0, 6.5, 9.0, 12.9, 13.2, 13.6] {
            let (dark, bright) = (exposed_flux(mag, &fixed(1.0)), exposed_flux(mag, &fixed(4.0)));
            assert!((bright - 8.0 * dark).abs() <= 1e-5 * bright, "magnitude {}", mag);
        }
    }

    #[test]
    fn test_dot_keeps_its_light_at_every_position_and_resolution() {
        for px_per_point in [0.5, 1.0, 1.5, 2.0] {
            let optics = optics(StarGlow::Eye, 1, 0.0, px_per_point);
            for (x, y) in [(10.0, 10.0), (10.5, 10.5), (10.25, 10.9), (10.99, 10.01)] {
                let star = PointLight { x, y, flux: 1.0, rgb: WHITE };
                let total: f32 = light(&[star], 21, &optics).iter().sum();
                let per_point = total / (px_per_point * px_per_point);
                assert!((per_point - 1.0).abs() < 0.005, "{} at {},{}", per_point, x, y);
            }
        }
    }

    #[test]
    fn test_only_bright_stars_glow_and_glows_end_smoothly() {
        for glow in StarGlow::ALL {
            let optics = optics(glow, 1, 1.0, 1.0);
            assert_eq!(optics.glow_radius_px(0.05), 0.0, "{:?}", glow);
            let radii = [1.0, 10.0, 100.0, 1000.0].map(|flux| optics.glow_radius_px(flux));
            assert!(radii.windows(2).all(|r| r[1] > 1.5 * r[0]), "{:?}: {:?}", glow, radii);

            let star = PointLight { x: 150.5, y: 150.5, flux: 300.0, rgb: WHITE };
            let px = light(&[star], 301, &optics);
            if glow == StarGlow::Eye {
                // Its rays are uneven, so only look at how they end.
                let radius = optics.glow_radius_px(300.0);
                let end = px.iter().enumerate().filter(|(i, _)| {
                    let (dx, dy) = ((i % 301) as f32 - 150.0, (i / 301) as f32 - 150.0);
                    ((radius - 1.5)..radius + 1.5).contains(&dx.hypot(dy))
                });
                assert!(end.map(|(_, v)| *v).fold(0.0, f32::max) < INVISIBLE);
                continue;
            }
            // To the right along a spike, if there is one: outside the dot, never a steeper step than
            // the `r^-3` of the halo, apart from invisible ones. That includes the edge of the glow.
            let row = &px[150 * 301 + 150..151 * 301];
            for r in optics.dot.max_reach + 1..row.len() - 1 {
                let (here, next) = (row[r], row[r + 1]);
                let allowed = 3.0 / r as f32 * here + INVISIBLE;
                assert!(next <= here && here - next <= allowed, "{:?} at {}", glow, r);
            }
        }
    }

    #[test]
    fn test_eye_spreads_the_light_of_the_round_halo_unevenly() {
        let image = |glow, seed| {
            let star = PointLight { x: 150.5, y: 150.5, flux: 3_000.0, rgb: WHITE };
            light(&[star], 301, &optics(glow, seed, 1.0, 1.0))
        };
        let (round, eye) = (image(StarGlow::Round, 1), image(StarGlow::Eye, 1));
        let sum = |px: &[f32]| px.iter().sum::<f32>();
        assert!((sum(&eye) / sum(&round) - 1.0).abs() < 0.02);
        // On a circle around the star, some places are much brighter than others.
        let circle = |px: &[f32]| {
            let around = (0..360).map(|a| (a as f32).to_radians().sin_cos());
            let at = |(s, c): (f32, f32)| px[(150.5 + 20.0 * s) as usize * 301 + (150.5 + 20.0 * c) as usize];
            let values: Vec<f32> = around.map(at).collect();
            values.iter().copied().fold(0.0, f32::max) / values.iter().copied().fold(f32::MAX, f32::min)
        };
        assert!(circle(&round) < 1.5 && circle(&eye) > 4.0, "{} {}", circle(&round), circle(&eye));
        assert_ne!(eye, image(StarGlow::Eye, 2));
    }

    #[test]
    fn test_image_does_not_depend_on_bands() {
        // The same star drawn across a band border and moved down by one whole band.
        let optics = optics(StarGlow::Webb, 1, 1.0, 1.5);
        let image = |y: f32| {
            render(&[PointLight { x: 40.2, y, flux: 200.0, rgb: WHITE }], [80, 160], &optics, &Tone::SOFT)
        };
        let (a, b) = (image(63.7), image(79.7));
        assert_eq!(a[80 * 30..80 * 100], b[80 * 46..80 * 116]);
    }

    /// Every look, from the sharpest to the most blurred and from no glow to the strongest.
    fn all_looks() -> Vec<Gaia3DSettings> {
        let mut looks = Vec::new();
        for night_glow in StarGlow::ALL {
            for night_glow_start in [GLOW_STARTS.0, 1.8, GLOW_STARTS.1] {
                for night_glow_strength in [0.0, 1.0, MAX_GLOW_STRENGTH] {
                    for night_star_blur in [STAR_BLURS.0, 1.0, STAR_BLURS.1] {
                        looks.push(Gaia3DSettings {
                            night_glow,
                            night_glow_start,
                            night_glow_strength,
                            night_star_blur,
                            night_star_colors: true,
                            ..settings(0.0)
                        });
                    }
                }
            }
        }
        looks
    }

    #[test]
    fn test_every_star_adds_exactly_its_light_whatever_it_looks_like() {
        for looks in all_looks() {
            for ppp in [0.5, 1.0, 2.0] {
                let optics = Optics::new(&looks, ppp);
                for flux in [1e-5, 0.004, 0.1, 0.5, 3.0, 40.0, 1000.0] {
                    let size = 2 * optics.glow_radius_px(flux).ceil() as usize + 160;
                    if size > 700 {
                        continue;
                    }
                    for (dx, dy) in [(0.0, 0.0), (0.5, 0.5), (0.98, 0.3)] {
                        let middle = (size / 2) as f32;
                        let star = PointLight { x: middle + dx, y: middle + dy, flux, rgb: WHITE };
                        // Sums of many small numbers need double precision.
                        let sum: f64 = light(&[star], size, &optics).iter().map(|&v| v as f64).sum();
                        let error = sum / (ppp * ppp * flux) as f64 - 1.0;
                        let error = error.abs();
                        assert!(error < 0.005, "{error:.4} for flux {flux} at {ppp} px per point: {looks:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn test_brighter_stars_have_brighter_dots() {
        for looks in all_looks() {
            let optics = Optics::new(&looks, 1.0);
            let dots = (0..400).map(|i| 1e-3 * 1.05_f32.powi(i)).map(|f| f * (1.0 - optics.glow_share(f)));
            let dots: Vec<f32> = dots.collect();
            assert!(dots.windows(2).all(|d| d[1] > d[0]), "{:?} from {}", looks.night_glow, looks.night_glow_start);
        }
    }

    #[test]
    fn test_blurred_dots_have_the_same_size_at_every_resolution() {
        // Standard deviation of the light in points, with the glow off.
        let width = |blur: f32, ppp: f32| {
            let looks = Gaia3DSettings {
                night_star_blur: blur,
                night_glow_strength: 0.0,
                ..settings(0.0)
            };
            let star = PointLight { x: 80.5, y: 80.5, flux: 100.0, rgb: WHITE };
            let px = light(&[star], 161, &Optics::new(&looks, ppp));
            let spread = |(i, v): (usize, &f32)| v * ((i % 161) as f32 - 80.0).powi(2);
            let sum: f32 = px.iter().sum();
            (px.iter().enumerate().map(spread).sum::<f32>() / sum).sqrt() / ppp
        };
        for blur in [1.0, 2.0, 4.0] {
            let sizes = [1.0, 1.5, 2.0].map(|ppp| width(blur, ppp));
            // As wide as a sharp dot on a screen with pixels of `blur` points.
            let wanted = blur * width(0.0, 1.0);
            assert!(sizes.iter().all(|s| (s / wanted - 1.0).abs() < 0.015), "{sizes:?} for {wanted}");
        }
        // Without blur, dots are as sharp as the pixels.
        assert!((width(0.0, 2.0) / width(0.0, 1.0) - 0.5).abs() < 0.01);
    }

    #[test]
    fn test_star_colors_only_change_what_is_seen() {
        let looks = |night_star_colors| Gaia3DSettings { night_star_colors, ..settings(0.0) };
        let star = || PointLight { x: 60.5, y: 60.5, flux: 40.0, rgb: unit_luminance_color([255, 158, 96]) };
        let (plain, colored) = (Optics::new(&looks(false), 1.0), Optics::new(&looks(true), 1.0));
        assert_eq!(light(&[star()], 121, &plain), light(&[star()], 121, &colored));
        // Somewhere in the halo, red minus blue.
        let tint = |optics| {
            let px = render(&[star()], [121, 121], optics, &Tone::SOFT)[60 * 121 + 66];
            px.r() as i32 - px.b() as i32
        };
        assert!(tint(&colored) > tint(&plain) + 5, "{} {}", tint(&colored), tint(&plain));
    }

    #[test]
    fn test_dithering_keeps_the_mean() {
        let sum: f32 = (0..64).map(|i| dither_step(i % 8, i / 8)).sum();
        assert!(sum.abs() < 1e-5);
        let mut steps: Vec<f32> = (0..64).map(|i| dither_step(i % 8, i / 8)).collect();
        steps.sort_by(f32::total_cmp);
        assert!(steps.windows(2).all(|s| (s[1] - s[0] - 1.0 / 64.0).abs() < 1e-6));
    }

    /// Every setting at both ends and in the middle.
    fn all_tones() -> Vec<Tone> {
        let mut tones = vec![Tone::NATURAL, Tone::SOFT, Tone::CRISP, Tone::VIVID];
        for contrast in [CONTRASTS.0, 1.0, CONTRASTS.1] {
            for part in [0.0, 0.5, 1.0] {
                for sky_glow in [0.0, MAX_SKY_GLOW] {
                    let (hard_whites, colored_whites, gray_dark, color) = (part, 1.0 - part, part, 2.0 * part);
                    tones.push(Tone {
                        contrast,
                        hard_whites,
                        colored_whites,
                        gray_dark,
                        color,
                        sky_glow,
                        ..Tone::SOFT
                    });
                }
            }
        }
        tones
    }

    #[test]
    fn test_more_light_is_never_darker_on_the_screen() {
        for tone in all_tones() {
            for color in [[255, 255, 255], [255, 112, 72], [145, 188, 255]] {
                let [r, g, b] = unit_luminance_color(color);
                let shown = |i: i32| {
                    let light = 2.0_f32.powf(i as f32 / 8.0);
                    tone.apply([r * light, g * light, b * light, 0.0])
                };
                for i in -160..160 {
                    let (dim, bright) = (shown(i), shown(i + 1));
                    assert!(bright.iter().all(|c| (0.0..=1.0).contains(c)), "{tone:?}");
                    // The blue of the sky matters less next to more light. That is far less than one shade.
                    assert!(luminance(bright) >= luminance(dim) - 1e-4, "{tone:?} at 2^{}", i as f32 / 8.0);
                }
            }
        }
    }

    #[test]
    fn test_glows_end_where_the_tone_makes_them_invisible() {
        for tone in all_tones() {
            let dark = Tone { sky_glow: 0.0, ..tone };
            let shade = 255.0 * dark.shade(tone.invisible());
            assert!(shade < 2.0 && (shade > 0.5 || tone.contrast > 1.0), "{shade} for {tone:?}");
        }
    }

    #[test]
    fn test_tone_controls_do_what_they_say() {
        let soft = Tone::SOFT;
        // Without hard whites, nearly the compression of the retina. With all of them, none up to white.
        assert!((soft.compress(1.0) - 0.5).abs() < 0.01 && soft.compress(5.0) < 0.9);
        let hard = Tone { hard_whites: 1.0, ..soft };
        assert!((hard.compress(0.7) - 0.7).abs() < 1e-6 && hard.compress(1.5) == 1.0);
        // Contrast leaves its pivot alone.
        let strong = Tone { contrast: 1.6, ..soft };
        assert!((strong.shade(CONTRAST_PIVOT) - soft.shade(CONTRAST_PIVOT)).abs() < 1e-4);
        assert!(strong.shade(0.5) > soft.shade(0.5) && strong.shade(0.02) < soft.shade(0.02));
        // A very bright orange star: white, or still orange.
        let [r, g, b] = unit_luminance_color([255, 158, 96]).map(|c| 500.0 * c);
        let spread = |tone: Tone| {
            let [r, _, b] = tone.apply([r, g, b, 0.0]);
            r - b
        };
        assert!(spread(soft) < 0.02 && spread(Tone { colored_whites: 1.0, ..soft }) > 0.4);
        // Dim orange light: nearly gray, or orange.
        let soft = Tone { sky_glow: 0.0, ..soft };
        let [r, _, b] = Tone { gray_dark: 0.0, ..soft }.apply([0.0016, 0.0008, 0.0003, 0.0]);
        let [gray_r, _, gray_b] = soft.apply([0.0016, 0.0008, 0.0003, 0.0]);
        assert!(r - b > 2.0 * (gray_r - gray_b).abs());
    }

    #[test]
    fn test_no_channel_stops_while_a_cloud_gets_brighter() {
        // The haze in the brightest part of the Milky Way.
        let [r, g, b] = unit_luminance_color([255, 190, 130]);
        let spread = |rgb: [f32; 3]| {
            let (l, a, b) = oklab(rgb);
            (a.hypot(b) / l, b.atan2(a).to_degrees())
        };
        for tone in [Tone::NATURAL, Tone::VIVID, Tone::SOFT] {
            let tone = Tone { sky_glow: 0.0, gray_dark: 0.0, ..tone };
            let (_, hue) = spread(tone.expose([r, g, b, 0.0]));
            let mut before = f32::MAX;
            for i in -40..40 {
                let light = 2.0_f32.powf(i as f32 / 8.0);
                let (color, now) = spread(tone.apply([r * light, g * light, b * light, 0.0]));
                assert!(color < 0.01 || (now - hue).abs() < 1.0, "{now} instead of {hue} at {light}, {tone:?}");
                assert!(color < before + 1e-3, "{color} after {before} at {light}, {tone:?}");
                before = color;
            }
        }
    }

    /// Lightness and the two directions of color.
    fn oklab([r, g, b]: [f32; 3]) -> (f32, f32, f32) {
        let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
        (
            0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
            1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
            0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
        )
    }

    #[test]
    fn test_colors_are_those_of_real_stars() {
        // Red and blue for a luminance of 1: a star with BP - RP = 1.9 in the palette, and a black body of 3800 K.
        let palette = unit_luminance_color(crate::gaia3d::bp_rp_to_rgb(1.9));
        let shown = |color: f32| {
            let tone = Tone { color, sky_glow: 0.0, gray_dark: 0.0, ..Tone::SOFT };
            tone.expose([palette[0], palette[1], palette[2], 0.0])
        };
        let close = |a: [f32; 3], b: [f32; 3], by: f32| a.iter().zip(b).all(|(a, b)| (a - b).abs() < by);
        assert!(close(shown(1.0), [1.45, 0.92, 0.48], 0.03), "{:?}", shown(1.0));
        assert!(close(shown(2.0), palette, 1e-3) && close(shown(0.0), [1.0; 3], 1e-3));
        for color in [0.0, 0.6, 1.0, 1.7, 2.0] {
            assert!((luminance(shown(color)) - 1.0).abs() < 1e-3);
        }
    }

    /// All that a sharp white star with this light adds to the screen, in points of full brightness. The
    /// tone shows what it can as it is.
    fn shown_area(light: f32, tone: &Tone, ppp: f32, (dx, dy): (f32, f32)) -> f32 {
        const SIZE: usize = 256;
        let optics = optics(StarGlow::Round, 1, 0.0, ppp);
        let star = PointLight { x: 128.0 + dx, y: 128.0 + dy, flux: light, rgb: WHITE };
        let mut rows = vec![0.0; SIZE * SIZE * 4];
        Band { rows: &mut rows, width: SIZE, top: 0 }.add_dot(&optics, &star);
        let spilled = tone.spill_over(&pixels(&rows), [SIZE; 2], ppp);
        let total: f64 = spilled.iter().map(|l| luminance(tone.apply(*l)) as f64).sum();
        total as f32 / (ppp * ppp)
    }

    const ALL_SPILLS: Tone =
        Tone { hard_whites: 1.0, sky_glow: 0.0, spill: 1.0, spill_growth: 1.0, ..Tone::SOFT };

    #[test]
    fn test_spilling_everything_shows_nearly_all_the_light() {
        for ppp in [1.0, 2.0] {
            for light in [0.5, 3.0, 30.0, 300.0, 1500.0] {
                let shown = shown_area(light, &ALL_SPILLS, ppp, (0.3, 0.6));
                assert!((shown / light - 1.0).abs() < 0.08, "{shown} of {light} at {ppp}");
            }
        }
    }

    #[test]
    fn test_spilled_stars_grow_with_the_chosen_power() {
        for spill_growth in [0.4, 0.55, 0.8] {
            let tone = Tone { spill_growth, ..ALL_SPILLS };
            let area = |light: f32| shown_area(light, &tone, 1.0, (0.3, 0.6));
            let power = (area(20_000.0) / area(100.0)).ln() / 200.0_f32.ln();
            assert!((power - spill_growth).abs() < 0.06, "{power} instead of {spill_growth}");
        }
    }

    #[test]
    fn test_spilled_stars_look_the_same_everywhere_and_on_every_screen() {
        let tone = Tone { spill_growth: 0.55, ..ALL_SPILLS };
        for light in [3.0, 10.0, 100.0, 1000.0] {
            let areas = |ppp: f32| {
                (0..25).map(move |i| ((i % 5) as f32 * 0.8, (i / 5) as f32 * 0.8, ppp))
            };
            let areas: Vec<f32> = [1.0, 1.5, 2.0]
                .into_iter()
                .flat_map(areas)
                .map(|(x, y, ppp)| shown_area(light, &tone, ppp, (x, y)))
                .collect();
            let mean = areas.iter().sum::<f32>() / areas.len() as f32;
            for area in &areas {
                assert!((area / mean - 1.0).abs() < 0.08, "{area} instead of {mean} for {light}");
            }
            // The same screen, where a moving star would flicker.
            let (least, most) = areas[..25].iter().fold((f32::MAX, 0.0_f32), |(a, b), v| (a.min(*v), b.max(*v)));
            assert!(most / least < 1.05, "from {least} to {most} for {light}");
        }
    }

    #[test]
    fn test_spilled_stars_have_no_rings() {
        const SIZE: usize = 256;
        let mut tones = Vec::new();
        for spill_growth in [0.55, 1.0] {
            for hard_whites in [0.0, 0.5, 1.0] {
                for colored_whites in [0.0, 1.0] {
                    tones.push(Tone { spill_growth, hard_whites, colored_whites, ..ALL_SPILLS });
                }
            }
        }
        let optics = optics(StarGlow::Round, 1, 1.0, 1.0);
        for rgb in [WHITE, [0.7, 0.95, 1.6], [1.9, 0.8, 0.25]] {
            for (light, at) in [(30.0, 0.5), (300.0, 0.1), (3000.0, 0.5), (3000.0, 0.9)] {
                let star = PointLight { x: 128.0 + at, y: 128.0 + at, flux: light, rgb };
                let mut rows = vec![0.0; SIZE * SIZE * 4];
                let mut band = Band { rows: &mut rows, width: SIZE, top: 0 };
                band.add_dot(&optics, &star);
                band.add_halo(&optics, &star);
                for tone in &tones {
                    let shown = shown(tone, &pixels(&rows), SIZE);
                    for (dx, dy, c) in [(1, 0, 0), (0, 1, 1), (1, 1, 2), (1, 1, 0), (1, 0, 2)] {
                        let mut darkest = 1.0_f32;
                        for i in 0..100 {
                            let px = (128 + i * dy) * SIZE + 128 + i * dx;
                            let shade = shown[px][c];
                            assert!(
                                shade < darkest + 0.01,
                                "{shade} after {darkest}, {i} px from {light} at {at}, {rgb:?}, {tone:?}"
                            );
                            darkest = darkest.min(shade);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn test_pixels_around_an_image_fill_the_screen() {
        let screen = egui::vec2(1000.0, 600.0);
        let around = |origin, size, ppp, max| pixels_around(screen, origin, size, ppp, max);
        assert_eq!(around(egui::Pos2::ZERO, [1000, 600], 1.0, 8192), [0; 4]);
        assert_eq!(around(egui::pos2(300.0, 0.0), [700, 570], 1.0, 8192), [300, 0, 0, 30]);
        assert_eq!(around(egui::pos2(300.0, 10.0), [525, 420], 0.75, 8192), [225, 8, 0, 23]);
        assert_eq!(around(egui::pos2(300.0, 0.0), [700, 570], 1.0, 800), [100, 0, 0, 30]);
    }

    #[test]
    fn test_large_discs_are_round() {
        const SIZE: usize = 1024;
        // So large that they are made of a few pixels of the last level.
        for (spill_growth, light) in [(0.5, 100_000.0), (1.0, 3_000.0), (1.0, 100_000.0)] {
            for (dx, dy) in [(0.5, 0.5), (32.3, 20.6)] {
                let tone = Tone { spill_growth, ..ALL_SPILLS };
                let optics = optics(StarGlow::Round, 1, 0.0, 1.0);
                let star = PointLight { x: 512.0 + dx, y: 512.0 + dy, flux: light, rgb: WHITE };
                let mut rows = vec![0.0; SIZE * SIZE * 4];
                Band { rows: &mut rows, width: SIZE, top: 0 }.add_dot(&optics, &star);
                let shown = shown(&tone, &pixels(&rows), SIZE);
                // The least and the most on each circle around the star, as shades of the screen.
                let mut circles = vec![(1.0_f32, 0.0_f32); 480];
                for (i, color) in shown.iter().enumerate() {
                    let (x, y) = ((i % SIZE) as f32 + 0.5 - star.x, (i / SIZE) as f32 + 0.5 - star.y);
                    let radius = x.hypot(y);
                    if radius > 12.0 && radius < 480.0 && radius.fract() < 0.1 {
                        let shade = linear_to_srgb(color[1]) / 255.0;
                        let (least, most) = &mut circles[radius as usize];
                        (*least, *most) = (least.min(shade), most.max(shade));
                    }
                }
                let uneven = circles.iter().map(|(least, most)| most - least).fold(0.0, f32::max);
                assert!(uneven < 0.05, "{uneven} for {light}, {spill_growth} at {dx}, {dy}");
            }
        }
    }

    #[test]
    fn test_stars_at_the_edge_get_no_extra_light() {
        const SIZE: usize = 256;
        let optics = optics(StarGlow::Round, 1, 1.0, 1.0);
        let shown = |x: f32| -> Vec<f32> {
            let star = PointLight { x, y: 128.5, flux: 1000.0, rgb: WHITE };
            let mut rows = vec![0.0; SIZE * SIZE * 4];
            Band { rows: &mut rows, width: SIZE, top: 0 }.add_dot(&optics, &star);
            shown(&ALL_SPILLS, &pixels(&rows), SIZE).into_iter().map(|c| c[1]).collect()
        };
        let (middle, left, right) = (shown(128.5), shown(0.5), shown(255.5));
        let sum = |shades: &[f32]| shades.iter().sum::<f32>() / middle.iter().sum::<f32>();
        let parts = [sum(&left), sum(&right)];
        // Half of the disc, without the light that has left and cannot come back.
        assert!(parts.iter().all(|part| (0.2..0.5).contains(part)), "{parts:?}");
        for y in 0..SIZE {
            for i in 0..SIZE / 2 {
                assert!(left[y * SIZE + i] < middle[y * SIZE + 128 + i] + 0.02, "{i} px from the left edge");
            }
        }
    }

    #[test]
    fn test_nothing_spills_that_the_screen_can_show() {
        // Many shades up to white, and one pixel that is too bright.
        let mut light: Vec<[f32; 4]> = (0..64 * 64).map(|i| [(i % 64) as f32 / 63.0; 4]).collect();
        let more = |light: &[[f32; 4]], i: usize| ALL_SPILLS.spill_over(light, [64; 2], 1.0)[i][0] - light[i][0];
        assert!((0..64).all(|i| more(&light, 32 * 64 + i).abs() < 1e-6));
        light[32 * 64 + 10] = [5.0; 4];
        assert!(more(&light, 32 * 64 + 12) > 0.01 && more(&light, 32 * 64 + 40) < 1e-4);
    }

    /// The light on the screen, from 0 to 1.
    fn shown(tone: &Tone, light: &[[f32; 4]], size: usize) -> Vec<[f32; 3]> {
        tone.spill_over(light, [size; 2], 1.0).into_iter().map(|l| tone.apply(l)).collect()
    }

    fn pixels(rows: &[f32]) -> Vec<[f32; 4]> {
        rows.chunks_exact(4).map(|l| [l[0], l[1], l[2], l[3]]).collect()
    }

    fn mean_luminance(shown: &[[f32; 3]]) -> f32 {
        (shown.iter().map(|c| luminance(*c) as f64).sum::<f64>() / shown.len() as f64) as f32
    }

    const SPILLS: [(f32, f32); 4] = [(1.0, 1.0), (1.0, 0.55), (0.5, 1.0), (0.7, 0.5)];

    #[test]
    fn test_spill_leaves_even_light_alone() {
        const SIZE: usize = 32;
        let [r, g, b] = unit_luminance_color([255, 190, 130]);
        for tone in all_tones() {
            for (spill, spill_growth) in SPILLS {
                let tone = Tone { spill, spill_growth, ..tone };
                for i in -3..=6 {
                    let light = 2.0_f32.powi(i);
                    let light = [r * light, g * light, b * light, 0.0];
                    let alone = luminance(tone.apply(light));
                    for px in shown(&tone, &[light; SIZE * SIZE], SIZE) {
                        let px = luminance(px);
                        assert!((px - alone).abs() < 2e-3, "{px} instead of {alone} at {light:?}, {tone:?}");
                    }
                }
            }
        }
    }

    /// Stars of the same brightness at random places, with this much light per pixel.
    fn star_field(size: usize, flux: f32, mean: f32) -> Vec<[f32; 4]> {
        let optics = optics(StarGlow::Round, 1, 0.0, 1.0);
        let mut seed = 0x2545_F491_4F6C_DD1D_u64;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 40) as f32 / (1u64 << 24) as f32 * size as f32
        };
        let mut rows = vec![0.0; size * size * 4];
        let mut band = Band { rows: &mut rows, width: size, top: 0 };
        for _ in 0..(mean * (size * size) as f32 / flux).round() as usize {
            band.add_dot(&optics, &PointLight { x: random(), y: random(), flux, rgb: WHITE });
        }
        pixels(&rows)
    }

    #[test]
    fn test_spill_makes_no_light() {
        const SIZE: usize = 128;
        let sum = |light: &[[f32; 4]]| light.iter().map(|l| luminance([l[0], l[1], l[2]]) as f64).sum::<f64>();
        for flux in [0.5, 20.0, 1000.0] {
            for mean in [0.1, 0.5, 2.0, 8.0] {
                let light = star_field(SIZE, flux, mean);
                for (spill, spill_growth) in SPILLS {
                    let tone = Tone { spill, spill_growth, ..Tone::NATURAL };
                    let share = sum(&tone.spill_over(&light, [SIZE; 2], 1.0)) / sum(&light);
                    assert!(share < 1.002, "{share} times the light, stars of {flux}, mean {mean}, {tone:?}");
                }
            }
        }
    }

    #[test]
    fn test_stars_are_never_brighter_than_haze_with_the_same_light() {
        const SIZE: usize = 128;
        for flux in [0.1, 2.0, 50.0, 1000.0] {
            for mean in [0.05, 0.2, 0.7, 1.0, 1.4, 3.0, 8.0] {
                let light = star_field(SIZE, flux, mean);
                let sum: f64 = light.iter().map(|l| luminance([l[0], l[1], l[2]]) as f64).sum();
                let haze = [(sum / light.len() as f64) as f32; 4];
                for hard_whites in [0.0, 0.3, 1.0] {
                    // More contrast makes stars brighter than haze also without any spill.
                    let tone = Tone { hard_whites, ..Tone::SOFT };
                    let without: Vec<f32> = light.iter().map(|l| luminance(tone.apply(*l))).collect();
                    for (spill, spill_growth) in SPILLS {
                        let tone = Tone { spill, spill_growth, ..tone };
                        let of = format!("stars of {flux} with a mean light of {mean}, {tone:?}");
                        let shown = shown(&tone, &light, SIZE);
                        for (least, shown) in without.iter().zip(&shown) {
                            let now = luminance(*shown);
                            assert!(now > least - 2e-3, "{now} is darker than {least} without spill: {of}");
                        }
                        let (now, most) = (mean_luminance(&shown), luminance(tone.apply(haze)));
                        assert!(now < most + 2e-3, "{now} is brighter than {most} as haze: {of}");
                    }
                }
            }
        }
    }

    #[test]
    fn test_motion_streak_conserves_flux() {
        const SQRT_2PI: f32 = 2.50662827463;
        const INV_SQRT2: f32 = 0.707106781187;
        let erfc_pos = |x: f32| -> f32 {
            let t = 1.0 / (1.0 + 0.3275911 * x);
            let poly = ((((1.061405429 * t - 1.453152027) * t + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t;
            poly * (-x * x).exp()
        };
        let erf_diff = |a: f32, b: f32| -> f32 {
            if a >= 0.0 {
                erfc_pos(a) - erfc_pos(b)
            } else if b <= 0.0 {
                erfc_pos(-b) - erfc_pos(-a)
            } else {
                2.0 - erfc_pos(-a) - erfc_pos(b)
            }
        };
        let sigma = (DOT_SIGMA_PX * DOT_SIGMA_PX + 1.0 / 12.0).sqrt();
        let inv_s = 1.0 / sigma;
        let k = INV_SQRT2 * inv_s;
        for len in [0.0_f32, 0.25, 1.5, 8.0, 25.0] {
            for angle_deg in [0.0_f32, 17.0, 45.0, 73.0] {
                let rad = angle_deg.to_radians();
                let (dx, dy) = (rad.cos(), rad.sin());
                let (ax, ay) = (32.37_f32, 32.81_f32);
                let mut sum = 0.0_f64;
                for y in 0..80 {
                    for x in 0..80 {
                        let px = x as f32 + 0.5 - ax;
                        let py = y as f32 + 0.5 - ay;
                        let u = px * dx + py * dy;
                        let w = -px * dy + py * dx;
                        let gauss_w = (-0.5 * (w * inv_s) * (w * inv_s)).exp() * (inv_s / SQRT_2PI);
                        let along = if len < 1e-3 {
                            (-0.5 * (u * inv_s) * (u * inv_s)).exp() * (inv_s / SQRT_2PI)
                        } else {
                            erf_diff(-u * k, (len - u) * k).max(0.0) / (2.0 * len)
                        };
                        sum += (gauss_w * along) as f64;
                    }
                }
                assert!(
                    (sum - 1.0).abs() < 2e-3,
                    "streak flux {sum:.6} != 1 for len={len}, angle={angle_deg}"
                );
            }
        }
    }

    #[test]
    fn test_analytic_smeared_halo_matches_numerical_integral() {
        let analytic_halo = |u: f32, w: f32, len: f32, s: f32| -> f32 {
            let s2 = s * s;
            let a2 = s2 + w * w;
            if len < 1e-3 {
                let d2 = a2 + u * u;
                return (s2 * s) / (d2 * d2.sqrt());
            }
            let x0 = -u;
            let x1 = len - u;
            let r0 = (a2 + x0 * x0).sqrt();
            let r1 = (a2 + x1 * x1).sqrt();
            if x0 <= 0.0 && x1 >= 0.0 {
                (s2 * s) / (len * a2) * (x1 / r1 - x0 / r0)
            } else {
                (s2 * s * (x1 + x0).abs()) / (r0 * r1 * (x1.abs() * r0 + x0.abs() * r1)).max(1e-12)
            }
        };
        let s = 3.0_f32;
        for len in [0.0005_f32, 0.5, 4.0, 25.0, 120.0] {
            for u in [-200.0_f32, -5.0, 0.0, 0.25 * len, 0.5 * len, len, len + 5.0, len + 200.0] {
                for w in [0.0_f32, 1.5, 8.0, 40.0] {
                    let n = 400;
                    let num: f64 = (0..n)
                        .map(|k| {
                            let t = ((k as f64 + 0.5) / n as f64) * len as f64;
                            let dx = u as f64 - t;
                            let d2 = dx * dx + (w as f64) * (w as f64);
                            (1.0 + d2 / (s as f64 * s as f64)).powf(-1.5)
                        })
                        .sum::<f64>()
                        / n as f64;
                    let ana = analytic_halo(u, w, len, s) as f64;
                    let rel = (ana - num).abs() / num.max(1e-7);
                    assert!(
                        rel < 2e-3,
                        "analytic_halo mismatch len={len} u={u} w={w}: ana={ana:.6e} num={num:.6e} rel={rel:.4}"
                    );
                }
            }
        }
    }

    #[test]
    fn test_analytic_smeared_spike_matches_numerical_integral() {
        const INV_SQRT2: f32 = 0.707106781187;
        const SQRT_PI_2: f32 = 1.25331413732;
        let erfc_pos = |x: f32| -> f32 {
            let t = 1.0 / (1.0 + 0.3275911 * x);
            let poly = ((((1.061405429 * t - 1.453152027) * t + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t;
            poly * (-x * x).exp()
        };
        let erf_diff = |a: f32, b: f32| -> f32 {
            if a >= 0.0 { erfc_pos(a) - erfc_pos(b) }
            else if b <= 0.0 { erfc_pos(-b) - erfc_pos(-a) }
            else { 2.0 - erfc_pos(-a) - erfc_pos(b) }
        };
        let spike_cdf = |x: f32, s: f32| -> f32 {
            let ax = x.abs();
            let v = (s * ax) / (s + ax);
            if x >= 0.0 { v } else { -v }
        };
        let s = 2.5_f32;
        let radius = 40.0_f32;
        let edge = (1.0 + radius / s).powi(-2);
        let eval_ana = |u0: f32, v0: f32, m_par: f32, m_perp: f32| -> f32 {
            let (mut t_lo, mut t_hi) = (0.0_f32, 1.0_f32);
            if m_perp.abs() < 1e-4 {
                if v0.abs() > SPIKE_HALF_WIDTH_PX { return 0.0; }
            } else {
                let ta = (v0 - SPIKE_HALF_WIDTH_PX) / m_perp;
                let tb = (v0 + SPIKE_HALF_WIDTH_PX) / m_perp;
                t_lo = t_lo.max(ta.min(tb));
                t_hi = t_hi.min(ta.max(tb));
            }
            if m_par.abs() < 1e-4 {
                if u0.abs() > radius { return 0.0; }
            } else {
                let ta = (u0 - radius) / m_par;
                let tb = (u0 + radius) / m_par;
                t_lo = t_lo.max(ta.min(tb));
                t_hi = t_hi.min(ta.max(tb));
            }
            if t_lo >= t_hi { return 0.0; }
            let w_perp = if m_perp.abs() < 1e-3 {
                let vm = v0 - 0.5 * (t_lo + t_hi) * m_perp;
                (-0.5 * vm * vm / (SPIKE_SIGMA_PX * SPIKE_SIGMA_PX)).exp() * (t_hi - t_lo)
            } else {
                let k = INV_SQRT2 / SPIKE_SIGMA_PX;
                let va = v0 - t_lo * m_perp;
                let vb = v0 - t_hi * m_perp;
                (SQRT_PI_2 * SPIKE_SIGMA_PX / m_perp.abs()) * erf_diff(va.min(vb) * k, va.max(vb) * k).max(0.0)
            };
            let xa = u0 - t_lo * m_par;
            let xb = u0 - t_hi * m_par;
            let avg_long = if (xb - xa).abs() < 1e-3 {
                let xm = 0.5 * (xa + xb);
                let f = 1.0 / (1.0 + xm.abs() / s);
                (f * f - edge).max(0.0)
            } else {
                ((spike_cdf(xb, s) - spike_cdf(xa, s)) / (xb - xa) - edge).max(0.0)
            };
            w_perp * avg_long
        };
        // Exact match for pure perpendicular and pure parallel motion.
        for (m_par, m_perp) in [(0.0_f32, 20.0), (20.0, 0.0)] {
            for (u0, v0) in [(0.0_f32, 0.4), (5.0, 10.0), (12.0, 0.0)] {
                let n = 800;
                let num: f64 = (0..n)
                    .map(|k| {
                        let t = (k as f64 + 0.5) / n as f64;
                        let u = u0 as f64 - t * m_par as f64;
                        let v = v0 as f64 - t * m_perp as f64;
                        if u.abs() > radius as f64 || v.abs() > SPIKE_HALF_WIDTH_PX as f64 {
                            0.0
                        } else {
                            let f = 1.0 / (1.0 + u.abs() / s as f64);
                            (f * f - edge as f64).max(0.0)
                                * (-0.5 * v * v / (SPIKE_SIGMA_PX as f64).powi(2)).exp()
                        }
                    })
                    .sum::<f64>()
                    / n as f64;
                let ana = eval_ana(u0, v0, m_par, m_perp) as f64;
                assert!(
                    (ana - num).abs() <= num.max(1e-4) * 0.02 + 1e-4,
                    "spike mismatch m=({m_par},{m_perp}) uv=({u0},{v0}): ana={ana:.6} num={num:.6}"
                );
            }
        }
    }

    #[test]
    fn test_motion_blur_throttle() {
        let mut th = MotionBlurThrottle::default();
        // Inactive throttle (e.g. ?film or benchmark) never scales shutter.
        assert_eq!(th.effective_shutter(0.5, 0.0), 0.5);

        // Idle gap (was_moving == false) never throttles.
        th.record_frame(10.0, 0.0);
        assert_eq!(th.scale(0.0), 1.0);

        // Fast 60 FPS continuous motion stays at 1.0.
        th.note_motion(true);
        for _ in 0..20 {
            th.record_frame(1.0 / 60.0, 0.0);
        }
        assert_eq!(th.scale(0.0), 1.0);

        // Explicit 24 FPS limit running at 24 FPS stays at 1.0.
        for _ in 0..20 {
            th.record_frame(1.0 / 24.0, 24.0);
        }
        assert_eq!(th.scale(24.0), 1.0);

        // Single severe stall (> 150 ms) immediately skips blur.
        th.record_frame(0.30, 0.0);
        assert_eq!(th.scale(0.0), 0.0);

        // Sustained 10 FPS (100 ms frames) drops blur to 0 quickly.
        let mut slow = MotionBlurThrottle::default();
        slow.note_motion(true);
        for _ in 0..6 {
            slow.record_frame(0.10, 0.0);
        }
        assert_eq!(slow.scale(0.0), 0.0);

        // Recovering back to 60 FPS ramps blur smoothly back to 1.0.
        for _ in 0..40 {
            slow.record_frame(1.0 / 60.0, 0.0);
        }
        assert_eq!(slow.scale(0.0), 1.0);
    }
}
