// What `Tone` in `src/night_sky.rs` does with the light of one pixel (shared by desktop and web).

struct Show {
    // Of the image on screen, in pixels.
    origin_px: vec2f,
    // Image pixels per screen pixel.
    scale: f32,
    filtered: u32,
    sky: vec3f,
    full_color_lum: f32,
    dither: u32,
    // The third is `Tone::whites`.
    contrast: f32, contrast_pivot: f32, hard_whites: f32,
    colored_whites: f32, gray_dark: f32,
    // Size of a pixel of the haze in pixels of the image, or 0 if there is none.
    haze_cell_px: f32, haze_exposure: f32,
    // The rows of `Tone::color_matrix`
    color_matrix: array<vec4f, 2>,
    // `Tone::spill_factors`
    spill_factors: array<vec4f, 2>,
    // `Tone::white_light`
    white_light: f32,
    has_spill: u32,
    // How far the images for spilled light reach beyond that of the stars on the left and at the top.
    around: vec2i,
    // Whether light spills over labels and menus.
    over_menus: u32,
    // Physical screen pixels per CSS pixel while the custom CSS cursor blocks light, or 0 when off.
    cursor_dpr: f32,
    // Hotspot of the custom CSS cursor in physical screen pixels.
    cursor_px: vec2f,
    // The middle of the view in pixels of the image, 1 / (focal length in pixels)^2, and how far `lens_gain` goes.
    lens: vec4f,
}
@group(0) @binding(0) var<uniform> show: Show;
@group(0) @binding(1) var light: texture_2d<f32>;
@group(0) @binding(2) var other: texture_2d<f32>;
@group(0) @binding(5) var haze: texture_2d<f32>;
@group(0) @binding(6) var haze_sampler: sampler;
// Labels and menus, and how much of the sky they cover, if light spills over them. See `interface.rs`.
@group(0) @binding(7) var menus: texture_2d<f32>;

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

// The haze at a place in the image, smoothly enlarged by a cubic B-spline. It has a margin of two pixels. The same as
// in `src/haze/desktop.rs`.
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
fn compress(light: f32) -> f32 {
    return min(light * (1.0 + light * show.hard_whites * show.hard_whites) / (1.0 + light), 1.0);
}

// `Tone::expose`
fn expose(light: vec4f) -> vec3f {
    let sum = light.rgb;
    let colored = light.a;
    let lum = dot(sum, LUMINANCE);
    if (lum <= 0.0) { return show.sky; }
    var seen = 1.0;
    if (lum < show.full_color_lum) { seen = pow(lum / show.full_color_lum, 0.65) * 0.75 + 0.25; }
    seen = max(seen, min(colored / lum, 1.0));
    seen = 1.0 + (seen - 1.0) * show.gray_dark;
    var gain = 1.0;
    if (show.contrast != 1.0) { gain = pow(lum / show.contrast_pivot, show.contrast - 1.0); }
    let from_gray = vec3f(sum.r - lum, min(sum.b - lum, 0.0), max(sum.b - lum, 0.0));
    let red = dot(show.color_matrix[0].xyz, from_gray);
    let blue = dot(show.color_matrix[1].xyz, from_gray);
    let green = -(LUMINANCE.r * red + LUMINANCE.b * blue) / LUMINANCE.g;
    return show.sky + max(lum + vec3f(red, green, blue) * seen, vec3f(0.0)) * gain;
}

// A flat image stretches the sky away from its middle, by 1 / cos^3 of the angle in area. That thins out the light of stars
// and haze, which is added up by pixel. In wide views of the 2D sky, this makes up for it, so that they have no dark edges.
fn lens_gain(px: vec2f) -> f32 {
    if (show.lens.w == 0.0) { return 1.0; }
    let d = px - show.lens.xy;
    return pow(1.0 + dot(d, d) * show.lens.z, show.lens.w);
}

// All light at a pixel, with the haze. Nothing else reads either of them, so no
// step can treat the haze in another way than the stars.
fn light_of(at: vec2i) -> vec4f {
    let last = vec2i(textureDimensions(light)) - 1;
    // Half floats can overflow to infinity.
    let all = min(textureLoad(light, clamp(at, vec2i(0), last), 0), vec4f(1e6));
    let px = vec2f(at) + 0.5;
    return (all + vec4f(haze_at(px), 0.0)) * lens_gain(px);
}

