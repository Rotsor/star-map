// Draws the stars that `cull.wgsl` has listed. See `src/star_vram.rs` and `src/night_gpu.rs` for the same
// in OpenGL. Missing constants come from `gpu.rs`.

@group(0) @binding(4) var<storage, read> chunks: array<Chunk>;
@group(0) @binding(6) var<storage, read> refs: array<u32>;
// The beginning of `Result`.
struct Draws { draw_0: vec4u }
@group(0) @binding(7) var<storage, read> result: Draws;

struct Listed { star: vec4u, brick: Brick }

fn listed(at: u32) -> Listed {
    let ref_ = refs[at];
    let chunk = ref_ >> 8u;
    return Listed(stars[chunks[chunk].first_star + (ref_ & 255u)], bricks[chunks[chunk].brick]);
}

fn clip(px: vec2f) -> vec4f {
    return vec4f(2.0 * px.x / frame.target_px.x - 1.0, 1.0 - 2.0 * px.y / frame.target_px.y, 0.0, 1.0);
}

// Corner of a square as a strip of two triangles, from -1 to 1.
fn corner(vertex: u32) -> vec2f {
    return vec2f(f32(vertex & 1u), f32(vertex >> 1u)) * 2.0 - 1.0;
}

// ---------------------------------------------------------------------- Data Viz sprites

@group(1) @binding(0) var sprite: texture_2d<f32>;
@group(1) @binding(1) var smooth_sampler: sampler;

struct Sprite {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) color: vec4f,
}

fn sprite_vertex(vertex: u32, at: u32) -> Sprite {
    let found = listed(at);
    let s = read_star(found.star, found.brick);
    let look = sprite_look(s);
    let alpha = floor(look.alpha * 255.0 + 0.5) / 255.0;
    let lift = clamp((look.lum - 6.0) / 8.0, 0.0, 0.55);
    let rgb = mix(star_color(found.star), vec3f(1.0), lift);
    let around = corner(vertex);
    var out: Sprite;
    out.position = clip(on_screen(s.rel) + around * look.radius * frame.px_per_point);
    out.uv = around * 0.5 + 0.5;
    out.color = vec4f(srgb_from_linear(linear_from_srgb(rgb) * alpha), alpha);
    return out;
}

