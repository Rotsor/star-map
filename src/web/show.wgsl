// Compresses the light of the night sky to screen colors, like `SHOW_FRAGMENT_SHADER` in `src/night_gpu.rs`.

struct Show {
    // Of the image on screen, in pixels.
    origin_px: vec2f,
    // Image pixels per screen pixel.
    scale: f32,
    filtered: u32,
    sky: vec3f,
    full_color_lum: f32,
}
@group(0) @binding(0) var<uniform> show: Show;
@group(0) @binding(1) var light: texture_2d<f32>;

@vertex
fn everywhere(@builtin(vertex_index) v: u32) -> @builtin(position) vec4f {
    // One triangle around the whole viewport.
    return vec4f(vec2f(f32(v & 1u), f32(v >> 1u)) * 4.0 - 1.0, 0.0, 1.0);
}

// ToneMap::map() up to the conversion to sRGB.
fn tone_map(at: vec2i) -> vec3f {
    let last = vec2i(textureDimensions(light)) - 1;
    // Half floats can overflow to infinity.
    let sum = min(textureLoad(light, clamp(at, vec2i(0), last), 0).rgb, vec3f(1e6));
    let lum = dot(sum, vec3f(0.2126, 0.7152, 0.0722));
    var c = show.sky;
    if (lum > 0.0) {
        var color = 1.0;
        if (lum < show.full_color_lum) { color = pow(lum / show.full_color_lum, 0.65) * 0.75 + 0.25; }
        c += max(lum + (sum - lum) * color, vec3f(0.0));
    }
    return c / (1.0 + c);
}

@fragment
fn show_fragment(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let px = (position.xy - show.origin_px) * show.scale;
    var c: vec3f;
    if (show.filtered != 0u) {
        // Filtered after tone mapping. Before, bright stars would grow.
        let p = px - 0.5;
        let at = vec2i(floor(p));
        let f = fract(p);
        c = mix(
            mix(tone_map(at), tone_map(at + vec2i(1, 0)), f.x),
            mix(tone_map(at + vec2i(0, 1)), tone_map(at + vec2i(1, 1)), f.x),
            f.y,
        );
    } else {
        c = tone_map(vec2i(floor(px)));
    }
    return vec4f(select(1.055 * pow(c, vec3f(1.0 / 2.4)) - 0.055, c * 12.92, c < vec3f(0.0031308)), 1.0);
}
