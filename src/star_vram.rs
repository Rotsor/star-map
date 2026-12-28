//! Stars kept in video memory and projected by the vertex shader.
//!
//! [`crate::star_gpu`] draws sprites that the CPU computes anew every frame. That means reading every
//! candidate star from RAM, 48 bytes each, and for millions of stars the memory bandwidth alone takes
//! most of the frame. Here each brick is uploaded once, and a frame only says which leading part of
//! which bricks to draw. The shader does the rest: the user's cutoffs, projection, size and color, all
//! matching the CPU path (`--verify-gpu-stars` compares the two).
//!
//! Data Viz and Realistic Night-Sky mode share the uploaded stars and [`STAR_GLSL`]. What only the latter
//! needs is in [`crate::night_gpu`].
//!
//! If anything fails, [`StarVram::failure`] says why and the caller goes back to the CPU path.

use crate::gaia3d::{Star3D, View3D, SPRITE_PAD};
use crate::haze::desktop::HazeImage;
use crate::night_gpu::{MotionGlowQuad, NightGpu, NightImage, Screen};
use crate::night_sky::{GlowQuad, Optics, Tone};
use crate::star_bricks::StarBrick;
use crate::star_gpu::FRAGMENT_SHADER;
use crate::star_render::{Jitter, StarScene, VisibleBrick, BRIGHT_LUM};
use anyhow::{anyhow, Result};
use eframe::egui_glow::CallbackFn;
use eframe::glow::{self, HasContext as _};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

/// Position (pc), absolute magnitude, relative parallax error, then the color's 3 bytes and a byte that
/// is non-zero for streamed stars, which fade out differently from the base catalogs.
type PackedStar = [f32; 6];
const STAR_BYTES: usize = std::mem::size_of::<PackedStar>();
/// Displacement by the jitter experiment at scale 1, in pc.
type PackedOffset = [f32; 3];
const OFFSET_BYTES: usize = std::mem::size_of::<PackedOffset>();
const OFFSET_ATTRIBUTE: u32 = 3;

/// Video memory is allocated in pages of this many stars (24 MB).
const PAGE_STARS: usize = 1 << 20;
/// Upload limit per frame, so that a burst of new bricks does not cause a visible hitch.
const UPLOAD_STARS_PER_FRAME: usize = 1 << 20;
/// Diameter in points of the largest sprite.
const MAX_SPRITE_POINTS: f32 = 30.0;
/// Must be enabled in OpenGL compatibility contexts, and does not exist in core ones.
const POINT_SPRITE: u32 = 0x8861;

/// Star attributes, the uniforms that [`set_star_uniforms`] sets, and the user's cutoffs.
pub const STAR_GLSL: &str = r#"
layout(location = 0) in vec4 a_pos_mag;
layout(location = 1) in float a_plx_rel_err;
layout(location = 2) in vec4 a_rgb_streamed;
// Displacement by the jitter experiment at scale 1, or zero.
layout(location = 3) in vec3 a_jitter;
uniform float u_jitter_scale;
// The viewport is larger than the image by this margin on each side.
uniform float u_margin_px;
uniform vec2 u_viewport_px;
uniform vec2 u_center_px;
uniform float u_focal_px;
uniform float u_px_per_point;
// The camera position as the sum of two floats, because one is too coarse far from the Sun.
uniform vec3 u_eye_hi;
uniform vec3 u_eye_lo;
uniform vec3 u_right;
uniform vec3 u_up;
uniform vec3 u_forward;
uniform vec2 u_dist_range;
uniform vec4 u_focus;
uniform float u_max_plx_rel_err_pct;

vec3 linear_from_srgb(vec3 c) {
    return mix(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92, vec3(lessThanEqual(c, vec3(0.04045))));
}

// Position relative to the camera, depth and apparent magnitude of a star that passes all cutoffs and
// is in front of the camera. False for all others.
bool star_in_front(out vec3 rel, out float depth, out float app_mag) {
    vec3 pos = a_pos_mag.xyz;
    rel = (pos - u_eye_hi) - u_eye_lo + a_jitter * u_jitter_scale;
    depth = dot(rel, u_forward);
    app_mag = a_pos_mag.w + 5.0 * 0.30102999566 * log2(max(length(rel), 0.05)) - 5.0;
    float dist = length(pos);
    vec3 from_pivot = pos - u_focus.xyz;
    return depth > 0.05
        && dist >= u_dist_range.x && dist <= u_dist_range.y
        && a_plx_rel_err * 100.0 <= u_max_plx_rel_err_pct
        && dot(from_pivot, from_pivot) <= u_focus.w;
}
"#;

