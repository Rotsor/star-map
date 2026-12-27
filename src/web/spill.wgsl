// Spreads light that is too bright for its pixel, like `Tone::spill_over` in `src/night_sky.rs`. Each entry
// point is one step. They read `light` and draw to another image of the same or the next level.

@group(0) @binding(3) var rooms: texture_2d<f32>;
@group(0) @binding(4) var coarser_rooms: texture_2d<f32>;

struct Spill {
    @builtin(position) position: vec4f,
    @location(0) @interpolate(flat) factor: f32,
}

// The number of the instance is that of the level.
@vertex
fn spill_vertex(@builtin(vertex_index) v: u32, @builtin(instance_index) level: u32) -> Spill {
    return Spill(viewport_corner(v), show.spill_factors[level >> 2u][level & 3u]);
}

fn near(image: texture_2d<f32>, at: vec2i) -> vec3f {
    return textureLoad(image, clamp(at, vec2i(0), vec2i(textureDimensions(image)) - 1), 0).rgb;
}

// Light, which is gone beyond the edge.
fn light_at(at: vec2i) -> vec3f {
    if (any(at < vec2i(0)) || any(at >= vec2i(textureDimensions(light)))) { return vec3f(0.0); }
    return textureLoad(light, at, 0).rgb;
}

struct Fill {
    share: vec3f,
    left: vec3f,
}

// `Tone::fill`
fn fill(light: vec3f, room: vec3f) -> Fill {
    let share = light / max(room, vec3f(MIN_ROOM));
    let most = largest(share);
    let own = min(share, vec3f(1.0));
    return Fill(
        mix(own, share / max(most, 1.0), show.colored_whites),
        1.0 - mix(own, vec3f(min(most, 1.0)), show.colored_whites),
    );
}

@fragment
fn too_bright(in: Spill) -> @location(0) vec4f {
    let c = expose(vec2i(floor(in.position.xy)));
    let same = c * (1.0 - 1.0 / max(largest(c), 1.0));
    let more = mix(max(c - 1.0, vec3f(0.0)), same, show.colored_whites);
    return vec4f(min(more * in.factor, vec3f(MAX_SPILL)), 0.0);
}

// `Tone::room`
@fragment
fn room(in: Spill) -> @location(0) vec4f {
    let c = tone_show(expose(vec2i(floor(in.position.xy))));
    return vec4f(mix(1.0 - c, vec3f(1.0 - largest(c)), show.colored_whites), 0.0);
}

fn blur(position: vec4f, direction: vec2i) -> vec4f {
    let at = vec2i(floor(position.xy));
    var sum = near(light, at) * SPILL_WEIGHTS[0];
    for (var i = 1; i < 4; i++) {
        sum += SPILL_WEIGHTS[i] * (light_at(at - i * direction) + light_at(at + i * direction));
    }
    return vec4f(sum, 0.0);
}

@fragment
fn blur_across(in: Spill) -> @location(0) vec4f {
    return blur(in.position, vec2i(1, 0));
}

@fragment
fn blur_down(in: Spill) -> @location(0) vec4f {
    return blur(in.position, vec2i(0, 1));
}

@fragment
fn coarser(in: Spill) -> @location(0) vec4f {
    let at = vec2i(floor(in.position.xy));
    var sum = vec3f(0.0);
    for (var i = 0; i < 4; i++) {
        let from_px = 2 * at + vec2i(i & 1, i >> 1u);
        let bright = light_at(from_px);
        let space = near(rooms, from_px);
        let more = max(bright - fill(bright, space).share * space, vec3f(0.0));
        sum += 0.25 * min(more * in.factor, vec3f(MAX_SPILL));
    }
    return vec4f(sum, 0.0);
}

@fragment
fn coarser_room(in: Spill) -> @location(0) vec4f {
    let at = vec2i(floor(in.position.xy));
    var sum = vec3f(0.0);
    for (var i = 0; i < 4; i++) {
        let from_px = 2 * at + vec2i(i & 1, i >> 1u);
        let space = near(rooms, from_px);
        sum += 0.25 * fill(light_at(from_px), space).left * space;
    }
    return vec4f(sum, 0.0);
}

// `other` is the result of this step on the next level, or black.
@fragment
fn fill_level(in: Spill) -> @location(0) vec4f {
    let at = vec2i(floor(in.position.xy));
    let p = (vec2f(at) + 0.5) * 0.5 - 0.5;
    let corner = vec2i(floor(p));
    let f = fract(p);
    var more = vec3f(0.0);
    var space = vec3f(0.0);
    for (var i = 0; i < 4; i++) {
        let next = vec2i(i & 1, i >> 1u);
        let part = mix(1.0 - f, f, vec2f(next));
        more += part.x * part.y * near(other, corner + next);
        space += part.x * part.y * near(coarser_rooms, corner + next);
    }
    let own = near(rooms, at);
    let filled = fill(near(light, at), own);
    return vec4f((filled.share + filled.left * more / max(space, vec3f(MIN_ROOM))) * own, 0.0);
}
