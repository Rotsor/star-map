//! OpenGL side of Realistic Night-Sky mode: does what [`crate::night_sky::render_with`] does on the CPU.
//!
//! 1. [`crate::star_vram`] adds one point per star to a float image, using [`NightGpu::start_dots`].
//! 2. [`NightGpu::add_glows`] adds the halos and spikes of the few stars that are bright enough.
//!    [`NightGpu::set_haze`] has the light of all other stars, which the steps below add.
//! 3. [`NightGpu::spill_over`] spreads light that is too bright for its pixel, if the user wants that.
//! 4. [`NightGpu::show`] compresses the sum to screen colors.
//!
//! If the light spills over labels and menus too, these have to be there first: they cover some of the
//! light, and what is left spreads over everything. So after step 2, [`NightGpu::start_interface`] makes
//! egui draw all that follows to an image, and steps 3 and 4 come last, when that is done.
//!
//! The first row of the float image is the top one, so all pixel positions are the same as on the CPU.
//! `--verify-gpu-stars` compares the results.

use crate::eye_pattern::{self, EyePattern};
use crate::haze::desktop::HazeImage;
use crate::night_sky::{
    spill_weights, GlowQuad, Optics, Tone, CONTRAST_PIVOT, DOT_PEAK, FADE_POWER, FULL_COLOR_LUM, MAX_HALO_POINTS,
    MAX_SPIKE_POINTS, MAX_SPILL, MIN_ROOM, SKY, SPIKE_HALF_WIDTH_PX, SPIKE_SIGMA_PX, SPILL_FINEST,
    SPILL_LEVELS, SPILL_SMOOTH, SUBPIXELS,
};
use crate::star_gpu::link_program;
use crate::star_vram::{check_errors, STAR_GLSL};
use anyhow::{anyhow, Result};
use eframe::glow::{self, HasContext as _};

/// Half floats: about 53 MB near 4K. Each addition rounds to about 1/2048 of the sum, which does not show,
/// and [`SHOW_FRAGMENT_SHADER`] takes care of overflows next to a star. `RGBA32F` looks the same.
const LIGHT_FORMAT: u32 = glow::RGBA16F;
/// Labels and menus, with colors as on the screen. Alpha is how much of the sky they cover.
const INTERFACE_FORMAT: u32 = glow::RGBA8;

/// A bright-star halo or spike with a screen-space motion vector (`p1 - p0`), so the fragment shader
/// samples it along the shutter streak using a single instanced quad per glow.
pub type MotionGlowQuad = [f32; 12];

/// Where the image of the night sky is on screen, for both ways of drawing it.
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

const DOT_VERTEX_SHADER: &str = r#"
uniform float u_faintest_mag;
uniform float u_fade_steepness;
uniform float u_flux_one_mag;
uniform float u_exposure_ev;
uniform float u_invisible;
uniform highp sampler2D u_dot;
uniform int u_dot_reach;
uniform float u_halo_peak;
uniform float u_halo_scale_px;
uniform float u_max_halo_px;
uniform float u_eye_max;
uniform float u_hidden_radius2;
uniform float u_spike_scale_px;
uniform float u_max_spike_px;
uniform int u_num_spikes;
// Light at the center and share of the star's light
uniform vec2 u_spikes[4];
uniform bool u_star_colors;
flat out vec4 v_light;
flat out ivec2 v_center;
flat out ivec2 v_subpixel;

// Optics::halo_radius_px()
float halo_radius(float flux) {
    float above = flux * u_halo_peak * u_eye_max / u_invisible;
    float radius2 = u_halo_scale_px * u_halo_scale_px * (pow(above, 2.0 / 3.0) - 1.0);
    return min(sqrt(max(radius2 - u_hidden_radius2, 0.0)), u_max_halo_px);
}

// Optics::glow_share()
float glow_share(float flux) {
    float scale = u_halo_scale_px / u_px_per_point;
    float r = halo_radius(flux) / u_halo_scale_px;
    float t = 1.0 / sqrt(1.0 + r * r);
    float share = u_halo_peak * 6.28318530718 * scale * scale * (1.0 - 1.5 * t + 0.5 * t * t * t);
    for (int i = 0; i < u_num_spikes; i++) {
        float radius = u_spike_scale_px * max(sqrt(flux * u_spikes[i].x / u_invisible) - 1.0, 0.0);
        radius = min(radius, u_max_spike_px);
        float part = radius / (radius + u_spike_scale_px);
        share += u_spikes[i].y * part * part;
    }
    return share;
}

float color_vision(float lum) {
    return lum < FULL_COLOR_LUM ? pow(lum / FULL_COLOR_LUM, 0.65) * 0.75 + 0.25 : 1.0;
}

void main() {
    // Outside the clip volume, for every star that is not drawn.
    gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
    gl_PointSize = 1.0;
    v_light = vec4(0.0);
    v_center = ivec2(0);
    v_subpixel = ivec2(0);

    vec3 rel;
    float depth;
    float app_mag;
    if (!star_in_front(rel, depth, app_mag) || app_mag >= u_faintest_mag) return;

    // exposed_flux()
    float t = clamp((u_faintest_mag - app_mag) * u_fade_steepness, 0.0, 1.0);
    float fade = t * t * (3.0 - 2.0 * t);
    float flux = fade * exp2(-0.4 * 3.32192809489 * (app_mag - u_flux_one_mag) + u_exposure_ev);
    // What the glow leaves, per pixel instead of per square point.
    float light = flux * u_px_per_point * u_px_per_point * (1.0 - glow_share(flux));
    // unit_luminance_color()
    vec3 rgb = linear_from_srgb(a_rgb_streamed.rgb);
    rgb /= max(dot(rgb, vec3(0.2126, 0.7152, 0.0722)), 1e-5);

    // Dot::reach()
    int reach = (u_dot_reach + 3) / 4;
    while (reach < u_dot_reach
        && light * texelFetch(u_dot, ivec2(reach + 1, 2 * SUBPIXELS), 0).r >= u_invisible) reach++;

    vec2 px = u_center_px + vec2(dot(rel, u_right), -dot(rel, u_up)) * (u_focal_px / depth);
    vec2 corner = floor(px);
    v_center = ivec2(corner);
    v_subpixel = min(ivec2((px - corner) * float(SUBPIXELS)), ivec2(SUBPIXELS - 1));
    // Dot::shares()
    light *= texelFetch(u_dot, ivec2(reach, SUBPIXELS + v_subpixel.x), 0).r
        * texelFetch(u_dot, ivec2(reach, SUBPIXELS + v_subpixel.y), 0).r;
    v_light = light * vec4(rgb, u_star_colors ? color_vision(flux * DOT_PEAK) : 0.0);
    // Around the middle of the central pixel, the point covers whole pixels.
    gl_Position = vec4(2.0 * (corner + 0.5 + u_margin_px) / u_viewport_px - 1.0, 0.0, 1.0);
    gl_PointSize = float(2 * reach + 1);
}
"#;

const DOT_FRAGMENT_SHADER: &str = r#"
uniform highp sampler2D u_dot;
uniform highp int u_dot_reach;
flat in vec4 v_light;
flat in ivec2 v_center;
flat in ivec2 v_subpixel;
out vec4 f_color;
void main() {
    ivec2 at = clamp(ivec2(gl_FragCoord.xy) - v_center + u_dot_reach, ivec2(0), ivec2(2 * u_dot_reach));
    float across = texelFetch(u_dot, ivec2(at.x, v_subpixel.x), 0).r;
    float down = texelFetch(u_dot, ivec2(at.y, v_subpixel.y), 0).r;
    f_color = v_light * across * down;
}
"#;

const STREAK_VERTEX_SHADER: &str = r#"
uniform float u_faintest_mag;
uniform float u_fade_steepness;
uniform float u_flux_one_mag;
uniform float u_exposure_ev;
uniform float u_invisible;
uniform int u_dot_reach;
uniform float u_halo_peak;
uniform float u_halo_scale_px;
uniform float u_max_halo_px;
uniform float u_eye_max;
uniform float u_hidden_radius2;
uniform float u_spike_scale_px;
uniform float u_max_spike_px;
uniform int u_num_spikes;
uniform vec2 u_spikes[4];
uniform bool u_star_colors;

uniform vec3 u_prev_eye_hi;
uniform vec3 u_prev_eye_lo;
uniform vec3 u_prev_right;
uniform vec3 u_prev_up;
uniform vec3 u_prev_forward;
uniform float u_prev_focal_px;
uniform vec2 u_prev_center_px;
uniform float u_shutter;
uniform float u_sigma_eff;

flat out vec4 v_light;
flat out vec2 v_a;
flat out vec2 v_dir;
flat out float v_len;

const float SQRT_2PI = 2.50662827463;

float halo_radius(float flux) {
    float above = flux * u_halo_peak * u_eye_max / u_invisible;
    float radius2 = u_halo_scale_px * u_halo_scale_px * (pow(above, 2.0 / 3.0) - 1.0);
    return min(sqrt(max(radius2 - u_hidden_radius2, 0.0)), u_max_halo_px);
}

float glow_share(float flux) {
    float scale = u_halo_scale_px / u_px_per_point;
    float r = halo_radius(flux) / u_halo_scale_px;
    float t = 1.0 / sqrt(1.0 + r * r);
    float share = u_halo_peak * 6.28318530718 * scale * scale * (1.0 - 1.5 * t + 0.5 * t * t * t);
    for (int i = 0; i < u_num_spikes; i++) {
        float radius = u_spike_scale_px * max(sqrt(flux * u_spikes[i].x / u_invisible) - 1.0, 0.0);
        radius = min(radius, u_max_spike_px);
        float part = radius / (radius + u_spike_scale_px);
        share += u_spikes[i].y * part * part;
    }
    return share;
}