const SPRITE_VERTEX_SHADER: &str = r#"
uniform float u_mag_limit;
uniform float u_brightness;
uniform float u_star_size;
uniform float u_bright_lum;
uniform int u_bright_pass;
out vec4 v_color;

vec3 srgb_from_linear(vec3 c) {
    return mix(1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, c * 12.92, vec3(lessThan(c, vec3(0.0031308))));
}

void main() {
    // Outside the clip volume, for every star that is not drawn.
    gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
    gl_PointSize = 1.0;
    v_color = vec4(0.0);

    vec3 rel;
    float depth;
    float app_mag;
    if (!star_in_front(rel, depth, app_mag)) return;

    // From here on as in sprite_look() and render_sprites_from_cpu().
    float fade = 1.0;
    if (a_rgb_streamed.a > 0.5) {
        fade = clamp((u_mag_limit + 0.6 - app_mag) / 2.2, 0.0, 1.0);
    } else if (app_mag > u_mag_limit + 0.2) {
        fade = clamp(u_mag_limit + 1.2 - app_mag, 0.0, 1.0);
    }
    if (fade <= 0.015) return;
    float lum = clamp(u_mag_limit + 0.5 - app_mag, 0.2, 13.5);
    if ((lum >= u_bright_lum) != (u_bright_pass == 1)) return;
    float radius = clamp((0.65 + 0.125 * lum * lum) * u_star_size, 1.2, 15.0);
    float alpha = clamp((0.18 + 0.085 * lum) * u_brightness, 0.08, 1.0) * fade;
    alpha = floor(alpha * 255.0 + 0.5) / 255.0;
    vec3 rgb = mix(a_rgb_streamed.rgb, vec3(1.0), clamp((lum - 6.0) / 8.0, 0.0, 0.55));
    v_color = vec4(srgb_from_linear(linear_from_srgb(rgb) * alpha), alpha);

    vec2 px = u_center_px + vec2(dot(rel, u_right), dot(rel, u_up)) * (u_focal_px / depth);
    gl_Position = vec4(2.0 * (px + u_margin_px) / u_viewport_px - 1.0, 0.0, 1.0);
    gl_PointSize = 2.0 * radius * u_px_per_point;
}
"#;

fn pack(star: &Star3D) -> PackedStar {
    let [r, g, b] = star.color_rgb;
    let streamed = if star.fades_late() { 0 } else { 255 };
    let color = f32::from_bits(u32::from_ne_bytes([r, g, b, streamed]));
    [star.x, star.y, star.z, star.abs_mag, star.parallax_rel_err(), color]
}

/// Free parts of a page as `start -> length`. Neighboring parts are always merged.
struct FreeSpans(BTreeMap<usize, usize>);

impl FreeSpans {
    fn new(capacity: usize) -> Self {
        Self(BTreeMap::from([(0, capacity)]))
    }

    fn take(&mut self, len: usize) -> Option<usize> {
        let (&start, &available) = self.0.iter().find(|(_, &available)| available >= len)?;
        self.0.remove(&start);
        if available > len {
            self.0.insert(start + len, available - len);
        }
        Some(start)
    }

    fn give_back(&mut self, mut start: usize, mut len: usize) {
        if let Some(next_len) = self.0.remove(&(start + len)) {
            len += next_len;
        }
        if let Some((&prev, &prev_len)) = self.0.range(..start).next_back() {
            if prev + prev_len == start {
                start = prev;
                len += prev_len;
            }
        }
        self.0.insert(start, len);
    }
}

struct Page {
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    /// A [`PackedOffset`] for each star, only while the jitter experiment is on.
    offsets: Option<glow::Buffer>,
    capacity: usize,
    free: FreeSpans,
}

/// Where a brick is in video memory.
struct Resident {
    page: usize,
    start: usize,
    len: usize,
    /// Seed of its displacements in [`Page::offsets`].
    jitter_seed: Option<u64>,
    brick: Weak<StarBrick>,
}

#[derive(Default)]
struct Memory {
    sprite_program: Option<glow::Program>,
    night: Option<NightGpu>,
    /// Instanced VAO for drawing stars as oriented motion-blur quads without duplicating star buffers.
    streak_vao: Option<glow::VertexArray>,
    /// Largest point the driver can draw, in pixels.
    max_point_px: f32,
    /// Whether [`POINT_SPRITE`] has to be enabled.
    compatibility_profile: bool,
    pages: Vec<Page>,
    /// By [`StarBrick::id`].
    resident: HashMap<u64, Resident>,
    uploads_pending: bool,
    /// Data Viz and Night-Sky mode need different things, so one can fail without the other.
    sprite_failure: Option<String>,
    night_failure: Option<String>,
    /// The framebuffer that egui painted to, while it paints to [`NightGpu::start_interface`] instead.
    screen: Option<Option<glow::Framebuffer>>,
}

