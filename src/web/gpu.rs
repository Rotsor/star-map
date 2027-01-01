//! The stars in video memory, and drawing them with WebGPU.
//!
//! The CPU never sees the stars of a frame. It writes a list of bricks that may have visible ones, and
//! `cull.wgsl` makes the list of stars to draw from them. That list stays as it is until the camera, the
//! settings or the loaded stars change, so egui can repaint its panels without any work for the stars.

use super::cursor;
use super::decode::GPU_STAR;
use crate::haze::gpu::{HazeGpu, HazeView, MOST_BYTES};
use crate::haze::stars::{make_buffer, stars_shader, Frame, GpuBrick, Image, Old, StarStore, CHUNK};
use super::interface::{Drawing, Interface};
use super::timers::{self, Timers};
use crate::eye_pattern::{self, EyePattern};
use crate::gaia3d::star_sprite_image;
use crate::night_sky::{
    spill_weights, Dot, Optics, Tone, CONTRAST_PIVOT, FADE_POWER, FULL_COLOR_LUM, MAX_SPILL, MIN_ROOM, SKY,
    SPIKE_HALF_WIDTH_PX, SPIKE_SIGMA_PX, SPILL_FINEST, SPILL_LEVELS, SPILL_SMOOTH, SUBPIXELS,
};
use bytemuck::{Pod, Zeroable};
use eframe::egui_wgpu::{self, CallbackResources, CallbackTrait, RenderState};
use std::cell::RefCell;
use std::num::NonZeroU64;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use wgpu::util::DeviceExt as _;

/// Bytes of `Chunk` and `Group`.
const CHUNK_BYTES: u64 = 96;
const GROUP_BYTES: u64 = 16;
/// Largest number of stars to draw at first. It grows as soon as a frame has more.
const FIRST_REFS: u64 = 1 << 19;
const LIGHT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Buffers for results on their way back to the CPU.
const MAX_READBACKS: usize = 3;

pub const MODE_SPRITES: u32 = 0;
pub const MODE_NIGHT: u32 = 1;
pub const MODE_COUNT: u32 = 2;

/// `Result` in `cull.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
struct CullResult {
    draws: [[u32; 4]; 3],
    counts: [u32; 2],
    best: u32,
    best_brick: u32,
    best_star: [u32; 4],
    best_offset: [f32; 4],
}

const DRAW_0: u64 = 0;
const DRAW_1: u64 = 16;
const DRAW_BARS: u64 = 32;

/// The star closest to the pointer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Picked {
    /// Place in the list of bricks of that frame.
    pub brick: usize,
    pub star: [u32; 4],
    /// Displacement by the jitter experiment.
    pub offset: [f32; 3],
}

/// What the graphics card found in a frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Found {
    /// The number passed to [`StarGpu::draw`].
    pub frame: u64,
    pub counts: [usize; 2],
    pub picked: Option<Picked>,
}

/// Buffers for one run of the shaders in `cull.wgsl`, and their size in chunks, bricks and references.
struct Scratch {
    frame: wgpu::Buffer,
    bricks: wgpu::Buffer,
    result: wgpu::Buffer,
}

impl Scratch {
    fn new(device: &wgpu::Device) -> Self {
        use wgpu::BufferUsages as U;
        let buffer = |size, usage| make_buffer(device, size, usage);
        Self {
            frame: buffer(std::mem::size_of::<Frame>() as u64, U::UNIFORM | U::COPY_DST),
            bricks: buffer(1 << 16, U::STORAGE | U::COPY_DST),
            result: buffer(std::mem::size_of::<CullResult>() as u64, U::STORAGE | U::INDIRECT | U::COPY_SRC),
        }
    }
}

/// Results on their way back from the graphics card.
#[derive(Default)]
struct Readbacks {
    free: Vec<wgpu::Buffer>,
    made: usize,
    /// A result was not fetched because all buffers were in use.
    skipped: bool,
    arrived: Vec<(u32, Found)>,
}

/// Everything that a painting callback needs. It is made anew only when some of it changes.
pub struct Painter {
    sprites: [wgpu::RenderPipeline; 2],
    bars: wgpu::RenderPipeline,
    show: wgpu::RenderPipeline,
    lit: wgpu::RenderPipeline,
    stars_group: wgpu::BindGroup,
    textures_group: wgpu::BindGroup,
    result: wgpu::Buffer,
    show_group: Option<wgpu::BindGroup>,
    spill_steps: [wgpu::RenderPipeline; 7],
    spill_order: Rc<Vec<SpillStep>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Layer {
    Sprites,
    ErrorBars,
    NightSky,
    /// Light that spills over everything, if it spills over labels and menus. It has to come last.
    SpilledLight,
}

thread_local! {
    /// What [`PaintStars`] paints with. egui only takes callbacks that could move between threads, which
    /// buffers in a browser cannot.
    static PAINTER: RefCell<Option<Rc<Painter>>> = const { RefCell::new(None) };
    /// The labels and menus of this frame, until they are drawn.
    static DRAWING: RefCell<Option<Drawing>> = const { RefCell::new(None) };
}

struct PaintStars(Layer);

impl CallbackTrait for PaintStars {
    fn prepare(
        &self,
        _: &wgpu::Device,
        _: &wgpu::Queue,
        _: &egui_wgpu::ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        _: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        // By now, egui has uploaded all letters.
        if self.0 == Layer::SpilledLight {
            if let (Some(drawing), Some(painter)) = (DRAWING.take(), PAINTER.with_borrow(Clone::clone)) {
                drawing.draw(encoder);
                spill_over(encoder, &painter.spill_steps, &painter.spill_order);
            }
        }
        Vec::new()
    }