float color_vision(float lum) {
    return lum < FULL_COLOR_LUM ? pow(lum / FULL_COLOR_LUM, 0.65) * 0.75 + 0.25 : 1.0;
}

// Clip a 2D segment a->b to the axis-aligned box [lo, hi], returning parameter range [t0, t1].
bool clip_segment(vec2 a, vec2 b, vec2 lo, vec2 hi, out float t0, out float t1) {
    vec2 d = b - a;
    t0 = 0.0;
    t1 = 1.0;
    for (int axis = 0; axis < 2; axis++) {
        float da = axis == 0 ? d.x : d.y;
        float aa = axis == 0 ? a.x : a.y;
        float mn = axis == 0 ? lo.x : lo.y;
        float mx = axis == 0 ? hi.x : hi.y;
        if (abs(da) < 1e-6) {
            if (aa < mn || aa > mx) return false;
        } else {
            float inv = 1.0 / da;
            float s0 = (mn - aa) * inv;
            float s1 = (mx - aa) * inv;
            if (s0 > s1) { float tmp = s0; s0 = s1; s1 = tmp; }
            t0 = max(t0, s0);
            t1 = min(t1, s1);
            if (t0 > t1) return false;
        }
    }
    return true;
}

void main() {
    gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
    v_light = vec4(0.0);
    v_a = vec2(0.0);
    v_dir = vec2(1.0, 0.0);
    v_len = 0.0;

    vec3 pos = a_pos_mag.xyz;
    float dist = length(pos);
    vec3 from_pivot = pos - u_focus.xyz;
    if (dist < u_dist_range.x || dist > u_dist_range.y
        || a_plx_rel_err * 100.0 > u_max_plx_rel_err_pct
        || dot(from_pivot, from_pivot) > u_focus.w) return;

    vec3 j = a_jitter * u_jitter_scale;
    vec3 rel1 = (pos - u_eye_hi) - u_eye_lo + j;
    vec3 rel0 = (pos - u_prev_eye_hi) - u_prev_eye_lo + j;
    vec3 c1 = vec3(dot(rel1, u_right), -dot(rel1, u_up), dot(rel1, u_forward));
    vec3 c0_full = vec3(dot(rel0, u_prev_right), -dot(rel0, u_prev_up), dot(rel0, u_prev_forward));
    vec3 c0 = mix(c1, c0_full, u_shutter);
    if (c1.z <= 0.05 && c0.z <= 0.05) return;

    float keep = 1.0;
    if (c0.z <= 0.05) {
        float t = (0.05 - c0.z) / max(c1.z - c0.z, 1e-6);
        c0 = mix(c0, c1, t);
        keep = 1.0 - t;
    } else if (c1.z <= 0.05) {
        float t = (0.05 - c1.z) / max(c0.z - c1.z, 1e-6);
        c1 = mix(c1, c0, t);
        keep = 1.0 - t;
    }

    vec3 rel_mid = mix(rel1, rel0, 0.5 * u_shutter);
    float app_mag = a_pos_mag.w + 5.0 * 0.30102999566 * log2(max(length(rel_mid), 0.05)) - 5.0;
    if (app_mag >= u_faintest_mag) return;

    float t_fade = clamp((u_faintest_mag - app_mag) * u_fade_steepness, 0.0, 1.0);
    float fade = t_fade * t_fade * (3.0 - 2.0 * t_fade);
    float flux = fade * exp2(-0.4 * 3.32192809489 * (app_mag - u_flux_one_mag) + u_exposure_ev);
    float light = flux * keep * u_px_per_point * u_px_per_point * (1.0 - glow_share(flux));
    if (light <= 0.0) return;

    vec2 center0 = mix(u_center_px, u_prev_center_px, u_shutter);
    float focal0 = mix(u_focal_px, u_prev_focal_px, u_shutter);
    vec2 p0 = center0 + c0.xy * (focal0 / c0.z);
    vec2 p1 = u_center_px + c1.xy * (u_focal_px / c1.z);

    vec2 delta = p1 - p0;
    float len = length(delta);
    vec2 dir = len > 1e-4 ? delta / len : vec2(1.0, 0.0);

    float sigma = u_sigma_eff;
    float eff_len = max(len, SQRT_2PI * sigma);
    float peak = light / (SQRT_2PI * sigma * eff_len);
    float pad = 2.0 * sigma + 1.0;
    if (peak > u_invisible) {
        pad = max(pad, sigma * sqrt(2.0 * log(peak / u_invisible)) + 1.0);
    }
    pad = min(pad, float(u_dot_reach) + 2.0);

    float ct0 = 0.0;
    float ct1 = 1.0;
    if (len > 1e-4) {
        if (!clip_segment(p0, p1, vec2(-pad), u_viewport_px + vec2(pad), ct0, ct1)) return;
    } else {
        if (any(lessThan(p0, vec2(-pad))) || any(greaterThan(p0, u_viewport_px + vec2(pad)))) return;
    }
    vec2 q0 = mix(p0, p1, ct0);
    vec2 q1 = mix(p0, p1, ct1);

    vec3 rgb = linear_from_srgb(a_rgb_streamed.rgb);
    rgb /= max(dot(rgb, vec3(0.2126, 0.7152, 0.0722)), 1e-5);
    v_light = light * vec4(rgb, u_star_colors ? color_vision(flux * DOT_PEAK) : 0.0);
    v_a = p0;
    v_dir = dir;
    v_len = len;

    vec2 corner = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1)) * 2.0 - 1.0;
    vec2 perp = vec2(-dir.y, dir.x);
    vec2 px = mix(q0, q1, corner.x * 0.5 + 0.5) + dir * (corner.x * pad) + perp * (corner.y * pad);
    gl_Position = vec4(2.0 * px / u_viewport_px - 1.0, 0.0, 1.0);
}
"#;

const STREAK_FRAGMENT_SHADER: &str = r#"
uniform float u_sigma_eff;
flat in vec4 v_light;
flat in vec2 v_a;
flat in vec2 v_dir;
flat in float v_len;
out vec4 f_color;

const float SQRT_2PI = 2.50662827463;
const float INV_SQRT2 = 0.707106781187;

// Abramowitz & Stegun 7.1.26 approximation for erfc(x), x >= 0 (max error 1.5e-7).
float erfc_pos(float x) {
    float t = 1.0 / (1.0 + 0.3275911 * x);
    float poly = ((((1.061405429 * t - 1.453152027) * t + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t;
    return poly * exp(-x * x);
}

// Cancellation-free erf(b) - erf(a) for a <= b.
float erf_diff(float a, float b) {
    if (a >= 0.0) {
        return erfc_pos(a) - erfc_pos(b);
    } else if (b <= 0.0) {
        return erfc_pos(-b) - erfc_pos(-a);
    } else {
        return 2.0 - erfc_pos(-a) - erfc_pos(b);
    }
}

void main() {
    vec2 d = gl_FragCoord.xy - v_a;
    float u = dot(d, v_dir);
    float w = dot(d, vec2(-v_dir.y, v_dir.x));
    float inv_s = 1.0 / u_sigma_eff;
    float gauss_w = exp(-0.5 * (w * inv_s) * (w * inv_s)) * (inv_s / SQRT_2PI);
    float along;
    if (v_len < 1e-3) {
        along = exp(-0.5 * (u * inv_s) * (u * inv_s)) * (inv_s / SQRT_2PI);
    } else {
        float k = INV_SQRT2 * inv_s;
        along = max(erf_diff(-u * k, (v_len - u) * k), 0.0) / (2.0 * v_len);
    }
    f_color = v_light * (gauss_w * along);
}
"#;

const GLOW_VERTEX_SHADER: &str = r#"
layout(location = 0) in vec4 a_center_direction;
layout(location = 1) in vec2 a_radius_edge;
layout(location = 2) in vec4 a_light;
uniform vec2 u_size_px;
flat out vec2 v_center;
flat out vec2 v_direction;
flat out float v_radius;
flat out float v_edge;
flat out vec4 v_light;
void main() {
    v_center = a_center_direction.xy;
    v_direction = a_center_direction.zw;
    v_radius = a_radius_edge.x;
    v_edge = a_radius_edge.y;
    v_light = a_light;
    vec2 corner = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1)) * 2.0 - 1.0;
    vec2 offset = corner * (v_radius + 1.0);
    if (v_direction != vec2(0.0)) {
        // Long and thin. The fragment shader decides on the exact pixels.
        float along = corner.x * (v_radius + SPIKE_HALF_WIDTH + 1.0);
        float off = corner.y * (SPIKE_HALF_WIDTH + 1.0);
        offset = along * vec2(v_direction.x, -v_direction.y) + off * v_direction.yx;
    }
    gl_Position = vec4(2.0 * (v_center + offset) / u_size_px - 1.0, 0.0, 1.0);
}
"#;

const GLOW_FRAGMENT_SHADER: &str = r#"
uniform float u_halo_scale_px;
uniform float u_spike_scale_px;
uniform float u_px_per_point;
uniform bool u_has_eye;
uniform highp sampler2D u_eye;
flat in vec2 v_center;
flat in vec2 v_direction;
flat in float v_radius;
flat in float v_edge;
flat in vec4 v_light;
out vec4 f_color;
// EyePattern::at()
float eye_pattern(vec2 offset) {
    float r = length(offset);
    if (r < 1e-3) return 1.0;
    float row = min(log(1.0 + r / EYE_ROW_SCALE) * EYE_ROW_STEP, float(EYE_RADII - 1));
    float column = (atan(offset.y, offset.x) / 6.28318530718 + 1.0) * float(EYE_ANGLES);
    ivec2 at = ivec2(floor(column), floor(row));
    ivec4 columns_rows = ivec4(at.x % EYE_ANGLES, (at.x + 1) % EYE_ANGLES, at.y, min(at.y + 1, EYE_RADII - 1));
    float across = fract(column);
    float above = mix(texelFetch(u_eye, columns_rows.xz, 0).r, texelFetch(u_eye, columns_rows.yz, 0).r, across);
    float below = mix(texelFetch(u_eye, columns_rows.xw, 0).r, texelFetch(u_eye, columns_rows.yw, 0).r, across);
    return mix(above, below, fract(row));
}
void main() {
    vec2 d = gl_FragCoord.xy - v_center;
    float value;
    if (v_direction == vec2(0.0)) {
        // Band::add_halo()
        float t = 1.0 / (1.0 + dot(d, d) / (u_halo_scale_px * u_halo_scale_px));
        value = max(t * sqrt(t) - v_edge, 0.0);
        if (u_has_eye) value *= eye_pattern(d / u_px_per_point);
    } else {
        // Band::add_spikes(), which draws the pixels that this parallelogram touches in their row.
        vec2 px = floor(gl_FragCoord.xy);
        vec2 extent = v_radius * abs(v_direction) + SPIKE_HALF_WIDTH;
        float x0 = v_center.x - extent.x;
        float x1 = v_center.x + extent.x;
        if (abs(v_direction.y) > 1e-3) {
            float middle = v_center.x - d.y * v_direction.x / v_direction.y;
            float half_width = SPIKE_HALF_WIDTH / abs(v_direction.y);
            x0 = max(x0, middle - half_width);
            x1 = min(x1, middle + half_width);
        }
        if (px.x < floor(x0) || px.x > floor(x1) || px.y < floor(v_center.y - extent.y)
            || px.y > floor(v_center.y + extent.y)) discard;
        float along = abs(d.x * v_direction.x - d.y * v_direction.y);
        float off = d.x * v_direction.y + d.y * v_direction.x;
        float falloff = 1.0 / (1.0 + along / u_spike_scale_px);
        value = (falloff * falloff - v_edge) * exp(-0.5 * off * off / (SPIKE_SIGMA * SPIKE_SIGMA));
    }
    f_color = v_light * max(value, 0.0);
}
"#;

const MOTION_GLOW_VERTEX_SHADER: &str = r#"
layout(location = 0) in vec4 a_center_direction;
layout(location = 1) in vec2 a_radius_edge;
layout(location = 2) in vec4 a_light;
layout(location = 3) in vec2 a_motion;
uniform vec2 u_size_px;
flat out vec2 v_center;
flat out vec2 v_direction;
flat out float v_radius;
flat out float v_edge;
flat out vec4 v_light;
flat out vec2 v_motion;
void main() {
    v_center = a_center_direction.xy;
    v_direction = a_center_direction.zw;
    v_radius = a_radius_edge.x;
    v_edge = a_radius_edge.y;
    v_light = a_light;
    v_motion = a_motion;
    vec2 corner = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1)) * 2.0 - 1.0;
    vec2 mid = v_center + 0.5 * v_motion;
    vec2 half_move = 0.5 * abs(v_motion);
    vec2 offset = corner * (vec2(v_radius + 1.0) + half_move);
    if (v_direction != vec2(0.0)) {
        float along = corner.x * (v_radius + SPIKE_HALF_WIDTH + 1.0);
        float off = corner.y * (SPIKE_HALF_WIDTH + 1.0);
        offset = along * vec2(v_direction.x, -v_direction.y) + off * v_direction.yx + corner * half_move;
    }
    gl_Position = vec4(2.0 * (mid + offset) / u_size_px - 1.0, 0.0, 1.0);
}
"#;