/// What Realistic Night-Sky mode draws in addition to the stars of a [`StarScene`].
pub struct NightFrame {
    pub image: NightImage,
    pub optics: Optics,
    /// Halos and spikes, including those of stars outside the view.
    pub glows: Vec<GlowQuad>,
    /// Motion-blurred halos and spikes (used instead of `glows` when `prev_view` is active).
    pub motion_glows: Vec<MotionGlowQuad>,
    /// The light behind the dots.
    pub haze: Option<Arc<HazeImage>>,
    /// Previous frame's camera view for analytic line-segment motion blur, if active and moving.
    pub prev_view: Option<View3D>,
}

/// Handle to the stars in video memory. OpenGL is only touched while egui paints.
#[derive(Clone)]
pub struct StarVram {
    sprite: glow::Texture,
    memory: Arc<Mutex<Memory>>,
}

impl StarVram {
    pub fn new(sprite: glow::Texture) -> Self {
        Self { sprite, memory: Arc::default() }
    }

    fn lock(&self) -> MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Why this way of drawing does not work here for one of the two modes, once it has been tried and
    /// failed.
    pub fn failure(&self, night_sky: bool) -> Option<String> {
        let memory = self.lock();
        if night_sky { memory.night_failure.clone() } else { memory.sprite_failure.clone() }
    }

    /// Give it another try after a failure.
    pub fn retry(&self) {
        let mut memory = self.lock();
        (memory.sprite_failure, memory.night_failure) = (None, None);
    }

    /// Whether some visible bricks were not uploaded yet when the last frame was drawn.
    pub fn uploads_pending(&self) -> bool {
        self.lock().uploads_pending
    }

    pub fn is_allocated(&self) -> bool {
        !self.lock().pages.is_empty()
    }

    /// Shape that draws `scene` as Data Viz sprites when egui paints it.
    pub fn sprite_shape(&self, ctx: &egui::Context, scene: Arc<StarScene>) -> egui::Shape {
        let sprite = self.sprite;
        self.shape(ctx, scene.view.rect, move |memory, gl, info| {
            memory.draw_sprites(gl, info, sprite, &scene)
        }, |memory| &mut memory.sprite_failure)
    }

    /// Shape that draws `scene` as a realistic night sky when egui paints it.
    pub fn night_shape(
        &self,
        ctx: &egui::Context,
        scene: Arc<StarScene>,
        frame: NightFrame,
    ) -> egui::Shape {
        self.shape(ctx, scene.view.rect, move |memory, gl, info| {
            memory.draw_night_sky(gl, info, &scene, &frame)
        }, |memory| &mut memory.night_failure)
    }

    /// Shape that shows a night sky with [`NightImage::around`], together with all that egui has painted
    /// since, and spills light over everything. It has to come last.
    pub fn light_up_shape(&self, ctx: &egui::Context, image: NightImage, tone: Tone) -> egui::Shape {
        self.shape(ctx, ctx.screen_rect(), move |memory, gl, info| {
            memory.light_up(gl, info, &image, &tone)
        }, |memory| &mut memory.night_failure)
    }

    fn shape(
        &self,
        ctx: &egui::Context,
        rect: egui::Rect,
        draw: impl Fn(&mut Memory, &glow::Context, &egui::PaintCallbackInfo) -> Result<()>
            + Send
            + Sync
            + 'static,
        failure: fn(&mut Memory) -> &mut Option<String>,
    ) -> egui::Shape {
        let (this, ctx) = (self.clone(), ctx.clone());
        let callback = CallbackFn::new(move |info, painter| {
            let gl = painter.gl();
            let mut memory = this.lock();
            if failure(&mut memory).is_some() {
                return;
            }
            if let Err(e) = draw(&mut memory, gl, &info) {
                eprintln!("Projecting stars on the CPU, because the GPU failed: {}", e);
                memory.release(gl);
                *failure(&mut memory) = Some(e.to_string());
                ctx.request_repaint();
            } else if memory.uploads_pending {
                ctx.request_repaint();
            }
        });
        egui::Shape::Callback(egui::PaintCallback { rect, callback: Arc::new(callback) })
    }

    /// Shape that frees the video memory when egui paints it.
    pub fn release_shape(&self, rect: egui::Rect) -> egui::Shape {
        let this = self.clone();
        let callback = CallbackFn::new(move |_, painter| this.lock().release(painter.gl()));
        egui::Shape::Callback(egui::PaintCallback { rect, callback: Arc::new(callback) })
    }
}

