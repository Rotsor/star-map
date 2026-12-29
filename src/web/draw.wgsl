// Draws the stars that `cull.wgsl` has listed (shared by desktop and web). Missing constants come from `gpu.rs`.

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
    // For analytic motion-blur streaks: interpolated (u * k, w * inv_s) and flat (len * k).
    @location(3) streak_uw: vec2f,
    @location(4) @interpolate(flat) streak_len_k: f32,
}

const SQRT_2PI = 2.50662827463;
const INV_SQRT2 = 0.707106781187;
const SQRT_PI_2 = 1.25331413732;

// Abramowitz & Stegun 7.1.26 approximation for erfc(x), x >= 0 (max error 1.5e-7).
fn erfc_pos(x: f32) -> f32 {
    let t = 1.0 / (1.0 + 0.3275911 * x);
    let poly = ((((1.061405429 * t - 1.453152027) * t + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t;
    return poly * exp(-x * x);
}

// Cancellation-free erf(b) - erf(a) for a <= b.
fn erf_diff(a: f32, b: f32) -> f32 {
    if (a >= 0.0) {
        return erfc_pos(a) - erfc_pos(b);
    } else if (b <= 0.0) {
        return erfc_pos(-b) - erfc_pos(-a);
    } else {
        return 2.0 - erfc_pos(-a) - erfc_pos(b);
    }
}

// Exact closed-form average of (1 + ((u - t)^2 + w^2) / s^2)^(-3/2) for t in [0, len].
// Cancellation-free for all u, w, len.
fn analytic_halo(u: f32, w: f32, len: f32, s: f32) -> f32 {
    let s2 = s * s;
    let a2 = s2 + w * w;
    if (len < 1e-3) {
        let d2 = a2 + u * u;
        return (s2 * s) / (d2 * sqrt(d2));
    }
    let x0 = -u;
    let x1 = len - u;
    let r0 = sqrt(a2 + x0 * x0);
    let r1 = sqrt(a2 + x1 * x1);
    if (x0 <= 0.0 && x1 >= 0.0) {
        return (s2 * s) / (len * a2) * (x1 / r1 - x0 / r0);
    }
    return (s2 * s * abs(x1 + x0)) / max(r0 * r1 * (abs(x1) * r0 + abs(x0) * r1), 1e-12);
}

// Transverse cutoff radius (px) where the smeared halo drops to `frame.invisible`.
fn halo_radius_smeared(flux: f32, len: f32) -> f32 {
    if (len < 1e-3) { return halo_radius(flux); }
    let s = frame.halo_scale_px;
    let lam = 0.5 * len / s;
    let lam2 = lam * lam;
    let above = flux * frame.halo_peak * frame.eye_max / frame.invisible;
    let a2 = above * above;
    if (a2 <= 1.0 + lam2) { return 0.0; }
    // Solve q * sqrt(q + lam^2) = above  <=>  q^3 + lam^2 * q^2 = above^2.
    var q = min(pow(above, 2.0 / 3.0), above / max(lam, 1e-6));
    for (var iter = 0u; iter < 2u; iter++) {
        let q2 = q * q;
        q -= (q2 * (q + lam2) - a2) / max(q * (3.0 * q + 2.0 * lam2), 1e-6);
    }
    let radius2 = s * s * max(q - 1.0, 0.0);
    return min(sqrt(max(radius2 - frame.hidden_radius2, 0.0)), frame.max_halo_px);
}

// Cutoff radius (px) of a spike smeared by `motion`.
fn spike_radius_smeared(spike_dir: vec2f, peak: f32, flux: f32, motion: vec2f) -> f32 {
    let m_par = abs(motion.x * spike_dir.x - motion.y * spike_dir.y);
    let m_perp = abs(motion.x * spike_dir.y + motion.y * spike_dir.x);
    let d_perp = min(1.0, (SQRT_2PI * SPIKE_SIGMA) / max(m_perp, 1e-4));
    let d_par = 1.0 / (1.0 + m_par / (2.0 * frame.spike_scale_px));
    if (flux * peak * d_perp * d_par <= frame.invisible) { return 0.0; }
    let radius = frame.spike_scale_px * max(sqrt(flux * peak * d_perp / frame.invisible) - 1.0, 0.0);
    return min(radius, frame.max_spike_px);
}

// Share of a star's flux actually drawn in its smeared halo + spikes, so dot + glow always sums to flux.
fn glow_share_smeared(flux: f32, motion: vec2f, len: f32) -> f32 {
    let scale = frame.halo_scale_px / frame.px_per_point;
    let r = halo_radius_smeared(flux, len) / frame.halo_scale_px;
    let t = 1.0 / sqrt(1.0 + r * r);
    var share = frame.halo_peak * 6.28318530718 * scale * scale * (1.0 - 1.5 * t + 0.5 * t * t * t);
    for (var i = 0u; i < frame.num_spikes; i++) {
        let sp = frame.spikes[i];
        let radius = spike_radius_smeared(sp.xy, sp.z, flux, motion);
        let part = radius / (radius + frame.spike_scale_px);
        share += sp.w * part * part;
    }
    return share;
}

struct StreakSegment {
    p0: vec2f,
    p1: vec2f,
    keep: f32,
    valid: bool,
}

fn star_streak(rel1: vec3f) -> StreakSegment {
    let rel0 = rel1 + frame.eye_delta;
    var c1 = vec3f(dot(rel1, frame.right), -dot(rel1, frame.up), dot(rel1, frame.forward));
    let c0_full = vec3f(dot(rel0, frame.prev_right), -dot(rel0, frame.prev_up), dot(rel0, frame.prev_forward));
    var c0 = mix(c1, c0_full, frame.motion_shutter);
    if (c1.z <= 0.05 && c0.z <= 0.05) {
        return StreakSegment(vec2f(0.0), vec2f(0.0), 0.0, false);
    }
    var keep = 1.0;
    if (c0.z <= 0.05) {
        let t = (0.05 - c0.z) / max(c1.z - c0.z, 1e-6);
        c0 = mix(c0, c1, t);
        keep = 1.0 - t;
    } else if (c1.z <= 0.05) {
        let t = (0.05 - c1.z) / max(c0.z - c1.z, 1e-6);
        c1 = mix(c1, c0, t);
        keep = 1.0 - t;
    }
    let center0 = mix(frame.center_px, frame.prev_center_px, frame.motion_shutter);
    let focal0 = mix(frame.focal_px, frame.prev_focal_px, frame.motion_shutter);
    let p0 = center0 + c0.xy * (focal0 / c0.z);
    let p1 = frame.center_px + c1.xy * (frame.focal_px / c1.z);
    return StreakSegment(p0, p1, keep, true);
}

fn clip_segment_range(a: vec2f, b: vec2f, lo: vec2f, hi: vec2f) -> vec2f {
    let d = b - a;
    var t0 = 0.0;
    var t1 = 1.0;
    for (var axis = 0u; axis < 2u; axis++) {
        let da = select(d.y, d.x, axis == 0u);
        let aa = select(a.y, a.x, axis == 0u);
        let mn = select(lo.y, lo.x, axis == 0u);
        let mx = select(hi.y, hi.x, axis == 0u);
        if (abs(da) < 1e-6) {
            if (aa < mn || aa > mx) { return vec2f(1.0, 0.0); }
        } else {
            let inv = 1.0 / da;
            let s0 = (mn - aa) * inv;
            let s1 = (mx - aa) * inv;
            t0 = max(t0, min(s0, s1));
            t1 = min(t1, max(s0, s1));
            if (t0 > t1) { return vec2f(1.0, 0.0); }
        }
    }
    return vec2f(t0, t1);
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
    var out: Dot;
    out.position = vec4f(2.0, 2.0, 2.0, 1.0);
    if (frame.motion_shutter > 0.0) {
        let seg = star_streak(s.rel);
        if (!seg.valid) { return out; }
        let rel_mid = mix(s.rel, s.rel + frame.eye_delta, 0.5 * frame.motion_shutter);
        let abs_mag = f32(found.star.w & 0xffffu) / 1000.0 - 20.0;
        let app_mag = abs_mag + 5.0 * 0.30102999566 * log2(max(length(rel_mid), 0.05)) - 5.0;
        if (app_mag >= frame.faintest_mag) { return out; }
        let flux = exposed_flux(app_mag);
        let delta = seg.p1 - seg.p0;
        let len = length(delta);
        let light = flux * seg.keep * frame.px_per_point * frame.px_per_point * (1.0 - glow_share_smeared(flux, delta, len));
        if (light <= 0.0) { return out; }
        let dir = select(vec2f(1.0, 0.0), delta / len, len > 1e-4);
        let sigma = frame.sigma_eff;
        let inv_s = 1.0 / sigma;
        let k = INV_SQRT2 * inv_s;
        let eff_len = max(len, SQRT_2PI * sigma);
        let peak = light / (SQRT_2PI * sigma * eff_len);
        // Deterministic flux-conserving thinning for sub-invisible smeared threads:
        // every individually visible streak (peak >= 0.25 * invisible) is drawn at p = 1.
        let rr_thresh = 0.25 * frame.invisible;
        var rr_boost = 1.0;
        if (peak < rr_thresh && len > 2.0) {
            let p = max(peak / rr_thresh, 0.0625);
            let h = f32(pcg4d(found.star).x >> 8u) / 16777216.0;
            if (h >= p) { return out; }
            rr_boost = 1.0 / p;
        }
        // Tight transverse/end cutoff: pixel centers inside `pad` are rasterized directly.
        var pad = 1.85 * sigma;
        if (peak > frame.invisible) {
            pad = max(pad, sigma * sqrt(2.0 * log(peak / frame.invisible)) + 0.15);
        }
        pad = min(pad, f32(frame.dot_reach) + 0.5);
        var q0 = seg.p0;
        var q1 = seg.p1;
        if (len > 1e-4) {
            let ct = clip_segment_range(seg.p0, seg.p1, vec2f(-pad), frame.target_px + vec2f(pad));
            if (ct.x > ct.y) { return out; }
            q0 = mix(seg.p0, seg.p1, ct.x);
            q1 = mix(seg.p0, seg.p1, ct.y);
        } else if (any(seg.p0 < vec2f(-pad)) || any(seg.p0 > frame.target_px + vec2f(pad))) {
            return out;
        }
        let c = corner(v);
        let perp = vec2f(-dir.y, dir.x);
        let px = mix(q0, q1, c.x * 0.5 + 0.5) + dir * (c.x * pad) + perp * (c.y * pad);
        // Renormalize for the truncated transverse Gaussian tail so total flux is strictly conserved.
        let renorm1 = 1.0 / max(1.0 - erfc_pos(pad * k), 0.5);
        let renorm = select(renorm1 * renorm1, renorm1, len >= 1e-3);
        let scale = (inv_s / SQRT_2PI) * select(inv_s / SQRT_2PI, 0.5 / len, len >= 1e-3) * renorm * rr_boost;
        let d = px - seg.p0;
        out.light = (light * scale) * vec4f(unit_luminance_color(found.star), color_seen(flux));
        out.streak_uw = vec2f(dot(d, dir) * k, dot(d, perp) * inv_s);
        out.streak_len_k = select(0.0, len * k, len >= 1e-3);
        out.position = clip(px);
        return out;
    }
    let flux = exposed_flux(s.app_mag);
    // What the glow leaves, per pixel instead of per square point.
    let light = flux * frame.px_per_point * frame.px_per_point * (1.0 - glow_share(flux));
    // `Dot::reach`
    var reach = (frame.dot_reach + 3u) / 4u;
    while (reach < frame.dot_reach
        && light * textureLoad(dot_table, vec2u(reach + 1u, 2u * SUBPIXELS), 0).r >= frame.invisible) { reach++; }
    let px = on_screen(s.rel);
    let whole = floor(px);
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
    if (frame.motion_shutter > 0.0) {
        let u_k = in.streak_uw.x;
        let w_s = in.streak_uw.y;
        let gauss_w = exp(-0.5 * w_s * w_s);
        let len_k = in.streak_len_k;
        var along = 2.0;
        if (len_k == 0.0) {
            along = exp(-u_k * u_k);
        } else {
            let b = len_k - u_k;
            if (u_k < 3.2 || b < 3.2) {
                let a = -u_k;
                if (a <= -3.2) {
                    along = select(erfc_pos(-b), 2.0 - erfc_pos(b), b >= 0.0);
                } else if (b >= 3.2) {
                    along = select(2.0 - erfc_pos(-a), erfc_pos(a), a >= 0.0);
                } else {
                    along = max(erf_diff(a, b), 0.0);
                }
            }
        }
        return in.light * (gauss_w * along);
    }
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
    // Motion-blur displacement `p1 - p0` (`middle` is `p0` when motion blur is active).
    @location(5) @interpolate(flat) motion: vec2f,
}

@vertex
fn glow(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> Glow {
    let found = listed(result.draw_0.y + i);
    let s = read_star(found.star, found.brick);
    // Two triangles for the halo, then two for each line of spikes.
    let part = v / 6u;
    let around = corner(array<u32, 6>(0u, 1u, 2u, 2u, 1u, 3u)[v % 6u]);
    var out: Glow;
    out.position = vec4f(2.0, 2.0, 2.0, 1.0);
    if (frame.motion_shutter > 0.0) {
        let seg = star_streak(s.rel);
        if (!seg.valid) { return out; }
        let rel_mid = mix(s.rel, s.rel + frame.eye_delta, 0.5 * frame.motion_shutter);
        let abs_mag = f32(found.star.w & 0xffffu) / 1000.0 - 20.0;
        let app_mag = abs_mag + 5.0 * 0.30102999566 * log2(max(length(rel_mid), 0.05)) - 5.0;
        if (app_mag >= frame.faintest_mag) { return out; }
        let flux = exposed_flux(app_mag) * seg.keep;
        let motion = seg.p1 - seg.p0;
        let len = length(motion);
        out.middle = seg.p0;
        out.motion = motion;
        var peak = frame.halo_peak;
        var px = vec2f(0.0);
        if (part == 0u) {
            out.radius = halo_radius_smeared(flux, len);
            if (out.radius <= 0.0) { return out; }
            out.edge = analytic_halo(0.5 * len, out.radius, len, frame.halo_scale_px);
            let pad = out.radius + 1.0;
            var q0 = seg.p0;
            var q1 = seg.p1;
            if (len > 1e-4) {
                let ct = clip_segment_range(seg.p0, seg.p1, vec2f(-pad), frame.target_px + vec2f(pad));
                if (ct.x > ct.y) { return out; }
                q0 = mix(seg.p0, seg.p1, ct.x);
                q1 = mix(seg.p0, seg.p1, ct.y);
            } else if (any(seg.p0 < vec2f(-pad)) || any(seg.p0 > frame.target_px + vec2f(pad))) {
                return out;
            }
            let dir = select(vec2f(1.0, 0.0), motion / len, len > 1e-4);
            let perp = vec2f(-dir.y, dir.x);
            px = mix(q0, q1, around.x * 0.5 + 0.5) + dir * (around.x * pad) + perp * (around.y * pad);
        } else {
            let spike = frame.spikes[part - 1u];
            out.direction = spike.xy;
            peak = spike.z;
            out.radius = spike_radius_smeared(spike.xy, peak, flux, motion);
            if (out.radius <= 0.0) { return out; }
            out.edge = pow(1.0 + out.radius / frame.spike_scale_px, -2.0);
            let h = SPIKE_HALF_WIDTH + 1.0;
            let reach = out.radius + h;
            var q0 = seg.p0;
            var q1 = seg.p1;
            if (len > 1e-4) {
                let ct = clip_segment_range(seg.p0, seg.p1, vec2f(-reach), frame.target_px + vec2f(reach));
                if (ct.x > ct.y) { return out; }
                q0 = mix(seg.p0, seg.p1, ct.x);
                q1 = mix(seg.p0, seg.p1, ct.y);
            } else if (any(seg.p0 < vec2f(-reach)) || any(seg.p0 > frame.target_px + vec2f(reach))) {
                return out;
            }
            let s_hat = vec2f(spike.x, -spike.y);
            let n_hat = spike.yx;
            let qm = q1 - q0;
            let m_par = dot(qm, s_hat);
            let m_perp = dot(qm, n_hat);
            let center = 0.5 * (q0 + q1);
            if (abs(m_perp) > 2.0 * h) {
                // Exact tight parallelogram covering the swept spike.
                let extra = h * abs(m_par) / (0.5 * abs(m_perp) + h);
                let a = (reach + extra) * s_hat;
                let b = 0.5 * qm + select(h, -h, m_perp < 0.0) * n_hat;
                px = center + around.x * a + around.y * b;
            } else {
                let a = (reach + 0.5 * abs(m_par)) * s_hat;
                let b = (h + 0.5 * abs(m_perp)) * n_hat;
                px = center + around.x * a + around.y * b;
            }
        }
        out.light = vec4f(unit_luminance_color(found.star), color_seen(flux)) * flux * peak;
        out.position = clip(px);
        return out;
    }
    let flux = exposed_flux(s.app_mag);
    let center = on_screen(s.rel);
    out.middle = center;
    out.motion = vec2f(0.0);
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
    out.position = clip(center + offset);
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

fn glow_at(in: Glow, middle: vec2f) -> f32 {
    let d = in.position.xy - middle;
    if (all(in.direction == vec2f(0.0))) {
        // Band::add_halo()
        let t = 1.0 / (1.0 + dot(d, d) / (frame.halo_scale_px * frame.halo_scale_px));
        var pattern = 1.0;
        if (frame.has_eye != 0u) { pattern = eye_pattern(d / frame.px_per_point); }
        return max(t * sqrt(t) - in.edge, 0.0) * pattern;
    }
    // Band::add_spikes(), which draws the pixels that this parallelogram touches in their row.
    let px = floor(in.position.xy);
    let extent = in.radius * abs(in.direction) + SPIKE_HALF_WIDTH;
    var x0 = middle.x - extent.x;
    var x1 = middle.x + extent.x;
    if (abs(in.direction.y) > 1e-3) {
        let mid = middle.x - d.y * in.direction.x / in.direction.y;
        let half_width = SPIKE_HALF_WIDTH / abs(in.direction.y);
        x0 = max(x0, mid - half_width);
        x1 = min(x1, mid + half_width);
    }
    if (px.x < floor(x0) || px.x > floor(x1) || px.y < floor(middle.y - extent.y)
        || px.y > floor(middle.y + extent.y)) { return 0.0; }
    let along = abs(d.x * in.direction.x - d.y * in.direction.y);
    let off = d.x * in.direction.y + d.y * in.direction.x;
    let falloff = 1.0 / (1.0 + along / frame.spike_scale_px);
    return max((falloff * falloff - in.edge) * exp(-0.5 * off * off / (SPIKE_SIGMA * SPIKE_SIGMA)), 0.0);
}

// Antiderivative of (1 + |x| / s)^(-2).
fn spike_cdf(x: f32, s: f32) -> f32 {
    let ax = abs(x);
    let v = (s * ax) / (s + ax);
    return select(-v, v, x >= 0.0);
}

@fragment
fn glow_fragment(in: Glow) -> @location(0) vec4f {
    let move_len = length(in.motion);
    if (move_len < 0.5) {
        let value = glow_at(in, in.middle + 0.5 * in.motion);
        if (value <= 0.0) { discard; }
        return in.light * value;
    }
    if (all(in.direction == vec2f(0.0))) {
        let dir = in.motion / move_len;
        let d0 = in.position.xy - in.middle;
        let u = dot(d0, dir);
        let w = dot(d0, vec2f(-dir.y, dir.x));
        let base = analytic_halo(u, w, move_len, frame.halo_scale_px) - in.edge;
        if (base <= 0.0) { discard; }
        var pattern = 1.0;
        if (frame.has_eye != 0u) {
            let d1 = d0 - in.motion;
            let r0 = length(d0);
            let r1 = length(d1);
            let cos_dt = dot(d0, d1) / max(r0 * r1, 1e-6);
            // Angular sweep across the eye rays smears them smoothly toward their unit mean.
            let smear = clamp(1.25 * (1.0 - cos_dt), 0.0, 1.0);
            if (smear < 0.95) {
                let t_near = clamp(u / move_len, 0.0, 1.0);
                let d_near = d0 - in.motion * t_near;
                pattern = mix(eye_pattern(d_near / frame.px_per_point), 1.0, smear);
            }
        }
        return in.light * (base * pattern);
    }
    // Analytic smeared diffraction spike.
    let d0 = in.position.xy - in.middle;
    let u0 = d0.x * in.direction.x - d0.y * in.direction.y;
    let v0 = d0.x * in.direction.y + d0.y * in.direction.x;
    let m_par = in.motion.x * in.direction.x - in.motion.y * in.direction.y;
    let m_perp = in.motion.x * in.direction.y + in.motion.y * in.direction.x;
    var t_lo = 0.0;
    var t_hi = 1.0;
    if (abs(m_perp) < 1e-4) {
        if (abs(v0) > SPIKE_HALF_WIDTH) { discard; }
    } else {
        let inv = 1.0 / m_perp;
        let ta = (v0 - SPIKE_HALF_WIDTH) * inv;
        let tb = (v0 + SPIKE_HALF_WIDTH) * inv;
        t_lo = max(t_lo, min(ta, tb));
        t_hi = min(t_hi, max(ta, tb));
    }
    if (abs(m_par) < 1e-4) {
        if (abs(u0) > in.radius) { discard; }
    } else {
        let inv = 1.0 / m_par;
        let ta = (u0 - in.radius) * inv;
        let tb = (u0 + in.radius) * inv;
        t_lo = max(t_lo, min(ta, tb));
        t_hi = min(t_hi, max(ta, tb));
    }
    if (t_lo >= t_hi) { discard; }
    var w_perp = 0.0;
    if (abs(m_perp) < 1e-3) {
        let vm = v0 - 0.5 * (t_lo + t_hi) * m_perp;
        w_perp = exp(-0.5 * vm * vm / (SPIKE_SIGMA * SPIKE_SIGMA)) * (t_hi - t_lo);
    } else {
        let k = INV_SQRT2 / SPIKE_SIGMA;
        let va = v0 - t_lo * m_perp;
        let vb = v0 - t_hi * m_perp;
        w_perp = (SQRT_PI_2 * SPIKE_SIGMA / abs(m_perp)) * max(erf_diff(min(va, vb) * k, max(va, vb) * k), 0.0);
    }
    let xa = u0 - t_lo * m_par;
    let xb = u0 - t_hi * m_par;
    var avg_long = 0.0;
    let s = frame.spike_scale_px;
    if (abs(xb - xa) < 1e-3) {
        let xm = 0.5 * (xa + xb);
        let f = 1.0 / (1.0 + abs(xm) / s);
        avg_long = max(f * f - in.edge, 0.0);
    } else {
        avg_long = max((spike_cdf(xb, s) - spike_cdf(xa, s)) / (xb - xa) - in.edge, 0.0);
    }
    let value = w_perp * avg_long;
    if (value <= 0.0) { discard; }
    return in.light * value;
}
