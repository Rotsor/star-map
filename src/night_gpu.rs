//! OpenGL side of Realistic Night-Sky mode: does what [`crate::night_sky::render`] does on the CPU.
//!
//! 1. [`crate::star_vram`] adds one point per star to a float image, using [`NightGpu::start_dots`].
//! 2. [`NightGpu::add_glows`] adds the halos and spikes of the few stars that are bright enough.
//! 3. [`NightGpu::show`] compresses the sum to screen colors.
//!
//! The first row of the float image is the top one, so all pixel positions are the same as on the CPU.
//! `--verify-gpu-stars` compares the results.

use crate::eye_pattern::{self, EyePattern};
use crate::night_sky::{
    GlowQuad, Optics, DOT_KERNEL, DOT_REACH, FULL_COLOR_LUM, INVISIBLE, SKY, SPIKE_HALF_WIDTH_PX,
    SPIKE_SIGMA_PX, SUBPIXELS,
};
use crate::star_gpu::link_program;
use crate::star_vram::{check_errors, STAR_GLSL};
use anyhow::{anyhow, Result};
use eframe::glow::{self, HasContext as _};

/// Half floats: about 53 MB near 4K. Each addition rounds to about 1/2048 of the sum, which does not show,
/// and [`SHOW_FRAGMENT_SHADER`] takes care of overflows next to a star. `RGBA32F` looks the same.
const LIGHT_FORMAT: u32 = glow::RGBA16F;
/// Largest point drawn for a dot, in pixels.
pub const MAX_DOT_PX: f32 = DOT_KERNEL as f32;

/// Where the image of the night sky is on screen, for both ways of drawing it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NightImage {
    /// Top left corner in points, on a whole pixel of the screen.
    pub origin: egui::Pos2,
    /// Width and height in pixels of the image.
    pub size: [usize; 2],
    /// Image pixels per point.
    pub px_per_point: f32,
    /// Whether image pixels are screen pixels. Any filtering could then only blur.
    pub is_full_resolution: bool,
}

const DOT_VERTEX_SHADER: &str = r#"
uniform float u_faintest_mag;
uniform float u_flux_one_mag;
uniform float u_exposure_ev;
uniform float u_invisible;
uniform float u_dot_max[DOT_REACH + 1];
flat out vec3 v_light;
flat out ivec2 v_center;
flat out ivec2 v_subpixel;

void main() {
    // Outside the clip volume, for every star that is not drawn.
    gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
    gl_PointSize = 1.0;
    v_light = vec3(0.0);
    v_center = ivec2(0);
    v_subpixel = ivec2(0);

    vec3 rel;
    float depth;
    float app_mag;
    if (!star_in_front(rel, depth, app_mag) || app_mag >= u_faintest_mag) return;

    // exposed_flux(), per pixel instead of per square point.
    float t = clamp(u_faintest_mag - app_mag, 0.0, 1.0);
    float fade = t * t * (3.0 - 2.0 * t);
    float light = fade * exp2(-0.4 * 3.32192809489 * (app_mag - u_flux_one_mag) + u_exposure_ev)
        * u_px_per_point * u_px_per_point;
    // unit_luminance_color()
    vec3 rgb = linear_from_srgb(a_rgb_streamed.rgb);
    v_light = light * rgb / max(dot(rgb, vec3(0.2126, 0.7152, 0.0722)), 1e-5);

    // Optics::dot_reach()
    int reach = 1;
    while (reach < DOT_REACH && light * u_dot_max[reach + 1] >= u_invisible) reach++;

    vec2 px = u_center_px + vec2(dot(rel, u_right), -dot(rel, u_up)) * (u_focal_px / depth);
    vec2 corner = floor(px);
    v_center = ivec2(corner);
    v_subpixel = min(ivec2((px - corner) * float(SUBPIXELS)), ivec2(SUBPIXELS - 1));
    // Around the middle of the central pixel, the point covers whole pixels.
    gl_Position = vec4(2.0 * (corner + 0.5 + u_margin_px) / u_viewport_px - 1.0, 0.0, 1.0);
    gl_PointSize = float(2 * reach + 1);
}
"#;