impl Memory {
    fn release(&mut self, gl: &glow::Context) {
        // SAFETY: the objects were created on this context and are forgotten here.
        unsafe {
            for page in self.pages.drain(..) {
                gl.delete_vertex_array(page.vao);
                gl.delete_buffer(page.vbo);
                if let Some(offsets) = page.offsets {
                    gl.delete_buffer(offsets);
                }
            }
            if let Some(vao) = self.streak_vao.take() {
                gl.delete_vertex_array(vao);
            }
        }
        if let Some(night) = self.night.take() {
            night.release(gl);
        }
        self.resident.clear();
        self.uploads_pending = false;
    }

    /// Find out how this context draws points, and whether they can be large enough.
    fn check_points(&mut self, gl: &glow::Context, needed_px: f32) -> Result<()> {
        if self.max_point_px == 0.0 {
            // SAFETY: plain queries of the current context. `size_range` holds the two values asked for.
            unsafe {
                let mut size_range = [0.0_f32; 2];
                gl.get_parameter_f32_slice(glow::ALIASED_POINT_SIZE_RANGE, &mut size_range);
                self.max_point_px = size_range[1];
                self.compatibility_profile = !gl.version().is_embedded
                    && gl.get_parameter_i32(glow::CONTEXT_PROFILE_MASK) as u32
                        & glow::CONTEXT_COMPATIBILITY_PROFILE_BIT
                        != 0;
            }
        }
        if self.max_point_px < needed_px {
            return Err(anyhow!("points are limited to {} pixels", self.max_point_px));
        }
        Ok(())
    }

    fn sprite_program(&mut self, gl: &glow::Context) -> Result<glow::Program> {
        if let Some(program) = self.sprite_program {
            return Ok(program);
        }
        let program = crate::star_gpu::link_program(
            gl,
            &[STAR_GLSL, SPRITE_VERTEX_SHADER].concat(),
            &format!("#define SPRITE_UV gl_PointCoord\n{}", FRAGMENT_SHADER),
        )?;
        self.sprite_program = Some(program);
        Ok(program)
    }

    fn add_page(&mut self, gl: &glow::Context, capacity: usize) -> Result<()> {
        let bytes = i32::try_from(capacity * STAR_BYTES)?;
        // SAFETY: plain OpenGL calls on the current context. The attributes match `PackedStar`.
        unsafe {
            let vao = gl.create_vertex_array().map_err(|e| anyhow!(e))?;
            let vbo = gl.create_buffer().map_err(|e| anyhow!(e))?;
            self.pages.push(Page { vao, vbo, offsets: None, capacity, free: FreeSpans::new(capacity) });
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            gl.buffer_data_size(glow::ARRAY_BUFFER, bytes, glow::STATIC_DRAW);
            let stride = STAR_BYTES as i32;
            gl.vertex_attrib_pointer_f32(0, 4, glow::FLOAT, false, stride, 0);
            gl.vertex_attrib_pointer_f32(1, 1, glow::FLOAT, false, stride, 16);
            gl.vertex_attrib_pointer_f32(2, 4, glow::UNSIGNED_BYTE, true, stride, 20);
            for attribute in 0..3 {
                gl.enable_vertex_attrib_array(attribute);
            }
            gl.bind_vertex_array(None);
        }
        check_errors(gl, "allocating video memory")
    }

