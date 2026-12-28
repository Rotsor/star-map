//! OpenGL side of Realistic Night-Sky mode: does what [`crate::night_sky::render`] does on the CPU.
//!
//! 1. [`crate::star_vram`] adds one point per star to a float image, using [`NightGpu::start_dots`].
//! 2. [`NightGpu::add_glows`] adds the halos and spikes of the few stars that are bright enough.
//! 3. [`NightGpu::spill_over`] spreads light that is too bright for its pixel, if the user wants that.
//! 4. [`NightGpu::show`] compresses the sum to screen colors.
//!
//! The first row of the float image is the top one, so all pixel positions are the same as on the CPU.
//! `--verify-gpu-stars` compares the results.

use crate::eye_pattern::{self, EyePattern};
use crate::night_sky::{
    spill_weights, GlowQuad, Optics, Tone, CONTRAST_PIVOT, DOT_PEAK, FADE_POWER, FULL_COLOR_LUM, MAX_HALO_POINTS,
    MAX_SPIKE_POINTS, MAX_SPILL, MIN_ROOM, SKY, SPIKE_HALF_WIDTH_PX, SPIKE_SIGMA_PX, SPILL_LEVELS, SUBPIXELS,
};
use crate::star_gpu::link_program;
use crate::star_vram::{check_errors, STAR_GLSL};
use anyhow::{anyhow, Result};
use eframe::glow::{self, HasContext as _};

/// Half floats: about 53 MB near 4K. Each addition rounds to about 1/2048 of the sum, which does not show,
/// and [`SHOW_FRAGMENT_SHADER`] takes care of overflows next to a star. `RGBA32F` looks the same.
const LIGHT_FORMAT: u32 = glow::RGBA16F;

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
}

const DOT_VERTEX_SHADER: &str = r#"
uniform float u_faintest_mag;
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
    float t = clamp(u_faintest_mag - app_mag, 0.0, 1.0);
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

const vec3 LUMINANCE = vec3(0.2126, 0.7152, 0.0722);
// All light at a pixel.
vec4 light_of(ivec2 at) {
    ivec2 last = textureSize(u_light, 0) - 1;
    // Half floats can overflow to infinity.
    return min(texelFetch(u_light, clamp(at, ivec2(0), last), 0), vec4(1e6));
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
uniform highp sampler2D u_level;
uniform highp sampler2D u_room;
uniform highp sampler2D u_coarser;
uniform highp sampler2D u_coarser_room;
out vec4 f_color;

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
    vec3 share = light / max(room, MIN_ROOM);
    float whole = dot(share, LUMINANCE);
    filled = share / max(whole, 1.0);
    left = 1.0 - min(whole, 1.0);
}
void main() {
    ivec2 at = ivec2(gl_FragCoord.xy);
    vec3 sum = vec3(0.0);
    vec3 share;
    float left;
    if (u_step == TOO_BRIGHT) {
        // Of what a white pixel has.
        vec3 c = light_of(at).rgb / u_white_light;
        sum = min(c * (1.0 - 1.0 / max(dot(c, LUMINANCE), 1.0)) * u_factor, MAX_SPILL);
    } else if (u_step == ROOM) {
        sum = vec3(1.0 - min(dot(light_of(at).rgb, LUMINANCE) / u_white_light, 1.0));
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
            vec2 p = (vec2(at) + 0.5) * 0.5 - 0.5;
            ivec2 corner = ivec2(floor(p));
            vec2 f = fract(p);
            vec3 more = vec3(0.0);
            float of = 0.0;
            for (int i = 0; i < 4; i++) {
                ivec2 next = ivec2(i & 1, i >> 1);
                vec2 part = mix(1.0 - f, f, vec2(next));
                more += part.x * part.y * near(u_coarser, corner + next);
                of += part.x * part.y * near(u_coarser_room, corner + next).r;
            }
            share += left * more / max(of, MIN_ROOM);
        }
        sum = share * room;
    }
    f_color = vec4(sum, 0.0);
}
"#;

const SHOW_FRAGMENT_SHADER: &str = r#"
uniform float u_screen_height_px;
uniform vec2 u_origin_px;
// Image pixels per screen pixel.
uniform float u_scale;
uniform bool u_filter;
uniform bool u_dither;
uniform bool u_has_spill;
uniform highp sampler2D u_spill;
out vec4 f_color;

