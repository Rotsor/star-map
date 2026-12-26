//! Instanced OpenGL drawing of the Data Viz star sprites.
//!
//! This is the CPU path: [`crate::star_vram`] is faster, but can be turned off or fail.
//!
//! egui draws textured quads from meshes, which costs 104 bytes per star and a copy of all of them on
//! the UI thread every frame. Here a star is one 16-byte instance that goes straight to the GPU. The
//! shader does the same color math as egui's own, so the result looks the same.

use anyhow::{anyhow, Result};
use eframe::egui_glow::CallbackFn;
use eframe::glow::{self, HasContext as _};
use std::sync::Arc;

/// Center `x, y` and radius in screen points, then the premultiplied color's 4 bytes.
pub type StarSprite = [f32; 4];

pub fn star_sprite(x: f32, y: f32, radius: f32, color: egui::Color32) -> StarSprite {
    [x, y, radius, f32::from_bits(u32::from_ne_bytes(color.to_array()))]
}

pub fn sprite_color(s: &StarSprite) -> egui::Color32 {
    let [r, g, b, a] = s[3].to_bits().to_ne_bytes();
    egui::Color32::from_rgba_premultiplied(r, g, b, a)
}

const VERTEX_SHADER: &str = r#"
layout(location = 0) in vec2 a_center;
layout(location = 1) in float a_radius;
layout(location = 2) in vec4 a_color;
uniform vec2 u_screen_size;
out vec4 v_color;
out vec2 v_uv;
void main() {
    v_uv = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));
    vec2 p = a_center + (2.0 * v_uv - 1.0) * a_radius;
    gl_Position = vec4(2.0 * p.x / u_screen_size.x - 1.0, 1.0 - 2.0 * p.y / u_screen_size.y, 0.0, 1.0);
    v_color = a_color;
}
"#;

/// Needs `SPRITE_UV` defined as the position within the sprite.
pub const FRAGMENT_SHADER: &str = r#"
uniform sampler2D u_sprite;
in vec4 v_color;
out vec4 f_color;
vec3 srgb_gamma_from_linear(vec3 rgb) {
    vec3 lower = rgb * 12.92;
    vec3 higher = 1.055 * pow(rgb, vec3(1.0 / 2.4)) - 0.055;
    return mix(higher, lower, vec3(lessThan(rgb, vec3(0.0031308))));
}
void main() {
    vec4 t = texture(u_sprite, SPRITE_UV);
    f_color = v_color * vec4(srgb_gamma_from_linear(t.rgb), t.a);
}
"#;

/// Compile and link a program. Fails on contexts older than OpenGL 3.3 / ES 3.0.
pub fn link_program(gl: &glow::Context, vertex: &str, fragment: &str) -> Result<glow::Program> {
    let version = gl.version();
    let header = match (version.is_embedded, version.major, version.minor) {
        (false, major, minor) if (major, minor) >= (3, 3) => "#version 330 core\n",
        (true, major, _) if major >= 3 => "#version 300 es\nprecision highp float;\n",
        _ => return Err(anyhow!("OpenGL {}.{} is too old", version.major, version.minor)),
    };
    // SAFETY: plain OpenGL calls on the current context.
    unsafe {
        let program = gl.create_program().map_err(|e| anyhow!(e))?;
        for (kind, source) in [(glow::VERTEX_SHADER, vertex), (glow::FRAGMENT_SHADER, fragment)] {
            let shader = gl.create_shader(kind).map_err(|e| anyhow!(e))?;
            gl.shader_source(shader, &format!("{}{}", header, source));
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                return Err(anyhow!("Star shader: {}", gl.get_shader_info_log(shader)));
            }
            gl.attach_shader(program, shader);
            gl.delete_shader(shader);
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            return Err(anyhow!("Star shader: {}", gl.get_program_info_log(program)));
        }
        Ok(program)
    }
}

/// GPU objects living as long as the app's OpenGL context.
#[derive(Clone, Copy)]
pub struct GpuStars {
    program: glow::Program,
    screen_size: glow::UniformLocation,
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    texture: glow::Texture,
}