    /// Upload visible bricks that are not in video memory yet, up to the limit per frame.
    fn upload_missing(&mut self, gl: &glow::Context, scene: &StarScene) -> Result<()> {
        self.uploads_pending = false;
        let mut stars = 0;
        let mut missing = Vec::new();
        for visible in &scene.bricks {
            let brick = &visible.brick;
            if brick.stars.is_empty() || self.resident.contains_key(&brick.id) {
                continue;
            }
            if stars > 0 && stars + brick.stars.len() > UPLOAD_STARS_PER_FRAME {
                self.uploads_pending = true;
                break;
            }
            stars += brick.stars.len();
            missing.push(brick);
        }
        if missing.is_empty() {
            return Ok(());
        }
        // Reuse the space of bricks that have been dropped from RAM.
        let pages = &mut self.pages;
        self.resident.retain(|_, r| {
            let alive = r.brick.strong_count() > 0;
            if !alive {
                pages[r.page].free.give_back(r.start, r.len);
            }
            alive
        });

        let packed: Vec<Vec<PackedStar>> =
            missing.par_iter().map(|brick| brick.stars.iter().map(pack).collect()).collect();
        for (brick, data) in missing.into_iter().zip(packed) {
            let len = data.len();
            let mut place = || {
                self.pages.iter_mut().enumerate().find_map(|(i, p)| Some((i, p.free.take(len)?)))
            };
            let (page, start) = match place() {
                Some(found) => found,
                None => {
                    self.add_page(gl, len.max(PAGE_STARS))?;
                    let page = self.pages.len() - 1;
                    let start = self.pages[page].free.take(len);
                    (page, start.ok_or_else(|| anyhow!("no room in a new page"))?)
                }
            };
            // SAFETY: `start + len` lies within the page, and pages fit an `i32` byte count.
            unsafe {
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.pages[page].vbo));
                let offset = (start * STAR_BYTES) as i32;
                gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, offset, bytemuck::cast_slice(&data));
            }
            let brick_ref = Arc::downgrade(brick);
            self.resident.insert(brick.id, Resident { page, start, len, jitter_seed: None, brick: brick_ref });
        }
        check_errors(gl, "uploading stars")
    }

    /// Bring the displacements of the jitter experiment in line with the settings, up to the limit per
    /// frame. Until then, stars are drawn where they were before.
    fn update_offsets(&mut self, gl: &glow::Context, scene: &StarScene) -> Result<()> {
        let Some(Jitter { seed, .. }) = Jitter::from_settings(&scene.settings) else {
            let mut used = false;
            for page in &mut self.pages {
                if let Some(offsets) = page.offsets.take() {
                    used = true;
                    // SAFETY: the buffer was created on this context and is forgotten here. Without an
                    // array, the attribute is zero for all stars.
                    unsafe {
                        gl.bind_vertex_array(Some(page.vao));
                        gl.disable_vertex_attrib_array(OFFSET_ATTRIBUTE);
                        gl.bind_vertex_array(None);
                        gl.delete_buffer(offsets);
                    }
                }
            }
            if used {
                self.resident.values_mut().for_each(|r| r.jitter_seed = None);
            }
            return Ok(());
        };
        let mut stars = 0;
        let mut stale = Vec::new();
        for VisibleBrick { brick, .. } in &scene.bricks {
            let Some(at) = self.resident.get_mut(&brick.id) else { continue };
            if at.jitter_seed == Some(seed) {
                continue;
            }
            if stars > 0 && stars + at.len > UPLOAD_STARS_PER_FRAME {
                self.uploads_pending = true;
                break;
            }
            stars += at.len;
            at.jitter_seed = Some(seed);
            stale.push((at.page, at.start, brick));
        }
        if stale.is_empty() {
            return Ok(());
        }
        let packed: Vec<Vec<PackedOffset>> = stale
            .par_iter()
            .map(|(.., brick)| {
                brick.stars.iter().map(|s| Jitter::unit_offset(s, seed).into()).collect()
            })
            .collect();
        for ((page, start, _), data) in stale.into_iter().zip(packed) {
            let page = &mut self.pages[page];
            // SAFETY: plain OpenGL calls on the current context. The buffer has room for as many stars as
            // the page, and the brick lies within the page.
            unsafe {
                if page.offsets.is_none() {
                    let buffer = gl.create_buffer().map_err(|e| anyhow!(e))?;
                    page.offsets = Some(buffer);
                    gl.bind_vertex_array(Some(page.vao));
                    gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
                    // Stars whose own displacements are not here yet stay in place.
                    let zeros = vec![0_u8; page.capacity * OFFSET_BYTES];
                    gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &zeros, glow::STATIC_DRAW);
                    gl.vertex_attrib_pointer_f32(OFFSET_ATTRIBUTE, 3, glow::FLOAT, false, 0, 0);
                    gl.enable_vertex_attrib_array(OFFSET_ATTRIBUTE);
                    gl.bind_vertex_array(None);
                }
                gl.bind_buffer(glow::ARRAY_BUFFER, page.offsets);
                let at = (start * OFFSET_BYTES) as i32;
                gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, at, bytemuck::cast_slice(&data));
            }
        }
        check_errors(gl, "uploading the jitter")
    }

    /// Draw the leading `count` stars of each brick as points with the current program.
    fn draw_points(
        &self,
        gl: &glow::Context,
        scene: &StarScene,
        count: impl Fn(&VisibleBrick) -> usize,
    ) {
        // SAFETY: plain OpenGL calls on the current context. Only stars uploaded before are drawn. The
        // capabilities enabled here are disabled again.
        unsafe {
            let embedded = gl.version().is_embedded;
            if !embedded {
                gl.enable(glow::PROGRAM_POINT_SIZE);
            }
            if self.compatibility_profile {
                gl.enable(POINT_SPRITE);
            }
            let mut bound = None;
            for visible in &scene.bricks {
                let len = count(visible);
                let Some(at) = self.resident.get(&visible.brick.id).filter(|_| len > 0) else {
                    continue;
                };
                if bound != Some(at.page) {
                    gl.bind_vertex_array(Some(self.pages[at.page].vao));
                    bound = Some(at.page);
                }
                gl.draw_arrays(glow::POINTS, at.start as i32, len.min(at.len) as i32);
            }
            gl.bind_vertex_array(None);
            if self.compatibility_profile {
                gl.disable(POINT_SPRITE);
            }
            if !embedded {
                gl.disable(glow::PROGRAM_POINT_SIZE);
            }
        }
    }

    /// Draw the leading `count` stars of each brick as instanced 4-vertex quads (analytic motion-blur streaks).
    fn draw_streaks(
        &mut self,
        gl: &glow::Context,
        scene: &StarScene,
        count: impl Fn(&VisibleBrick) -> usize,
    ) -> Result<()> {
        // SAFETY: plain OpenGL calls on the current context. Only uploaded star spans are bound.
        unsafe {
            let vao = match self.streak_vao {
                Some(vao) => vao,
                None => {
                    let vao = gl.create_vertex_array().map_err(|e| anyhow!(e))?;
                    self.streak_vao = Some(vao);
                    vao
                }
            };
            gl.bind_vertex_array(Some(vao));
            for attr in 0..3 {
                gl.enable_vertex_attrib_array(attr);
                gl.vertex_attrib_divisor(attr, 1);
            }
            gl.vertex_attrib_divisor(OFFSET_ATTRIBUTE, 1);
            let stride = STAR_BYTES as i32;
            for visible in &scene.bricks {
                let len = count(visible);
                let Some(at) = self.resident.get(&visible.brick.id).filter(|_| len > 0) else {
                    continue;
                };
                let page = &self.pages[at.page];
                let base = (at.start * STAR_BYTES) as i32;
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(page.vbo));
                gl.vertex_attrib_pointer_f32(0, 4, glow::FLOAT, false, stride, base);
                gl.vertex_attrib_pointer_f32(1, 1, glow::FLOAT, false, stride, base + 16);
                gl.vertex_attrib_pointer_f32(2, 4, glow::UNSIGNED_BYTE, true, stride, base + 20);
                if let Some(offsets) = page.offsets {
                    gl.bind_buffer(glow::ARRAY_BUFFER, Some(offsets));
                    gl.vertex_attrib_pointer_f32(
                        OFFSET_ATTRIBUTE,
                        3,
                        glow::FLOAT,
                        false,
                        0,
                        (at.start * OFFSET_BYTES) as i32,
                    );
                    gl.enable_vertex_attrib_array(OFFSET_ATTRIBUTE);
                } else {
                    gl.disable_vertex_attrib_array(OFFSET_ATTRIBUTE);
                }
                gl.draw_arrays_instanced(glow::TRIANGLE_STRIP, 0, 4, len.min(at.len) as i32);
            }
            gl.bind_vertex_array(None);
        }
        Ok(())
    }

    fn draw_sprites(
        &mut self,
        gl: &glow::Context,
        info: &egui::PaintCallbackInfo,
        sprite: glow::Texture,
        scene: &StarScene,
    ) -> Result<()> {
        let ppp = info.pixels_per_point;
        // Errors from before are not ours.
        let _ = check_errors(gl, "");
        self.check_points(gl, MAX_SPRITE_POINTS * ppp)?;
        let program = self.sprite_program(gl)?;
        if let Some(night) = &mut self.night {
            night.release_image(gl);
        }
        self.upload_missing(gl, scene)?;
        self.update_offsets(gl, scene)?;

        let [width, height] = info.screen_size_px.map(|v| v as f32);
        let (center, settings) = (scene.view.center, &scene.settings);
        // SAFETY: plain OpenGL calls on the current context. egui restores its own state after the
        // callback.
        unsafe {
            gl.use_program(Some(program));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(sprite));
            // egui's clip rectangle still applies.
            set_star_uniforms(gl, program, scene, &PointTarget {
                size_px: [width, height],
                center_px: [center.x * ppp, height - center.y * ppp],
                px_per_point: ppp,
                margin_px: (SPRITE_PAD * ppp).ceil(),
            });
            for (name, value) in [
                ("u_mag_limit", settings.viz_mag_limit),
                ("u_brightness", settings.brightness),
                ("u_star_size", settings.star_size),
                ("u_bright_lum", BRIGHT_LUM),
            ] {
                gl.uniform_1_f32(gl.get_uniform_location(program, name).as_ref(), value);
            }
            let bright_pass = gl.get_uniform_location(program, "u_bright_pass");
            gl.uniform_1_i32(bright_pass.as_ref(), 0);
            self.draw_points(gl, scene, |visible| visible.len);
            gl.uniform_1_i32(bright_pass.as_ref(), 1);
            self.draw_points(gl, scene, |visible| visible.bright_len);
        }
        Ok(())
    }

    fn draw_night_sky(
        &mut self,
        gl: &glow::Context,
        info: &egui::PaintCallbackInfo,
        scene: &StarScene,
        frame: &NightFrame,
    ) -> Result<()> {
        // Errors from before are not ours.
        let _ = check_errors(gl, "");
        self.check_points(gl, frame.optics.dot.width() as f32)?;
        self.upload_missing(gl, scene)?;
        self.update_offsets(gl, scene)?;
        let mut night = match self.night.take() {
            Some(night) => night,
            None => NightGpu::new(gl)?,
        };

        // SAFETY: plain OpenGL calls on the current context. What egui does not restore by itself after
        // the callback is restored here, whether adding up the light worked or not.
        unsafe {
            let screen = gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING);
            let added = self.add_up_light(gl, &mut night, scene, frame, Screen::of(info));
            gl.bind_framebuffer(glow::FRAMEBUFFER, screen);
            let [width, height] = info.screen_size_px;
            gl.viewport(0, 0, width as i32, height as i32);
            gl.enable(glow::SCISSOR_TEST);
            let shown = added.and_then(|()| {
                if frame.image.around.is_none() {
                    night.release_interface(gl);
                    night.show(gl, &frame.image, Screen::of(info), &scene.settings.night_tone);
                    return Ok(());
                }
                let started = night.start_interface(gl, screen, info.screen_size_px);
                match started {
                    Ok(()) => self.screen = Some(screen),
                    Err(_) => gl.bind_framebuffer(glow::FRAMEBUFFER, screen),
                }
                started
            });
            // Kept in any case, so that `release` finds it.
            self.night = Some(night);
            shown
        }
    }

    fn light_up(
        &mut self,
        gl: &glow::Context,
        info: &egui::PaintCallbackInfo,
        image: &NightImage,
        tone: &Tone,
    ) -> Result<()> {
        let (Some(screen), Some(night)) = (self.screen.take(), &mut self.night) else {
            return Ok(());
        };
        let _ = check_errors(gl, "");
        // SAFETY: plain OpenGL calls on the current context. All that egui does not restore is restored.
        unsafe {
            gl.disable(glow::SCISSOR_TEST);
            let spilled = night.spill_over(gl, tone, image, Screen::of(info));
            gl.bind_framebuffer(glow::FRAMEBUFFER, screen);
            let [width, height] = info.screen_size_px;
            gl.viewport(0, 0, width as i32, height as i32);
            gl.enable(glow::SCISSOR_TEST);
            // Without the spilled light if that has failed, because the menus are not on the screen yet.
            night.show(gl, image, Screen::of(info), tone);
            spilled
        }
    }

    /// Draw dots (or motion-blur streaks) and glows into the float image of `night`.
    fn add_up_light(
        &mut self,
        gl: &glow::Context,
        night: &mut NightGpu,
        scene: &StarScene,
        NightFrame { image, optics, glows, motion_glows, haze, prev_view }: &NightFrame,
        screen: Screen,
    ) -> Result<()> {
        night.start_image(gl, image.size)?;
        let center = (scene.view.center - image.origin) * image.px_per_point;
        if let Some(prev) = prev_view.filter(|&p| p != scene.view && scene.settings.night_motion_blur > 0.0) {
            let program = night.start_streaks(gl, optics, &scene.settings, &prev, image)?;
            set_star_uniforms(gl, program, scene, &PointTarget {
                size_px: image.size.map(|v| v as f32),
                center_px: [center.x, center.y],
                px_per_point: image.px_per_point,
                margin_px: 0.0,
            });
            self.draw_streaks(gl, scene, |visible| visible.len)?;
            night.add_motion_glows(gl, optics, motion_glows)?;
        } else {
            let program = night.start_dots(gl, optics, &scene.settings)?;
            set_star_uniforms(gl, program, scene, &PointTarget {
                size_px: image.size.map(|v| v as f32),
                center_px: [center.x, center.y],
                px_per_point: image.px_per_point,
                // Stars whose dot reaches into the image.
                margin_px: (optics.dot.max_reach + 1) as f32,
            });
            self.draw_points(gl, scene, |visible| visible.len);
            night.add_glows(gl, optics, glows)?;
        }
        night.set_haze(gl, haze.as_deref())?;
        if image.around.is_none() {
            night.spill_over(gl, &scene.settings.night_tone, image, screen)?;
        }
        // Some drivers only report now that they cannot blend floats.
        check_errors(gl, "drawing the night sky")
    }
}

