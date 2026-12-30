// Chooses the stars to draw, on the graphics card. The CPU only lists the bricks that may have some.
//
// `cull` looks at every star of these bricks and marks those to draw. `scan_chunks` and `scan_groups` add
// up how many come before each chunk, and `emit` writes the list. So the list is always in the same order,
// and stars that overlap do not flicker. It also finds the star under the pointer.

@group(0) @binding(4) var<storage, read_write> chunks: array<Chunk>;
@group(0) @binding(5) var<storage, read_write> groups: array<Group>;
@group(0) @binding(6) var<storage, read_write> refs: array<u32>;
@group(0) @binding(7) var<storage, read_write> result: Result;

// 256 chunks.
struct Group { count_0: u32, count_1: u32, best: u32, best_chunk: u32 }

struct Result {
    // Arguments for drawing: vertices, instances, first vertex, first instance.
    draw_0: vec4u,
    draw_1: vec4u,
    draw_bars: vec4u,
    count_0: u32, count_1: u32, best: u32, best_brick: u32,
    best_star: vec4u,
    best_offset: vec4f,
}

const NONE = 0xffffffffu;
const MAX_ERROR_BARS = 100000u;

var<workgroup> mask: array<atomic<u32>, 16>;
var<workgroup> best: atomic<u32>;

fn within(p: vec2f, area: vec4f) -> bool {
    return all(p >= area.xy) && all(p <= area.zw);
}

fn mark(list: u32, i: u32) {
    atomicOr(&mask[list * 8u + (i >> 5u)], 1u << (i & 31u));
}

// Compete for being the star under the pointer. The lowest squared distance minus bonus wins, in points.
fn aim(i: u32, px: vec2f, reach: f32, bonus: f32) {
    let away = (px - frame.pointer_px) / frame.px_per_point;
    let d2 = dot(away, away);
    if (d2 <= reach * reach) {
        let score = u32(clamp((d2 - bonus + 64.0) * 32768.0, 0.0, 16777214.0));
        atomicMin(&best, (score << 8u) | i);
    }
}

fn look_at(i: u32, brick: Brick, star: vec4u) {
    let s = read_star(star, brick);
    if (!s.shown) { return; }
    if (frame.mode == MODE_COUNT) {
        mark(0u, i);
        return;
    }
    if (frame.mode == MODE_SPRITES) {
        if (s.depth <= 0.05) { return; }
        let px = on_screen(s.rel);
        let look = sprite_look(s);
        if (look.alpha <= 0.0 || !within(px, frame.bounds)) { return; }
        mark(select(0u, 1u, look.lum >= frame.bright_lum), i);
        aim(i, px, max(look.radius + 5.0, 8.0), look.lum * 2.0);
        return;
    }
    if (frame.motion_shutter > 0.0) {
        let rel0 = s.rel + frame.eye_delta;
        let d0 = dot(rel0, frame.prev_forward);
        if (s.depth <= 0.05 && d0 <= 0.05) { return; }
        let rel_mid = mix(s.rel, rel0, 0.5 * frame.motion_shutter);
        let abs_mag = f32(star.w & 0xffffu) / 1000.0 - 20.0;
        let app_mag = abs_mag + 5.0 * 0.30102999566 * log2(max(length(rel_mid), 0.05)) - 5.0;
        if (app_mag >= frame.faintest_mag) { return; }
        let in1 = s.depth > 0.05;
        let px1 = select(vec2f(1e9), on_screen(s.rel), in1);
        let c1 = vec3f(dot(s.rel, frame.right), -dot(s.rel, frame.up), s.depth);
        let c0_full = vec3f(dot(rel0, frame.prev_right), -dot(rel0, frame.prev_up), d0);
        let c0 = mix(c1, c0_full, frame.motion_shutter);
        let in0 = c0.z > 0.05;
        let center0 = mix(frame.center_px, frame.prev_center_px, frame.motion_shutter);
        let focal0 = mix(frame.focal_px, frame.prev_focal_px, frame.motion_shutter);
        let px0 = select(vec2f(1e9), center0 + c0.xy * (focal0 / max(c0.z, 0.05)), in0);
        // Also streaks that cross the area with both ends outside, or that start behind the camera. The glow needs
        // the same rule as the dot, which leaves out the light that the glow should have.
        let lo = min(px0, px1);
        let hi = max(px0, px1);
        let partly_behind = in0 != in1;
        if (app_mag < frame.glow_mag
            && (partly_behind || (all(hi >= frame.glow_bounds.xy) && all(lo <= frame.glow_bounds.zw)))) {
            mark(1u, i);
        }
        if (partly_behind || (all(hi >= frame.bounds.xy) && all(lo <= frame.bounds.zw))) {
            mark(0u, i);
            if (in1) {
                let reach = clamp(glow_radius(exposed_flux(app_mag)) / frame.px_per_point, 7.0, 16.0);
                aim(i, px1, reach, max(10.0 - app_mag, 0.0) * 2.0);
            }
        }
        return;
    }
    if (s.depth <= 0.05) { return; }
    let px = on_screen(s.rel);
    if (s.app_mag >= frame.faintest_mag) { return; }
    if (s.app_mag < frame.glow_mag && within(px, frame.glow_bounds)) {
        mark(1u, i);
    }
    if (within(px, frame.bounds)) {
        mark(0u, i);
        let reach = clamp(glow_radius(exposed_flux(s.app_mag)) / frame.px_per_point, 7.0, 16.0);
        aim(i, px, reach, max(10.0 - s.app_mag, 0.0) * 2.0);
    }
}