impl GpuStars {
    /// Fails on contexts older than OpenGL 3.3 / ES 3.0, where stars are drawn as egui meshes.
    pub fn new(gl: &glow::Context, sprite: &egui::ColorImage) -> Result<Self> {
        let fragment = format!("in vec2 v_uv;\n#define SPRITE_UV v_uv\n{}", FRAGMENT_SHADER);
        let program = link_program(gl, VERTEX_SHADER, &fragment)?;
        // SAFETY: plain OpenGL calls on the current context. All sizes match the slices passed.
        unsafe {
            let screen_size = gl
                .get_uniform_location(program, "u_screen_size")
                .ok_or_else(|| anyhow!("Star shader has no u_screen_size"))?;

            let vao = gl.create_vertex_array().map_err(|e| anyhow!(e))?;
            let vbo = gl.create_buffer().map_err(|e| anyhow!(e))?;
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            let stride = std::mem::size_of::<StarSprite>() as i32;
            gl.vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, stride, 0);
            gl.vertex_attrib_pointer_f32(1, 1, glow::FLOAT, false, stride, 8);
            gl.vertex_attrib_pointer_f32(2, 4, glow::UNSIGNED_BYTE, true, stride, 12);
            for attribute in 0..3 {
                gl.enable_vertex_attrib_array(attribute);
                gl.vertex_attrib_divisor(attribute, 1);
            }
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);

            let texture = gl.create_texture().map_err(|e| anyhow!(e))?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            for (key, value) in [
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, key, value as i32);
            }
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::SRGB8_ALPHA8 as i32,
                sprite.width() as i32,
                sprite.height() as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(sprite.as_raw())),
            );
            gl.bind_texture(glow::TEXTURE_2D, None);
            Ok(Self { program, screen_size, vao, vbo, texture })
        }
    }

    /// The star sprite, for other programs using [`FRAGMENT_SHADER`].
    pub fn sprite_texture(&self) -> glow::Texture {
        self.texture
    }

    /// Shape that draws `batches` in order when egui paints it.
    pub fn shape(self, rect: egui::Rect, batches: Vec<Vec<StarSprite>>) -> egui::Shape {
        let callback = CallbackFn::new(move |info, painter| self.draw(painter.gl(), &info, &batches));
        egui::Shape::Callback(egui::PaintCallback { rect, callback: Arc::new(callback) })
    }

    fn draw(
        self,
        gl: &glow::Context,
        info: &egui::PaintCallbackInfo,
        batches: &[Vec<StarSprite>],
    ) {
        let instances: usize = batches.iter().map(|b| b.len()).sum();
        if instances == 0 {
            return;
        }
        let [width_px, height_px] = info.screen_size_px;
        let ppp = info.pixels_per_point;
        // SAFETY: plain OpenGL calls on the context `self` was created with. The buffer is sized for
        // all batches before they are copied in. egui restores its own state after the callback, and
        // has already set up blending and the clip rectangle.
        unsafe {
            gl.viewport(0, 0, width_px as i32, height_px as i32);
            gl.use_program(Some(self.program));
            gl.uniform_2_f32(
                Some(&self.screen_size),
                width_px as f32 / ppp,
                height_px as f32 / ppp,
            );
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
            gl.bind_vertex_array(Some(self.vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vbo));
            let bytes = instances * std::mem::size_of::<StarSprite>();
            gl.buffer_data_size(glow::ARRAY_BUFFER, bytes as i32, glow::STREAM_DRAW);
            let mut offset = 0;
            for batch in batches {
                let data: &[u8] = bytemuck::cast_slice(batch);
                gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, offset, data);
                offset += data.len() as i32;
            }
            gl.draw_arrays_instanced(glow::TRIANGLE_STRIP, 0, 4, instances as i32);
            gl.bind_vertex_array(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sprite_color_survives_packing() {
        // Includes byte patterns that are NaN when read as a float.
        for c in [[0, 0, 0, 0], [255, 255, 255, 255], [1, 0, 128, 127], [10, 20, 192, 255]] {
            let color = egui::Color32::from_rgba_premultiplied(c[0], c[1], c[2], c[3]);
            let sprite = star_sprite(1.0, 2.0, 3.0, color);
            assert_eq!(sprite_color(&sprite), color);
            let bytes: &[u8] = bytemuck::cast_slice(&sprite);
            assert_eq!(bytes[12..], c);
        }
    }
}
