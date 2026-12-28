// The haze of the Milky Way: the light of all stars that are too faint to be drawn as dots, as trees of soft
// blobs. `src/haze_tree.rs` has the format, and `docs/dr4/haze.md` explains it.
//
// `prepare` and `descend` take turns, once per level of the trees. They find the blobs for this view, and
// which pages of the trees it needs. `blob` draws the blobs into several images of decreasing size, which lie
// next to each other in one texture. Each blob goes where it is one or two pixels wide. `add_levels` adds the
// images up.
//
// The light of stars that are dots must not be in blobs too. The stars of nearly all chunks have about the same
// absolute magnitude, so their distance says how much of their light is in dots, and `rest_share` takes that away
// from the blobs. The other chunks are left out, and so are those close to the camera whose finest blobs would be
// too blurry. `rest` draws the light of their stars one by one.
//
// Half floats have few digits, and graphics cards round down. With hundreds of blobs on top of each other, a
// tenth of the light would get lost. So there are several copies of the texture that share the blobs, and
// `add_copies` adds them up with more digits.

struct Haze {
    // The camera, in parsecs from the Sun. The image is that of the stars, in its pixels.
    eye: vec3f, focal_px: f32,
    right: vec3f, faintest_mag: f32,
    up: vec3f, tolerance: f32,
    forward: vec3f, scale: f32,
    center_px: vec2f, half_view: vec2f,
    atlas_px: vec2f, cell_px: f32, focal_points: f32,
    // Where the part of `tables` starts that is about chunks.
    num_levels: u32, first_chunk: u32, coarse: f32, unused_0: u32,
    target_px: vec2f, unused_2: vec2f,
    // Corner and size of each image in the texture, with its margin. `atlas_px` is the size of one copy.
    levels: array<vec4f, 8>,
}
struct Node {
    // Center in parsecs from the Sun, and light from a distance of 1 pc.
    center: vec3f, light: f32,
    // Half floats: size along the axes. Then the reach of its chunks, or the number of its chunk.
    size: u32, size_reach: u32,
    // Red and blue in 1/80 of the luminance. Then its brightest star, or the rest of the number.
    color: u32,
    // The pair of its halves in the file, and what it is.
    children: u32,
}
const HAS_CHILDREN = 0x80000000u;
const ABOVE_CHUNKS = 0x40000000u;
const IS_CHUNK = 0x20000000u;
const PAIR_BITS = 9u;
// Lists of nodes have the place of each in `nodes`. The seven bits above it are 0, unless some stars of its chunk
// are dots. Then they are the typical absolute magnitude of its stars in quarters from -10, plus 1.
const AT_BITS = 25u;

// The share of its light that is not in dots, for an entry of such a list. As `rest_share` in `haze.rs`.
fn rest_share(entry: u32, d2: f32) -> f32 {
    let code = entry >> AT_BITS;
    if (code == 0u) { return 1.0; }
    let app_mag = f32(code - 1u) * 0.25 - 10.0 + 2.5 * 0.30102999566 * log2(d2) - 5.0;
    // This is the fade in `exposed_flux`, averaged over stars that differ by up to one magnitude.
    let t = clamp((haze.faintest_mag - app_mag - 0.5) / 1.63 + 0.5, 0.0, 1.0);
    return 1.0 - t * t * (3.0 - 2.0 * t);
}

struct State {
    tail: atomic<u32>, start: u32, end: u32, drawn: atomic<u32>,
    num_wanted: atomic<u32>, unused_0: u32, unused_1: u32, unused_2: u32,
    // Pages that this view needs, loaded or not, and how much they matter. If that is negative, it is a chunk
    // whose stars are needed, because its finest blobs are too blurry.
    wanted: array<vec2f>,
}

@group(0) @binding(0) var<uniform> haze: Haze;
@group(0) @binding(1) var<storage, read> nodes: array<Node>;

fn size_of(n: Node) -> vec3f {
    return vec3f(unpack2x16float(n.size), unpack2x16float(n.size_reach).x);
}

// ---------------------------------------------------------------------- Choosing

// For each page, its place in `nodes`, counted from 1, or 0 if it is not loaded. Behind that, for each chunk what
// `HazeGpu::set_split` says.
@group(0) @binding(2) var<storage, read> tables: array<u32>;
// Nodes to look at, level after level.
@group(0) @binding(3) var<storage, read_write> queue: array<u32>;
@group(0) @binding(4) var<storage, read_write> state: State;
// Nodes to draw.
@group(0) @binding(5) var<storage, read_write> chosen: array<u32>;
// Arguments for `descend`, then for drawing.
@group(0) @binding(6) var<storage, read_write> next_step: array<u32, 8>;
// Pages that are in the list of `state`.
@group(0) @binding(10) var<storage, read_write> is_listed: array<atomic<u32>>;

