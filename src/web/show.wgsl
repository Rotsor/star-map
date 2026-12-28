// Compresses the light of the night sky to screen colors, like `SHOW_FRAGMENT_SHADER` in `src/night_gpu.rs`.
// `other` is the light to add from pixels that are too bright.

fn tone_map(at: vec2i) -> vec3f {
    var sum = light_of(at);
    if (show.has_spill != 0u) {
        // The end of `Tone::spill_over`
        sum *= min(show.white_light / max(dot(sum.rgb, LUMINANCE), 1e-9), 1.0);
        let last = vec2i(textureDimensions(other)) - 1;
        let more = textureLoad(other, clamp(at, vec2i(0), last), 0).rgb * show.white_light;
        sum += vec4f(more, dot(more, LUMINANCE));
    }
    // `Tone::apply`
    return fit(compress_color(expose(sum)));
}

// `dither_step` in `src/night_sky.rs`
fn dither_step(px: vec2u) -> f32 {
    var rank = 0u;
    for (var bit = 0u; bit < 3u; bit++) {
        rank = (rank << 2u) | ((((px.x ^ px.y) >> bit) & 1u) << 1u) | ((px.y >> bit) & 1u);
    }
    return (f32(rank) + 0.5) / 64.0 - 0.5;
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
    c = select(1.055 * pow(c, vec3f(1.0 / 2.4)) - 0.055, c * 12.92, c < vec3f(0.0031308));
    if (show.dither != 0u) { c += dither_step(vec2u(position.xy - show.origin_px)) / 255.0; }
    return vec4f(c, 1.0);
}
