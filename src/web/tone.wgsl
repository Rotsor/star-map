// What `Tone` in `src/night_sky.rs` does with the light of one pixel, like `TONE_GLSL` in `src/night_gpu.rs`.

struct Show {
    // Of the image on screen, in pixels.
    origin_px: vec2f,
    // Image pixels per screen pixel.
    scale: f32,
    filtered: u32,
    sky: vec3f,
    full_color_lum: f32,
    dither: u32,
    contrast: f32, contrast_pivot: f32, hard_whites: f32,
    colored_whites: f32, gray_dark: f32,
    // Size of a pixel of the haze in pixels of the image, or 0 if there is none.
    haze_cell_px: f32, haze_exposure: f32,
    // `Tone::spill_factors`
    spill_factors: array<vec4f, 2>,
}
@group(0) @binding(0) var<uniform> show: Show;
@group(0) @binding(1) var light: texture_2d<f32>;
@group(0) @binding(2) var other: texture_2d<f32>;
@group(0) @binding(5) var haze: texture_2d<f32>;
@group(0) @binding(6) var haze_sampler: sampler;

// One triangle around the whole viewport.
fn viewport_corner(v: u32) -> vec4f {
    return vec4f(vec2f(f32(v & 1u), f32(v >> 1u)) * 4.0 - 1.0, 0.0, 1.0);
}

@vertex
fn everywhere(@builtin(vertex_index) v: u32) -> @builtin(position) vec4f {
    return viewport_corner(v);
}

const LUMINANCE = vec3f(0.2126, 0.7152, 0.0722);

fn largest(c: vec3f) -> f32 {
    return max(max(c.r, c.g), c.b);
}

// The haze at a place in the image, smoothly enlarged by a cubic B-spline. It has a margin of two pixels.
fn haze_at(px: vec2f) -> vec3f {
    if (show.haze_cell_px == 0.0) { return vec3f(0.0); }
    let size = vec2f(textureDimensions(haze));
    let p = clamp(px / show.haze_cell_px + 2.0, vec2f(1.0), size - 1.0) - 0.5;
    let i = floor(p);
    let f = p - i;
    let f2 = f * f;
    let w0 = (1.0 - f) * (1.0 - f) * (1.0 - f) / 6.0;
    let w1 = (3.0 * f2 * f - 6.0 * f2 + 4.0) / 6.0;
    let w3 = f2 * f / 6.0;
    let g0 = w0 + w1;
    let g1 = 1.0 - g0;
    let a = (i - 0.5 + w1 / g0) / size;
    let b = (i + 1.5 + w3 / g1) / size;
    let top = textureSampleLevel(haze, haze_sampler, a, 0.0).rgb * g0.x
        + textureSampleLevel(haze, haze_sampler, vec2f(b.x, a.y), 0.0).rgb * g1.x;
    let bottom = textureSampleLevel(haze, haze_sampler, vec2f(a.x, b.y), 0.0).rgb * g0.x
        + textureSampleLevel(haze, haze_sampler, b, 0.0).rgb * g1.x;
    return (top * g0.y + bottom * g1.y) * show.haze_exposure;
}

// `Tone::compress`
fn compress(light: vec3f) -> vec3f {
    return min(light * (1.0 + light * show.hard_whites * show.hard_whites) / (1.0 + light), vec3f(1.0));
}

// `Tone::expose`, with the haze, which only the web version has.
fn expose(at: vec2i) -> vec3f {
    let last = vec2i(textureDimensions(light)) - 1;
    // Half floats can overflow to infinity.
    let all = min(textureLoad(light, clamp(at, vec2i(0), last), 0), vec4f(1e6));
    let sum = all.rgb + haze_at(vec2f(at) + 0.5);
    let lum = dot(sum, LUMINANCE);
    var c = show.sky;
    if (lum > 0.0) {
        var color = 1.0;
        if (lum < show.full_color_lum) { color = pow(lum / show.full_color_lum, 0.65) * 0.75 + 0.25; }
        color = max(color, min(all.a / lum, 1.0));
        color = 1.0 + (color - 1.0) * show.gray_dark;
        var gain = 1.0;
        if (show.contrast != 1.0) { gain = pow(lum / show.contrast_pivot, show.contrast - 1.0); }
        c += max(lum + (sum - lum) * color, vec3f(0.0)) * gain;
    }
    return c;
}

// `Tone::show`
fn tone_show(c: vec3f) -> vec3f {
    let white = compress(c);
    if (show.colored_whites <= 0.0) { return white; }
    let whole = dot(c, LUMINANCE);
    let gain = compress(vec3f(whole)).r / max(whole, 1e-9);
    return mix(white, min(c * gain, vec3f(1.0)), show.colored_whites);
}
