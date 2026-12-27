//! How Realistic Night-Sky mode turns starlight into an image.
//!
//! 1. Exposure comes first: [`exposed_flux`] gives the light of a star after EV and the limiting
//!    magnitude, and nothing after it knows about either. A star one EV fainter at one EV more
//!    exposure is therefore the same dot, down to the last pixel.
//! 2. Every star is a dot as sharp as the pixel grid allows. All of its light goes there, so the
//!    brightness of dots stays proportional to flux.
//! 3. The [`StarGlow`] is added on top. It is the same for every star too, but so faint compared to
//!    the dot that only very bright stars show it. It starts wide enough not to look like blur.
//! 4. All light adds up linearly, and only the sum is compressed to what a screen can show.
//!
//! [`render`] does this on the CPU. [`crate::night_gpu`] does the same on the GPU, and `src/web/draw.wgsl` in a
//! browser. Every change here has to be made in both.
//!
//! Light is measured per square *point*, so a star looks equally bright at every render resolution.

use crate::eye_pattern::EyePattern;
use crate::gaia3d::Gaia3DSettings;
#[cfg(not(target_arch = "wasm32"))]
use rayon::prelude::*;
use std::f32::consts::PI;
use std::sync::Arc;

/// Apparent magnitude of a star with flux 1 at 0 EV.
pub const FLUX_ONE_MAG: f32 = 2.5;
/// Pixel value that is too dark to matter: about 1/255 in sRGB.
pub const INVISIBLE: f32 = 0.0004;

/// Dot size, as the standard deviation in pixels of the image. The light is integrated over each
/// pixel, so dots neither flicker nor change brightness as they move across the pixel grid.
const DOT_SIGMA_PX: f32 = 0.5;
/// The dot is drawn up to this many pixels from the one it is centered in.
pub const DOT_REACH: usize = 4;
/// Pixels across that square.
pub const DOT_KERNEL: usize = 2 * DOT_REACH + 1;
pub const SUBPIXELS: usize = 64;

pub const MAX_HALO_POINTS: f32 = 200.0;
pub const MAX_SPIKE_POINTS: f32 = 600.0;
pub const SPIKE_SIGMA_PX: f32 = 0.6;
/// Spikes are drawn up to this far from their line.
pub const SPIKE_HALF_WIDTH_PX: f32 = 3.0 * SPIKE_SIGMA_PX;

/// Faint natural glow of the night sky.
pub const SKY: [f32; 3] = [0.00055, 0.00085, 0.00210];
/// Luminance from which on colors are seen in full.
pub const FULL_COLOR_LUM: f32 = 0.045;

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
    /// Light in the halo, relative to the dot.
    share: f32,
    /// Where the falloff starts, in points.
    scale: f32,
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
        match self {
            Self::Eye => "Eye",
            Self::Round => "Round",
            Self::Hubble => "Hubble",
            Self::Webb => "Webb",
        }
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
            (Halo { share: 0.03, scale: 3.0 }, Some(Spikes { share, scale: 2.5, lines }))
        };
        match self {
            Self::Eye | Self::Round => (Halo { share: 0.08, scale: 3.0 }, None),
            Self::Hubble => telescope(0.05, CROSS),
            Self::Webb => telescope(0.06, HEXAGON),
        }
    }
}