@compute @workgroup_size(1)
fn prepare() {
    state.start = state.end;
    state.end = min(atomicLoad(&state.tail), arrayLength(&queue));
    next_step[0] = (state.end - state.start + 63u) / 64u;
    next_step[1] = 1u;
    next_step[2] = 1u;
    next_step[4] = 4u;
    next_step[5] = min(atomicLoad(&state.drawn), arrayLength(&chosen));
}

fn is_outside(rel: vec3f, reach: f32) -> bool {
    let depth = dot(rel, haze.forward);
    let side = abs(vec2f(dot(rel, haze.right), dot(rel, haze.up)));
    return depth < -reach
        || any(side - depth * haze.half_view > reach * sqrt(1.0 + haze.half_view * haze.half_view));
}

fn choose(at: u32) {
    let i = atomicAdd(&state.drawn, 1u);
    if (i < arrayLength(&chosen)) { chosen[i] = at; }
}

@compute @workgroup_size(64)
fn descend(@builtin(global_invocation_id) id: vec3u) {
    let i = state.start + id.x;
    if (i >= state.end) { return; }
    var at = queue[i];
    let n = nodes[at & ((1u << AT_BITS) - 1u)];
    if (n.light == 0.0) { return; }
    let is_above = (n.children & ABOVE_CHUNKS) != 0u;
    let rel = n.center - haze.eye;
    let size = size_of(n);
    let reach = select(4.0 * length(size), unpack2x16float(n.size_reach).y, is_above);
    if (is_outside(rel, reach)) { return; }
    let s2 = dot(size, size) / 3.0;
    let d2 = dot(rel, rel) + s2;
    // The light times the square of its size on screen, in points. As in `Brick::blur`.
    var share = rest_share(at, d2);
    var blur = n.light / d2 * (s2 / d2) * haze.focal_points * haze.focal_points;
    if ((n.children & IS_CHUNK) != 0u) {
        let chunk = (n.size_reach >> 16u) | ((n.color >> 16u) << 16u);
        let split = tables[haze.first_chunk + chunk];
        // Its stars add their light one by one.
        if (split == 1u) { return; }
        if (split != 0u) {
            at |= (split - 1u) << AT_BITS;
            share = rest_share(at, d2);
        }
        if (blur * share > haze.coarse) {
            let w = atomicAdd(&state.num_wanted, 1u);
            if (w < arrayLength(&state.wanted)) { state.wanted[w] = vec2f(f32(chunk), -blur); }
        }
    }
    blur *= share;
    if (blur <= 0.0) { return; }
    var is_enough = blur <= haze.tolerance;
    if (is_above && is_enough) {
        // Not if one of its stars could be a dot. With some room for rounding.
        let brightest = f32(n.color >> 16u) / 1000.0 - 20.0;
        let near = max(length(rel) - reach, 0.05);
        if (brightest + 5.0 * 0.30102999566 * log2(near) - 5.0 < haze.faintest_mag + 0.02) {
            is_enough = false;
            // Its light would be shown twice.
            blur = 1e9;
        }
    }
    if (is_enough || (n.children & HAS_CHILDREN) == 0u) {
        choose(at);
        return;
    }
    let pair = n.children & (IS_CHUNK - 1u);
    let page = pair >> PAIR_BITS;
    if (atomicExchange(&is_listed[page], 1u) == 0u) {
        let w = atomicAdd(&state.num_wanted, 1u);
        if (w < arrayLength(&state.wanted)) { state.wanted[w] = vec2f(f32(page), blur); }
    }
    let place = tables[page];
    if (place != 0u) {
        let to = atomicAdd(&state.tail, 2u);
        if (to + 1u < arrayLength(&queue)) {
            let first = 2u * (((place - 1u) << PAIR_BITS) + (pair & ((1u << PAIR_BITS) - 1u)));
            let code = at & (127u << AT_BITS);
            queue[to] = first | code;
            queue[to + 1u] = (first + 1u) | code;
            return;
        }
    }
    choose(at);
}

// ---------------------------------------------------------------------- Drawing

@group(0) @binding(7) var<storage, read> drawn: array<u32>;

// Blobs end at this many standard deviations.
const REACH = 2.8;
const AT_REACH = 0.0198411;
// All of the light within the reach, after subtracting the value there.
const NORM = 1.0 / (6.28318530718 * (1.0 - AT_REACH * (1.0 + 0.5 * REACH * REACH)));
// Neighboring blobs are what lies on the two sides of a plane, and bell curves as wide as that leave a gap in
// between. All planes are parallel to the axes, so the gaps line up as stripes for a camera that looks along one.
// With this times the variance, most of them are gone. More than that only makes the haze blurrier.
const WIDER = 1.5;
// Around each image, in its pixels.
const MARGIN = 2.0;
// Copies of the texture, next to and below each other.
const COPIES = vec2u(2u, 4u);