fn brick_of(chunk: u32) -> u32 {
    var lo = 0u;
    var hi = frame.num_bricks;
    while (hi - lo > 1u) {
        let middle = (lo + hi) / 2u;
        if (bricks[middle].first_chunk <= chunk) { lo = middle; } else { hi = middle; }
    }
    return lo;
}

@compute @workgroup_size(256)
fn cull(@builtin(workgroup_id) id: vec3u, @builtin(local_invocation_index) i: u32) {
    let chunk = id.y * 256u + id.x;
    let is_used = chunk < frame.num_chunks;
    let at = brick_of(chunk);
    let brick = bricks[at];
    let first = (chunk - brick.first_chunk) * CHUNK;
    if (i == 0u) { atomicStore(&best, NONE); }
    workgroupBarrier();
    if (is_used && first + i < brick.num_stars) {
        look_at(i, brick, stars[brick.first_star + first + i]);
    }
    workgroupBarrier();
    if (!is_used) { return; }
    if (i < 16u) {
        chunks[chunk].mask[i] = atomicLoad(&mask[i]);
    }
    if (i == 0u) {
        var counts = vec2u(0u);
        for (var word = 0u; word < 8u; word++) {
            counts += countOneBits(vec2u(atomicLoad(&mask[word]), atomicLoad(&mask[word + 8u])));
        }
        chunks[chunk].brick = at;
        chunks[chunk].first_star = brick.first_star + first;
        chunks[chunk].count_0 = counts.x;
        chunks[chunk].count_1 = counts.y;
        chunks[chunk].best = atomicLoad(&best);
    }
}

@compute @workgroup_size(1)
fn scan_chunks(@builtin(workgroup_id) id: vec3u) {
    var sum = Group(0u, 0u, NONE, 0u);
    let end = min((id.x + 1u) * 256u, frame.num_chunks);
    for (var c = id.x * 256u; c < end; c++) {
        chunks[c].start_0 = sum.count_0;
        chunks[c].start_1 = sum.count_1;
        sum.count_0 += chunks[c].count_0;
        sum.count_1 += chunks[c].count_1;
        if (chunks[c].best < sum.best) {
            sum.best = chunks[c].best;
            sum.best_chunk = c;
        }
    }
    groups[id.x] = sum;
}

@compute @workgroup_size(1)
fn scan_groups() {
    var sum = Group(0u, 0u, NONE, 0u);
    for (var g = 0u; g * 256u < frame.num_chunks; g++) {
        let group = groups[g];
        groups[g].count_0 = sum.count_0;
        groups[g].count_1 = sum.count_1;
        sum.count_0 += group.count_0;
        sum.count_1 += group.count_1;
        if (group.best < sum.best) {
            sum.best = group.best;
            sum.best_chunk = group.best_chunk;
        }
    }
    let room = arrayLength(&refs);
    let drawn_0 = min(sum.count_0, room);
    let drawn_1 = min(sum.count_1, room - drawn_0);
    let parts = select(4u, 6u * (1u + frame.num_spikes), frame.mode == MODE_NIGHT);
    result.draw_0 = vec4u(4u, drawn_0, 0u, 0u);
    result.draw_1 = vec4u(parts, drawn_1, 0u, 0u);
    // In Night-Sky mode, the stars of the second list are also in the first.
    let with_bars = select(drawn_0 + drawn_1, drawn_0, frame.mode == MODE_NIGHT);
    result.draw_bars = vec4u(4u, min(with_bars, MAX_ERROR_BARS), 0u, 0u);
    result.count_0 = sum.count_0;
    result.count_1 = sum.count_1;
    result.best = sum.best;
    if (sum.best != NONE) {
        let chunk = sum.best_chunk;
        let star = stars[chunks[chunk].first_star + (sum.best & 255u)];
        result.best_brick = chunks[chunk].brick;
        result.best_star = star;
        result.best_offset = vec4f(read_star(star, bricks[chunks[chunk].brick]).offset, 0.0);
    }
}

@compute @workgroup_size(16)
fn emit(@builtin(workgroup_id) id: vec3u, @builtin(local_invocation_index) i: u32) {
    let chunk = id.y * 256u + id.x;
    if (chunk >= frame.num_chunks) { return; }
    var bits = chunks[chunk].mask[i];
    if (bits == 0u) { return; }
    let group = chunk >> 8u;
    var at = 0u;
    if (i < 8u) {
        at = groups[group].count_0 + chunks[chunk].start_0;
    } else {
        at = result.draw_0.y + groups[group].count_1 + chunks[chunk].start_1;
    }
    for (var word = i & 8u; word < i; word++) {
        at += countOneBits(chunks[chunk].mask[word]);
    }
    let room = arrayLength(&refs);
    while (bits != 0u && at < room) {
        refs[at] = (chunk << 8u) | ((i & 7u) << 5u) | firstTrailingBit(bits);
        bits &= bits - 1u;
        at++;
    }
}