    fn paint(
        &self,
        info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        _: &CallbackResources,
    ) {
        let Some(painter) = PAINTER.with_borrow(Clone::clone) else { return };
        // Shaders compute positions on the whole screen.
        let [width, height] = info.screen_size_px;
        pass.set_viewport(0.0, 0.0, width as f32, height as f32, 0.0, 1.0);
        painter.paint(self.0, pass);
    }
}

impl Painter {
    /// Paint on something as large as the screen.
    pub fn paint(&self, layer: Layer, pass: &mut wgpu::RenderPass<'static>) {
        if matches!(layer, Layer::NightSky | Layer::SpilledLight) {
            if let Some(group) = &self.show_group {
                pass.set_pipeline(if layer == Layer::NightSky { &self.show } else { &self.lit });
                pass.set_bind_group(0, group, &[]);
                pass.draw(0..3, 0..1);
            }
            return;
        }
        pass.set_bind_group(0, &self.stars_group, &[]);
        pass.set_bind_group(1, &self.textures_group, &[]);
        if layer == Layer::ErrorBars {
            pass.set_pipeline(&self.bars);
            pass.draw_indirect(&self.result, DRAW_BARS);
            return;
        }
        for (pipeline, arguments) in self.sprites.iter().zip([DRAW_0, DRAW_1]) {
            pass.set_pipeline(pipeline);
            pass.draw_indirect(&self.result, arguments);
        }
    }
}

/// The image that light is added up in.
struct Light {
    size: [u32; 2],
    view: Image,
}

/// One step of `spill.wgsl`.
struct SpillStep {
    /// Index in [`StarGpu::spill_steps`].
    pipeline: usize,
    level: u32,
    group: wgpu::BindGroup,
    to: wgpu::TextureView,
}

/// How the image of the night sky is shown. `Show` in `show.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
struct Show {
    origin_px: [f32; 2],
    scale: f32,
    filtered: u32,
    sky: [f32; 3],
    full_color_lum: f32,
    dither: u32,
    contrast: f32,
    contrast_pivot: f32,
    hard_whites: f32,
    colored_whites: f32,
    gray_dark: f32,
    haze_cell_px: f32,
    haze_exposure: f32,
    color_matrix: [[f32; 4]; 2],
    spill_factors: [f32; 8],
    white_light: f32,
    has_spill: u32,
    around: [i32; 2],
    over_menus: u32,
    cursor_dpr: f32,
    cursor_px: [f32; 2],
    lens: [f32; 4],
}

/// Where the image of the night sky is on screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NightImage {
    /// Top left corner in pixels of the screen.
    pub origin_px: [f32; 2],
    /// Width and height in pixels of the image.
    pub size: [u32; 2],
    /// Image pixels per screen pixel.
    pub scale: f32,
    /// If light spills over labels and menus, how many pixels of the same size there are on the screen
    /// left of, above, right of and below the image.
    pub around: Option<[u32; 4]>,
    pub tone: Tone,
    /// From 0 to 1: how much to make up for the dark edges of wide views, see `lens_gain` in `tone.wgsl`.
    pub evenness: f32,
    /// Custom CSS cursor hotspot in physical screen pixels and physical-per-CSS pixel ratio, when enabled.
    pub cursor: Option<([f32; 2], f32)>,
}

/// A haze texture rendered on the same `wgpu::Device` outside [`StarGpu`] (used by desktop [`crate::haze::desktop::Haze`]).
#[derive(Clone)]
pub struct ExternalHaze {
    pub view: wgpu::TextureView,
    /// Identity of the underlying `wgpu::Texture` (bind groups only rebuild when this changes).
    pub texture_id: u64,
    /// Monotonic draw counter (bumps whenever haze contents are redrawn).
    pub number: u64,
    pub cell_px: f32,
    pub exposure: f32,
}

pub struct StarGpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    ctx: egui::Context,

    stars: StarStore,

    palette: wgpu::Buffer,
    chunks: wgpu::Buffer,
    groups: wgpu::Buffer,
    refs: wgpu::Buffer,
    drawing: Scratch,
    counting: Scratch,

    cull_layout: wgpu::BindGroupLayout,
    /// `cull`, `scan_chunks`, `scan_groups` and `emit`.
    cull: [wgpu::ComputePipeline; 4],
    stars_layout: wgpu::BindGroupLayout,
    textures_layout: wgpu::BindGroupLayout,
    show_layout: wgpu::BindGroupLayout,
    dots: wgpu::RenderPipeline,
    glows: wgpu::RenderPipeline,
    sprites: [wgpu::RenderPipeline; 2],
    bars: wgpu::RenderPipeline,
    show: wgpu::RenderPipeline,

    sprite_view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    /// Size of the dot in `dot_view`.
    dot: Option<f32>,
    dot_view: Image,
    /// The seed of the pattern in it.
    eye: Option<u32>,
    eye_view: Image,
    light: Option<Light>,
    /// Shows only the light that has spilled, on top of everything.
    lit: wgpu::RenderPipeline,
    /// The steps of `spill.wgsl`: too bright, coarser, blur across, blur down, fill, room, coarser room.
    spill_steps: [wgpu::RenderPipeline; 7],
    spill_layout: wgpu::BindGroupLayout,
    /// Images for each level, or none while no light spills: the light that has come there, the sum with
    /// all coarser levels, and the room for light.
    spill: Vec<[Image; 3]>,
    /// All steps in order. They stay the same as long as the images do, including that of the haze.
    spill_order: Rc<Vec<SpillStep>>,
    /// Whether the last night sky needs [`Self::light_up`].
    over_menus: bool,
    pub(super) interface: Interface,
    /// The callbacks from [`Self::layer`] in this frame.
    layers: Vec<(*const (), Layer)>,
    /// Browsers free memory of the graphics card only when they collect garbage, which can take minutes.
    /// So everything large goes here when it is replaced, and is destroyed before the next frame.
    old: Vec<Old>,
    black_view: Image,
    show_uniform: wgpu::Buffer,
    shown: Option<Show>,

    /// What is shown while there is no haze.
    no_haze: wgpu::TextureView,
    haze_view: Option<wgpu::TextureView>,
    /// For the usual files and for those that suit views without dust, once they were needed.
    pub hazes: [Option<HazeGpu>; 2],
    haze_in_use: usize,
    /// Optional externally rendered haze texture sharing this device (desktop).
    external_haze: Option<ExternalHaze>,
    external_haze_tex_id: Option<u64>,
    external_haze_number: Option<u64>,
    /// How often to draw it in each frame. More than once only to measure it.
    pub haze_repeats: usize,
    pub timers: Option<Timers>,
    pub pass_profile: Option<PassProfile>,

    painter: Option<Rc<Painter>>,
    /// What the last frame was drawn from, so that the same is not drawn again.
    last: Option<(Frame, Vec<GpuBrick>)>,
    readbacks: Arc<Mutex<Readbacks>>,
    /// Frames drawn so far, and those where only the pointer had moved.
    pub frames: [u64; 2],
}

impl Drop for StarGpu {
    fn drop(&mut self) {
        // Release GPU handles held in thread-locals before `eframe` tears down the `wgpu` device.
        PAINTER.with_borrow_mut(|p| *p = None);
        DRAWING.with_borrow_mut(|d| *d = None);
    }
}

/// What this page needs of the graphics card, as far as it has it.
pub fn device_descriptor(adapter: &wgpu::Adapter) -> wgpu::DeviceDescriptor<'static> {
    let offered = adapter.limits();
    let mut limits = wgpu::Limits::default();
    // The default of 128 MB is only enough for 8 million stars.
    let bytes = (MAX_STARS as u64 * GPU_STAR as u64).max(MOST_BYTES);
    limits.max_storage_buffer_binding_size = offered.max_storage_buffer_binding_size.min(bytes as u32);
    limits.max_buffer_size = offered.max_buffer_size.min(bytes).max(limits.max_buffer_size);
    limits.max_texture_dimension_2d = offered.max_texture_dimension_2d.min(16_384);
    wgpu::DeviceDescriptor {
        label: Some("star map"),
        // Only for tests.
        required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
        required_limits: limits,
        memory_hints: wgpu::MemoryHints::default(),
    }
}

/// 384 MB, twice as many as the desktop app keeps in memory.
const MAX_STARS: u32 = 24_000_000;