// `Tone::compress_color`
fn compress_color(c: vec3f) -> vec3f {
    let lum = dot(c, LUMINANCE);
    return c * (compress(lum) / max(lum, 1e-9));
}

// `fade_color` in `src/night_sky.rs`
fn fade_color(c: vec3f, share: f32) -> vec3f {
    let lms = pow(max(vec3f(
        dot(c, vec3f(0.41222146, 0.53633255, 0.051445995)),
        dot(c, vec3f(0.2119035, 0.6806995, 0.10739696)),
        dot(c, vec3f(0.08830246, 0.28171885, 0.6299787)),
    ), vec3f(0.0)), vec3f(1.0 / 3.0));
    let gray = dot(lms, vec3f(0.21045426, 0.7936178, -0.004072047));
    let faded = gray + (lms - gray) * share;
    let cubes = faded * faded * faded;
    return max(vec3f(
        dot(cubes, vec3f(4.0767417, -3.3077116, 0.23096994)),
        dot(cubes, vec3f(-1.268438, 2.6097574, -0.34131938)),
        dot(cubes, vec3f(-0.0041960863, -0.7034186, 1.7076147)),
    ), vec3f(0.0));
}

// `Tone::fit`
fn fit(c: vec3f) -> vec3f {
    let peak = largest(c);
    let dimmed = pow(1.0 + pow(peak, FADE_POWER), -show.colored_whites / FADE_POWER);
    let rgb = c * dimmed;
    let whole = dot(rgb, LUMINANCE);
    let excess = (peak * dimmed - whole) / max(1.0 - whole, 1e-6);
    if (excess < 0.1) { return min(rgb, vec3f(1.0)); }
    var faded = fade_color(rgb, pow(1.0 + pow(excess, FADE_POWER), -1.0 / FADE_POWER));
    let lum = min(whole, 1.0);
    faded *= lum / max(dot(faded, LUMINANCE), 1e-9);
    let part = min((1.0 - lum) / max(largest(faded) - lum, 1e-6), 1.0);
    return clamp(lum + (faded - lum) * part, vec3f(0.0), vec3f(1.0));
}

// `Tone::apply`
fn apply(light: vec4f) -> vec3f {
    return fit(compress_color(expose(light)));
}

// The share of white that this light still lacks.
fn room_beside(light: vec4f) -> f32 {
    return 1.0 - min(dot(light.rgb, LUMINANCE) / show.white_light, 1.0);
}

fn is_sky(at: vec2i) -> bool {
    return all(at >= vec2i(0)) && all(at < vec2i(textureDimensions(light)));
}

fn srgb_from_linear(c: vec3f) -> vec3f {
    return select(1.055 * pow(c, vec3f(1.0 / 2.4)) - 0.055, c * 12.92, c < vec3f(0.0031308));
}

fn linear_from_srgb(c: vec3f) -> vec3f {
    return select(pow((c + 0.055) / 1.055, vec3f(2.4)), c / 12.92, c < vec3f(0.04045));
}

fn menus_px(px: vec2i) -> vec4f {
    return textureLoad(menus, clamp(px, vec2i(0), vec2i(textureDimensions(menus)) - 1), 0);
}

// What egui makes of the sky by drawing labels and menus on it.
fn below_menus(shown: vec3f, over: vec4f) -> vec3f {
    return min(linear_from_srgb(srgb_from_linear(shown) * (1.0 - over.a) + over.rgb), vec3f(1.0));
}

// White light that looks as bright as this color, the inverse of `apply`. So labels and menus can get more light
// in the same way as the sky.
fn light_like(shown: vec3f) -> vec4f {
    let s = min(dot(shown, LUMINANCE), 1.0);
    let w = show.hard_whites * show.hard_whites;
    let exposed = 2.0 * s / (1.0 - s + sqrt((1.0 - s) * (1.0 - s) + 4.0 * w * s));
    let own = max(exposed - dot(show.sky, LUMINANCE), 0.0);
    let all = show.contrast_pivot * pow(own / show.contrast_pivot, 1.0 / show.contrast);
    return vec4f(min(all, show.white_light));
}
