// What culling and drawing share: the stars in video memory, the bricks and settings of this frame, and
// where a star is on screen, finding everything it needs in 16 bytes per star.

struct Frame {
    // The camera. Positions on screen are in pixels of the target, with y pointing down.
    right: vec3f, focal_px: f32,
    up: vec3f, px_per_point: f32,
    forward: vec3f, num_chunks: u32,
    center_px: vec2f, target_px: vec2f,
    // Where the centers of drawn stars and of stars with a glow can be: left, top, right, bottom.
    bounds: vec4f,
    glow_bounds: vec4f,
    // The user's cutoffs: a sphere with its squared radius, distances from the Sun, and so on.
    focus: vec4f,
    dist_range: vec2f, max_plx_rel_err_pct: f32, max_kind: u32,
    jitter_scale: f32, jitter_seed: u32, fade_steepness: f32, mode: u32,
    pointer_px: vec2f, num_bricks: u32, bar_sigma: f32,
    // Data Viz mode
    mag_limit: f32, brightness: f32, star_size: f32, bright_lum: f32,
    // Realistic Night-Sky mode
    faintest_mag: f32, flux_one_mag: f32, exposure_ev: f32, invisible: f32,
    glow_mag: f32, halo_peak: f32, halo_scale_px: f32, max_halo_px: f32,
    eye_max: f32, hidden_radius2: f32, spike_scale_px: f32, max_spike_px: f32,
    num_spikes: u32, has_eye: u32, dot_reach: u32, star_colors: u32,
    // Cosine and sine of the angle, light at the center, share of the star's light
    spikes: array<vec4f, 4>,
    // Previous camera for analytic line-segment motion blur (`motion_shutter == 0` disables).
    prev_right: vec3f, prev_focal_px: f32,
    prev_up: vec3f, motion_shutter: f32,
    prev_forward: vec3f, sigma_eff: f32,
    eye_delta: vec3f, _pad_motion: f32,
    prev_center_px: vec2f, _pad_motion2: vec2f,
}
const MODE_SPRITES = 0u;
const MODE_NIGHT = 1u;
// Only count stars that pass the cutoffs, wherever they are.
const MODE_COUNT = 2u;

struct Brick {
    // The corner that positions count from, relative to the camera and to the Sun. The CPU has subtracted
    // the camera in double precision.
    from_eye: vec3f, step: f32,
    from_sun: vec3f, err_step: f32,
    first_star: u32, num_stars: u32, first_chunk: u32, flags: u32,
}
// The stars fade out later in Data Viz mode, wherever they are.
const FADES_LATE = 1u;
const HAS_ERRORS = 4u;