fn table_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: usize,
    rows: &[f32],
) -> Image {
    let size = wgpu::Extent3d {
        width: width as u32,
        height: (rows.len() / width) as u32,
        depth_or_array_layers: 1,
    };
    let descriptor = wgpu::TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    };
    let data = bytemuck::cast_slice(rows);
    let texture = device.create_texture_with_data(queue, &descriptor, Default::default(), data);
    Image::new(texture)
}

impl StarGpu {
    /// `max_stars` can only lower the limit that the graphics card sets. `palette` has the color for each
    /// code of `BP - RP`.
    pub fn new(state: &RenderState, ctx: egui::Context, max_stars: u32, palette: &[[u8; 4]; 256]) -> Self {
        let (device, queue) = (state.device.clone(), state.queue.clone());
        use wgpu::{BufferUsages as U, ShaderStages as S};

        let shared = &stars_shader();
        let shader = |source: String| {
            let source = wgpu::ShaderSource::Wgsl(source.into());
            device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source })
        };
        let constants = format!(
            "const SUBPIXELS = {SUBPIXELS}u;\nconst SPIKE_HALF_WIDTH = {SPIKE_HALF_WIDTH_PX:?};\nconst SPIKE_SIGMA = {SPIKE_SIGMA_PX:?};\n\
             const EYE_ANGLES = {};\nconst EYE_RADII = {};\nconst EYE_ROW_SCALE = {:?};\n\
             const EYE_ROW_STEP = {:?};\n",
            eye_pattern::ANGLES,
            eye_pattern::RADII,
            eye_pattern::ROW_SCALE,
            eye_pattern::row_step(),
        );
        let cull_shader = shader([shared, include_str!("cull.wgsl")].concat());
        let draw_shader = shader([&constants, shared, include_str!("draw.wgsl")].concat());
        let tone = [&format!("const FADE_POWER = {FADE_POWER:?};\n"), include_str!("tone.wgsl")].concat();
        let tone = tone.as_str();
        let show_shader = shader([tone, include_str!("show.wgsl")].concat());
        let [w0, w1, w2, w3] = spill_weights();
        let spill_constants = format!(
            "const MAX_SPILL = {MAX_SPILL:?};\n\
             const MIN_ROOM = {MIN_ROOM:?};\n\
             const SPILL_WEIGHTS = array<f32, 4>({w0:?}, {w1:?}, {w2:?}, {w3:?});\n",
        );
        let vec4 = |name: &str, [a, b, c, d]: [f32; 4]| {
            format!("const {name} = vec4f({a:?}, {b:?}, {c:?}, {d:?});\n")
        };
        let spill_constants = spill_constants
            + &vec4("SPILL_SMOOTH", SPILL_SMOOTH)
            + &vec4("SPILL_FINEST", SPILL_FINEST)
            + &cursor::wgsl_constants();
        let spill_shader = shader([&spill_constants, tone, include_str!("spill.wgsl")].concat());

        let layout = |entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries })
        };
        let buffer = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let uniform = wgpu::BufferBindingType::Uniform;
        let storage = |read_only| wgpu::BufferBindingType::Storage { read_only };
        let texture = |binding, filterable| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: S::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let sampler = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: S::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let cull_layout = layout(&[
            buffer(0, S::COMPUTE, uniform),
            buffer(1, S::COMPUTE, uniform),
            buffer(2, S::COMPUTE, storage(true)),
            buffer(3, S::COMPUTE, storage(true)),
            buffer(4, S::COMPUTE, storage(false)),
            buffer(5, S::COMPUTE, storage(false)),
            buffer(6, S::COMPUTE, storage(false)),
            buffer(7, S::COMPUTE, storage(false)),
        ]);
        let stars_layout = layout(&[
            buffer(0, S::VERTEX_FRAGMENT, uniform),
            buffer(1, S::VERTEX, uniform),
            buffer(2, S::VERTEX, storage(true)),
            buffer(3, S::VERTEX, storage(true)),
            buffer(4, S::VERTEX, storage(true)),
            buffer(6, S::VERTEX, storage(true)),
            buffer(7, S::VERTEX, storage(true)),
        ]);
        let textures_layout = layout(&[
            texture(0, true),
            sampler(1),
            // The size of a dot depends on this one too.
            wgpu::BindGroupLayoutEntry { visibility: S::VERTEX_FRAGMENT, ..texture(2, false) },
            texture(3, false),
        ]);
        let show_layout = layout(&[
            buffer(0, S::VERTEX_FRAGMENT, uniform),
            texture(1, false),
            texture(2, false),
            texture(5, true),
            sampler(6),
            texture(7, false),
        ]);
        let spill_layout = layout(&[
            buffer(0, S::VERTEX_FRAGMENT, uniform),
            texture(1, false),
            texture(2, false),
            texture(3, false),
            texture(4, false),
            texture(5, true),
            sampler(6),
            texture(7, false),
        ]);

        let pipeline_layout = |bind_group_layouts: &[&wgpu::BindGroupLayout]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts,
                push_constant_ranges: &[],
            })
        };
        let compute_layout = pipeline_layout(&[&cull_layout]);
        let cull = ["cull", "scan_chunks", "scan_groups", "emit"].map(|name| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(name),
                layout: Some(&compute_layout),
                module: &cull_shader,
                entry_point: Some(name),
                compilation_options: Default::default(),
                cache: None,
            })
        });
        let add = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let add = wgpu::BlendState { color: add, alpha: add };
        let over = wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING;
        let render = |module: &wgpu::ShaderModule, layout: &wgpu::PipelineLayout, [vertex, fragment]: [&str; 2], format, blend, topology| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(vertex),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some(vertex),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState { topology, ..Default::default() },
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview: None,
                cache: None,
            })
        };
        let draw_layout = pipeline_layout(&[&stars_layout, &textures_layout]);
        let (strip, list) = (wgpu::PrimitiveTopology::TriangleStrip, wgpu::PrimitiveTopology::TriangleList);
        let screen = state.target_format;
        let stars_with = |names, format, blend, topology| {
            render(&draw_shader, &draw_layout, names, format, Some(blend), topology)
        };
        let dots = stars_with(["star_dot", "dot_fragment"], LIGHT_FORMAT, add, strip);
        let glows = stars_with(["glow", "glow_fragment"], LIGHT_FORMAT, add, list);
        let sprites = ["dim_sprite", "bright_sprite"]
            .map(|vertex| stars_with([vertex, "sprite_fragment"], screen, over, strip));
        let bars = stars_with(["bar", "bar_fragment"], screen, over, strip);
        let names = ["everywhere", "show_fragment"];
        let show_only = pipeline_layout(&[&show_layout]);
        let spill_only = pipeline_layout(&[&spill_layout]);
        let show = render(&show_shader, &show_only, names, screen, None, list);
        // Never brighter than white, and the screen stays opaque.
        let part = |src_factor, dst_factor| wgpu::BlendComponent {
            src_factor,
            dst_factor,
            operation: wgpu::BlendOperation::Add,
        };
        let light = wgpu::BlendState {
            color: part(wgpu::BlendFactor::One, wgpu::BlendFactor::OneMinusSrc),
            alpha: part(wgpu::BlendFactor::Zero, wgpu::BlendFactor::One),
        };
        let lit = render(&show_shader, &show_only, ["everywhere", "lit_fragment"], screen, Some(light), list);
        let steps =
            ["too_bright", "coarser", "blur_across", "blur_down", "fill_level", "room", "coarser_room"];
        let spill_steps = steps
            .map(|step| render(&spill_shader, &spill_only, ["spill_vertex", step], LIGHT_FORMAT, None, list));

        let image = star_sprite_image();
        let sprite = device.create_texture_with_data(
            &queue,
            &wgpu::TextureDescriptor {
                label: Some("star sprite"),
                size: wgpu::Extent3d {
                    width: image.size[0] as u32,
                    height: image.size[1] as u32,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            Default::default(),
            bytemuck::cast_slice(&image.pixels),
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let dot_view = table_texture(&device, &queue, 1, &[1.0]);
        let eye_view = table_texture(&device, &queue, 1, &[1.0]);
        let black_view = table_texture(&device, &queue, 1, &[0.0]);
        let no_haze = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: 4, height: 4, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: LIGHT_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });

        let palette = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("star colors"),
            contents: bytemuck::cast_slice(palette),
            usage: U::UNIFORM,
        });
        Self {
            stars: StarStore::new(&device, &queue, max_stars.min(MAX_STARS)),
            palette,
            chunks: make_buffer(&device, 1024 * CHUNK_BYTES, U::STORAGE),
            groups: make_buffer(&device, 256 * GROUP_BYTES, U::STORAGE),
            refs: make_buffer(&device, 4 * FIRST_REFS, U::STORAGE),
            drawing: Scratch::new(&device),
            counting: Scratch::new(&device),
            show_uniform: make_buffer(&device, std::mem::size_of::<Show>() as u64, U::UNIFORM | U::COPY_DST),
            device,
            queue,
            ctx,
            cull_layout,
            cull,
            stars_layout,
            textures_layout,
            show_layout,
            dots,
            glows,
            sprites,
            bars,
            show,
            lit,
            sprite_view: sprite.create_view(&Default::default()),
            sampler,
            dot: None,
            dot_view,
            eye: None,
            eye_view,
            light: None,
            spill_steps,
            spill_layout,
            spill: Vec::new(),
            spill_order: Rc::default(),
            over_menus: false,
            interface: Interface::new(state),
            layers: Vec::new(),
            old: Vec::new(),
            black_view,
            shown: None,
            no_haze: no_haze.create_view(&Default::default()),
            haze_view: None,
            hazes: [None, None],
            haze_in_use: 0,
            external_haze: None,
            external_haze_tex_id: None,
            external_haze_number: None,
            haze_repeats: 1,
            timers: None,
            pass_profile: None,
            painter: None,
            last: None,
            readbacks: Arc::default(),
            frames: [0; 2],
        }
    }

    /// Draw again, although nothing about the stars has changed.
    pub fn draw_again(&mut self) {
        self.last = None;
    }

    /// Supply a haze texture already rendered on this `wgpu::Device` (avoids CPU readback on desktop).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_external_haze(&mut self, haze: Option<ExternalHaze>) {
        self.external_haze = haze;
    }

    /// Clear any pending menu-spill state (for example when leaving 3D mode).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn clear_over_menus(&mut self) {
        self.over_menus = false;
        self.layers.clear();
        if let Some(image) = self.interface.image.take() {
            self.old.push(Old::Image(image));
            self.painter = None;
            self.spill_order = Rc::default();
        }
    }

    /// For tests: copy the light of the dots (0) or the haze (1) of the last frame for the CPU, as half floats. Calls
    /// `done` with the width in pixels, the bytes per row, and the data.
    pub fn read_image(&self, which: usize, done: impl FnOnce(u32, u32, Vec<u8>) + Send + 'static) {
        let dots = self.light.as_ref().map(|light| &light.view.texture);
        let Some(image) = [dots, self.haze().and_then(HazeGpu::image)][which] else { return };
        let size = image.size();
        let row = (8 * size.width).next_multiple_of(256);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (row * size.height) as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None };
        let to = wgpu::TexelCopyBufferInfo { buffer: &buffer, layout };
        encoder.copy_texture_to_buffer(image.as_image_copy(), to, size);
        self.queue.submit([encoder.finish()]);
        let mapped = buffer.clone();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |outcome| {
            if outcome.is_ok() {
                done(size.width, row, mapped.slice(..).get_mapped_range().to_vec());
            }
        });
    }

    pub fn haze(&self) -> Option<&HazeGpu> {
        self.hazes[self.haze_in_use].as_ref()
    }

    /// Show the haze of the other files from now on. Unless `keeps_other`, the current one makes room for it.
    pub fn use_haze(&mut self, dust_free: bool, keeps_other: bool) {
        if self.haze_in_use != dust_free as usize {
            self.haze_in_use = dust_free as usize;
            if !keeps_other {
                self.old.extend(self.hazes[!dust_free as usize].take().into_iter().flat_map(HazeGpu::retire));
            }
            (self.haze_view, self.painter, self.last) = (None, None, None);
            self.spill_order = Rc::default();
        }
    }

    /// Forget the haze of these files, because there is another one for them.
    pub fn drop_haze(&mut self, dust_free: usize) {
        if let Some(haze) = self.hazes[dust_free].take() {
            self.old.extend(haze.retire());
            (self.haze_view, self.painter, self.last) = (None, None, None);
            self.spill_order = Rc::default();
        }
    }

    /// Forget the haze of all files, because there are others now.
    pub fn drop_hazes(&mut self) {
        let hazes = std::mem::take(&mut self.hazes);
        self.old.extend(hazes.into_iter().flatten().flat_map(HazeGpu::retire));
        (self.haze_view, self.painter, self.last) = (None, None, None);
        self.spill_order = Rc::default();
    }

    /// The haze needs these too.
    pub fn device(&self) -> (&wgpu::Device, &wgpu::Queue) {
        (&self.device, &self.queue)
    }

    pub fn max_stars(&self) -> usize {
        self.stars.max_stars()
    }

    /// Video memory for stars in bytes.
    pub fn star_bytes(&self) -> u64 {
        self.stars.bytes()
    }

    /// See [`StarStore::upload`].
    pub fn upload(&mut self, data: &[u8], order: &[u8], enough: u32, may_grow: bool) -> Option<u32> {
        let before = self.old.len();
        let start = self.stars.upload(data, order, enough, may_grow, &mut self.old);
        if self.old.len() > before {
            self.painter = None;
        }
        if start.is_some() {
            self.last = None;
        }
        start
    }

    pub fn release(&mut self, start: u32, stars: usize) {
        self.stars.release(start, stars);
        self.last = None;
    }

    /// Forget all stars and free their video memory, which [`Self::release`] keeps for others.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn free_stars(&mut self) {
        self.stars = StarStore::new(&self.device, &self.queue, self.stars.max_stars() as u32);
        (self.painter, self.last) = (None, None);
        // This would keep the buffers until something is drawn again.
        PAINTER.set(None);
    }

    /// Everything that arrived since the last call: results of [`Self::draw`] and [`Self::count`].
    pub fn found(&mut self) -> Vec<(u32, Found)> {
        #[cfg(not(target_arch = "wasm32"))]
        self.device.poll(wgpu::Maintain::Poll);
        let mut readbacks = self.readbacks.lock().unwrap();
        for (mode, found) in &readbacks.arrived {
            // Too many stars for the list. The next frame gets a longer one.
            let wanted = 4 * found.counts.iter().sum::<usize>() as u64;
            if *mode != MODE_COUNT && wanted > self.refs.size() {
                let fits = self.device.limits().max_storage_buffer_binding_size as u64;
                let size = (wanted + wanted / 2).next_multiple_of(4096).min(fits);
                if size > self.refs.size() {
                    let larger = make_buffer(&self.device, size, wgpu::BufferUsages::STORAGE);
                    self.old.push(Old::Buffer(std::mem::replace(&mut self.refs, larger)));
                    (self.painter, self.last) = (None, None);
                }
            }
        }
        if std::mem::take(&mut readbacks.skipped) {
            self.last = None;
        }
        std::mem::take(&mut readbacks.arrived)
    }

    /// Record the shaders that choose stars, for the bricks in this frame. `makes_list` is false if only
    /// their numbers or the star under the pointer matter.
    fn choose(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &mut Frame,
        bricks: &mut [GpuBrick],
        makes_list: bool,
    ) {
        let mut chunks = 0;
        for brick in bricks.iter_mut() {
            brick.first_chunk = chunks;
            chunks += brick.num_stars.div_ceil(CHUNK);
        }
        (frame.num_chunks, frame.num_bricks) = (chunks, bricks.len() as u32);
        let counting = frame.mode == MODE_COUNT;
        let bricks: &[u8] = bytemuck::cast_slice(bricks);
        let groups = chunks.div_ceil(256);
        let mut ensure = |buffer: &mut wgpu::Buffer, bytes: u64| {
            if buffer.size() < bytes {
                let larger = make_buffer(&self.device, bytes.next_power_of_two(), buffer.usage());
                self.old.push(Old::Buffer(std::mem::replace(buffer, larger)));
                self.painter = None;
            }
        };
        ensure(&mut self.chunks, chunks as u64 * CHUNK_BYTES);
        ensure(&mut self.groups, groups as u64 * GROUP_BYTES);
        let scratch = if counting { &mut self.counting } else { &mut self.drawing };
        ensure(&mut scratch.bricks, bricks.len() as u64);
        self.queue.write_buffer(&scratch.frame, 0, bytemuck::bytes_of(frame));
        self.queue.write_buffer(&scratch.bricks, 0, bricks);
        let buffers = [
            &scratch.frame, &self.palette, &self.stars.stars, &scratch.bricks, &self.chunks, &self.groups,
            &self.refs, &scratch.result,
        ];
        let entries: Vec<wgpu::BindGroupEntry> = (0..)
            .zip(buffers)
            .map(|(binding, b)| wgpu::BindGroupEntry { binding, resource: b.as_entire_binding() })
            .collect();
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.cull_layout,
            entries: &entries,
        });
        let times = self.timers.as_ref().filter(|_| !counting).map(|t| t.of(3));
        let prof_cull = self.pass_profile.as_ref().filter(|_| !counting).map(|p| (&p.set, 0u32, 1u32));
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("choose stars"),
            timestamp_writes: prof_cull.or(times).map(|(query_set, a, b)| wgpu::ComputePassTimestampWrites {
                query_set,
                beginning_of_pass_write_index: Some(a),
                end_of_pass_write_index: Some(b),
            }),
        });
        pass.set_bind_group(0, &group, &[]);
        let sizes = [(256.min(chunks), groups), (groups, 1), (1, 1), (256.min(chunks), groups)];
        let steps = if makes_list { 4 } else { 3 };
        for (pipeline, (x, y)) in self.cull.iter().zip(sizes).take(steps) {
            // Without chunks, the third one still has to say that there are no stars.
            if x * y > 0 {
                pass.set_pipeline(pipeline);
                pass.dispatch_workgroups(x, y, 1);
            }
        }
    }

    /// Record a copy of the result for the CPU. Returns the buffer it goes to.
    fn fetch(&self, encoder: &mut wgpu::CommandEncoder, mode: u32) -> Option<wgpu::Buffer> {
        let size = std::mem::size_of::<CullResult>() as u64;
        let mut readbacks = self.readbacks.lock().unwrap();
        let buffer = readbacks.free.pop().or_else(|| {
            let usage = wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST;
            let more = readbacks.made < MAX_READBACKS;
            readbacks.made += more as usize;
            more.then(|| make_buffer(&self.device, size, usage))
        });
        let Some(buffer) = buffer else {
            readbacks.skipped = true;
            return None;
        };
        let from = if mode == MODE_COUNT { &self.counting.result } else { &self.drawing.result };
        encoder.copy_buffer_to_buffer(from, 0, &buffer, 0, size);
        Some(buffer)
    }

    /// Read a buffer from [`Self::fetch`] once the graphics card has filled it.
    fn wait_for(&self, buffer: Option<wgpu::Buffer>, mode: u32, frame: u64) {
        let Some(buffer) = buffer else { return };
        let (readbacks, ctx, mapped) = (self.readbacks.clone(), self.ctx.clone(), buffer.clone());
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |outcome| {
            let mut readbacks = readbacks.lock().unwrap();
            if outcome.is_err() {
                // The device is gone, and says so elsewhere.
                readbacks.made -= 1;
                return;
            }
            let result: CullResult = bytemuck::pod_read_unaligned(&mapped.slice(..).get_mapped_range());
            mapped.unmap();
            readbacks.free.push(mapped);
            let [x, y, z, _] = result.best_offset;
            let picked = (result.best != u32::MAX).then_some(Picked {
                brick: result.best_brick as usize,
                star: result.best_star,
                offset: [x, y, z],
            });
            let counts = result.counts.map(|n| n as usize);
            readbacks.arrived.push((mode, Found { frame, counts, picked }));
            ctx.request_repaint();
        });
    }

    /// Count the stars that pass the cutoffs in `frame`. False if there will be no answer.
    pub fn count(&mut self, mut frame: Frame, mut bricks: Vec<GpuBrick>) -> bool {
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.choose(&mut encoder, &mut frame, &mut bricks, false);
        // This used the same buffers for chunks as the frames.
        self.last = None;
        let buffer = self.fetch(&mut encoder, MODE_COUNT);
        let has_answer = buffer.is_some();
        self.queue.submit([encoder.finish()]);
        self.wait_for(buffer, MODE_COUNT, 0);
        has_answer
    }

    /// Choose the stars of a frame, and in Night-Sky mode add up their light. [`Self::layer`] shows the
    /// result. Does nothing and returns false if the last frame was the same. If only the pointer has moved,
    /// it just looks for the star there.
    pub fn draw(
        &mut self,
        mut frame: Frame,
        mut bricks: Vec<GpuBrick>,
        night: Option<(NightImage, &Optics)>,
        haze: Option<&HazeView>,
        number: u64,
    ) -> bool {
        // The last frame is on its way to the graphics card by now, so nothing needs these any more.
        let of_haze = self.hazes.iter_mut().flatten().flat_map(|haze| haze.old.drain(..));
        for old in self.old.drain(..).chain(of_haze) {
            match old {
                Old::Image(image) => image.texture.destroy(),
                Old::Buffer(buffer) => buffer.destroy(),
            }
        }
        let haze = haze.zip(night).filter(|_| self.haze().is_some_and(HazeGpu::is_ready));
        let mut cell_px = haze.map_or(0.0, |(view, _)| HazeGpu::cell_px(&frame, view.quality));
        let mut haze_exposure = HazeGpu::exposure(&frame);
        let mut external_haze_changed = false;
        if let (Some(ext), Some(_)) = (self.external_haze.as_ref(), night.as_ref()) {
            cell_px = ext.cell_px;
            haze_exposure = ext.exposure;
            if self.external_haze_tex_id != Some(ext.texture_id) || self.haze_view.is_none() {
                self.haze_view = Some(ext.view.clone());
                self.external_haze_tex_id = Some(ext.texture_id);
                self.painter = None;
                self.spill_order = Rc::default();
                external_haze_changed = true;
            }
            if self.external_haze_number != Some(ext.number) {
                self.external_haze_number = Some(ext.number);
                external_haze_changed = true;
            }
        } else if self.external_haze_tex_id.take().is_some() {
            self.external_haze_number = None;
            self.haze_view = None;
            self.painter = None;
            self.spill_order = Rc::default();
            external_haze_changed = true;
        } else if let (Some((_, (image, _))), Some(gpu)) = (haze, &mut self.hazes[self.haze_in_use]) {
            let (view, is_new) = gpu.prepare(image.size, cell_px);
            if is_new || self.haze_view.is_none() {
                (self.haze_view, self.painter) = (Some(view), None);
                self.spill_order = Rc::default();
            }
        }
        let mut spill_factors = [0.0; 8];
        if let Some((image, optics)) = night {
            spill_factors[..SPILL_LEVELS].copy_from_slice(&image.tone.spill_factors(optics.px_per_point));
        }
        let show = night.map(|(image, _)| Show {
            origin_px: image.origin_px,
            scale: image.scale,
            filtered: (image.scale != 1.0) as u32,
            sky: SKY.map(|c| c * image.tone.sky_glow),
            full_color_lum: FULL_COLOR_LUM,
            dither: image.tone.dither as u32,
            contrast: image.tone.contrast,
            contrast_pivot: CONTRAST_PIVOT,
            hard_whites: image.tone.whites(),
            colored_whites: image.tone.colored_whites,
            gray_dark: image.tone.gray_dark,
            haze_cell_px: cell_px,
            haze_exposure,
            color_matrix: image.tone.color_matrix().map(|[a, b, c]| [a, b, c, 0.0]),
            spill_factors,
            white_light: image.tone.white_light(),
            has_spill: (image.tone.spill > 0.0) as u32,
            around: image.around.map_or([0; 2], |[left, top, ..]| [left as i32, top as i32]),
            over_menus: image.around.is_some() as u32,
            cursor_dpr: image.cursor.map_or(0.0, |(_, dpr)| dpr),
            cursor_px: image.cursor.map_or([0.0; 2], |(px, _)| px),
            lens: [frame.center_px[0], frame.center_px[1], 1.0 / (frame.focal_px * frame.focal_px), 1.5 * image.evenness],
        });
        self.over_menus = night.is_some_and(|(image, _)| image.around.is_some());
        if let Some((image, optics)) = night {
            self.prepare_night(image, &optics.dot, optics.eye.as_deref());
        }
        // Labels and menus have to be known first, see `light_up`.
        let spills = night.is_some_and(|(image, _)| image.tone.spill > 0.0 && image.around.is_none());
        let new_look = show.filter(|show| self.shown != Some(*show));
        if let Some(show) = new_look {
            self.shown = Some(show);
            self.queue.write_buffer(&self.show_uniform, 0, bytemuck::bytes_of(&show));
        }
        let last = self.last.as_ref().filter(|(last, b)| {
            let same_pointer = Frame { pointer_px: frame.pointer_px, ..*last };
            self.painter.is_some() && !external_haze_changed && same_pointer == frame && *b == bricks
        });
        let is_same = last.is_some();
        let spill_changed = spills && (!is_same || new_look.is_some() || external_haze_changed);
        if !spill_changed && last.is_some_and(|(last, _)| last.pointer_px == frame.pointer_px) {
            return false;
        }
        let asked = (frame, bricks.clone());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.choose(&mut encoder, &mut frame, &mut bricks, !is_same);
        let painter = self.painter();
        let mut prof_buf = None;
        if let Some(light) = self.light.as_ref().filter(|_| night.is_some() && !is_same) {
            if let Some(prof) = &self.pass_profile {
                {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("starlight dots"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &light.view,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        timestamp_writes: Some(wgpu::RenderPassTimestampWrites {
                            query_set: &prof.set,
                            beginning_of_pass_write_index: Some(2),
                            end_of_pass_write_index: Some(3),
                        }),
                        ..Default::default()
                    });
                    pass.set_bind_group(0, &painter.stars_group, &[]);
                    pass.set_bind_group(1, &painter.textures_group, &[]);
                    pass.set_pipeline(&self.dots);
                    pass.draw_indirect(&self.drawing.result, DRAW_0);
                }
                {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("starlight glows"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &light.view,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        timestamp_writes: Some(wgpu::RenderPassTimestampWrites {
                            query_set: &prof.set,
                            beginning_of_pass_write_index: Some(4),
                            end_of_pass_write_index: Some(5),
                        }),
                        ..Default::default()
                    });
                    pass.set_bind_group(0, &painter.stars_group, &[]);
                    pass.set_bind_group(1, &painter.textures_group, &[]);
                    pass.set_pipeline(&self.glows);
                    pass.draw_indirect(&self.drawing.result, DRAW_1);
                }
                prof_buf = prof.finish(&mut encoder);
            } else {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("starlight"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &light.view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    timestamp_writes: self.timers.as_ref().map(|t| t.of(4)).map(|(query_set, a, b)| {
                        wgpu::RenderPassTimestampWrites {
                            query_set,
                            beginning_of_pass_write_index: Some(a),
                            end_of_pass_write_index: Some(b),
                        }
                    }),
                    ..Default::default()
                });
                pass.set_bind_group(0, &painter.stars_group, &[]);
                pass.set_bind_group(1, &painter.textures_group, &[]);
                for (pipeline, arguments) in [(&self.dots, DRAW_0), (&self.glows, DRAW_1)] {
                    pass.set_pipeline(pipeline);
                    pass.draw_indirect(&self.drawing.result, arguments);
                }
            }
        }
        let (mut has_haze, mut wanted) = (false, None);
        if let (Some((view, (image, _))), Some(gpu), false) = (haze, &mut self.hazes[self.haze_in_use], is_same) {
            let timers = self.timers.as_ref();
            let buffers = [&self.palette, &self.stars.stars, &self.stars.order];
            for _ in 1..self.haze_repeats {
                let mut again = self.device.create_command_encoder(&Default::default());
                gpu.draw(&mut again, &frame, image.size, view, buffers, |_| None);
                self.queue.submit([again.finish()]);
            }
            has_haze = gpu.draw(&mut encoder, &frame, image.size, view, buffers, |step| timers.map(|t| t.of(step)));
            wanted = gpu.copy_wanted(&mut encoder);
        }
        let has_stars = night.is_some() && !is_same && self.light.is_some() && self.pass_profile.is_none();
        let times = self.timers.as_ref().filter(|_| has_stars).and_then(|timers| {
            let state = if has_haze { self.haze().map(|gpu| gpu.state()) } else { None };
            let first = if state.is_some() { timers::HAZE.start } else { timers::STARS.start };
            timers.finish(&mut encoder, first..timers::STARS.end, state)
        });
        if spill_changed {
            // It needs the haze.
            spill_over(&mut encoder, &self.spill_steps, &self.spill_order);
        }
        let buffer = self.fetch(&mut encoder, frame.mode);
        self.queue.submit([encoder.finish()]);
        if let Some(timers) = &self.timers {
            timers.read(times);
        }
        if let Some(prof) = &self.pass_profile {
            prof.read(prof_buf);
        }
        if let Some(gpu) = self.haze() {
            gpu.read_wanted(wanted);
        }
        self.wait_for(buffer, frame.mode, number);
        self.last = Some(asked);
        self.frames[is_same as usize] += 1;
        true
    }

    /// Make the textures that Night-Sky mode needs.
    fn prepare_night(&mut self, image: NightImage, dot: &Dot, eye: Option<&EyePattern>) {
        if self.dot != Some(dot.sigma_px) {
            let table = table_texture(&self.device, &self.queue, dot.width(), &dot.table);
            self.old.push(Old::Image(std::mem::replace(&mut self.dot_view, table)));
            self.dot = Some(dot.sigma_px);
            self.painter = None;
        }
        if let Some(eye) = eye.filter(|eye| self.eye != Some(eye.seed)) {
            let table = table_texture(&self.device, &self.queue, eye_pattern::ANGLES, &eye.table);
            self.old.push(Old::Image(std::mem::replace(&mut self.eye_view, table)));
            self.eye = Some(eye.seed);
            self.painter = None;
        }
        let float_image = |[width, height]: [u32; 2]| {
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("starlight"),
                size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: LIGHT_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            Image::new(texture)
        };
        let is_new = self.light.as_ref().is_none_or(|light| light.size != image.size);
        if is_new {
            let light = Light { size: image.size, view: float_image(image.size) };
            self.old.extend(self.light.replace(light).map(|light| Old::Image(light.view)));
            self.painter = None;
        }
        let spills = image.tone.spill > 0.0;
        let [left, top, right, bottom] = image.around.unwrap_or_default();
        let whole = [image.size[0] + left + right, image.size[1] + top + bottom];
        let last = self.spill.first().map(|[image, ..]| [image.texture.width(), image.texture.height()]);
        if is_new || last != spills.then_some(whole) {
            let halves = std::iter::successors(Some(whole), |s| Some(s.map(|n| n.div_ceil(2))));
            let levels = if spills { SPILL_LEVELS } else { 0 };
            let images = halves.take(levels).map(|size| [size; 3].map(float_image)).collect();
            let replaced = std::mem::replace(&mut self.spill, images);
            self.old.extend(replaced.into_iter().flatten().map(Old::Image));
            self.spill_order = Rc::default();
            self.painter = None;
        }
        if spills && self.spill_order.is_empty() {
            self.spill_order = self.order_spill();
        }
    }

    /// The steps that spread light which is too bright for its pixel, as `Tone::spill_over` does.
    fn order_spill(&self) -> Rc<Vec<SpillStep>> {
        let Some(light) = &self.light else { return Rc::default() };
        let black = &self.black_view;
        let mut steps = Vec::new();
        let mut step = |pipeline: usize, level: usize, from: [&wgpu::TextureView; 4], to: &wgpu::TextureView| {
            let mut entries =
                vec![wgpu::BindGroupEntry { binding: 0, resource: self.show_uniform.as_entire_binding() }];
            // Light, sum of the next level, room, room of the next level.
            entries.extend((1..).zip(from).map(|(binding, view)| wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(view),
            }));
            let haze = wgpu::BindingResource::TextureView(self.haze_view.as_ref().unwrap_or(&self.no_haze));
            entries.push(wgpu::BindGroupEntry { binding: 5, resource: haze });
            let sampler = wgpu::BindingResource::Sampler(&self.sampler);
            entries.push(wgpu::BindGroupEntry { binding: 6, resource: sampler });
            entries.push(wgpu::BindGroupEntry {
                binding: 7,
                resource: wgpu::BindingResource::TextureView(self.menus_view()),
            });
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.spill_layout,
                entries: &entries,
            });
            steps.push(SpillStep { pipeline, level: level as u32, group, to: to.clone() });
        };
        for (level, [bright, sum, room]) in self.spill.iter().enumerate() {
            if level == 0 {
                step(0, level, [&light.view, black, black, black], bright);
                step(5, level, [&light.view, black, black, black], room);
            } else {
                let [finer, _, finer_room] = &self.spill[level - 1];
                step(1, level, [finer, black, finer_room, black], bright);
                step(6, level, [finer, black, finer_room, black], room);
            }
            step(2, level, [bright, black, black, black], sum);
            step(3, level, [sum, black, black, black], bright);
        }
        for (level, [bright, sum, room]) in self.spill.iter().enumerate().rev() {
            let [more, of] = self.spill.get(level + 1).map_or([black; 2], |[_, sum, room]| [sum, room]);
            step(4, level, [bright, more, room, of], sum);
        }
        Rc::new(steps)
    }

    /// Labels and menus, or nothing.
    fn menus_view(&self) -> &wgpu::TextureView {
        self.interface.image.as_ref().map_or(&self.black_view.view, |image| &image.view)
    }

    /// Spill the light of the night sky over all that has been painted in this frame, if the user wants
    /// that. To be called when everything has been painted.
    pub fn light_up(&mut self, ctx: &egui::Context) {
        let layers = std::mem::take(&mut self.layers);
        let is_new = if self.over_menus {
            let size = (ctx.screen_rect().size() * ctx.pixels_per_point()).round();
            self.interface.resize([size.x as u32, size.y as u32], &mut self.old)
        } else {
            let image = self.interface.image.take();
            let had_one = image.is_some();
            self.old.extend(image.map(Old::Image));
            had_one
        };
        if is_new {
            self.spill_order = self.order_spill();
            self.painter = None;
        }
        if self.over_menus {
            let painter = self.painter();
            DRAWING.set(self.interface.prepare(ctx, &layers, painter, &mut self.old));
            let top = egui::LayerId::new(egui::Order::Debug, egui::Id::new("spilled light"));
            let shape = self.layer(ctx.screen_rect(), Layer::SpilledLight);
            ctx.layer_painter(top).add(shape);
            // The next frame can have another callback at the same address.
            self.layers.clear();
        }
    }

    fn painter(&mut self) -> Rc<Painter> {
        if let Some(painter) = &self.painter {
            return painter.clone();
        }
        let group = |layout, entries: &[(u32, wgpu::BindingResource)]| {
            let entries: Vec<wgpu::BindGroupEntry> = entries
                .iter()
                .map(|(binding, resource)| wgpu::BindGroupEntry {
                    binding: *binding,
                    resource: resource.clone(),
                })
                .collect();
            let descriptor = wgpu::BindGroupDescriptor { label: None, layout, entries: &entries };
            self.device.create_bind_group(&descriptor)
        };
        let first_draw = wgpu::BufferBinding {
            buffer: &self.drawing.result,
            offset: 0,
            size: NonZeroU64::new(16),
        };
        let texture = wgpu::BindingResource::TextureView;
        let painter = Rc::new(Painter {
            sprites: self.sprites.clone(),
            bars: self.bars.clone(),
            show: self.show.clone(),
            lit: self.lit.clone(),
            spill_steps: self.spill_steps.clone(),
            spill_order: self.spill_order.clone(),
            stars_group: group(&self.stars_layout, &[
                (0, self.drawing.frame.as_entire_binding()),
                (1, self.palette.as_entire_binding()),
                (2, self.stars.stars.as_entire_binding()),
                (3, self.drawing.bricks.as_entire_binding()),
                (4, self.chunks.as_entire_binding()),
                (6, self.refs.as_entire_binding()),
                (7, wgpu::BindingResource::Buffer(first_draw)),
            ]),
            textures_group: group(&self.textures_layout, &[
                (0, texture(&self.sprite_view)),
                (1, wgpu::BindingResource::Sampler(&self.sampler)),
                (2, texture(&self.dot_view)),
                (3, texture(&self.eye_view)),
            ]),
            result: self.drawing.result.clone(),
            show_group: self.light.as_ref().map(|light| {
                group(&self.show_layout, &[
                    (0, self.show_uniform.as_entire_binding()),
                    (1, texture(&light.view)),
                    (2, texture(self.spill.first().map_or(&self.black_view, |[_, sum, _]| sum))),
                    (5, texture(self.haze_view.as_ref().unwrap_or(&self.no_haze))),
                    (6, wgpu::BindingResource::Sampler(&self.sampler)),
                    (7, texture(self.menus_view())),
                ])
            }),
        });
        self.painter = Some(painter.clone());
        painter
    }

    /// Something for egui to paint, from the last frame.
    pub fn layer(&mut self, rect: egui::Rect, layer: Layer) -> egui::Shape {
        let painter = self.painter();
        PAINTER.set(Some(painter));
        let callback = egui_wgpu::Callback::new_paint_callback(rect, PaintStars(layer));
        self.layers.push((Arc::as_ptr(&callback.callback) as *const (), layer));
        callback.into()
    }
}