const MOTION_GLOW_FRAGMENT_SHADER: &str = r#"
uniform float u_halo_scale_px;
uniform float u_spike_scale_px;
uniform float u_px_per_point;
uniform bool u_has_eye;
uniform highp sampler2D u_eye;
flat in vec2 v_center;
flat in vec2 v_direction;
flat in float v_radius;
flat in float v_edge;
flat in vec4 v_light;
flat in vec2 v_motion;
out vec4 f_color;
float eye_pattern(vec2 offset) {
    float r = length(offset);
    if (r < 1e-3) return 1.0;
    float row = min(log(1.0 + r / EYE_ROW_SCALE) * EYE_ROW_STEP, float(EYE_RADII - 1));
    float column = (atan(offset.y, offset.x) / 6.28318530718 + 1.0) * float(EYE_ANGLES);
    ivec2 at = ivec2(floor(column), floor(row));
    ivec4 columns_rows = ivec4(at.x % EYE_ANGLES, (at.x + 1) % EYE_ANGLES, at.y, min(at.y + 1, EYE_RADII - 1));
    float across = fract(column);
    float above = mix(texelFetch(u_eye, columns_rows.xz, 0).r, texelFetch(u_eye, columns_rows.yz, 0).r, across);
    float below = mix(texelFetch(u_eye, columns_rows.xw, 0).r, texelFetch(u_eye, columns_rows.yw, 0).r, across);
    return mix(above, below, fract(row));
}
float glow_at(vec2 middle) {
    vec2 d = gl_FragCoord.xy - middle;
    if (v_direction == vec2(0.0)) {
        float t = 1.0 / (1.0 + dot(d, d) / (u_halo_scale_px * u_halo_scale_px));
        float value = max(t * sqrt(t) - v_edge, 0.0);
        if (u_has_eye) value *= eye_pattern(d / u_px_per_point);
        return value;
    }
    vec2 px = floor(gl_FragCoord.xy);
    vec2 extent = v_radius * abs(v_direction) + SPIKE_HALF_WIDTH;
    float x0 = middle.x - extent.x;
    float x1 = middle.x + extent.x;
    if (abs(v_direction.y) > 1e-3) {
        float mid = middle.x - d.y * v_direction.x / v_direction.y;
        float half_width = SPIKE_HALF_WIDTH / abs(v_direction.y);
        x0 = max(x0, mid - half_width);
        x1 = min(x1, mid + half_width);
    }
    if (px.x < floor(x0) || px.x > floor(x1) || px.y < floor(middle.y - extent.y)
        || px.y > floor(middle.y + extent.y)) return 0.0;
    float along = abs(d.x * v_direction.x - d.y * v_direction.y);
    float off = d.x * v_direction.y + d.y * v_direction.x;
    float falloff = 1.0 / (1.0 + along / u_spike_scale_px);
    return max((falloff * falloff - v_edge) * exp(-0.5 * off * off / (SPIKE_SIGMA * SPIKE_SIGMA)), 0.0);
}
void main() {
    float move_len = length(v_motion);
    if (move_len < 0.5) {
        float value = glow_at(v_center + 0.5 * v_motion);
        if (value <= 0.0) discard;
        f_color = v_light * value;
        return;
    }
    float step_px = v_direction == vec2(0.0) ? max(3.0, u_halo_scale_px * 0.6) : 3.0;
    int steps = clamp(int(ceil(move_len / step_px)), 2, 12);
    float sum = 0.0;
    for (int k = 0; k < steps; k++) {
        float t = (float(k) + 0.5) / float(steps);
        sum += glow_at(v_center + v_motion * t);
    }
    float value = sum / float(steps);
    if (value <= 0.0) discard;
    f_color = v_light * value;
}
"#;

const SHOW_VERTEX_SHADER: &str = r#"
void main() {
    // One triangle around the whole viewport.
    vec2 corner = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));
    gl_Position = vec4(corner * 4.0 - 1.0, 0.0, 1.0);
}
"#;

/// What [`Tone`] does with the light of one pixel.
const TONE_GLSL: &str = r#"
uniform highp sampler2D u_light;
uniform vec3 u_sky;
uniform float u_full_color_lum;
uniform float u_contrast;
uniform float u_contrast_pivot;
// Tone::whites()
uniform float u_hard_whites;
// Tone::white_light()
uniform float u_white_light;
uniform float u_colored_whites;
uniform float u_gray_dark;
// The rows of Tone::color_matrix()
uniform vec3 u_color_red;
uniform vec3 u_color_blue;

uniform highp sampler2D u_haze;
// Size of a cell of the haze in pixels, or 0 if there is none.
uniform float u_haze_cell_px;
uniform float u_haze_exposure;