const DOT_FRAGMENT_SHADER: &str = r#"
uniform highp sampler2D u_dot;
flat in vec3 v_light;
flat in ivec2 v_center;
flat in ivec2 v_subpixel;
out vec4 f_color;
void main() {
    ivec2 at = clamp(ivec2(gl_FragCoord.xy) - v_center + DOT_REACH, ivec2(0), ivec2(2 * DOT_REACH));
    float across = texelFetch(u_dot, ivec2(at.x, v_subpixel.x), 0).r;
    float down = texelFetch(u_dot, ivec2(at.y, v_subpixel.y), 0).r;
    f_color = vec4(v_light * across * down, 0.0);
}
"#;

const GLOW_VERTEX_SHADER: &str = r#"
layout(location = 0) in vec4 a_center_direction;
layout(location = 1) in vec2 a_radius_edge;
layout(location = 2) in vec3 a_light;
uniform vec2 u_size_px;
flat out vec2 v_center;
flat out vec2 v_direction;
flat out float v_radius;
flat out float v_edge;
flat out vec3 v_light;
void main() {
    v_center = a_center_direction.xy;
    v_direction = a_center_direction.zw;
    v_radius = a_radius_edge.x;
    v_edge = a_radius_edge.y;
    v_light = a_light;
    vec2 corner = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1)) * 2.0 - 1.0;
    vec2 offset = corner * (v_radius + 1.0);
    if (v_direction != vec2(0.0)) {
        // Long and thin. The fragment shader decides on the exact pixels.
        float along = corner.x * (v_radius + SPIKE_HALF_WIDTH + 1.0);
        float off = corner.y * (SPIKE_HALF_WIDTH + 1.0);
        offset = along * vec2(v_direction.x, -v_direction.y) + off * v_direction.yx;
    }
    gl_Position = vec4(2.0 * (v_center + offset) / u_size_px - 1.0, 0.0, 1.0);
}
"#;

const GLOW_FRAGMENT_SHADER: &str = r#"
uniform float u_halo_scale_px;
uniform float u_spike_scale_px;
uniform float u_px_per_point;
uniform bool u_has_eye;
uniform highp sampler2D u_eye;
flat in vec2 v_center;
flat in vec2 v_direction;
flat in float v_radius;
flat in float v_edge;
flat in vec3 v_light;
out vec4 f_color;
// EyePattern::at()
float eye_pattern(vec2 offset) {
    float r = length(offset);
    if (r < 1e-3) return 1.0;
    float row = min(log(1.0 + r / EYE_ROW_SCALE) * EYE_ROW_STEP, float(EYE_RADII - 1));
    float column = (atan(offset.y, offset.x) / 6.28318530718 + 1.0) * float(EYE_ANGLES);
    ivec2 at = ivec2(floor(column), floor(row));
    ivec4 columns_rows = ivec4(at.x % EYE_ANGLES, (at.x + 1) % EYE_ANGLES, at.y, min(at.y + 1, EYE_RADII - 1));
    float across = fract(column);
    float above = mix(texelFetch(u_eye, columns_rows.xz, 0).r, texelFetch(u_eye, columns_rows.yz, 0).r, across);
    float below = mix(texelFetch(u_eye, columns_rows.xw, 0).r, texelFetch(u_eye, columns_rows.yw, 0).r, across);
    return mix(above, below, fract(row));
}
void main() {
    vec2 d = gl_FragCoord.xy - v_center;
    float value;
    if (v_direction == vec2(0.0)) {
        // Band::add_halo()
        float t = 1.0 / (1.0 + dot(d, d) / (u_halo_scale_px * u_halo_scale_px));
        value = t * sqrt(t) * (u_has_eye ? eye_pattern(d / u_px_per_point) : 1.0) - v_edge;
    } else {
        // Band::add_spikes(), which draws the pixels that this parallelogram touches in their row.
        vec2 px = floor(gl_FragCoord.xy);
        vec2 extent = v_radius * abs(v_direction) + SPIKE_HALF_WIDTH;
        float x0 = v_center.x - extent.x;
        float x1 = v_center.x + extent.x;
        if (abs(v_direction.y) > 1e-3) {
            float middle = v_center.x - d.y * v_direction.x / v_direction.y;
            float half_width = SPIKE_HALF_WIDTH / abs(v_direction.y);
            x0 = max(x0, middle - half_width);
            x1 = min(x1, middle + half_width);
        }
        if (px.x < floor(x0) || px.x > floor(x1) || px.y < floor(v_center.y - extent.y)
            || px.y > floor(v_center.y + extent.y)) discard;
        float along = abs(d.x * v_direction.x - d.y * v_direction.y);
        float off = d.x * v_direction.y + d.y * v_direction.x;
        float falloff = 1.0 / (1.0 + along / u_spike_scale_px);
        value = (falloff * falloff - v_edge) * exp(-0.5 * off * off / (SPIKE_SIGMA * SPIKE_SIGMA));
    }
    f_color = vec4(v_light * max(value, 0.0), 0.0);
}
"#;