const CHUNK = 256u;
// A part of a brick with up to 256 stars, and which of them to draw: one bit per star for the first list,
// then for the second one.
struct Chunk {
    mask: array<u32, 16>,
    brick: u32, first_star: u32,
    count_0: u32, count_1: u32,
    // Drawn stars of earlier chunks in the same group of chunks.
    start_0: u32, start_1: u32,
    // Score and number of the best star under the pointer.
    best: u32, unused: u32,
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> palette: array<vec4u, 64>;
@group(0) @binding(2) var<storage, read> stars: array<vec4u>;
@group(0) @binding(3) var<storage, read> bricks: array<Brick>;

struct Star {
    // Relative to the camera, and to the Sun without the jitter.
    rel: vec3f, depth: f32,
    pos: vec3f, dist: f32,
    offset: vec3f, app_mag: f32,
    // Error of the parallax in mas, or 0 if there is none.
    plx_err: f32,
    fades_late: bool,
    // Whether it passes the cutoffs.
    shown: bool,
}

fn star_color(star: vec4u) -> vec3f {
    let code = star.x >> 24u;
    return unpack4x8unorm(palette[code >> 2u][code & 3u]).rgb;
}

// Half of the distance between both ends of the error bar, like `Star3D::dist_bounds_sigma`.
fn distance_bounds(dist: f32, plx_err: f32, sigma: f32) -> vec2f {
    let plx = 1000.0 / max(dist, 0.01);
    let err = plx_err * sigma;
    return 1000.0 / vec2f(plx + err, max(max(plx - err, plx * 0.25), 0.05));
}

fn pcg4d(seed: vec4u) -> vec4u {
    var v = seed * 1664525u + 1013904223u;
    v.x += v.y * v.w; v.y += v.z * v.x; v.z += v.x * v.y; v.w += v.y * v.z;
    v ^= v >> vec4u(16u);
    v.x += v.y * v.w; v.y += v.z * v.x; v.z += v.x * v.y; v.w += v.y * v.z;
    return v;
}

// The jitter experiment: a random displacement at right angles to the line of sight from the Sun.
fn jitter(star: vec4u, pos: vec3f, dist: f32, plx_err: f32) -> vec3f {
    if (frame.jitter_scale <= 0.0 || plx_err <= 1e-6 || dist <= 0.05) { return vec3f(0.0); }
    let ends = distance_bounds(dist, plx_err, 1.0);
    let sigma = 0.5 * (ends.y - ends.x) * frame.jitter_scale;
    let away = pos / dist;
    let axis = select(vec3f(1.0, 0.0, 0.0), vec3f(0.0, 0.0, 1.0), abs(away.z) < 0.9);
    let t1 = normalize(cross(away, axis));
    let t2 = cross(away, t1);
    let random = pcg4d(vec4u(star.xyz & vec3u(0xffffffu), star.w ^ frame.jitter_seed));
    let radius = sqrt(-2.0 * log((f32(random.x >> 8u) + 0.5) / 16777216.0));
    let angle = 6.28318530718 * f32(random.y >> 8u) / 16777216.0;
    return (t1 * cos(angle) + t2 * sin(angle)) * radius * sigma;
}

fn read_star(star: vec4u, brick: Brick) -> Star {
    var s: Star;
    let inside = vec3f(star.xyz & vec3u(0xffffffu)) * brick.step;
    s.pos = brick.from_sun + inside;
    s.dist = length(s.pos);
    let quality = star.y >> 24u;
    // As `kind_of` and `Star3D::parallax_rel_err` do.
    let kind = clamp(quality >> 6u, 1u, 3u) - 1u;
    var rel_err = 1.0;
    if (kind == 0u) {
        s.plx_err = f32(star.w >> 16u) * brick.err_step;
        rel_err = min(s.plx_err * max(s.dist, 0.01) / 1000.0, 1.0);
        // Until the exact error is loaded.
        if ((brick.flags & HAS_ERRORS) == 0u) { rel_err = 2.0 / max(f32(quality & 63u), 1.0); }
    }
    s.offset = jitter(star, s.pos, s.dist, s.plx_err);
    s.rel = brick.from_eye + inside + s.offset;
    s.depth = dot(s.rel, frame.forward);
    let abs_mag = f32(star.w & 0xffffu) / 1000.0 - 20.0;
    s.app_mag = abs_mag + 5.0 * 0.30102999566 * log2(max(length(s.rel), 0.05)) - 5.0;
    s.fades_late = (brick.flags & FADES_LATE) != 0u || s.dist <= 1000.0 / 15.0;
    let from_pivot = s.pos - frame.focus.xyz;
    // Above the last coordinate is whether another star is shown instead, see `src/bright_stars.rs`.
    s.shown = (star.z >> 24u) == 0u
        && kind <= frame.max_kind
        && s.dist >= frame.dist_range.x && s.dist <= frame.dist_range.y
        && rel_err * 100.0 <= frame.max_plx_rel_err_pct
        && dot(from_pivot, from_pivot) <= frame.focus.w;
    return s;
}

// In pixels of the target. Only for stars in front of the camera.
fn on_screen(rel: vec3f) -> vec2f {
    let depth = dot(rel, frame.forward);
    return frame.center_px + vec2f(dot(rel, frame.right), -dot(rel, frame.up)) * (frame.focal_px / depth);
}

// What `sprite_look` in `src/star_render.rs` returns. The opacity is 0 for stars that are not drawn.
struct Look { lum: f32, radius: f32, alpha: f32 }

fn sprite_look(s: Star) -> Look {
    var fade = 1.0;
    if (!s.fades_late) {
        fade = clamp((frame.mag_limit + 0.6 - s.app_mag) / 2.2, 0.0, 1.0);
    } else if (s.app_mag > frame.mag_limit + 0.2) {
        fade = clamp(frame.mag_limit + 1.2 - s.app_mag, 0.0, 1.0);
    }
    let lum = clamp(frame.mag_limit + 0.5 - s.app_mag, 0.2, 13.5);
    let alpha = clamp((0.18 + 0.085 * lum) * frame.brightness, 0.08, 1.0) * fade;
    return Look(
        lum,
        clamp((0.65 + 0.125 * lum * lum) * frame.star_size, 1.2, 15.0),
        select(alpha, 0.0, fade <= 0.015),
    );
}

// `exposed_flux` in `src/night_sky.rs`
fn exposed_flux(app_mag: f32) -> f32 {
    let t = clamp((frame.faintest_mag - app_mag) * frame.fade_steepness, 0.0, 1.0);
    let fade = t * t * (3.0 - 2.0 * t);
    return fade * exp2(-0.4 * 3.32192809489 * (app_mag - frame.flux_one_mag) + frame.exposure_ev);
}

// `Optics::halo_radius_px`
fn halo_radius(flux: f32) -> f32 {
    let above = flux * frame.halo_peak * frame.eye_max / frame.invisible;
    let radius2 = frame.halo_scale_px * frame.halo_scale_px * (pow(above, 2.0 / 3.0) - 1.0);
    return min(sqrt(max(radius2 - frame.hidden_radius2, 0.0)), frame.max_halo_px);
}

// `Optics::spike_radius_px`
fn spike_radius(peak: f32, flux: f32) -> f32 {
    let radius = frame.spike_scale_px * max(sqrt(flux * peak / frame.invisible) - 1.0, 0.0);
    return min(radius, frame.max_spike_px);
}

// `Optics::glow_radius_px`
fn glow_radius(flux: f32) -> f32 {
    var radius = halo_radius(flux);
    for (var i = 0u; i < frame.num_spikes; i++) {
        radius = max(radius, spike_radius(frame.spikes[i].z, flux));
    }
    return radius;
}

// `Optics::glow_share`
fn glow_share(flux: f32) -> f32 {
    let scale = frame.halo_scale_px / frame.px_per_point;
    let r = halo_radius(flux) / frame.halo_scale_px;
    let t = 1.0 / sqrt(1.0 + r * r);
    var share = frame.halo_peak * 6.28318530718 * scale * scale * (1.0 - 1.5 * t + 0.5 * t * t * t);
    for (var i = 0u; i < frame.num_spikes; i++) {
        let radius = spike_radius(frame.spikes[i].z, flux);
        let part = radius / (radius + frame.spike_scale_px);
        share += frame.spikes[i].w * part * part;
    }
    return share;
}

// `Optics::color_seen`
fn color_seen(flux: f32) -> f32 {
    if (frame.star_colors == 0u) { return 0.0; }
    let lum = flux * DOT_PEAK;
    if (lum >= FULL_COLOR_LUM) { return 1.0; }
    return pow(lum / FULL_COLOR_LUM, 0.65) * 0.75 + 0.25;
}

fn linear_from_srgb(c: vec3f) -> vec3f {
    return select(pow((c + 0.055) / 1.055, vec3f(2.4)), c / 12.92, c <= vec3f(0.04045));
}

fn srgb_from_linear(c: vec3f) -> vec3f {
    return select(1.055 * pow(c, vec3f(1.0 / 2.4)) - 0.055, c * 12.92, c < vec3f(0.0031308));
}