const vec3 LUMINANCE = vec3(0.2126, 0.7152, 0.0722);
// The haze at a place in the image, smoothly enlarged by a cubic B-spline. It has a margin of two cells. The same as in
// tone.wgsl.
vec3 haze_at(vec2 px) {
    if (u_haze_cell_px == 0.0) return vec3(0.0);
    vec2 size = vec2(textureSize(u_haze, 0));
    vec2 p = clamp(px / u_haze_cell_px + 2.0, vec2(1.0), size - 1.0) - 0.5;
    vec2 i = floor(p);
    vec2 f = p - i;
    vec2 f2 = f * f;
    vec2 w0 = (1.0 - f) * (1.0 - f) * (1.0 - f) / 6.0;
    vec2 w1 = (3.0 * f2 * f - 6.0 * f2 + 4.0) / 6.0;
    vec2 w3 = f2 * f / 6.0;
    vec2 g0 = w0 + w1;
    vec2 g1 = 1.0 - g0;
    vec2 a = (i - 0.5 + w1 / g0) / size;
    vec2 b = (i + 1.5 + w3 / g1) / size;
    vec3 above = textureLod(u_haze, a, 0.0).rgb * g0.x + textureLod(u_haze, vec2(b.x, a.y), 0.0).rgb * g1.x;
    vec3 below = textureLod(u_haze, vec2(a.x, b.y), 0.0).rgb * g0.x + textureLod(u_haze, b, 0.0).rgb * g1.x;
    return (above * g0.y + below * g1.y) * u_haze_exposure;
}
// All light at a pixel, with the haze. Nothing else reads either of them, so no step can treat the haze in another way
// than the stars.
vec4 light_of(ivec2 at) {
    ivec2 last = textureSize(u_light, 0) - 1;
    // Half floats can overflow to infinity.
    vec4 light = min(texelFetch(u_light, clamp(at, ivec2(0), last), 0), vec4(1e6));
    return light + vec4(haze_at(vec2(at) + 0.5), 0.0);
}
// Tone::expose()
vec3 expose(vec4 sum) {
    vec3 light = sum.rgb;
    float lum = dot(light, LUMINANCE);
    vec3 c = u_sky;
    if (lum > 0.0) {
        float seen = lum < u_full_color_lum ? pow(lum / u_full_color_lum, 0.65) * 0.75 + 0.25 : 1.0;
        seen = max(seen, min(sum.a / lum, 1.0));
        seen = 1.0 + (seen - 1.0) * u_gray_dark;
        float gain = u_contrast == 1.0 ? 1.0 : pow(lum / u_contrast_pivot, u_contrast - 1.0);
        vec3 from_gray = vec3(light.r - lum, min(light.b - lum, 0.0), max(light.b - lum, 0.0));
        float red = dot(u_color_red, from_gray);
        float blue = dot(u_color_blue, from_gray);
        float green = -(LUMINANCE.r * red + LUMINANCE.b * blue) / LUMINANCE.g;
        c += max(lum + vec3(red, green, blue) * seen, vec3(0.0)) * gain;
    }
    return c;
}
float largest(vec3 c) {
    return max(max(c.r, c.g), c.b);
}
// Tone::compress()
float compress(float light) {
    return min(light * (1.0 + light * u_hard_whites * u_hard_whites) / (1.0 + light), 1.0);
}
// Tone::compress_color()
vec3 compress_color(vec3 c) {
    float lum = dot(c, LUMINANCE);
    return c * (compress(lum) / max(lum, 1e-9));
}
// fade_color()
vec3 fade_color(vec3 c, float share) {
    vec3 lms = pow(max(vec3(
        dot(c, vec3(0.41222146, 0.53633255, 0.051445995)),
        dot(c, vec3(0.2119035, 0.6806995, 0.10739696)),
        dot(c, vec3(0.08830246, 0.28171885, 0.6299787))
    ), vec3(0.0)), vec3(1.0 / 3.0));
    float gray = dot(lms, vec3(0.21045426, 0.7936178, -0.004072047));
    vec3 faded = gray + (lms - gray) * share;
    vec3 cubes = faded * faded * faded;
    return max(vec3(
        dot(cubes, vec3(4.0767417, -3.3077116, 0.23096994)),
        dot(cubes, vec3(-1.268438, 2.6097574, -0.34131938)),
        dot(cubes, vec3(-0.0041960863, -0.7034186, 1.7076147))
    ), vec3(0.0));
}
// Tone::fit()
vec3 fit(vec3 c) {
    float peak = largest(c);
    float dimmed = pow(1.0 + pow(peak, FADE_POWER), -u_colored_whites / FADE_POWER);
    c *= dimmed;
    float lum = dot(c, LUMINANCE);
    float excess = (peak * dimmed - lum) / max(1.0 - lum, 1e-6);
    if (excess < 0.1) return min(c, 1.0);
    vec3 faded = fade_color(c, pow(1.0 + pow(excess, FADE_POWER), -1.0 / FADE_POWER));
    lum = min(lum, 1.0);
    faded *= lum / max(dot(faded, LUMINANCE), 1e-9);
    float part = min((1.0 - lum) / max(largest(faded) - lum, 1e-6), 1.0);
    return clamp(lum + (faded - lum) * part, 0.0, 1.0);
}
// Tone::apply()
vec3 apply(vec4 light) {
    return fit(compress_color(expose(light)));
}
// The share of white that this light still lacks.
float room_beside(vec4 light) {
    return 1.0 - min(dot(light.rgb, LUMINANCE) / u_white_light, 1.0);
}
// The end of Tone::spill_over(), for light that fills this part of the room.
vec4 with_spill(vec4 light, vec3 share) {
    vec3 more = share * room_beside(light) * u_white_light;
    light *= min(u_white_light / max(dot(light.rgb, LUMINANCE), 1e-9), 1.0);
    return light + vec4(more, dot(more, LUMINANCE));
}

uniform float u_screen_height_px;
uniform vec2 u_origin_px;
// Image pixels per screen pixel.
uniform float u_scale;
uniform bool u_filter;
uniform bool u_has_interface;
uniform highp sampler2D u_interface;
// How far the images for spilled light reach beyond that of the stars on the left and at the top.
uniform ivec2 u_around;

vec3 srgb_from_linear(vec3 c) {
    return mix(1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, c * 12.92, vec3(lessThan(c, vec3(0.0031308))));
}
vec3 linear_from_srgb(vec3 c) {
    return mix(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92, vec3(lessThan(c, vec3(0.04045))));
}
vec4 interface_px(ivec2 px) {
    ivec2 size = textureSize(u_interface, 0);
    px = clamp(px, ivec2(0), size - 1);
    return texelFetch(u_interface, ivec2(px.x, size.y - 1 - px.y), 0);
}
// Labels and menus at this place on the screen, whose first row is the top one.
vec4 interface_at(vec2 screen_px) {
    if (!u_filter) return interface_px(ivec2(floor(screen_px)));
    ivec2 at = ivec2(floor(screen_px - 0.5));
    vec2 f = fract(screen_px - 0.5);
    vec4 above = mix(interface_px(at), interface_px(at + ivec2(1, 0)), f.x);
    vec4 below = mix(interface_px(at + ivec2(0, 1)), interface_px(at + ivec2(1, 1)), f.x);
    return mix(above, below, f.y);
}
// What egui makes of the sky by drawing labels and menus on it.
vec3 below_interface(vec3 shown, vec4 over) {
    return min(linear_from_srgb(srgb_from_linear(shown) * (1.0 - over.a) + over.rgb), 1.0);
}
// White light that looks as bright as this color, the inverse of apply(). So labels and menus can get more
// light in the same way as the sky.
vec4 light_like(vec3 shown) {
    float s = min(dot(shown, LUMINANCE), 1.0);
    float w = u_hard_whites * u_hard_whites;
    float exposed = 2.0 * s / (1.0 - s + sqrt((1.0 - s) * (1.0 - s) + 4.0 * w * s));
    exposed = max(exposed - dot(u_sky, LUMINANCE), 0.0);
    return vec4(min(u_contrast_pivot * pow(exposed / u_contrast_pivot, 1.0 / u_contrast), u_white_light));
}
"#;

/// The steps of [`Tone::spill_over`], one after the other.
const SPILL_FRAGMENT_SHADER: &str = r#"
const int TOO_BRIGHT = 0;
const int BLUR = 1;
const int COARSER = 2;
const int FILL = 3;
const int ROOM = 4;
const int COARSER_ROOM = 5;
uniform int u_step;
uniform float u_factor;
uniform ivec2 u_direction;
uniform bool u_has_coarser;
uniform bool u_is_finest;
uniform highp sampler2D u_level;
uniform highp sampler2D u_room;
uniform highp sampler2D u_coarser;
uniform highp sampler2D u_coarser_room;
out vec4 f_color;

bool is_sky(ivec2 at) {
    return all(greaterThanEqual(at, ivec2(0))) && all(lessThan(at, textureSize(u_light, 0)));
}
// Labels and menus at a pixel of the first level.
vec4 interface_over(ivec2 at) {
    return u_has_interface ? interface_at((vec2(at - u_around) + 0.5) / u_scale + u_origin_px) : vec4(0.0);
}
// The light at a pixel of the first level that no label or menu covers.
vec3 given(ivec2 at) {
    return is_sky(at - u_around) ? light_of(at - u_around).rgb * (1.0 - interface_over(at).a) : vec3(0.0);
}
float room_at(ivec2 at) {
    vec4 light = is_sky(at - u_around) ? light_of(at - u_around) : vec4(0.0);
    vec4 over = interface_over(at);
    return room_beside(over == vec4(0.0) ? light : light_like(below_interface(apply(light), over)));
}
vec3 near(highp sampler2D image, ivec2 at) {
    return texelFetch(image, clamp(at, ivec2(0), textureSize(image, 0) - 1), 0).rgb;
}
// Light, which is gone beyond the edge.
vec3 light_at(highp sampler2D image, ivec2 at) {
    bool inside = all(greaterThanEqual(at, ivec2(0))) && all(lessThan(at, textureSize(image, 0)));
    return inside ? texelFetch(image, at, 0).rgb : vec3(0.0);
}
// Tone::fill()
void fill(vec3 light, float room, out vec3 filled, out float left) {
    vec3 wanted = light / max(room, MIN_ROOM);
    float whole = dot(wanted, LUMINANCE);
    float used = 1.0 / sqrt(1.0 + whole * whole);
    filled = wanted * used;
    left = 1.0 - whole * used;
}
void main() {
    ivec2 at = ivec2(gl_FragCoord.xy);
    vec3 sum = vec3(0.0);
    vec3 share;
    float left;
    if (u_step == TOO_BRIGHT) {
        // Of what a white pixel has.
        sum = given(at) / u_white_light;
        sum = min(sum * (1.0 - 1.0 / max(dot(sum, LUMINANCE), 1.0)) * u_factor, MAX_SPILL);
    } else if (u_step == ROOM) {
        sum = vec3(room_at(at));
    } else if (u_step == BLUR) {
        sum = near(u_level, at) * SPILL_WEIGHTS[0];
        for (int i = 1; i < 4; i++) {
            sum += SPILL_WEIGHTS[i] * (light_at(u_level, at - i * u_direction) + light_at(u_level, at + i * u_direction));
        }
    } else if (u_step == COARSER || u_step == COARSER_ROOM) {
        for (int i = 0; i < 4; i++) {
            ivec2 from = 2 * at + ivec2(i & 1, i >> 1);
            vec3 light = light_at(u_level, from);
            float room = near(u_room, from).r;
            fill(light, room, share, left);
            vec3 more = min(max(light - share * room, 0.0) * u_factor, MAX_SPILL);
            sum += 0.25 * (u_step == COARSER ? more : vec3(left * room));
        }
    } else {
        float room = near(u_room, at).r;
        fill(near(u_level, at), room, share, left);
        if (u_has_coarser) {
            ivec2 corner = (at + 1) / 2 - 2;
            vec4 parts = u_is_finest ? SPILL_FINEST : SPILL_SMOOTH;
            vec4 across = (at.x & 1) == 0 ? parts : parts.wzyx;
            vec4 down = (at.y & 1) == 0 ? parts : parts.wzyx;
            vec3 more = vec3(0.0);
            float of = 0.0;
            int first = u_is_finest ? 1 : 0;
            for (int j = first; j < 4 - first; j++) {
                for (int i = first; i < 4 - first; i++) {
                    float part = across[i] * down[j];
                    more += part * near(u_coarser, corner + ivec2(i, j));
                    of += part * near(u_coarser_room, corner + ivec2(i, j)).r;
                }
            }
            share += left * more / max(of, MIN_ROOM);
        }
        // The show shader multiplies the finest level, because it knows the room more exactly.
        sum = u_is_finest ? share : share * room;
    }
    f_color = vec4(sum, 0.0);
}
"#;