struct Blob {
    @builtin(position) position: vec4f,
    @location(0) @interpolate(flat) light: vec3f,
    @location(1) @interpolate(flat) middle: vec2f,
    // The inverse of its covariance: xx, yy, xy.
    @location(2) @interpolate(flat) shape: vec3f,
}

@vertex
fn blob(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> Blob {
    let n = nodes[drawn[i] & ((1u << AT_BITS) - 1u)];
    let rel = n.center - haze.eye;
    let size = size_of(n);
    let var3 = size * size * WIDER;
    var out: Blob;
    out.position = vec4f(2.0, 2.0, 2.0, 1.0);

    // The part behind the camera is left out, and the rest is drawn at its typical depth.
    let z = dot(rel, haze.forward);
    let deep = dot(var3, haze.forward * haze.forward);
    var part = 1.0;
    if (z < 3.0 * sqrt(deep)) {
        let t = z / max(sqrt(deep), 1e-6);
        part = 1.0 / (1.0 + exp(-1.7 * t));
        if (t < -2.5) { return out; }
    }
    let depth = max(sqrt(z * z + deep), 1e-4);
    let slope = vec2f(dot(rel, haze.right), -dot(rel, haze.up)) / depth;
    let k = haze.focal_px / depth / haze.cell_px;
    let jx = (haze.right - slope.x * haze.forward) * k;
    let jy = (-haze.up - slope.y * haze.forward) * k;
    // In cells.
    var cov = vec3f(dot(var3, jx * jx), dot(var3, jy * jy), dot(var3, jx * jy));
    let mean = 0.5 * (cov.x + cov.y);
    let apart = sqrt(max(mean * mean - cov.x * cov.y + cov.z * cov.z, 0.0));
    let narrow = max(mean - apart, 1e-6);
    let level = u32(clamp(floor(0.5 * log2(narrow)), 0.0, f32(haze.num_levels - 1u)));
    let scale = exp2(-f32(level));
    cov *= scale * scale;
    // The smallest must not fall between pixels. Enlarging the others blurs them, which is subtracted here.
    let extra = select(-0.3, 0.2, level == 0u);
    cov.x = max(cov.x + extra, 0.2);
    cov.y = max(cov.y + extra, 0.2);
    let det = max(cov.x * cov.y - cov.z * cov.z, 0.04);

    let area = haze.levels[level];
    let middle = area.xy + MARGIN + (haze.center_px / haze.cell_px + slope * (haze.focal_px / haze.cell_px)) * scale;
    let extent = REACH * sqrt(cov.xy);
    let lo = max(floor(middle - extent), area.xy);
    let hi = min(ceil(middle + extent), area.xy + area.zw);
    if (any(lo >= hi)) { return out; }
    let px = mix(lo, hi, vec2f(f32(v & 1u), f32(v >> 1u)));
    let s2 = dot(size, size) / 3.0;
    let d2 = dot(rel, rel) + s2;
    let flux = n.light / d2 * part * haze.scale * rest_share(drawn[i], d2);
    let pixel = haze.cell_px / scale;
    out.light = rgb_of(n.color) * (flux * NORM / (sqrt(det) * pixel * pixel));
    out.middle = middle;
    out.shape = vec3f(cov.y, cov.x, -cov.z) / det;
    in_copy(&out, i, px);
    return out;
}

// From red and blue in 1/80 of the luminance, with a luminance of 1.
fn rgb_of(color: u32) -> vec3f {
    let red = f32(color & 255u) / 80.0;
    let blue = f32((color >> 8u) & 255u) / 80.0;
    return vec3f(red, (1.0 - 0.2126 * red - 0.0722 * blue) / 0.7152, blue);
}

// Put a corner at these pixels of one of the copies.
fn in_copy(out: ptr<function, Blob>, i: u32, px: vec2f) {
    let copy = vec2f(vec2u(i % COPIES.x, i / COPIES.x % COPIES.y));
    (*out).middle += copy * haze.atlas_px;
    let share = (px / haze.atlas_px + copy) / vec2f(COPIES);
    (*out).position = vec4f(2.0 * share.x - 1.0, 1.0 - 2.0 * share.y, 0.0, 1.0);
}

// The list from `rest.wgsl`.
struct List { arguments: vec4u, stars: array<vec2u> }
@group(0) @binding(11) var<storage, read> rests: List;
const PAD = 64.0;
const REST_SCALE = 512.0;

// A star's light goes to the four pixels around it, more to the closer ones. That always adds up to all of it,
// and is several times as fast as a round blob.
@vertex
fn rest(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> Blob {
    let star = rests.stars[i];
    let place = unpack2x16unorm(star.x) * (haze.target_px + 2.0 * PAD) - PAD;
    let area = haze.levels[0];
    let middle = area.xy + MARGIN + place / haze.cell_px;
    let first = floor(middle - 0.5);
    let lo = max(first, area.xy);
    let hi = min(first + 2.0, area.xy + area.zw);
    var out: Blob;
    out.position = vec4f(2.0, 2.0, 2.0, 1.0);
    if (any(lo >= hi)) { return out; }
    let flux = unpack2x16float(star.y).x / REST_SCALE * haze.scale;
    out.light = rgb_of(star.y >> 16u) * (flux / (haze.cell_px * haze.cell_px));
    out.middle = middle;
    in_copy(&out, i, mix(lo, hi, vec2f(f32(v & 1u), f32(v >> 1u))));
    return out;
}

@fragment
fn rest_fragment(in: Blob) -> @location(0) vec4f {
    let near = max(1.0 - abs(in.position.xy - in.middle), vec2f(0.0));
    return vec4f(in.light * near.x * near.y, 0.0);
}

@fragment
fn blob_fragment(in: Blob) -> @location(0) vec4f {
    let d = in.position.xy - in.middle;
    let r2 = in.shape.x * d.x * d.x + in.shape.y * d.y * d.y + 2.0 * in.shape.z * d.x * d.y;
    return vec4f(in.light * max(exp(-0.5 * r2) - AT_REACH, 0.0), 0.0);
}

// ---------------------------------------------------------------------- Adding up the images

@group(0) @binding(8) var atlas: texture_2d<f32>;
@group(0) @binding(9) var linear_sampler: sampler;

@vertex
fn everywhere(@builtin(vertex_index) v: u32) -> @builtin(position) vec4f {
    return vec4f(vec2f(f32(v & 1u), f32(v >> 1u)) * 4.0 - 1.0, 0.0, 1.0);
}

@fragment
fn add_copies(@builtin(position) position: vec4f) -> @location(0) vec4f {
    var sum = vec3f(0.0);
    for (var i = 0u; i < COPIES.x * COPIES.y; i++) {
        let copy = vec2u(i % COPIES.x, i / COPIES.x);
        sum += textureLoad(atlas, vec2u(position.xy) + copy * vec2u(haze.atlas_px), 0).rgb;
    }
    return vec4f(sum, 0.0);
}

// A cubic B-spline through four bilinear samples. `at` is in pixels of the texture.
fn smooth_sample(at: vec2f, lo: vec2f, hi: vec2f) -> vec3f {
    let p = clamp(at, lo + 1.0, hi - 1.0) - 0.5;
    let i = floor(p);
    let f = p - i;
    let f2 = f * f;
    let f3 = f2 * f;
    let w0 = (1.0 - f) * (1.0 - f) * (1.0 - f) / 6.0;
    let w1 = (3.0 * f3 - 6.0 * f2 + 4.0) / 6.0;
    let w3 = f3 / 6.0;
    let w2 = 1.0 - w0 - w1 - w3;
    let g0 = w0 + w1;
    let g1 = w2 + w3;
    let size = vec2f(textureDimensions(atlas));
    let a = (i - 0.5 + w1 / g0) / size;
    let b = (i + 1.5 + w3 / g1) / size;
    let top = textureSampleLevel(atlas, linear_sampler, a, 0.0).rgb * g0.x
        + textureSampleLevel(atlas, linear_sampler, vec2f(b.x, a.y), 0.0).rgb * g1.x;
    let bottom = textureSampleLevel(atlas, linear_sampler, vec2f(a.x, b.y), 0.0).rgb * g0.x
        + textureSampleLevel(atlas, linear_sampler, b, 0.0).rgb * g1.x;
    return top * g0.y + bottom * g1.y;
}

@fragment
fn add_levels(@builtin(position) position: vec4f) -> @location(0) vec4f {
    var sum = textureLoad(atlas, vec2i(haze.levels[0].xy + position.xy), 0).rgb;
    let at = position.xy - MARGIN;
    for (var level = 1u; level < haze.num_levels; level++) {
        let area = haze.levels[level];
        sum += smooth_sample(area.xy + MARGIN + at * exp2(-f32(level)), area.xy, area.xy + area.zw);
    }
    return vec4f(sum, 0.0);
}