const SHOW_VERTEX_SHADER: &str = r#"
void main() {
    // One triangle around the whole viewport.
    vec2 corner = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));
    gl_Position = vec4(corner * 4.0 - 1.0, 0.0, 1.0);
}
"#;

const SHOW_FRAGMENT_SHADER: &str = r#"
uniform highp sampler2D u_light;
uniform float u_screen_height_px;
uniform vec2 u_origin_px;
// Image pixels per screen pixel.
uniform float u_scale;
uniform bool u_filter;
uniform vec3 u_sky;
uniform float u_full_color_lum;
out vec4 f_color;

// ToneMap::map() up to the conversion to sRGB.
vec3 tone_map(ivec2 at) {
    ivec2 last = textureSize(u_light, 0) - 1;
    // Half floats can overflow to infinity.
    vec3 light = min(texelFetch(u_light, clamp(at, ivec2(0), last), 0).rgb, vec3(1e6));
    float lum = dot(light, vec3(0.2126, 0.7152, 0.0722));
    vec3 c = u_sky;
    if (lum > 0.0) {
        float color = lum < u_full_color_lum ? pow(lum / u_full_color_lum, 0.65) * 0.75 + 0.25 : 1.0;
        c += max(lum + (light - lum) * color, vec3(0.0));
    }
    return c / (1.0 + c);
}
vec3 srgb_from_linear(vec3 c) {
    return mix(1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, c * 12.92, vec3(lessThan(c, vec3(0.0031308))));
}
void main() {
    vec2 screen_px = vec2(gl_FragCoord.x, u_screen_height_px - gl_FragCoord.y);
    vec2 px = (screen_px - u_origin_px) * u_scale;
    vec3 c;
    if (u_filter) {
        // The CPU's image is filtered after tone mapping too. Before, bright stars would grow.
        vec2 p = px - 0.5;
        ivec2 at = ivec2(floor(p));
        vec2 f = fract(p);
        vec3 above = mix(tone_map(at), tone_map(at + ivec2(1, 0)), f.x);
        vec3 below = mix(tone_map(at + ivec2(0, 1)), tone_map(at + ivec2(1, 1)), f.x);
        c = mix(above, below, f.y);
    } else {
        c = tone_map(ivec2(floor(px)));
    }
    f_color = vec4(srgb_from_linear(c), 1.0);
}
"#;

/// The float image that light is added up in.
struct LightImage {
    framebuffer: glow::Framebuffer,
    texture: glow::Texture,
    size: [usize; 2],
}

/// OpenGL objects of this mode. They belong to one context and need [`Self::release`].
pub struct NightGpu {
    dot_program: glow::Program,
    glow_program: glow::Program,
    show_program: glow::Program,
    /// [`Optics::dot`], one row per subpixel position.
    dot_table: glow::Texture,
    /// [`EyePattern::table`] and the seed it is for.
    eye: Option<(u32, glow::Texture)>,
    glow_vao: glow::VertexArray,
    glow_vbo: glow::Buffer,
    /// For drawing without any vertex data.
    empty_vao: glow::VertexArray,
    light: Option<LightImage>,
}