const SHOW_FRAGMENT_SHADER: &str = r#"
uniform bool u_dither;
uniform bool u_has_spill;
uniform highp sampler2D u_spill;
out vec4 f_color;

// The part of the room at this image pixel that spilled light fills.
vec3 spilled(ivec2 at) {
    if (!u_has_spill) return vec3(0.0);
    ivec2 last = textureSize(u_spill, 0) - 1;
    return texelFetch(u_spill, clamp(at + u_around, ivec2(0), last), 0).rgb;
}
vec3 tone_map(ivec2 at, bool has_spill) {
    vec4 light = light_of(at);
    return apply(has_spill ? with_spill(light, spilled(at)) : light);
}
// The sky without labels and menus.
vec3 sky_at(vec2 px, bool has_spill) {
    if (!u_filter) return tone_map(ivec2(floor(px)), has_spill);
    // The CPU's image is filtered after tone mapping too. Before, bright stars would grow.
    vec2 p = px - 0.5;
    ivec2 at = ivec2(floor(p));
    vec2 f = fract(p);
    vec3 above = mix(tone_map(at, has_spill), tone_map(at + ivec2(1, 0), has_spill), f.x);
    vec3 below = mix(tone_map(at + ivec2(0, 1), has_spill), tone_map(at + ivec2(1, 1), has_spill), f.x);
    return mix(above, below, f.y);
}
// The part of the room that spilled light fills.
vec3 share_at(vec2 px) {
    if (!u_filter) return spilled(ivec2(floor(px)));
    vec2 p = px - 0.5;
    ivec2 at = ivec2(floor(p));
    vec2 f = fract(p);
    vec3 above = mix(spilled(at), spilled(at + ivec2(1, 0)), f.x);
    vec3 below = mix(spilled(at + ivec2(0, 1)), spilled(at + ivec2(1, 1)), f.x);
    return mix(above, below, f.y);
}
// dither_step()
float dither_step(ivec2 px) {
    int rank = 0;
    for (int bit = 0; bit < 3; bit++) {
        rank = rank << 2 | ((px.x ^ px.y) >> bit & 1) << 1 | (px.y >> bit & 1);
    }
    return (float(rank) + 0.5) / 64.0 - 0.5;
}
void main() {
    vec2 screen_px = vec2(gl_FragCoord.x, u_screen_height_px - gl_FragCoord.y);
    vec2 px = (screen_px - u_origin_px) * u_scale;
    vec4 over = u_has_interface ? interface_px(ivec2(floor(screen_px))) : vec4(0.0);
    vec3 c;
    if (over == vec4(0.0)) {
        c = sky_at(px, u_has_spill);
    } else {
        // Labels and menus keep their colors, and only get what the light adds.
        c = below_interface(sky_at(px, false), over);
        vec4 light = light_like(c);
        c = clamp(c + apply(with_spill(light, share_at(px))) - apply(light), 0.0, 1.0);
    }
    c = srgb_from_linear(c);
    if (u_dither) c += dither_step(ivec2(floor(screen_px - u_origin_px))) / 255.0;
    f_color = vec4(c, 1.0);
}
"#;

/// An image to draw to. Most are for light, in [`LIGHT_FORMAT`].
struct LightImage {
    framebuffer: glow::Framebuffer,
    texture: glow::Texture,
    size: [usize; 2],
}

impl LightImage {
    /// Leaves the image bound for drawing.
    unsafe fn new(gl: &glow::Context, size: [usize; 2], format: u32) -> Result<Self> {
        let [width, height] = size.map(|v| v as i32);
        // SAFETY: plain OpenGL calls on the caller's context.
        unsafe {
            let texture = nearest_texture(gl)?;
            let framebuffer = match gl.create_framebuffer() {
                Ok(framebuffer) => framebuffer,
                Err(e) => {
                    gl.delete_texture(texture);
                    return Err(anyhow!(e));
                }
            };
            let image = Self { framebuffer, texture, size };
            let pixels = glow::PixelUnpackData::Slice(None);
            let (rgba, float) = (glow::RGBA, glow::FLOAT);
            gl.tex_image_2d(glow::TEXTURE_2D, 0, format as i32, width, height, 0, rgba, float, pixels);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            let (target, place) = (glow::TEXTURE_2D, glow::COLOR_ATTACHMENT0);
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, place, target, Some(texture), 0);
            let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
            let made = check_errors(gl, "creating the night sky image").and_then(|()| match status {
                glow::FRAMEBUFFER_COMPLETE => Ok(()),
                _ => Err(anyhow!("drawing to images is not supported (0x{:04X} for 0x{:04X})", status, format)),
            });
            match made {
                Ok(()) => Ok(image),
                Err(e) => {
                    image.release(gl);
                    Err(e)
                }
            }
        }
    }

    unsafe fn release(self, gl: &glow::Context) {
        // SAFETY: the objects were created on this context and are gone with `self`.
        unsafe {
            gl.delete_framebuffer(self.framebuffer);
            gl.delete_texture(self.texture);
        }
    }
}

/// OpenGL objects of this mode. They belong to one context and need [`Self::release`].
pub struct NightGpu {
    dot_program: glow::Program,
    streak_program: glow::Program,
    glow_program: glow::Program,
    motion_glow_program: glow::Program,
    show_program: glow::Program,
    /// [`Dot::table`](crate::night_sky::Dot::table) and the size of the dot it is for.
    dot: Option<(f32, glow::Texture)>,
    /// [`EyePattern::table`] and the seed it is for.
    eye: Option<(u32, glow::Texture)>,
    glow_vao: glow::VertexArray,
    motion_glow_vao: glow::VertexArray,
    glow_vbo: glow::Buffer,
    /// For drawing without any vertex data.
    empty_vao: glow::VertexArray,
    light: Option<LightImage>,
    spill_program: glow::Program,
    /// Images for each level of [`Tone::spill_over`], or none while no light spills: the light that has come
    /// there, the sum with all coarser levels, and the room for light.
    spill: Vec<[LightImage; 3]>,
    /// All that egui draws after the sky, while light spills over it. As large as the screen.
    interface: Option<LightImage>,
    haze: Option<HazeTexture>,
}

/// The last [`HazeImage`].
struct HazeTexture {
    texture: glow::Texture,
    /// `None` if there is no haze in this frame.
    shown: Option<ShownHaze>,
}

#[derive(Clone, Copy)]
struct ShownHaze {
    number: u64,
    cell_px: f32,
    exposure: f32,
}

/// The screen that an image is shown on.
#[derive(Clone, Copy)]
pub struct Screen {
    pub size_px: [u32; 2],
    pub px_per_point: f32,
}

/// Set a `float` uniform.
unsafe fn uniform(gl: &glow::Context, program: glow::Program, name: &str, value: f32) {
    // SAFETY: the caller made `program` current on this context.
    unsafe { gl.uniform_1_f32(gl.get_uniform_location(program, name).as_ref(), value) }
}

/// Create a texture for `texelFetch` and leave it bound.
unsafe fn nearest_texture(gl: &glow::Context) -> Result<glow::Texture> {
    // SAFETY: plain OpenGL calls on the caller's context.
    unsafe {
        let texture = gl.create_texture().map_err(|e| anyhow!(e))?;
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        for key in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, key, glow::NEAREST as i32);
        }
        for key in [glow::TEXTURE_WRAP_S, glow::TEXTURE_WRAP_T] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, key, glow::CLAMP_TO_EDGE as i32);
        }
        Ok(texture)
    }
}

/// Fill the bound texture with rows of `width` numbers.
unsafe fn upload_table<T: bytemuck::Pod>(gl: &glow::Context, rows: &[T], width: usize) {
    let data: &[f32] = bytemuck::cast_slice(rows);
    let (width, height) = (width as i32, (data.len() / width) as i32);
    let pixels = glow::PixelUnpackData::Slice(Some(bytemuck::cast_slice(data)));
    let format = glow::R32F as i32;
    // SAFETY: the texture has the size of the data.
    unsafe {
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        gl.tex_image_2d(glow::TEXTURE_2D, 0, format, width, height, 0, glow::RED, glow::FLOAT, pixels);
    }
}