@vertex
fn dim_sprite(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> Sprite {
    return sprite_vertex(v, i);
}

// The bright stars are listed after the others, and drawn on top.
@vertex
fn bright_sprite(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> Sprite {
    return sprite_vertex(v, result.draw_0.y + i);
}

@fragment
fn sprite_fragment(in: Sprite) -> @location(0) vec4f {
    let t = textureSample(sprite, smooth_sampler, in.uv);
    return in.color * vec4f(srgb_from_linear(t.rgb), t.a);
}

// ---------------------------------------------------------------------- Error bars

struct Bar {
    @builtin(position) position: vec4f,
    @location(0) @interpolate(flat) color: vec4f,
    // Distance from the middle of the line in pixels.
    @location(1) off: f32,
}

@vertex
fn bar(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> Bar {
    var out: Bar;
    // Outside of the screen, for every star without one.
    out.position = vec4f(2.0, 2.0, 2.0, 1.0);
    let found = listed(i);
    let s = read_star(found.star, found.brick);
    if (s.plx_err <= 1e-6 || s.dist <= 0.05) { return out; }
    let ends = distance_bounds(s.dist, s.plx_err, frame.bar_sigma) / s.dist - 1.0;
    let near = s.rel + s.pos * ends.x;
    let far = s.rel + s.pos * ends.y;
    if (min(dot(near, frame.forward), dot(far, frame.forward)) <= 0.05) { return out; }
    let a = on_screen(near);
    let along = on_screen(far) - a;
    let length_points = length(along) / frame.px_per_point;
    if (length_points < 1.58 || length_points > 1800.0) { return out; }
    var alpha = 85.0;
    if (frame.mode == MODE_SPRITES) {
        alpha = clamp((0.22 + 0.045 * sprite_look(s).lum) * frame.brightness * 255.0, 32.0, 150.0);
    }
    alpha = floor(alpha) / 255.0;
    let c = corner(v);
    let half_width = 0.45 * frame.px_per_point + 0.5;
    let across = normalize(vec2f(-along.y, along.x));
    out.position = clip(a + along * (c.x * 0.5 + 0.5) + across * c.y * half_width);
    out.off = c.y * half_width;
    out.color = vec4f(srgb_from_linear(linear_from_srgb(star_color(found.star)) * alpha), alpha);
    return out;
}

@fragment
fn bar_fragment(in: Bar) -> @location(0) vec4f {
    return in.color * clamp(0.45 * frame.px_per_point + 0.5 - abs(in.off), 0.0, 1.0);
}

// ---------------------------------------------------------------------- Night sky: dots

@group(1) @binding(2) var dot_table: texture_2d<f32>;
@group(1) @binding(3) var eye_table: texture_2d<f32>;

struct Dot {
    @builtin(position) position: vec4f,
    @location(0) @interpolate(flat) light: vec4f,
    @location(1) @interpolate(flat) middle: vec2i,
    @location(2) @interpolate(flat) subpixel: vec2i,
}

// A color with a luminance of 1.
fn unit_luminance_color(star: vec4u) -> vec3f {
    let rgb = linear_from_srgb(star_color(star));
    return rgb / max(dot(rgb, vec3f(0.2126, 0.7152, 0.0722)), 1e-5);
}

@vertex
fn star_dot(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> Dot {
    let found = listed(i);
    let s = read_star(found.star, found.brick);
    let flux = exposed_flux(s.app_mag);
    // What the glow leaves, per pixel instead of per square point.
    let light = flux * frame.px_per_point * frame.px_per_point * (1.0 - glow_share(flux));
    // `Dot::reach`
    var reach = (frame.dot_reach + 3u) / 4u;
    while (reach < frame.dot_reach
        && light * textureLoad(dot_table, vec2u(reach + 1u, 2u * SUBPIXELS), 0).r >= frame.invisible) { reach++; }
    let px = on_screen(s.rel);
    let whole = floor(px);
    var out: Dot;
    out.middle = vec2i(whole);
    out.subpixel = min(vec2i((px - whole) * f32(SUBPIXELS)), vec2i(i32(SUBPIXELS) - 1));
    // `Dot::shares`
    let factors = vec2f(
        textureLoad(dot_table, vec2i(i32(reach), i32(SUBPIXELS) + out.subpixel.x), 0).r,
        textureLoad(dot_table, vec2i(i32(reach), i32(SUBPIXELS) + out.subpixel.y), 0).r,
    );
    out.light = light * factors.x * factors.y * vec4f(unit_luminance_color(found.star), color_seen(flux));
    // Around the middle of the central pixel, so that it covers whole pixels.
    out.position = clip(whole + 0.5 + corner(v) * (f32(reach) + 0.5));
    return out;
}

@fragment
fn dot_fragment(in: Dot) -> @location(0) vec4f {
    let reach = i32(frame.dot_reach);
    let at = clamp(vec2i(floor(in.position.xy)) - in.middle + reach, vec2i(0), vec2i(2 * reach));
    let across = textureLoad(dot_table, vec2i(at.x, in.subpixel.x), 0).r;
    let down = textureLoad(dot_table, vec2i(at.y, in.subpixel.y), 0).r;
    return in.light * across * down;
}

// ---------------------------------------------------------------------- Night sky: halos and spikes

struct Glow {
    @builtin(position) position: vec4f,
    @location(0) @interpolate(flat) middle: vec2f,
    // Of a spike, or zero for the halo.
    @location(1) @interpolate(flat) direction: vec2f,
    @location(2) @interpolate(flat) radius: f32,
    @location(3) @interpolate(flat) edge: f32,
    @location(4) @interpolate(flat) light: vec4f,
}

@vertex
fn glow(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> Glow {
    let found = listed(result.draw_0.y + i);
    let s = read_star(found.star, found.brick);
    let flux = exposed_flux(s.app_mag);
    // Two triangles for the halo, then two for each line of spikes.
    let part = v / 6u;
    let around = corner(array<u32, 6>(0u, 1u, 2u, 2u, 1u, 3u)[v % 6u]);
    var out: Glow;
    out.position = vec4f(2.0, 2.0, 2.0, 1.0);
    out.middle = on_screen(s.rel);
    var peak = frame.halo_peak;
    var offset = vec2f(0.0);
    if (part == 0u) {
        out.radius = halo_radius(flux);
        let r = out.radius / frame.halo_scale_px;
        out.edge = pow(1.0 + r * r, -1.5);
        offset = around * (out.radius + 1.0);
    } else {
        let spike = frame.spikes[part - 1u];
        out.direction = spike.xy;
        peak = spike.z;
        out.radius = spike_radius(peak, flux);
        out.edge = pow(1.0 + out.radius / frame.spike_scale_px, -2.0);
        // Long and thin. The fragment shader decides on the exact pixels.
        let along = around.x * (out.radius + SPIKE_HALF_WIDTH + 1.0);
        let off = around.y * (SPIKE_HALF_WIDTH + 1.0);
        offset = along * vec2f(spike.x, -spike.y) + off * spike.yx;
    }
    if (out.radius <= 0.0) { return out; }
    out.light = vec4f(unit_luminance_color(found.star), color_seen(flux)) * flux * peak;
    out.position = clip(out.middle + offset);
    return out;
}

// `EyePattern::at`
fn eye_pattern(offset: vec2f) -> f32 {
    let r = length(offset);
    if (r < 1e-3) { return 1.0; }
    let row = min(log(1.0 + r / EYE_ROW_SCALE) * EYE_ROW_STEP, f32(EYE_RADII - 1));
    let column = (atan2(offset.y, offset.x) / 6.28318530718 + 1.0) * f32(EYE_ANGLES);
    let at = vec2i(floor(vec2f(column, row)));
    let x = vec2i(at.x % EYE_ANGLES, (at.x + 1) % EYE_ANGLES);
    let y = vec2i(at.y, min(at.y + 1, EYE_RADII - 1));
    let above = mix(textureLoad(eye_table, vec2i(x.x, y.x), 0).r, textureLoad(eye_table, vec2i(x.y, y.x), 0).r, fract(column));
    let below = mix(textureLoad(eye_table, vec2i(x.x, y.y), 0).r, textureLoad(eye_table, vec2i(x.y, y.y), 0).r, fract(column));
    return mix(above, below, fract(row));
}

@fragment
fn glow_fragment(in: Glow) -> @location(0) vec4f {
    let d = in.position.xy - in.middle;
    var value = 0.0;
    if (all(in.direction == vec2f(0.0))) {
        // Band::add_halo()
        let t = 1.0 / (1.0 + dot(d, d) / (frame.halo_scale_px * frame.halo_scale_px));
        var pattern = 1.0;
        if (frame.has_eye != 0u) { pattern = eye_pattern(d / frame.px_per_point); }
        value = max(t * sqrt(t) - in.edge, 0.0) * pattern;
    } else {
        // Band::add_spikes(), which draws the pixels that this parallelogram touches in their row.
        let px = floor(in.position.xy);
        let extent = in.radius * abs(in.direction) + SPIKE_HALF_WIDTH;
        var x0 = in.middle.x - extent.x;
        var x1 = in.middle.x + extent.x;
        if (abs(in.direction.y) > 1e-3) {
            let middle = in.middle.x - d.y * in.direction.x / in.direction.y;
            let half_width = SPIKE_HALF_WIDTH / abs(in.direction.y);
            x0 = max(x0, middle - half_width);
            x1 = min(x1, middle + half_width);
        }
        if (px.x < floor(x0) || px.x > floor(x1) || px.y < floor(in.middle.y - extent.y)
            || px.y > floor(in.middle.y + extent.y)) { discard; }
        let along = abs(d.x * in.direction.x - d.y * in.direction.y);
        let off = d.x * in.direction.y + d.y * in.direction.x;
        let falloff = 1.0 / (1.0 + along / frame.spike_scale_px);
        value = (falloff * falloff - in.edge) * exp(-0.5 * off * off / (SPIKE_SIGMA * SPIKE_SIGMA));
    }
    return in.light * max(value, 0.0);
}