/// Set a `float` uniform.
unsafe fn uniform(gl: &glow::Context, program: glow::Program, name: &str, value: f32) {
    // SAFETY: the caller made `program` current on this context.
    unsafe { gl.uniform_1_f32(gl.get_uniform_location(program, name).as_ref(), value) }
}

/// Create a texture for `texelFetch` and leave it bound.
unsafe fn nearest_texture(gl: &glow::Context) -> Result<glow::Texture> {
    // SAFETY: plain OpenGL calls on the caller's context.
    unsafe {
        let texture = gl.create_texture().map_err(|e| anyhow!(e))?;
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        for key in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, key, glow::NEAREST as i32);
        }
        for key in [glow::TEXTURE_WRAP_S, glow::TEXTURE_WRAP_T] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, key, glow::CLAMP_TO_EDGE as i32);
        }
        Ok(texture)
    }
}

/// Fill the bound texture with rows of `width` numbers.
unsafe fn upload_table<T: bytemuck::Pod>(gl: &glow::Context, rows: &[T], width: usize) {
    let data: &[f32] = bytemuck::cast_slice(rows);
    let (width, height) = (width as i32, (data.len() / width) as i32);
    let pixels = glow::PixelUnpackData::Slice(Some(bytemuck::cast_slice(data)));
    let format = glow::R32F as i32;
    // SAFETY: the texture has the size of the data.
    unsafe {
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        gl.tex_image_2d(glow::TEXTURE_2D, 0, format, width, height, 0, glow::RED, glow::FLOAT, pixels);
    }
}