impl Screen {
    fn of(info: &egui::PaintCallbackInfo) -> Self {
        Self { size_px: info.screen_size_px, px_per_point: info.pixels_per_point }
    }
}

/// The image that stars are projected onto.
struct PointTarget {
    size_px: [f32; 2],
    /// Center of the view.
    center_px: [f32; 2],
    px_per_point: f32,
    /// A point is dropped when its center is outside the viewport, so the viewport extends this many
    /// whole pixels past the image.
    margin_px: f32,
}

/// Set the viewport and the uniforms of [`STAR_GLSL`] for the current program.
fn set_star_uniforms(
    gl: &glow::Context,
    program: glow::Program,
    scene: &StarScene,
    target: &PointTarget,
) {
    let (view, settings) = (&scene.view, &scene.settings);
    let margin = target.margin_px;
    let viewport = target.size_px.map(|v| v + 2.0 * margin);
    let single = |v: crate::wcs::Vec3| [v.x as f32, v.y as f32, v.z as f32];
    let eye_hi = single(view.eye);
    let eye_lo = [
        (view.eye.x - eye_hi[0] as f64) as f32,
        (view.eye.y - eye_hi[1] as f64) as f32,
        (view.eye.z - eye_hi[2] as f64) as f32,
    ];
    let dist_range = if settings.use_dist_cutoff {
        [settings.min_dist_pc, settings.max_dist_pc]
    } else {
        [-1.0, f32::MAX]
    };
    let focus_r2 = if settings.use_focus_cutoff {
        settings.focus_radius_pc * settings.focus_radius_pc
    } else {
        f32::MAX
    };
    // SAFETY: plain OpenGL calls on the current context, where the caller made `program` current.
    unsafe {
        gl.viewport(-margin as i32, -margin as i32, viewport[0] as i32, viewport[1] as i32);
        let float = |name: &str, v: f32| {
            gl.uniform_1_f32(gl.get_uniform_location(program, name).as_ref(), v);
        };
        let vec2 = |name: &str, [x, y]: [f32; 2]| {
            gl.uniform_2_f32(gl.get_uniform_location(program, name).as_ref(), x, y);
        };
        let vec3 = |name: &str, [x, y, z]: [f32; 3]| {
            gl.uniform_3_f32(gl.get_uniform_location(program, name).as_ref(), x, y, z);
        };
        float("u_margin_px", margin);
        float("u_jitter_scale", Jitter::from_settings(settings).map_or(0.0, |j| j.scale));
        vec2("u_viewport_px", viewport);
        vec2("u_center_px", target.center_px);
        float("u_focal_px", view.focal_px as f32 * target.px_per_point);
        float("u_px_per_point", target.px_per_point);
        vec3("u_eye_hi", eye_hi);
        vec3("u_eye_lo", eye_lo);
        vec3("u_right", single(view.right));
        vec3("u_up", single(view.up));
        vec3("u_forward", single(view.forward));
        vec2("u_dist_range", dist_range);
        let [px, py, pz] = single(scene.pivot);
        let focus = gl.get_uniform_location(program, "u_focus");
        gl.uniform_4_f32(focus.as_ref(), px, py, pz, focus_r2);
        float("u_max_plx_rel_err_pct", settings.plx_err_limit_pct().unwrap_or(f32::MAX));
    }
}