/// Draw the steps that spread light which is too bright for its pixel.
fn spill_over(encoder: &mut wgpu::CommandEncoder, pipelines: &[wgpu::RenderPipeline; 7], order: &[SpillStep]) {
    for step in order {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("too bright light"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &step.to,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipelines[step.pipeline]);
        pass.set_bind_group(0, &step.group, &[]);
        pass.draw(0..3, step.level..step.level + 1);
    }
}

/// A buffer for the same purpose with room for `bytes`, if this one is too small.
pub fn grown_buffer(device: &wgpu::Device, buffer: &wgpu::Buffer, bytes: u64) -> Option<wgpu::Buffer> {
    (buffer.size() < bytes).then(|| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: bytes.max(2 * buffer.size()),
            usage: buffer.usage(),
            mapped_at_creation: false,
        })
    })
}

/// Per-pass GPU timestamp profiler for Night-Sky passes: `[cull, dots, glows]`.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
#[derive(Default, Clone)]
pub struct PassTimings {
    pub frames: u32,
    pub cull_ms: Vec<f64>,
    pub dots_ms: Vec<f64>,
    pub glows_ms: Vec<f64>,
}

#[derive(Default)]
struct PassProfileShared {
    timings: PassTimings,
    free: Vec<wgpu::Buffer>,
    made: usize,
}