impl NightGpu {
    pub fn new(gl: &glow::Context, optics: &Optics) -> Result<Self> {
        let dot_consts =
            format!("const int DOT_REACH = {DOT_REACH};\nconst int SUBPIXELS = {SUBPIXELS};\n");
        let spike_consts = format!(
            "const float SPIKE_HALF_WIDTH = {SPIKE_HALF_WIDTH_PX:?};\nconst float SPIKE_SIGMA = {SPIKE_SIGMA_PX:?};\n"
        );
        let eye_consts = format!(
            "const int EYE_ANGLES = {};\nconst int EYE_RADII = {};\nconst float EYE_ROW_SCALE = {:?};\nconst float EYE_ROW_STEP = {:?};\n",
            eye_pattern::ANGLES,
            eye_pattern::RADII,
            eye_pattern::ROW_SCALE,
            eye_pattern::row_step(),
        );
        let dot_program = link_program(
            gl,
            &[&dot_consts, STAR_GLSL, DOT_VERTEX_SHADER].concat(),
            &[&dot_consts, DOT_FRAGMENT_SHADER].concat(),
        )?;
        let glow_program = link_program(
            gl,
            &[&spike_consts, GLOW_VERTEX_SHADER].concat(),
            &[&spike_consts, &eye_consts, GLOW_FRAGMENT_SHADER].concat(),
        )?;
        let show_program = link_program(gl, SHOW_VERTEX_SHADER, SHOW_FRAGMENT_SHADER)?;
        // SAFETY: plain OpenGL calls on the current context. The table has the size passed, and the
        // attributes match `GlowQuad`.
        unsafe {
            let dot_table = nearest_texture(gl)?;
            upload_table(gl, &optics.dot, DOT_KERNEL);

            let glow_vao = gl.create_vertex_array().map_err(|e| anyhow!(e))?;
            let glow_vbo = gl.create_buffer().map_err(|e| anyhow!(e))?;
            gl.bind_vertex_array(Some(glow_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(glow_vbo));
            let stride = std::mem::size_of::<GlowQuad>() as i32;
            for (attribute, floats, offset) in [(0, 4, 0), (1, 2, 16), (2, 3, 24)] {
                gl.vertex_attrib_pointer_f32(attribute, floats, glow::FLOAT, false, stride, offset);
                gl.enable_vertex_attrib_array(attribute);
                gl.vertex_attrib_divisor(attribute, 1);
            }
            gl.bind_vertex_array(None);
            let empty_vao = gl.create_vertex_array().map_err(|e| anyhow!(e))?;
            check_errors(gl, "setting up the night sky")?;
            Ok(Self {
                dot_program,
                glow_program,
                show_program,
                dot_table,
                eye: None,
                glow_vao,
                glow_vbo,
                empty_vao,
                light: None,
            })
        }
    }

    pub fn release(mut self, gl: &glow::Context) {
        self.release_image(gl);
        // SAFETY: the objects were created on this context and are gone with `self`.
        unsafe {
            for program in [self.dot_program, self.glow_program, self.show_program] {
                gl.delete_program(program);
            }
            gl.delete_texture(self.dot_table);
            if let Some((_, texture)) = self.eye {
                gl.delete_texture(texture);
            }
            gl.delete_buffer(self.glow_vbo);
            gl.delete_vertex_array(self.glow_vao);
            gl.delete_vertex_array(self.empty_vao);
        }
    }

    /// Free the float image, which takes far more video memory than everything else here.
    pub fn release_image(&mut self, gl: &glow::Context) {
        if let Some(light) = self.light.take() {
            // SAFETY: the objects were created on this context and are forgotten here.
            unsafe {
                gl.delete_framebuffer(light.framebuffer);
                gl.delete_texture(light.texture);
            }
        }
    }

    /// Direct all drawing to a black image of this size, adding up what is drawn. The caller has to
    /// restore framebuffer, viewport and scissor test, also after an error.
    pub fn start_image(&mut self, gl: &glow::Context, size: [usize; 2]) -> Result<()> {
        if self.light.as_ref().is_some_and(|light| light.size != size) {
            self.release_image(gl);
        }
        // SAFETY: plain OpenGL calls on the current context.
        unsafe {
            if let Some(light) = &self.light {
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(light.framebuffer));
            } else {
                let [width, height] = size.map(|v| v as i32);
                let texture = nearest_texture(gl)?;
                let framebuffer = match gl.create_framebuffer() {
                    Ok(framebuffer) => framebuffer,
                    Err(e) => {
                        gl.delete_texture(texture);
                        return Err(anyhow!(e));
                    }
                };
                self.light = Some(LightImage { framebuffer, texture, size });
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    LIGHT_FORMAT as i32,
                    width,
                    height,
                    0,
                    glow::RGBA,
                    glow::FLOAT,
                    glow::PixelUnpackData::Slice(None),
                );
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(texture),
                    0,
                );
                check_errors(gl, "creating the night sky image")?;
                let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
                if status != glow::FRAMEBUFFER_COMPLETE {
                    return Err(anyhow!("drawing to float images is not supported (0x{:04X})", status));
                }
            }
            gl.disable(glow::SCISSOR_TEST);
            gl.clear_buffer_f32_slice(glow::COLOR, 0, &[0.0; 4]);
            gl.enable(glow::BLEND);
            gl.blend_func(glow::ONE, glow::ONE);
        }
        Ok(())
    }

    /// Make the program for dots current. The caller sets the uniforms of [`STAR_GLSL`].
    pub fn start_dots(
        &self,
        gl: &glow::Context,
        optics: &Optics,
        settings: &crate::gaia3d::Gaia3DSettings,
    ) -> glow::Program {
        let program = self.dot_program;
        // SAFETY: plain OpenGL calls on the current context.
        unsafe {
            gl.use_program(Some(program));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.dot_table));
            uniform(gl, program, "u_faintest_mag", settings.faintest_night_mag());
            uniform(gl, program, "u_flux_one_mag", crate::night_sky::FLUX_ONE_MAG);
            uniform(gl, program, "u_exposure_ev", settings.exposure_ev);
            uniform(gl, program, "u_invisible", INVISIBLE);
            let dot_max = gl.get_uniform_location(program, "u_dot_max");
            gl.uniform_1_f32_slice(dot_max.as_ref(), &optics.dot_max);
        }
        program
    }

    /// Bind the texture with this pattern, uploading it first if it is another one than before.
    fn bind_eye(&mut self, gl: &glow::Context, eye: &EyePattern) -> Result<()> {
        // SAFETY: plain OpenGL calls on the current context.
        unsafe {
            gl.active_texture(glow::TEXTURE0);
            if let Some((seed, texture)) = self.eye {
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                if seed == eye.seed {
                    return Ok(());
                }
            }
            let texture = match self.eye {
                Some((_, texture)) => texture,
                None => nearest_texture(gl)?,
            };
            upload_table(gl, &eye.table, eye_pattern::ANGLES);
            self.eye = Some((eye.seed, texture));
        }
        Ok(())
    }

    /// Add halos and spikes to the image.
    pub fn add_glows(&mut self, gl: &glow::Context, optics: &Optics, glows: &[GlowQuad]) -> Result<()> {
        if glows.is_empty() {
            return Ok(());
        }
        if let Some(eye) = &optics.eye {
            self.bind_eye(gl, eye)?;
        }
        let Some(light) = &self.light else {
            return Ok(());
        };
        let program = self.glow_program;
        let [width, height] = light.size;
        // SAFETY: plain OpenGL calls on the current context. The buffer holds all instances drawn.
        unsafe {
            gl.viewport(0, 0, width as i32, height as i32);
            gl.use_program(Some(program));
            let size = gl.get_uniform_location(program, "u_size_px");
            gl.uniform_2_f32(size.as_ref(), width as f32, height as f32);
            uniform(gl, program, "u_halo_scale_px", optics.halo_scale_px);
            uniform(gl, program, "u_spike_scale_px", optics.spike_scale_px);
            uniform(gl, program, "u_px_per_point", optics.px_per_point);
            let has_eye = gl.get_uniform_location(program, "u_has_eye");
            gl.uniform_1_i32(has_eye.as_ref(), optics.eye.is_some() as i32);
            gl.bind_vertex_array(Some(self.glow_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.glow_vbo));
            let data: &[u8] = bytemuck::cast_slice(glows);
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, data, glow::STREAM_DRAW);
            gl.draw_arrays_instanced(glow::TRIANGLE_STRIP, 0, 4, glows.len() as i32);
            gl.bind_vertex_array(None);
        }
        Ok(())
    }

    /// Tone-map the image onto the current framebuffer. The caller has set the clip rectangle and a
    /// viewport of the whole screen, which is `screen_height_px` high.
    pub fn show(
        &self,
        gl: &glow::Context,
        image: &NightImage,
        screen_ppp: f32,
        screen_height_px: u32,
    ) {
        let Some(light) = &self.light else {
            return;
        };
        let program = self.show_program;
        // SAFETY: plain OpenGL calls on the current context.
        unsafe {
            gl.disable(glow::BLEND);
            gl.use_program(Some(program));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(light.texture));
            uniform(gl, program, "u_screen_height_px", screen_height_px as f32);
            let origin = (image.origin.to_vec2() * screen_ppp).round();
            let location = gl.get_uniform_location(program, "u_origin_px");
            gl.uniform_2_f32(location.as_ref(), origin.x, origin.y);
            uniform(gl, program, "u_scale", image.px_per_point / screen_ppp);
            let filter = gl.get_uniform_location(program, "u_filter");
            gl.uniform_1_i32(filter.as_ref(), !image.is_full_resolution as i32);
            let [r, g, b] = SKY;
            gl.uniform_3_f32(gl.get_uniform_location(program, "u_sky").as_ref(), r, g, b);
            uniform(gl, program, "u_full_color_lum", FULL_COLOR_LUM);
            gl.bind_vertex_array(Some(self.empty_vao));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.bind_vertex_array(None);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.enable(glow::BLEND);
        }
    }
}
