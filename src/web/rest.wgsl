// The light of loaded stars that is not in their dots, for the haze. `stars.wgsl` comes before this, and
// `rest` in `haze.wgsl` draws the list.
//
// This takes longer than drawing the same stars as dots, so it is only for few of them: chunks close to the
// camera whose finest blobs would be too blurry, chunks whose stars differ a lot in brightness, and the stars
// of Hipparcos, which no blob has.

struct List {
    // Arguments for drawing: vertices, instances, first vertex, first instance.
    vertices: u32, count: atomic<u32>, unused_0: u32, unused_1: u32,
    stars: array<vec2u>,
}
@group(0) @binding(4) var<storage, read_write> list: List;

// As in `haze.wgsl`.
const PAD = 64.0;
const REST_SCALE = 512.0;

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
fn list_rest(@builtin(workgroup_id) id: vec3u, @builtin(local_invocation_index) i: u32) {
    let chunk = id.y * 256u + id.x;
    if (chunk >= frame.num_chunks) { return; }
    let brick = bricks[brick_of(chunk)];
    let at = (chunk - brick.first_chunk) * CHUNK + i;
    if (at >= brick.num_stars) { return; }
    let star = stars[brick.first_star + at];
    let s = read_star(star, brick);
    if (!s.shown || s.depth <= 0.05) { return; }
    // The opposite of the fade in `exposed_flux`.
    let t = clamp(frame.faintest_mag - s.app_mag, 0.0, 1.0);
    let rest = 1.0 - t * t * (3.0 - 2.0 * t);
    let px = on_screen(s.rel);
    let margin = 16.0 * frame.px_per_point;
    if (rest <= 0.0 || any(px < vec2f(-margin)) || any(px > frame.target_px + margin)) { return; }
    let flux = rest * exp2(-0.4 * 3.32192809489 * (s.app_mag - frame.flux_one_mag));

    let c = star_color(star);
    let rgb = select(pow((c + 0.055) / 1.055, vec3f(2.4)), c / 12.92, c <= vec3f(0.04045));
    let red_blue = rgb.rb / max(dot(rgb, vec3f(0.2126, 0.7152, 0.0722)), 1e-5);
    let color = vec2u(min(red_blue * 80.0 + 0.5, vec2f(255.0)));
    let place = pack2x16unorm((px + PAD) / (frame.target_px + 2.0 * PAD));
    let light = (pack2x16float(vec2f(flux * REST_SCALE, 0.0)) & 0xffffu) | (color.x << 16u) | (color.y << 24u);
    list.stars[atomicAdd(&list.count, 1u)] = vec2u(place, light);
}