/// Fail with the first pending OpenGL error, clearing all of them.
pub fn check_errors(gl: &glow::Context, doing: &str) -> Result<()> {
    let mut first = glow::NO_ERROR;
    // A lost context can report errors forever.
    for _ in 0..16 {
        // SAFETY: a plain query of the current context.
        let error = unsafe { gl.get_error() };
        if error == glow::NO_ERROR {
            break;
        }
        if first == glow::NO_ERROR {
            first = error;
        }
    }
    match first {
        glow::NO_ERROR => Ok(()),
        glow::OUT_OF_MEMORY => Err(anyhow!("out of video memory while {}", doing)),
        code => Err(anyhow!("OpenGL error 0x{:04X} while {}", code, doing)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_free_spans_reuse_and_merge() {
        let mut free = FreeSpans::new(100);
        assert_eq!(free.take(30), Some(0));
        assert_eq!(free.take(30), Some(30));
        assert_eq!(free.take(40), Some(60));
        assert_eq!(free.take(1), None);

        // Freed out of order, with a gap in between.
        free.give_back(0, 30);
        free.give_back(60, 40);
        assert_eq!(free.take(41), None);
        assert_eq!(free.take(35), Some(60));
        free.give_back(60, 35);
        assert_eq!(free.0, BTreeMap::from([(0, 30), (60, 40)]));

        // Filling the gap makes the whole page available again.
        free.give_back(30, 30);
        assert_eq!(free.0, BTreeMap::from([(0, 100)]));
        assert_eq!(free.take(100), Some(0));
    }
}