pub struct PassProfile {
    set: wgpu::QuerySet,
    resolved: wgpu::Buffer,
    device: wgpu::Device,
    period: f32,
    shared: Arc<Mutex<PassProfileShared>>,
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
impl PassProfile {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Self> {
        device.features().contains(wgpu::Features::TIMESTAMP_QUERY).then(|| Self {
            set: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("pass_profile"),
                ty: wgpu::QueryType::Timestamp,
                count: 6,
            }),
            resolved: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pass_profile"),
                size: 48,
                usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            device: device.clone(),
            period: queue.get_timestamp_period(),
            shared: Arc::default(),
        })
    }

    pub fn take_timings(&self) -> PassTimings {
        std::mem::take(&mut self.shared.lock().unwrap().timings)
    }

    fn finish(&self, encoder: &mut wgpu::CommandEncoder) -> Option<wgpu::Buffer> {
        let mut shared = self.shared.lock().unwrap();
        let buf = shared.free.pop().or_else(|| {
            if shared.made >= 6 {
                return None;
            }
            shared.made += 1;
            Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pass_profile_read"),
                size: 48,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }))
        })?;
        encoder.resolve_query_set(&self.set, 0..6, &self.resolved, 0);
        encoder.copy_buffer_to_buffer(&self.resolved, 0, &buf, 0, 48);
        Some(buf)
    }

    fn read(&self, buf: Option<wgpu::Buffer>) {
        let Some(buf) = buf else { return };
        let (shared, mapped, ms) = (self.shared.clone(), buf.clone(), self.period as f64 * 1e-6);
        buf.slice(..).map_async(wgpu::MapMode::Read, move |outcome| {
            let mut shared = shared.lock().unwrap();
            if outcome.is_err() {
                shared.made -= 1;
                return;
            }
            let data = mapped.slice(..).get_mapped_range().to_vec();
            mapped.unmap();
            shared.free.push(mapped);
            let t: Vec<u64> = data
                .chunks_exact(8)
                .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
                .collect();
            let ti = &mut shared.timings;
            ti.frames += 1;
            ti.cull_ms.push(t[1].saturating_sub(t[0]) as f64 * ms);
            ti.dots_ms.push(t[3].saturating_sub(t[2]) as f64 * ms);
            ti.glows_ms.push(t[5].saturating_sub(t[4]) as f64 * ms);
        });
    }
}
