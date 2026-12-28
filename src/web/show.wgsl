// Compresses the light of the night sky to screen colors, like `SHOW_FRAGMENT_SHADER` in `src/night_gpu.rs`.
// `other` is the part of the room in each pixel that light fills which was too bright for others.

fn spilled(at: vec2i) -> vec3f {
    let last = vec2i(textureDimensions(other)) - 1;
    return textureLoad(other, clamp(at + show.around, vec2i(0), last), 0).rgb;
}

// The end of `Tone::spill_over`, for light that fills this part of the room.
fn with_spill(light: vec4f, share: vec3f) -> vec4f {
    let more = share * room_beside(light) * show.white_light;
    let kept = min(show.white_light / max(dot(light.rgb, LUMINANCE), 1e-9), 1.0);
    return light * kept + vec4f(more, dot(more, LUMINANCE));
}

fn tone_map(at: vec2i, has_spill: bool) -> vec3f {
    let sum = light_of(at);
    if (has_spill) { return apply(with_spill(sum, spilled(at))); }
    return apply(sum);
}

// `dither_step` in `src/night_sky.rs`
fn dither_step(px: vec2u) -> f32 {
    var rank = 0u;
    for (var bit = 0u; bit < 3u; bit++) {
        rank = (rank << 2u) | ((((px.x ^ px.y) >> bit) & 1u) << 1u) | ((px.y >> bit) & 1u);
    }
    return (f32(rank) + 0.5) / 64.0 - 0.5;
}

// The sky without labels and menus.
fn sky_at(px: vec2f, has_spill: bool) -> vec3f {
    if (show.filtered == 0u) { return tone_map(vec2i(floor(px)), has_spill); }
    // Filtered after tone mapping. Before, bright stars would grow.
    let p = px - 0.5;
    let at = vec2i(floor(p));
    let f = fract(p);
    return mix(
        mix(tone_map(at, has_spill), tone_map(at + vec2i(1, 0), has_spill), f.x),
        mix(tone_map(at + vec2i(0, 1), has_spill), tone_map(at + vec2i(1, 1), has_spill), f.x),
        f.y,
    );
}

// The part of the room that spilled light fills.
fn share_at(px: vec2f) -> vec3f {
    if (show.filtered == 0u) { return spilled(vec2i(floor(px))); }
    let p = px - 0.5;
    let at = vec2i(floor(p));
    let f = fract(p);
    return mix(
        mix(spilled(at), spilled(at + vec2i(1, 0)), f.x),
        mix(spilled(at + vec2i(0, 1)), spilled(at + vec2i(1, 1)), f.x),
        f.y,
    );
}

// The light that spills over labels and menus, for blending with `1 - (1 - old) * (1 - new)`. That gives the
// right shade where the old one is as in `menus`, and never too much anywhere else.
@fragment
fn lit_fragment(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let px = (position.xy - show.origin_px) * show.scale;
    let share = share_at(px);
    if (largest(share) <= 0.0) { discard; }
    let over = menus_px(vec2i(floor(position.xy)));
    var before = sky_at(px, false);
    var after: vec3f;
    if (all(over == vec4f(0.0))) {
        after = sky_at(px, true);
    } else {
        // Labels and menus keep their colors, and only get what the light adds.
        before = below_menus(before, over);
        let own = light_like(before);
        after = clamp(before + apply(with_spill(own, share)) - apply(own), vec3f(0.0), vec3f(1.0));
    }
    let old = srgb_from_linear(before);
    // Where there is no room, the limit of the other formula.
    let part = (srgb_from_linear(after) - old) / max(1.0 - old, vec3f(1e-3));
    var added = select(part, share, old > vec3f(0.999));
    if (show.dither != 0u) { added += added * dither_step(vec2u(position.xy)) / 255.0; }
    return vec4f(clamp(added, vec3f(0.0), vec3f(1.0)), 0.0);
}

@fragment
fn show_fragment(@builtin(position) position: vec4f) -> @location(0) vec4f {
    var c = srgb_from_linear(sky_at((position.xy - show.origin_px) * show.scale, show.has_spill != 0u && show.over_menus == 0u));
    if (show.dither != 0u) { c += dither_step(vec2u(position.xy - show.origin_px)) / 255.0; }
    return vec4f(c, 1.0);
}
