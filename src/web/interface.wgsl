// Draws the shapes of egui a second time, as egui itself does, into an image that light can spill over.

@group(0) @binding(0) var<uniform> screen_points: vec4f;
@group(1) @binding(0) var image: texture_2d<f32>;
@group(1) @binding(1) var smooth_sampler: sampler;

struct Corner {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    // With gamma and premultiplied alpha.
    @location(1) color: vec4f,
}

@vertex
fn shape(@location(0) point: vec2f, @location(1) uv: vec2f, @location(2) color: vec4f) -> Corner {
    let at = 2.0 * point / screen_points.xy - 1.0;
    return Corner(vec4f(at.x, -at.y, 0.0, 1.0), uv, color);
}

@fragment
fn shape_fragment(in: Corner) -> @location(0) vec4f {
    let c = textureSample(image, smooth_sampler, in.uv);
    let gamma = select(1.055 * pow(c.rgb, vec3f(1.0 / 2.4)) - 0.055, c.rgb * 12.92, c.rgb < vec3f(0.0031308));
    return in.color * vec4f(gamma, c.a);
}

@vertex
fn whole(@builtin(vertex_index) v: u32) -> @builtin(position) vec4f {
    return vec4f(vec2f(f32(v & 1u), f32(v >> 1u)) * 4.0 - 1.0, 0.0, 1.0);
}

// Where the sky is, nothing covers it yet.
@fragment
fn sky_fragment() -> @location(0) vec4f {
    return vec4f(0.0);
}