/// Light of a star on the image, with exposure and limiting magnitude applied.
pub fn exposed_flux(app_mag: f32, settings: &Gaia3DSettings) -> f32 {
    // Stars fade out around the limiting magnitude. What is in memory beyond it depends on where the
    // user has been before, so it must not show.
    let t = (settings.faintest_night_mag() - app_mag).clamp(0.0, 1.0);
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

/// A halo or one line of spikes, for drawing on the GPU: center `x, y` in pixels, then the direction of
/// the line as `cos, sin` or zeros for a halo, the radius in pixels, the falloff at that radius, and the
/// linear color at the center.
pub type GlowQuad = [f32; 9];

pub struct SpikeLine {
    pub cos: f32,
    pub sin: f32,
    /// Pixel value at the center for a flux of 1.
    pub peak: f32,
}

/// Everything about drawing a star that is the same for all of them.
pub struct Optics {
    pub px_per_point: f32,
    /// Share of the light in the pixels around the central one, by subpixel position.
    pub dot: Vec<[f32; DOT_KERNEL]>,
    /// Largest entry of `dot` at each distance from the central pixel.
    pub dot_max: [f32; DOT_REACH + 1],
    /// Pixel value at the center of the halo for a flux of 1.
    pub halo_peak: f32,
    pub halo_scale_px: f32,
    /// How the light of the halo is spread around the star, if not evenly.
    pub eye: Option<Arc<EyePattern>>,
    /// The most that `eye` adds to the light anywhere, and at the brightest place of the halo.
    pub eye_max: f32,
    pub eye_brightest: f32,
    pub spike_lines: Vec<SpikeLine>,
    pub spike_scale_px: f32,
}

impl Optics {
    /// `eye_seed` chooses the eye for [`StarGlow::Eye`].
    pub fn new(glow: StarGlow, eye_seed: u32, strength: f32, px_per_point: f32) -> Self {
        let dot: Vec<[f32; DOT_KERNEL]> = (0..SUBPIXELS)
            .map(|sub| {
                let center = (sub as f64 + 0.5) / SUBPIXELS as f64;
                let below = |edge: f64| normal_cdf((edge - center) / DOT_SIGMA_PX as f64);
                std::array::from_fn(|i| {
                    let left = i as f64 - DOT_REACH as f64;
                    (below(left + 1.0) - below(left)) as f32
                })
            })
            .collect();
        let dot_max = std::array::from_fn(|d| {
            dot.iter().map(|k| k[DOT_REACH - d].max(k[DOT_REACH + d])).fold(0.0, f32::max)
        });

        let (halo, spikes) = glow.parts();
        let strength = strength.clamp(0.0, 2.5);
        let per_px = px_per_point * px_per_point;
        let halo_scale_px = halo.scale * px_per_point;
        // The integral of (1 + r²/s²)^-1.5 over the plane is 2πs².
        let halo_peak = per_px * strength * halo.share / (2.0 * PI * halo_scale_px.powi(2));
        let eye = (glow == StarGlow::Eye).then(|| EyePattern::of(eye_seed));
        let eye_max = eye.as_ref().map_or(1.0, |eye| eye.max);
        let eye_brightest = eye.as_ref().map_or(1.0, |eye| {
            eye.brightest(|r| (1.0 + (r / halo.scale).powi(2)).powf(-1.5))
        });
        let mut spike_scale_px = 1.0;
        let mut spike_lines = Vec::new();
        if let Some(spikes) = spikes {
            spike_scale_px = spikes.scale * px_per_point;
            let total: f32 = spikes.lines.iter().map(|(_, weight)| weight).sum();
            // The integral of (1 + |r|/s)^-2 along the line is 2s.
            let area = 2.0 * spike_scale_px * SPIKE_SIGMA_PX * (2.0 * PI).sqrt();
            for &(degrees, weight) in spikes.lines {
                let (sin, cos) = degrees.to_radians().sin_cos();
                let peak = per_px * strength * spikes.share * weight / total / area;
                spike_lines.push(SpikeLine { cos, sin, peak });
            }
        }
        Self {
            px_per_point,
            dot,
            dot_max,
            halo_peak,
            halo_scale_px,
            eye,
            eye_max,
            eye_brightest,
            spike_lines,
            spike_scale_px,
        }
    }

    /// Smallest flux with a visible glow.
    fn glow_flux(&self) -> f32 {
        let peak = self.spike_lines.iter().map(|l| l.peak).fold(self.halo_peak * self.eye_brightest, f32::max);
        INVISIBLE / peak.max(1e-12)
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
        let above = flux * self.halo_peak / INVISIBLE;
        if above * self.eye_brightest <= 1.0 {
            return 0.0;
        }
        // Up to the end of the longest ray.
        let above = above * self.eye_max;
        let radius = self.halo_scale_px * (above.powf(2.0 / 3.0) - 1.0).max(0.0).sqrt();
        radius.min(MAX_HALO_POINTS * self.px_per_point)
    }

    fn spike_radius_px(&self, line: &SpikeLine, flux: f32) -> f32 {
        let radius = self.spike_scale_px * ((flux * line.peak / INVISIBLE).sqrt() - 1.0).max(0.0);
        radius.min(MAX_SPIKE_POINTS * self.px_per_point)
    }

    /// How far from the star its glow is visible, 0 for most stars.
    pub fn glow_radius_px(&self, flux: f32) -> f32 {
        let spikes = self.spike_lines.iter().map(|l| self.spike_radius_px(l, flux));
        spikes.fold(self.halo_radius_px(flux), f32::max)
    }

    /// Everything that [`render`] draws of a star apart from its dot.
    pub fn glow_quads<'a>(&'a self, star: &'a PointLight) -> impl Iterator<Item = GlowQuad> + 'a {
        let quad = |cos, sin, radius: f32, edge, peak: f32| -> Option<GlowQuad> {
            let [r, g, b] = star.rgb.map(|c| c * star.flux * peak);
            (radius > 0.0).then_some([star.x, star.y, cos, sin, radius, edge, r, g, b])
        };
        let radius = self.halo_radius_px(star.flux);
        let edge = self.eye_max * (1.0 + (radius / self.halo_scale_px).powi(2)).powf(-1.5);
        let halo = quad(0.0, 0.0, radius, edge, self.halo_peak);
        let spikes = self.spike_lines.iter().filter_map(move |line| {
            let radius = self.spike_radius_px(line, star.flux);
            let edge = (1.0 + radius / self.spike_scale_px).powi(-2);
            quad(line.cos, line.sin, radius, edge, line.peak)
        });
        halo.into_iter().chain(spikes)
    }

    /// Pixels to draw on each side of the central one.
    fn dot_reach(&self, light: f32) -> usize {
        (1..DOT_REACH).find(|&d| light * self.dot_max[d + 1] < INVISIBLE).unwrap_or(DOT_REACH)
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
        (self.rows.len() / (3 * self.width)) as isize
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
        rgb: [f32; 3],
        value: impl Fn(f32) -> f32,
    ) {
        let first = from.floor().max(0.0) as usize;
        let last = to.floor().min(self.width as f32 - 1.0);
        if last < first as f32 {
            return;
        }
        let row = (y - self.top) as usize * self.width;
        let pixels = &mut self.rows[3 * (row + first)..3 * (row + last as usize + 1)];
        for (x, px) in (first..).zip(pixels.chunks_exact_mut(3)) {
            let v = value(x as f32 + 0.5);
            px[0] += rgb[0] * v;
            px[1] += rgb[1] * v;
            px[2] += rgb[2] * v;
        }
    }

    fn add_dot(&mut self, optics: &Optics, star: &PointLight) {
        let light = star.flux * optics.px_per_point * optics.px_per_point;
        let reach = optics.dot_reach(light) as isize;
        let (cx, cy) = (star.x.floor(), star.y.floor());
        let shares = |v: f32| &optics.dot[((v * SUBPIXELS as f32) as usize).min(SUBPIXELS - 1)];
        let (across, down) = (shares(star.x - cx), shares(star.y - cy));
        let (cx, cy) = (cx as isize, cy as isize);
        let columns = (cx - reach).max(0)..(cx + reach + 1).min(self.width as isize);
        for y in self.clip_rows(cy - reach, cy + reach) {
            let light = light * down[(y - cy + DOT_REACH as isize) as usize];
            let row = (y - self.top) * self.width as isize;
            for x in columns.clone() {
                let v = light * across[(x - cx + DOT_REACH as isize) as usize];
                let at = 3 * (row + x) as usize;
                for (px, c) in self.rows[at..at + 3].iter_mut().zip(star.rgb) {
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
        let edge = optics.eye_max * falloff(radius * radius);
        let around = |dx: f32, dy: f32| match &optics.eye {
            Some(eye) => eye.at(dx / optics.px_per_point, dy / optics.px_per_point),
            None => 1.0,
        };
        let (from, to) = ((star.y - radius).floor() as isize, (star.y + radius).floor() as isize);
        for y in self.clip_rows(from, to) {
            let dy = y as f32 + 0.5 - star.y;
            let dy2 = dy * dy;
            let half = (radius * radius - dy2).max(0.0).sqrt();
            self.add(y, (star.x - half, star.x + half), star.rgb, |x| {
                let dx = x - star.x;
                (falloff(dx * dx + dy2) * around(dx, dy) - edge).max(0.0)
            });
        }
    }

    fn add_spikes(&mut self, optics: &Optics, star: &PointLight) {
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
                self.add(y, (x0, x1), star.rgb, |x| {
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
#[cfg(not(target_arch = "wasm32"))]
pub fn render(
    stars: &[PointLight],
    [width, height]: [usize; 2],
    optics: &Optics,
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
    let reach = DOT_REACH as f32;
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

    let tone = ToneMap::new();
    let mut image = vec![egui::Color32::BLACK; width * height];
    image.par_chunks_mut(BAND_ROWS * width).zip(dots).zip(glows).enumerate().for_each_init(
        || vec![0.0_f32; BAND_ROWS * width * 3],
        |light, (band, ((out, dots), glows))| {
            let rows = &mut light[..out.len() * 3];
            rows.fill(0.0);
            let top = (band * BAND_ROWS) as isize;
            let mut band = Band { rows, width, top };
            for i in dots {
                band.add_dot(optics, &stars[i as usize]);
            }
            for i in glows {
                band.add_halo(optics, &stars[i as usize]);
                band.add_spikes(optics, &stars[i as usize]);
            }
            for (px, rgb) in out.iter_mut().zip(band.rows.chunks_exact(3)) {
                *px = tone.map([rgb[0], rgb[1], rgb[2]]);
            }
        },
    );
    image
}

/// Turns linear light into screen colors the way eyes adapted to the dark see it.
struct ToneMap {
    /// sRGB of the compressed value, by its square root.
    srgb: Vec<u8>,
    empty: egui::Color32,
}

impl ToneMap {
    const STEPS: usize = 4096;

    fn new() -> Self {
        let srgb = (0..=Self::STEPS)
            .map(|i| linear_to_srgb((i as f32 / Self::STEPS as f32).powi(2)))
            .collect();
        let mut tone = Self { srgb, empty: egui::Color32::BLACK };
        tone.empty = tone.compress(SKY);
        tone
    }

    /// Naka-Rushton retinal compression `c / (1 + c)` per channel. It keeps the hue of dim light and
    /// lets very bright cores turn white.
    fn compress(&self, rgb: [f32; 3]) -> egui::Color32 {
        let [r, g, b] = rgb.map(|c| {
            let root = (c / (1.0 + c)).sqrt();
            self.srgb[(root * Self::STEPS as f32 + 0.5) as usize]
        });
        egui::Color32::from_rgb(r, g, b)
    }

    #[inline]
    fn map(&self, [r, g, b]: [f32; 3]) -> egui::Color32 {
        let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        if lum <= 0.0 {
            return self.empty;
        }
        // Dim light is seen by the color-blind rods of the eye (Ferwerda 1996).
        let color = if lum < FULL_COLOR_LUM {
            (lum / FULL_COLOR_LUM).powf(0.65) * 0.75 + 0.25
        } else {
            1.0
        };
        let [sky_r, sky_g, sky_b] = SKY;
        self.compress([
            (lum + (r - lum) * color).max(0.0) + sky_r,
            (lum + (g - lum) * color).max(0.0) + sky_g,
            (lum + (b - lum) * color).max(0.0) + sky_b,
        ])
    }
}

/// IEC 61966-2-1 transfer function.
fn linear_to_srgb(v: f32) -> u8 {
    let s = if v <= 0.0031308 { 12.92 * v } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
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

    /// All light in the image before tone mapping.
    fn light(stars: &[PointLight], size: usize, optics: &Optics) -> Vec<f32> {
        let mut rows = vec![0.0; size * size * 3];
        let mut band = Band { rows: &mut rows, width: size, top: 0 };
        for star in stars {
            band.add_dot(optics, star);
            band.add_halo(optics, star);
            band.add_spikes(optics, star);
        }
        rows.chunks_exact(3).map(|px| px[0]).collect()
    }

    #[test]
    fn test_exposure_only_shifts_magnitudes() {
        // Stars from super-bright to the limit, exposed by 6 EV or brighter by as much themselves.
        let shift = 2.5 * 2.0_f32.log10() * 6.0;
        for glow in StarGlow::ALL {
            let optics = Optics::new(glow, 1, 1.0, 1.5);
            let image = |ev: f32, fainter: f32| {
                let stars: Vec<PointLight> = (0..60)
                    .map(|i| PointLight {
                        x: 20.3 + 37.7 * (i % 10) as f32,
                        y: 25.8 + 61.1 * (i / 10) as f32,
                        flux: exposed_flux(-1.5 + 0.14 * i as f32 + fainter, &settings(ev)),
                        rgb: unit_luminance_color([255, 200, 150]),
                    })
                    .collect();
                render(&stars, [400, 360], &optics)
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
                let s = Gaia3DSettings { night_mag_limit, ..settings(ev) };
                assert_eq!(exposed_flux(s.faintest_night_mag(), &s), 0.0);
                assert!(exposed_flux(s.limiting_mag(), &s) > 0.0);
            }
        }
    }

    #[test]
    fn test_exposure_only_multiplies_light_at_a_fixed_limit() {
        let fixed = |ev| Gaia3DSettings { night_mag_limit: Some(13.0), ..settings(ev) };
        for mag in [-1.0, 6.5, 9.0, 12.9, 13.2, 13.6] {
            let (dark, bright) = (exposed_flux(mag, &fixed(1.0)), exposed_flux(mag, &fixed(4.0)));
            assert!((bright - 8.0 * dark).abs() <= 1e-5 * bright, "magnitude {}", mag);
        }
    }

    #[test]
    fn test_dot_keeps_its_light_at_every_position_and_resolution() {
        for px_per_point in [0.5, 1.0, 1.5, 2.0] {
            let optics = Optics::new(StarGlow::Eye, 1, 0.0, px_per_point);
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
            let optics = Optics::new(glow, 1, 1.0, 1.0);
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
            for r in DOT_REACH + 1..row.len() - 1 {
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
            light(&[star], 301, &Optics::new(glow, seed, 1.0, 1.0))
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
        let optics = Optics::new(StarGlow::Webb, 1, 1.0, 1.5);
        let image = |y: f32| {
            render(&[PointLight { x: 40.2, y, flux: 200.0, rgb: WHITE }], [80, 160], &optics)
        };
        let (a, b) = (image(63.7), image(79.7));
        assert_eq!(a[80 * 30..80 * 100], b[80 * 46..80 * 116]);
    }
}