impl NightGpu {
    pub fn new(gl: &glow::Context) -> Result<Self> {
        let tone_consts = format!("const float FADE_POWER = {FADE_POWER:?};\n");
        let dot_consts =
            format!("const int SUBPIXELS = {SUBPIXELS};\nconst float FULL_COLOR_LUM = {FULL_COLOR_LUM:?};\nconst float DOT_PEAK = {DOT_PEAK:?};\n");
        let spike_consts = format!(
            "const float SPIKE_HALF_WIDTH = {SPIKE_HALF_WIDTH_PX:?};\nconst float SPIKE_SIGMA = {SPIKE_SIGMA_PX:?};\n"
        );
        let eye_consts = format!(
            "const int EYE_ANGLES = {};\nconst int EYE_RADII = {};\nconst float EYE_ROW_SCALE = {:?};\nconst float EYE_ROW_STEP = {:?};\n",
            eye_pattern::ANGLES,
            eye_pattern::RADII,
            eye_pattern::ROW_SCALE,
            eye_pattern::row_step(),
        );
        let dot_program = link_program(
            gl,
            &[&dot_consts, STAR_GLSL, DOT_VERTEX_SHADER].concat(),
            DOT_FRAGMENT_SHADER,
        )?;
        let streak_program = link_program(
            gl,
            &[&dot_consts, STAR_GLSL, STREAK_VERTEX_SHADER].concat(),
            STREAK_FRAGMENT_SHADER,
        )?;
        let glow_program = link_program(
            gl,
            &[&spike_consts, GLOW_VERTEX_SHADER].concat(),
            &[&spike_consts, &eye_consts, GLOW_FRAGMENT_SHADER].concat(),
        )?;
        let motion_glow_program = link_program(
            gl,
            &[&spike_consts, MOTION_GLOW_VERTEX_SHADER].concat(),
            &[&spike_consts, &eye_consts, MOTION_GLOW_FRAGMENT_SHADER].concat(),
        )?;
        let show_program =
            link_program(gl, SHOW_VERTEX_SHADER, &[&tone_consts, TONE_GLSL, SHOW_FRAGMENT_SHADER].concat())?;
        let [w0, w1, w2, w3] = spill_weights();
        let spill_consts = format!(
            "const float MAX_SPILL = {MAX_SPILL:?};\nconst float MIN_ROOM = {MIN_ROOM:?};\nconst float SPILL_WEIGHTS[4] = float[4]({w0:?}, {w1:?}, {w2:?}, {w3:?});\n"
        );
        let vec4 = |name: &str, [a, b, c, d]: [f32; 4]| {
            format!("const vec4 {name} = vec4({a:?}, {b:?}, {c:?}, {d:?});\n")
        };
        let spill_consts =
            spill_consts + &vec4("SPILL_SMOOTH", SPILL_SMOOTH) + &vec4("SPILL_FINEST", SPILL_FINEST);
        let spill_program = link_program(
            gl,
            SHOW_VERTEX_SHADER,
            &[&tone_consts, &spill_consts, TONE_GLSL, SPILL_FRAGMENT_SHADER].concat(),
        )?;
        // SAFETY: plain OpenGL calls on the current context. The attributes match `GlowQuad`.
        unsafe {
            let glow_vao = gl.create_vertex_array().map_err(|e| anyhow!(e))?;
            let glow_vbo = gl.create_buffer().map_err(|e| anyhow!(e))?;
            gl.bind_vertex_array(Some(glow_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(glow_vbo));
            let stride = std::mem::size_of::<GlowQuad>() as i32;
            for (attribute, floats, offset) in [(0, 4, 0), (1, 2, 16), (2, 4, 24)] {
                gl.vertex_attrib_pointer_f32(attribute, floats, glow::FLOAT, false, stride, offset);
                gl.enable_vertex_attrib_array(attribute);
                gl.vertex_attrib_divisor(attribute, 1);
            }
            gl.bind_vertex_array(None);
            let motion_glow_vao = gl.create_vertex_array().map_err(|e| anyhow!(e))?;
            gl.bind_vertex_array(Some(motion_glow_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(glow_vbo));
            let mstride = std::mem::size_of::<MotionGlowQuad>() as i32;
            for (attribute, floats, offset) in [(0, 4, 0), (1, 2, 16), (2, 4, 24), (3, 2, 40)] {
                gl.vertex_attrib_pointer_f32(attribute, floats, glow::FLOAT, false, mstride, offset);
                gl.enable_vertex_attrib_array(attribute);
                gl.vertex_attrib_divisor(attribute, 1);
            }
            gl.bind_vertex_array(None);
            let empty_vao = gl.create_vertex_array().map_err(|e| anyhow!(e))?;
            check_errors(gl, "setting up the night sky")?;
            Ok(Self {
                dot_program,
                streak_program,
                glow_program,
                motion_glow_program,
                show_program,
                dot: None,
                eye: None,
                glow_vao,
                motion_glow_vao,
                glow_vbo,
                empty_vao,
                light: None,
                spill_program,
                spill: Vec::new(),
                interface: None,
                haze: None,
            })
        }
    }

    pub fn release(mut self, gl: &glow::Context) {
        self.release_image(gl);
        // SAFETY: the objects were created on this context and are gone with `self`.
        unsafe {
            for program in [
                self.dot_program,
                self.streak_program,
                self.glow_program,
                self.motion_glow_program,
                self.show_program,
                self.spill_program,
            ] {
                gl.delete_program(program);
            }
            for texture in [self.dot.map(|d| d.1), self.eye.map(|e| e.1)].into_iter().flatten() {
                gl.delete_texture(texture);
            }
            gl.delete_buffer(self.glow_vbo);
            gl.delete_vertex_array(self.glow_vao);
            gl.delete_vertex_array(self.motion_glow_vao);
            gl.delete_vertex_array(self.empty_vao);
        }
    }

    /// Free the images, which take far more video memory than everything else here.
    pub fn release_image(&mut self, gl: &glow::Context) {
        self.release_spill(gl);
        if let Some(haze) = self.haze.take() {
            // SAFETY: the texture was created on this context.
            unsafe { gl.delete_texture(haze.texture) };
        }
        for image in [self.light.take(), self.interface.take()].into_iter().flatten() {
            // SAFETY: the image was created on this context.
            unsafe { image.release(gl) };
        }
    }

    /// Free the image for labels and menus.
    pub fn release_interface(&mut self, gl: &glow::Context) {
        if let Some(image) = self.interface.take() {
            // SAFETY: the image was created on this context.
            unsafe { image.release(gl) };
        }
    }

    fn release_spill(&mut self, gl: &glow::Context) {
        for image in self.spill.drain(..).flatten() {
            // SAFETY: the image was created on this context.
            unsafe { image.release(gl) };
        }
    }

    /// Direct all drawing to a black image of this size, adding up what is drawn. The caller has to
    /// restore framebuffer, viewport and scissor test, also after an error.
    pub fn start_image(&mut self, gl: &glow::Context, size: [usize; 2]) -> Result<()> {
        if self.light.as_ref().is_some_and(|light| light.size != size) {
            self.release_image(gl);
        }
        // SAFETY: plain OpenGL calls on the current context.
        unsafe {
            if let Some(light) = &self.light {
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(light.framebuffer));
            } else {
                self.light = Some(LightImage::new(gl, size, LIGHT_FORMAT)?);
            }
            gl.disable(glow::SCISSOR_TEST);
            gl.clear_buffer_f32_slice(glow::COLOR, 0, &[0.0; 4]);
            gl.enable(glow::BLEND);
            gl.blend_func(glow::ONE, glow::ONE);
        }
        Ok(())
    }

    /// Make the program for dots current. The caller sets the uniforms of [`STAR_GLSL`].
    pub fn start_dots(
        &mut self,
        gl: &glow::Context,
        optics: &Optics,
        settings: &crate::gaia3d::Gaia3DSettings,
    ) -> Result<glow::Program> {
        let program = self.dot_program;
        let dot = &optics.dot;
        // SAFETY: plain OpenGL calls on the current context.
        unsafe {
            gl.use_program(Some(program));
            gl.active_texture(glow::TEXTURE0);
            let texture = match self.dot {
                Some((_, texture)) => texture,
                None => nearest_texture(gl)?,
            };
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            if self.dot.is_none_or(|(sigma_px, _)| sigma_px != dot.sigma_px) {
                upload_table(gl, &dot.table, dot.width());
                self.dot = Some((dot.sigma_px, texture));
            }
            let int = |name: &str, value: i32| {
                gl.uniform_1_i32(gl.get_uniform_location(program, name).as_ref(), value);
            };
            uniform(gl, program, "u_faintest_mag", settings.faintest_night_mag());
            uniform(gl, program, "u_fade_steepness", settings.night_fade_steepness());
            uniform(gl, program, "u_flux_one_mag", crate::night_sky::FLUX_ONE_MAG);
            uniform(gl, program, "u_exposure_ev", settings.exposure_ev);
            uniform(gl, program, "u_invisible", optics.invisible);
            int("u_dot_reach", dot.max_reach as i32);
            int("u_star_colors", optics.star_colors as i32);
            uniform(gl, program, "u_halo_peak", optics.halo_peak);
            uniform(gl, program, "u_halo_scale_px", optics.halo_scale_px);
            uniform(gl, program, "u_max_halo_px", MAX_HALO_POINTS * optics.px_per_point);
            uniform(gl, program, "u_eye_max", optics.eye_max);
            uniform(gl, program, "u_hidden_radius2", optics.hidden_radius2);
            uniform(gl, program, "u_spike_scale_px", optics.spike_scale_px);
            uniform(gl, program, "u_max_spike_px", MAX_SPIKE_POINTS * optics.px_per_point);
            int("u_num_spikes", optics.spike_lines.len() as i32);
            let spikes: Vec<f32> = optics.spike_lines.iter().flat_map(|l| [l.peak, l.share]).collect();
            if !spikes.is_empty() {
                gl.uniform_2_f32_slice(gl.get_uniform_location(program, "u_spikes").as_ref(), &spikes);
            }
        }
        Ok(program)
    }

    /// Make the program for motion-blurred star streaks current. The caller sets the uniforms of [`STAR_GLSL`].
    pub fn start_streaks(
        &mut self,
        gl: &glow::Context,
        optics: &Optics,
        settings: &crate::gaia3d::Gaia3DSettings,
        prev_view: &crate::gaia3d::View3D,
        image: &NightImage,
    ) -> Result<glow::Program> {
        let program = self.streak_program;
        let dot = &optics.dot;
        let sigma_eff = (dot.sigma_px * dot.sigma_px + 1.0 / 12.0).sqrt();
        let single = |v: crate::wcs::Vec3| [v.x as f32, v.y as f32, v.z as f32];
        let prev_eye_hi = single(prev_view.eye);
        let prev_eye_lo = [
            (prev_view.eye.x - prev_eye_hi[0] as f64) as f32,
            (prev_view.eye.y - prev_eye_hi[1] as f64) as f32,
            (prev_view.eye.z - prev_eye_hi[2] as f64) as f32,
        ];
        let prev_center = (prev_view.center - image.origin) * image.px_per_point;
        // SAFETY: plain OpenGL calls on the current context.
        unsafe {
            gl.use_program(Some(program));
            let int = |name: &str, value: i32| {
                gl.uniform_1_i32(gl.get_uniform_location(program, name).as_ref(), value);
            };
            let vec3 = |name: &str, [x, y, z]: [f32; 3]| {
                gl.uniform_3_f32(gl.get_uniform_location(program, name).as_ref(), x, y, z);
            };
            uniform(gl, program, "u_faintest_mag", settings.faintest_night_mag());
            uniform(gl, program, "u_fade_steepness", settings.night_fade_steepness());
            uniform(gl, program, "u_flux_one_mag", crate::night_sky::FLUX_ONE_MAG);
            uniform(gl, program, "u_exposure_ev", settings.exposure_ev);
            uniform(gl, program, "u_invisible", optics.invisible);
            int("u_dot_reach", dot.max_reach as i32);
            int("u_star_colors", optics.star_colors as i32);
            uniform(gl, program, "u_halo_peak", optics.halo_peak);
            uniform(gl, program, "u_halo_scale_px", optics.halo_scale_px);
            uniform(gl, program, "u_max_halo_px", MAX_HALO_POINTS * optics.px_per_point);
            uniform(gl, program, "u_eye_max", optics.eye_max);
            uniform(gl, program, "u_hidden_radius2", optics.hidden_radius2);
            uniform(gl, program, "u_spike_scale_px", optics.spike_scale_px);
            uniform(gl, program, "u_max_spike_px", MAX_SPIKE_POINTS * optics.px_per_point);
            int("u_num_spikes", optics.spike_lines.len() as i32);
            let spikes: Vec<f32> = optics.spike_lines.iter().flat_map(|l| [l.peak, l.share]).collect();
            if !spikes.is_empty() {
                gl.uniform_2_f32_slice(gl.get_uniform_location(program, "u_spikes").as_ref(), &spikes);
            }
            vec3("u_prev_eye_hi", prev_eye_hi);
            vec3("u_prev_eye_lo", prev_eye_lo);
            vec3("u_prev_right", single(prev_view.right));
            vec3("u_prev_up", single(prev_view.up));
            vec3("u_prev_forward", single(prev_view.forward));
            uniform(gl, program, "u_prev_focal_px", prev_view.focal_px as f32 * image.px_per_point);
            gl.uniform_2_f32(
                gl.get_uniform_location(program, "u_prev_center_px").as_ref(),
                prev_center.x,
                prev_center.y,
            );
            uniform(gl, program, "u_shutter", settings.night_motion_blur.clamp(0.0, 1.0));
            uniform(gl, program, "u_sigma_eff", sigma_eff);
        }
        Ok(program)
    }

    /// Bind the texture with this pattern, uploading it first if it is another one than before.
    fn bind_eye(&mut self, gl: &glow::Context, eye: &EyePattern) -> Result<()> {
        // SAFETY: plain OpenGL calls on the current context.
        unsafe {
            gl.active_texture(glow::TEXTURE0);
            if let Some((seed, texture)) = self.eye {
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                if seed == eye.seed {
                    return Ok(());
                }
            }
            let texture = match self.eye {
                Some((_, texture)) => texture,
                None => nearest_texture(gl)?,
            };
            upload_table(gl, &eye.table, eye_pattern::ANGLES);
            self.eye = Some((eye.seed, texture));
        }
        Ok(())
    }

    /// Add halos and spikes to the image.
    pub fn add_glows(&mut self, gl: &glow::Context, optics: &Optics, glows: &[GlowQuad]) -> Result<()> {
        if glows.is_empty() {
            return Ok(());
        }
        if let Some(eye) = &optics.eye {
            self.bind_eye(gl, eye)?;
        }
        let Some(light) = &self.light else {
            return Ok(());
        };
        let program = self.glow_program;
        let [width, height] = light.size;
        // SAFETY: plain OpenGL calls on the current context. The buffer holds all instances drawn.
        unsafe {
            gl.viewport(0, 0, width as i32, height as i32);
            gl.use_program(Some(program));
            let size = gl.get_uniform_location(program, "u_size_px");
            gl.uniform_2_f32(size.as_ref(), width as f32, height as f32);
            uniform(gl, program, "u_halo_scale_px", optics.halo_scale_px);
            uniform(gl, program, "u_spike_scale_px", optics.spike_scale_px);
            uniform(gl, program, "u_px_per_point", optics.px_per_point);
            let has_eye = gl.get_uniform_location(program, "u_has_eye");
            gl.uniform_1_i32(has_eye.as_ref(), optics.eye.is_some() as i32);
            gl.bind_vertex_array(Some(self.glow_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.glow_vbo));
            let data: &[u8] = bytemuck::cast_slice(glows);
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, data, glow::STREAM_DRAW);
            gl.draw_arrays_instanced(glow::TRIANGLE_STRIP, 0, 4, glows.len() as i32);
            gl.bind_vertex_array(None);
        }
        Ok(())
    }

