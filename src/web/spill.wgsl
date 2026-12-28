// Spreads light that is too bright for its pixel, like `Tone::spill_over` in `src/night_sky.rs`. Each entry
// point is one step. They read `light` and draw to another image of the same or the next level. In all of them,
// 1 is the light of a white pixel.

@group(0) @binding(3) var rooms: texture_2d<f32>;
@group(0) @binding(4) var coarser_rooms: texture_2d<f32>;

struct Spill {
    @builtin(position) position: vec4f,
    @location(0) @interpolate(flat) factor: f32,
    @location(1) @interpolate(flat) level: u32,
}

// The number of the instance is that of the level.
@vertex
fn spill_vertex(@builtin(vertex_index) v: u32, @builtin(instance_index) level: u32) -> Spill {
    return Spill(viewport_corner(v), show.spill_factors[level >> 2u][level & 3u], level);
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
    left: f32,
}

// `Tone::fill`
fn fill(light: vec3f, room: f32) -> Fill {
    let wanted = light / max(room, MIN_ROOM);
    let whole = dot(wanted, LUMINANCE);
    let used = 1.0 / sqrt(1.0 + whole * whole);
    return Fill(wanted * used, 1.0 - whole * used);
}

// Labels and menus at a pixel of the image of the stars.
fn menus_at(at: vec2i) -> vec4f {
    if (show.over_menus == 0u) { return vec4f(0.0); }
    let screen_px = (vec2f(at) + 0.5) / show.scale + show.origin_px;
    if (show.filtered == 0u) { return menus_px(vec2i(floor(screen_px))); }
    let corner = vec2i(floor(screen_px - 0.5));
    let f = fract(screen_px - 0.5);
    return mix(
        mix(menus_px(corner), menus_px(corner + vec2i(1, 0)), f.x),
        mix(menus_px(corner + vec2i(0, 1)), menus_px(corner + vec2i(1, 1)), f.x),
        f.y,
    );
}

// How much of a star-image pixel is covered by the custom CSS cursor (0 when off).
// `CURSOR_*` constants come from `cursor.rs` and match the SVG polygon + round stroke.
fn cursor_at(at: vec2i) -> f32 {
    if (show.cursor_dpr <= 0.0) { return 0.0; }
    let screen_px = (vec2f(at) + 0.5) / show.scale + show.origin_px;
    let p = (screen_px - show.cursor_px) / show.cursor_dpr;
    let aa = 1.0 / (show.scale * show.cursor_dpr);
    let pad = CURSOR_STROKE_HALF + aa;
    if (p.x < -pad || p.x > CURSOR_MAX.x + pad || p.y < -pad || p.y > CURSOR_MAX.y + pad) {
        return 0.0;
    }
    var verts = CURSOR_VERTS;
    var d = dot(p - verts[0], p - verts[0]);
    var s = 1.0;
    var j = CURSOR_COUNT - 1u;
    for (var i = 0u; i < CURSOR_COUNT; i++) {
        let a = verts[j];
        let b = verts[i];
        let e = a - b;
        let w = p - b;
        let q = w - e * clamp(dot(w, e) / dot(e, e), 0.0, 1.0);
        d = min(d, dot(q, q));
        let c = vec3<bool>((p.y >= b.y), (p.y < a.y), (e.x * w.y > e.y * w.x));
        if (all(c) || all(!c)) { s = -s; }
        j = i;
    }
    let sd = s * sqrt(d) - CURSOR_STROKE_HALF;
    return clamp(0.5 - sd / aa, 0.0, 1.0);
}

// Without the light behind labels, menus and the custom cursor.
@fragment
fn too_bright(in: Spill) -> @location(0) vec4f {
    let at = vec2i(floor(in.position.xy)) - show.around;
    if (!is_sky(at)) { return vec4f(0.0); }
    let visible = (1.0 - menus_at(at).a) * (1.0 - cursor_at(at));
    let c = light_of(at).rgb * visible / show.white_light;
    let part = 1.0 - 1.0 / max(dot(c, LUMINANCE), 1.0);
    return vec4f(min(c * (part * in.factor), vec3f(MAX_SPILL)), 0.0);
}

@fragment
fn room(in: Spill) -> @location(0) vec4f {
    let at = vec2i(floor(in.position.xy)) - show.around;
    var sky = vec4f(0.0);
    if (is_sky(at)) { sky = light_of(at); }
    let over = menus_at(at);
    if (any(over != vec4f(0.0))) { sky = light_like(below_menus(apply(sky), over)); }
    sky *= (1.0 - cursor_at(at));
    return vec4f(room_beside(sky), 0.0, 0.0, 0.0);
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
        let space = near(rooms, from_px).r;
        let more = max(bright - fill(bright, space).share * space, vec3f(0.0));
        sum += 0.25 * min(more * in.factor, vec3f(MAX_SPILL));
    }
    return vec4f(sum, 0.0);
}

@fragment
fn coarser_room(in: Spill) -> @location(0) vec4f {
    let at = vec2i(floor(in.position.xy));
    var sum = 0.0;
    for (var i = 0; i < 4; i++) {
        let from_px = 2 * at + vec2i(i & 1, i >> 1u);
        let space = near(rooms, from_px).r;
        sum += 0.25 * fill(light_at(from_px), space).left * space;
    }
    return vec4f(sum, 0.0, 0.0, 0.0);
}

// `other` is the result of this step on the next level, or black.
@fragment
fn fill_level(in: Spill) -> @location(0) vec4f {
    let at = vec2i(floor(in.position.xy));
    let corner = (at + 1) / 2 - 2;
    let is_finest = in.level == 0u;
    let parts = select(SPILL_SMOOTH, SPILL_FINEST, is_finest);
    let across = select(parts.wzyx, parts, (at.x & 1) == 0);
    let down = select(parts.wzyx, parts, (at.y & 1) == 0);
    let first = select(0, 1, is_finest);
    var more = vec3f(0.0);
    var space = 0.0;
    for (var j = first; j < 4 - first; j++) {
        for (var i = first; i < 4 - first; i++) {
            let part = across[i] * down[j];
            more += part * near(other, corner + vec2i(i, j));
            space += part * near(coarser_rooms, corner + vec2i(i, j)).r;
        }
    }
    let own = near(rooms, at).r;
    let filled = fill(near(light, at), own);
    let share = filled.share + filled.left * more / max(space, MIN_ROOM);
    // `show.wgsl` multiplies the finest level, because it knows the room more exactly.
    return vec4f(select(share * own, share, is_finest), 0.0);
}