vec3 tone_map(ivec2 at) {
    vec4 light = light_of(at);
    if (u_has_spill) {
        // The end of Tone::spill_over()
        light *= min(u_white_light / max(dot(light.rgb, LUMINANCE), 1e-9), 1.0);
        ivec2 last = textureSize(u_spill, 0) - 1;
        vec3 more = texelFetch(u_spill, clamp(at, ivec2(0), last), 0).rgb * u_white_light;
        light += vec4(more, dot(more, LUMINANCE));
    }
    // Tone::apply()
    return fit(compress_color(expose(light)));
}
vec3 srgb_from_linear(vec3 c) {
    return mix(1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, c * 12.92, vec3(lessThan(c, vec3(0.0031308))));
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
    vec3 c;
    if (u_filter) {
        // The CPU's image is filtered after tone mapping too. Before, bright stars would grow.
        vec2 p = px - 0.5;
        ivec2 at = ivec2(floor(p));
        vec2 f = fract(p);
        vec3 above = mix(tone_map(at), tone_map(at + ivec2(1, 0)), f.x);
        vec3 below = mix(tone_map(at + ivec2(0, 1)), tone_map(at + ivec2(1, 1)), f.x);
        c = mix(above, below, f.y);
    } else {
        c = tone_map(ivec2(floor(px)));
    }
    c = srgb_from_linear(c);
    if (u_dither) c += dither_step(ivec2(floor(screen_px - u_origin_px))) / 255.0;
    f_color = vec4(c, 1.0);
}
"#;

/// The float image that light is added up in.
struct LightImage {
    framebuffer: glow::Framebuffer,
    texture: glow::Texture,
    size: [usize; 2],
}

impl LightImage {
    /// Leaves the image bound for drawing.
    unsafe fn new(gl: &glow::Context, size: [usize; 2]) -> Result<Self> {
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
            let (format, rgba) = (LIGHT_FORMAT as i32, glow::RGBA);
            gl.tex_image_2d(glow::TEXTURE_2D, 0, format, width, height, 0, rgba, glow::FLOAT, pixels);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            let (target, place) = (glow::TEXTURE_2D, glow::COLOR_ATTACHMENT0);
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, place, target, Some(texture), 0);
            let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
            let made = check_errors(gl, "creating the night sky image").and_then(|()| match status {
                glow::FRAMEBUFFER_COMPLETE => Ok(()),
                _ => Err(anyhow!("drawing to float images is not supported (0x{:04X})", status)),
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
    glow_program: glow::Program,
    show_program: glow::Program,
    /// [`Dot::table`](crate::night_sky::Dot::table) and the size of the dot it is for.
    dot: Option<(f32, glow::Texture)>,
    /// [`EyePattern::table`] and the seed it is for.
    eye: Option<(u32, glow::Texture)>,
    glow_vao: glow::VertexArray,
    glow_vbo: glow::Buffer,
    /// For drawing without any vertex data.
    empty_vao: glow::VertexArray,
    light: Option<LightImage>,
    spill_program: glow::Program,
    /// Images for each level of [`Tone::spill_over`], or none while no light spills: the light that has come
    /// there, the sum with all coarser levels, and the room for light.
    spill: Vec<[LightImage; 3]>,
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
        let glow_program = link_program(
            gl,
            &[&spike_consts, GLOW_VERTEX_SHADER].concat(),
            &[&spike_consts, &eye_consts, GLOW_FRAGMENT_SHADER].concat(),
        )?;
        let show_program =
            link_program(gl, SHOW_VERTEX_SHADER, &[&tone_consts, TONE_GLSL, SHOW_FRAGMENT_SHADER].concat())?;
        let [w0, w1, w2, w3] = spill_weights();
        let spill_consts = format!(
            "const float MAX_SPILL = {MAX_SPILL:?};\nconst float MIN_ROOM = {MIN_ROOM:?};\nconst float SPILL_WEIGHTS[4] = float[4]({w0:?}, {w1:?}, {w2:?}, {w3:?});\n"
        );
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
            let empty_vao = gl.create_vertex_array().map_err(|e| anyhow!(e))?;
            check_errors(gl, "setting up the night sky")?;
            Ok(Self {
                dot_program,
                glow_program,
                show_program,
                dot: None,
                eye: None,
                glow_vao,
                glow_vbo,
                empty_vao,
                light: None,
                spill_program,
                spill: Vec::new(),
            })
        }
    }