    /// Add motion-blurred halos and spikes to the image (one quad per glow, sampled in the fragment shader).
    pub fn add_motion_glows(
        &mut self,
        gl: &glow::Context,
        optics: &Optics,
        glows: &[MotionGlowQuad],
    ) -> Result<()> {
        if glows.is_empty() {
            return Ok(());
        }
        if let Some(eye) = &optics.eye {
            self.bind_eye(gl, eye)?;
        }
        let Some(light) = &self.light else {
            return Ok(());
        };
        let program = self.motion_glow_program;
        let [width, height] = light.size;
        // SAFETY: plain OpenGL calls on the current context. The buffer holds all instances drawn.
        unsafe {
            gl.viewport(0, 0, width as i32, height as i32);
            gl.use_program(Some(program));
            let size = gl.get_uniform_location(program, "u_size_px");
            gl.uniform_2_f32(size.as_ref(), width as f32, height as f32);
            uniform(gl, program, "u_halo_scale_px", optics.halo_scale_px);
            uniform(gl, program, "u_spike_scale_px", optics.spike_scale_px);
            uniform(gl, program, "u_px_per_point", optics.px_per_point);
            let has_eye = gl.get_uniform_location(program, "u_has_eye");
            gl.uniform_1_i32(has_eye.as_ref(), optics.eye.is_some() as i32);
            gl.bind_vertex_array(Some(self.motion_glow_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.glow_vbo));
            let data: &[u8] = bytemuck::cast_slice(glows);
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, data, glow::STREAM_DRAW);
            gl.draw_arrays_instanced(glow::TRIANGLE_STRIP, 0, 4, glows.len() as i32);
            gl.bind_vertex_array(None);
        }
        Ok(())
    }

    /// Show this haze behind the stars from now on. It may have to wait for the graphics card.
    pub fn set_haze(&mut self, gl: &glow::Context, haze: Option<&HazeImage>) -> Result<()> {
        let shown = self.haze.as_ref().and_then(|haze| haze.shown).map(|shown| shown.number);
        if shown == haze.map(|haze| haze.number) {
            return Ok(());
        }
        let Some((haze, data)) = haze.and_then(|haze| Some((haze, haze.data()?))) else {
            if let Some(texture) = &mut self.haze {
                texture.shown = None;
            }
            return Ok(());
        };
        // SAFETY: plain OpenGL calls on the current context. The data has four half floats for each cell.
        unsafe {
            gl.active_texture(glow::TEXTURE0);
            let texture = match &self.haze {
                Some(haze) => haze.texture,
                None => nearest_texture(gl)?,
            };
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            for key in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, key, glow::LINEAR as i32);
            }
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            let ([width, height], pixels) = (haze.size.map(|v| v as i32), glow::PixelUnpackData::Slice(Some(data)));
            let (format, rgba, half) = (LIGHT_FORMAT as i32, glow::RGBA, glow::HALF_FLOAT);
            gl.tex_image_2d(glow::TEXTURE_2D, 0, format, width, height, 0, rgba, half, pixels);
            gl.bind_texture(glow::TEXTURE_2D, None);
            let shown = ShownHaze { number: haze.number, cell_px: haze.cell_px, exposure: haze.exposure };
            self.haze = Some(HazeTexture { texture, shown: Some(shown) });
        }
        check_errors(gl, "uploading the haze")
    }

    /// Direct all that egui draws from now on to an image, until the caller binds another framebuffer. It
    /// starts with what is on the screen already. The clip rectangle of the caller is where the sky will be.
    pub fn start_interface(
        &mut self,
        gl: &glow::Context,
        screen: Option<glow::Framebuffer>,
        size_px: [u32; 2],
    ) -> Result<()> {
        let size = size_px.map(|v| v as usize);
        // SAFETY: plain OpenGL calls on the current context.
        unsafe {
            if let Some(image) = self.interface.take_if(|image| image.size != size) {
                image.release(gl);
            }
            let image = match self.interface.take() {
                Some(image) => image,
                None => LightImage::new(gl, size, INTERFACE_FORMAT)?,
            };
            let [width, height] = size.map(|v| v as i32);
            gl.disable(glow::SCISSOR_TEST);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, screen);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(image.framebuffer));
            let (color, nearest) = (glow::COLOR_BUFFER_BIT, glow::NEAREST);
            gl.blit_framebuffer(0, 0, width, height, 0, 0, width, height, color, nearest);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(image.framebuffer));
            // The screen may have no alpha, and whatever is there covers the sky.
            gl.color_mask(false, false, false, true);
            gl.clear_buffer_f32_slice(glow::COLOR, 0, &[1.0; 4]);
            gl.color_mask(true, true, true, true);
            gl.enable(glow::SCISSOR_TEST);
            gl.clear_buffer_f32_slice(glow::COLOR, 0, &[0.0; 4]);
            self.interface = Some(image);
        }
        check_errors(gl, "preparing to light up the menus")
    }

    /// Set the uniforms of [`TONE_GLSL`] for the current program, and bind the light to texture unit 0 and
    /// labels and menus to unit 5, and the haze to unit 6.
    unsafe fn set_tone(
        &self,
        gl: &glow::Context,
        program: glow::Program,
        light: &LightImage,
        tone: &Tone,
        image: &NightImage,
        screen: Screen,
    ) {
        let interface = self.interface.as_ref().filter(|_| image.around.is_some());
        // SAFETY: the caller made `program` current on this context.
        unsafe {
            let place = |name: &str| gl.get_uniform_location(program, name);
            let haze = self.haze.as_ref().and_then(|haze| Some((haze.texture, haze.shown?)));
            gl.active_texture(glow::TEXTURE6);
            gl.bind_texture(glow::TEXTURE_2D, haze.map(|(texture, _)| texture));
            gl.uniform_1_i32(place("u_haze").as_ref(), 6);
            uniform(gl, program, "u_haze_cell_px", haze.map_or(0.0, |(_, shown)| shown.cell_px));
            uniform(gl, program, "u_haze_exposure", haze.map_or(0.0, |(_, shown)| shown.exposure));
            gl.active_texture(glow::TEXTURE5);
            gl.bind_texture(glow::TEXTURE_2D, interface.map(|image| image.texture));
            gl.uniform_1_i32(place("u_interface").as_ref(), 5);
            gl.uniform_1_i32(place("u_has_interface").as_ref(), interface.is_some() as i32);
            let [left, top, ..] = image.around.unwrap_or_default();
            gl.uniform_2_i32(place("u_around").as_ref(), left as i32, top as i32);
            uniform(gl, program, "u_screen_height_px", screen.size_px[1] as f32);
            let origin = (image.origin.to_vec2() * screen.px_per_point).round();
            gl.uniform_2_f32(place("u_origin_px").as_ref(), origin.x, origin.y);
            uniform(gl, program, "u_scale", image.px_per_point / screen.px_per_point);
            gl.uniform_1_i32(place("u_filter").as_ref(), !image.is_full_resolution as i32);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(light.texture));
            gl.uniform_1_i32(gl.get_uniform_location(program, "u_light").as_ref(), 0);
            let [r, g, b] = SKY.map(|c| c * tone.sky_glow);
            gl.uniform_3_f32(gl.get_uniform_location(program, "u_sky").as_ref(), r, g, b);
            uniform(gl, program, "u_full_color_lum", FULL_COLOR_LUM);
            uniform(gl, program, "u_contrast", tone.contrast);
            uniform(gl, program, "u_contrast_pivot", CONTRAST_PIVOT);
            uniform(gl, program, "u_hard_whites", tone.whites());
            uniform(gl, program, "u_white_light", tone.white_light());
            uniform(gl, program, "u_colored_whites", tone.colored_whites);
            uniform(gl, program, "u_gray_dark", tone.gray_dark);
            for (name, [a, b, c]) in ["u_color_red", "u_color_blue"].into_iter().zip(tone.color_matrix()) {
                gl.uniform_3_f32(gl.get_uniform_location(program, name).as_ref(), a, b, c);
            }
        }
    }

    /// Work out where the light goes that is too bright for its pixel, as [`Tone::spill_over`] does. The
    /// caller has to restore framebuffer and viewport, also after an error.
    pub fn spill_over(
        &mut self,
        gl: &glow::Context,
        tone: &Tone,
        image: &NightImage,
        screen: Screen,
    ) -> Result<()> {
        if self.light.is_none() || tone.spill <= 0.0 {
            self.release_spill(gl);
            return Ok(());
        }
        let [left, top, right, bottom] = image.around.unwrap_or_default();
        let size = [image.size[0] + left + right, image.size[1] + top + bottom];
        if self.spill.first().is_some_and(|[image, ..]| image.size != size) {
            self.release_spill(gl);
        }
        // SAFETY: plain OpenGL calls on the current context. No image is read while it is drawn to.
        unsafe {
            let mut level_size = size;
            for level in 0..SPILL_LEVELS {
                if self.spill.len() == level {
                    let mut images = Vec::new();
                    for _ in 0..3 {
                        match LightImage::new(gl, level_size, LIGHT_FORMAT) {
                            Ok(image) => images.push(image),
                            Err(e) => {
                                images.into_iter().for_each(|image| image.release(gl));
                                return Err(e);
                            }
                        }
                    }
                    self.spill.extend(<[LightImage; 3]>::try_from(images).ok());
                }
                level_size = level_size.map(|n| n.div_ceil(2));
            }
            let Some(light) = &self.light else { return Ok(()) };
            let program = self.spill_program;
            gl.use_program(Some(program));
            gl.disable(glow::BLEND);
            gl.bind_vertex_array(Some(self.empty_vao));
            self.set_tone(gl, program, light, tone, image, screen);
            let place = |name: &str| gl.get_uniform_location(program, name);
            gl.uniform_1_i32(place("u_level").as_ref(), 1);
            gl.uniform_1_i32(place("u_room").as_ref(), 2);
            gl.uniform_1_i32(place("u_coarser").as_ref(), 3);
            gl.uniform_1_i32(place("u_coarser_room").as_ref(), 4);
            let (step, factor) = (place("u_step"), place("u_factor"));
            let (direction, has_coarser) = (place("u_direction"), place("u_has_coarser"));
            let is_finest = place("u_is_finest");
            let bind = |unit: u32, image: Option<&LightImage>| {
                gl.active_texture(glow::TEXTURE0 + unit);
                gl.bind_texture(glow::TEXTURE_2D, image.map(|image| image.texture));
            };
            let draw = |number: i32, from: [Option<&LightImage>; 4], to: &LightImage| {
                (1..).zip(from).for_each(|(unit, image)| bind(unit, image));
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(to.framebuffer));
                gl.viewport(0, 0, to.size[0] as i32, to.size[1] as i32);
                gl.uniform_1_i32(step.as_ref(), number);
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
            };
            // The numbers of the steps are those in the shader.
            for (level, value) in tone.spill_factors(image.px_per_point).into_iter().enumerate() {
                let [light, sum, room] = &self.spill[level];
                gl.uniform_1_f32(factor.as_ref(), value);
                if level == 0 {
                    draw(0, [None; 4], light);
                    draw(4, [None; 4], room);
                } else {
                    let [finer, _, finer_room] = &self.spill[level - 1];
                    let from = [Some(finer), Some(finer_room), None, None];
                    draw(2, from, light);
                    draw(5, from, room);
                }
                gl.uniform_2_i32(direction.as_ref(), 1, 0);
                draw(1, [Some(light), None, None, None], sum);
                gl.uniform_2_i32(direction.as_ref(), 0, 1);
                draw(1, [Some(sum), None, None, None], light);
            }
            for level in (0..SPILL_LEVELS).rev() {
                let coarser = self.spill.get(level + 1);
                gl.uniform_1_i32(has_coarser.as_ref(), coarser.is_some() as i32);
                gl.uniform_1_i32(is_finest.as_ref(), (level == 0) as i32);
                let [light, sum, room] = &self.spill[level];
                let (more, of) = (coarser.map(|images| &images[1]), coarser.map(|images| &images[2]));
                draw(3, [Some(light), Some(room), more, of], sum);
            }
            (1..7).for_each(|unit| bind(unit, None));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_vertex_array(None);
        }
        check_errors(gl, "spreading bright light")
    }

    /// Tone-map the image onto the current framebuffer, together with labels and menus if light spills over
    /// them. The caller has set the clip rectangle and a viewport of the whole screen.
    pub fn show(&self, gl: &glow::Context, image: &NightImage, screen: Screen, tone: &Tone) {
        let Some(light) = &self.light else {
            return;
        };
        let program = self.show_program;
        // SAFETY: plain OpenGL calls on the current context.
        unsafe {
            gl.disable(glow::BLEND);
            gl.use_program(Some(program));
            self.set_tone(gl, program, light, tone, image, screen);
            let spill = self.spill.first().map(|[_, sum, _]| sum.texture);
            gl.uniform_1_i32(gl.get_uniform_location(program, "u_has_spill").as_ref(), spill.is_some() as i32);
            gl.uniform_1_i32(gl.get_uniform_location(program, "u_spill").as_ref(), 1);
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, spill);
            gl.uniform_1_i32(gl.get_uniform_location(program, "u_dither").as_ref(), tone.dither as i32);
            gl.bind_vertex_array(Some(self.empty_vao));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.bind_vertex_array(None);
            for unit in [glow::TEXTURE6, glow::TEXTURE5, glow::TEXTURE1, glow::TEXTURE0] {
                gl.active_texture(unit);
                gl.bind_texture(glow::TEXTURE_2D, None);
            }
            gl.enable(glow::BLEND);
        }
    }
}