    pub fn release(mut self, gl: &glow::Context) {
        self.release_image(gl);
        // SAFETY: the objects were created on this context and are gone with `self`.
        unsafe {
            for program in [self.dot_program, self.glow_program, self.show_program, self.spill_program] {
                gl.delete_program(program);
            }
            for texture in [self.dot.map(|d| d.1), self.eye.map(|e| e.1)].into_iter().flatten() {
                gl.delete_texture(texture);
            }
            gl.delete_buffer(self.glow_vbo);
            gl.delete_vertex_array(self.glow_vao);
            gl.delete_vertex_array(self.empty_vao);
        }
    }

    /// Free the float image, which takes far more video memory than everything else here.
    pub fn release_image(&mut self, gl: &glow::Context) {
        self.release_spill(gl);
        if let Some(light) = self.light.take() {
            // SAFETY: the image was created on this context.
            unsafe { light.release(gl) };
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
                self.light = Some(LightImage::new(gl, size)?);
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

    /// Set the uniforms of [`TONE_GLSL`] for the current program, and bind the light to texture unit 0.
    unsafe fn set_tone(gl: &glow::Context, program: glow::Program, light: &LightImage, tone: &Tone) {
        // SAFETY: the caller made `program` current on this context.
        unsafe {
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
    pub fn spill_over(&mut self, gl: &glow::Context, tone: &Tone, px_per_point: f32) -> Result<()> {
        let Some(size) = self.light.as_ref().map(|light| light.size).filter(|_| tone.spill > 0.0) else {
            self.release_spill(gl);
            return Ok(());
        };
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
                        match LightImage::new(gl, level_size) {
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
            Self::set_tone(gl, program, light, tone);
            let place = |name: &str| gl.get_uniform_location(program, name);
            gl.uniform_1_i32(place("u_level").as_ref(), 1);
            gl.uniform_1_i32(place("u_room").as_ref(), 2);
            gl.uniform_1_i32(place("u_coarser").as_ref(), 3);
            gl.uniform_1_i32(place("u_coarser_room").as_ref(), 4);
            let (step, factor) = (place("u_step"), place("u_factor"));
            let (direction, has_coarser) = (place("u_direction"), place("u_has_coarser"));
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
            for (level, value) in tone.spill_factors(px_per_point).into_iter().enumerate() {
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
                let [light, sum, room] = &self.spill[level];
                let (more, of) = (coarser.map(|images| &images[1]), coarser.map(|images| &images[2]));
                draw(3, [Some(light), Some(room), more, of], sum);
            }
            (1..5).for_each(|unit| bind(unit, None));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_vertex_array(None);
        }
        check_errors(gl, "spreading bright light")
    }

    /// Tone-map the image onto the current framebuffer. The caller has set the clip rectangle and a
    /// viewport of the whole screen, which is `screen_height_px` high.
    pub fn show(
        &self,
        gl: &glow::Context,
        image: &NightImage,
        screen_ppp: f32,
        screen_height_px: u32,
        tone: &Tone,
    ) {
        let Some(light) = &self.light else {
            return;
        };
        let program = self.show_program;
        // SAFETY: plain OpenGL calls on the current context.
        unsafe {
            gl.disable(glow::BLEND);
            gl.use_program(Some(program));
            Self::set_tone(gl, program, light, tone);
            let spill = self.spill.first().map(|[_, sum, _]| sum.texture);
            gl.uniform_1_i32(gl.get_uniform_location(program, "u_has_spill").as_ref(), spill.is_some() as i32);
            gl.uniform_1_i32(gl.get_uniform_location(program, "u_spill").as_ref(), 1);
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, spill);
            uniform(gl, program, "u_screen_height_px", screen_height_px as f32);
            let origin = (image.origin.to_vec2() * screen_ppp).round();
            let location = gl.get_uniform_location(program, "u_origin_px");
            gl.uniform_2_f32(location.as_ref(), origin.x, origin.y);
            uniform(gl, program, "u_scale", image.px_per_point / screen_ppp);
            let filter = gl.get_uniform_location(program, "u_filter");
            gl.uniform_1_i32(filter.as_ref(), !image.is_full_resolution as i32);
            gl.uniform_1_i32(gl.get_uniform_location(program, "u_dither").as_ref(), tone.dither as i32);
            gl.bind_vertex_array(Some(self.empty_vao));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.bind_vertex_array(None);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.enable(glow::BLEND);
        }
    }
}
