//! The haze of the Milky Way in video memory. `haze.wgsl` chooses and draws it, see `docs/dr4/haze.md`.
//!
//! The files are far too large to load all of them. While the graphics card goes down the trees, it lists the
//! pieces that the view needs, and [`HazeGpu::next_pieces`] says which of those to load next. Until they are
//! there, it draws the larger blobs above them. The files have pages with many pieces, but only the needed
//! ones get to the graphics card, see [`super::pieces`].
//!
//! Views without dust have their own chunk files with their own haze, so there are up to two of [`HazeGpu`].

use super::pieces::{Changes, Missed, Pieces, Request};
use super::stars::{stars_shader, Frame, GpuBrick, Image, Old, CHUNK};
use crate::web::decode::{next_coarser, HazePage};
use crate::haze_tree::{FORMAT, MAX_PAGES, NODE, PAGE_BYTES, PAGE_PAIRS, PIECE_BYTES};
use anyhow::{ensure, Result};
use bytemuck::{Pod, Zeroable};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, Mutex};

const MAX_LEVELS: usize = 8;
/// Pixels around each image, `MARGIN` in the shader.
const MARGIN: u32 = 2;
/// Copies of the texture for the images, as in the shader.
const COPIES: [u32; 2] = [2, 4];
/// The images have this many times the light at 0 EV. With less, half floats would run out of digits for the
/// faintest blobs.
const SCALE: f32 = 512.0;
/// More than any tree is deep.
const MAX_DEPTH: usize = 32;
/// Most video memory for pages and pieces.
pub const MOST_BYTES: u64 = 512 << 20;
/// Pieces that fit at first. Room for more is only made for views that need it.
const LEAST_PIECES: usize = 1 << 16;
/// Up to this quality, the pages for views with and without dust both stay in video memory.
pub const BOTH_FIT: f32 = 3.5;
/// Least and most nodes that a frame can look at, and blobs that it can draw. Those take 4 bytes each.
const VISITED: [u64; 2] = [1 << 20, 1 << 23];
const CHOSEN: [u64; 2] = [1 << 19, 1 << 22];
/// Pieces that a frame can ask for. The next ones ask for the others.
const MAX_WANTED: usize = 1 << 15;
const WANTED: usize = 16;
/// Compressed pages to keep, because the next frames often need more pieces of them. That is about 80 MB. The browser
/// keeps the others on disk.
const MAX_HELD: usize = 16_384;
/// `State` in the shader without its list.
const STATE: usize = 32;
/// Pages that are this close to each other in a file are worth a common request.
const NEAR_PAGES: u32 = 3;
/// More than there are chunks.
const MAX_CHUNKS: usize = 1 << 20;
/// Bytes in front of the list in `rest.wgsl`, and for each of its stars.
const LIST: u64 = 16;
const REST: u64 = 8;
/// Copies of the list that are on their way back from the graphics card.
const MAX_READBACKS: usize = 3;
const LIGHT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Where the arguments for drawing are.
const DRAW: u64 = 16;
/// Most active haze blobs read back for the debug grid overlay.
#[cfg(not(target_arch = "wasm32"))]
pub const MAX_DEBUG_BLOBS: usize = 4096;

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebugBlobKind {
    AboveChunks,
    WholeChunk,
    BelowInternal,
    Leaf4Star,
    OwnChunk,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Copy)]
pub struct DebugHazeBlob {
    pub center: [f32; 3],
    pub light: f32,
    pub size: [f32; 3],
    pub kind: DebugBlobKind,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Default)]
pub struct DebugHazeSnapshot {
    pub total_drawn: u32,
    pub blobs: Vec<DebugHazeBlob>,
    pub cell_px: f32,
    pub exposure: f32,
    pub tolerance: f32,
    pub num_levels: u32,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct DebugReadback {
    latest: Option<DebugHazeSnapshot>,
    free: Vec<wgpu::Buffer>,
    made: usize,
}

#[cfg(not(target_arch = "wasm32"))]
struct DebugPipe {
    gather: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    out: wgpu::Buffer,
    shared: Arc<Mutex<DebugReadback>>,
}

#[cfg(not(target_arch = "wasm32"))]
fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) as u32) << 31;
    let exp = ((bits >> 10) & 0x1f) as i32;
    let frac = (bits & 0x3ff) as u32;
    if exp == 0 {
        if frac == 0 {
            f32::from_bits(sign)
        } else {
            let mut m = frac;
            let mut e = -14i32;
            while (m & 0x400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x3ff;
            f32::from_bits(sign | (((e + 127) as u32) << 23) | (m << 13))
        }
    } else if exp == 31 {
        f32::from_bits(sign | 0x7f80_0000 | (frac << 13))
    } else {
        f32::from_bits(sign | (((exp - 15 + 127) as u32) << 23) | (frac << 13))
    }
}

/// `haze.json`.
#[derive(Debug, Clone, Deserialize)]
pub struct HazeHeader {
    format: String,
    /// Of the chunk files that it is about.
    pub checksum: String,
    /// Of its pages. They are in the folder `haze-<id>`, so browsers and other caches never mix two versions.
    id: String,
    /// The first page of each file.
    files: Vec<u32>,
    /// The first page of each layer, and the number of all pages.
    layers: Vec<u32>,
    /// The first layer that divides chunks.
    below_chunks: usize,
    /// The pairs of blobs at the top.
    tops: Vec<u32>,
    /// Bytes of `index.bin`, which has the sizes of all pages.
    index: u64,
}

impl HazeHeader {
    /// The number of pages with blobs of whole chunks.
    fn above(&self) -> usize {
        self.layers[self.below_chunks] as usize
    }

    pub fn is_known(&self) -> bool {
        self.format == FORMAT
            // It is part of file names.
            && self.id.bytes().all(|b| b.is_ascii_alphanumeric())
            && self.layers.is_sorted()
            && self.below_chunks < self.layers.len()
            && self.num_pages() <= MAX_PAGES
            && self.files.first() == Some(&0)
            && self.files.is_sorted()
            && self.tops.iter().all(|&t| (t as usize) < PAGE_PAIRS)
    }

    fn file(&self, name: std::fmt::Arguments) -> String {
        format!("haze-{}/{name}", self.id)
    }

    /// Other pages have another one.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The file with the sizes of all pages, and its bytes.
    pub fn index(&self) -> (String, Range<u64>) {
        (self.file(format_args!("index")), 0..self.index)
    }

    pub fn num_pages(&self) -> usize {
        self.layers.last().map_or(0, |&l| l as usize)
    }

    /// The first page of the layer that continues this one, and of the one below chunks.
    pub fn layers_below(&self, page: u32) -> [u32; 2] {
        let layer = self.layers.partition_point(|&l| l <= page);
        [self.layers[layer.min(self.layers.len() - 1)], self.layers[self.below_chunks]]
    }
}

/// What [`crate::gaia3d::Gaia3DSettings::night_haze_quality`] stands for.
struct Detail {
    /// The largest light times squared size in points for a single blob. One step of the quality allows blobs
    /// of half the size.
    tolerance: f32,
    /// Points per pixel of the image.
    cell: f32,
}

fn detail(quality: f32) -> Detail {
    Detail {
        tolerance: 32.0 * 0.25f32.powf(quality),
        cell: if quality < 1.5 { 8.0 } else if quality < 3.5 { 4.0 } else { 2.0 },
    }
}

/// `Haze` in `haze.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
struct HazeFrame {
    eye: [f32; 3],
    focal_px: f32,
    right: [f32; 3],
    faintest_mag: f32,
    up: [f32; 3],
    tolerance: f32,
    forward: [f32; 3],
    scale: f32,
    center_px: [f32; 2],
    half_view: [f32; 2],
    atlas_px: [f32; 2],
    cell_px: f32,
    focal_points: f32,
    num_levels: u32,
    first_chunk: u32,
    target_px: [f32; 2],
    levels: [[f32; 4]; 8],
}

/// What the haze needs to know about a view besides [`Frame`].
#[derive(PartialEq)]
pub struct HazeView {
    pub eye: [f32; 3],
    pub quality: f32,
    /// Bricks in view with the stars that no blob has, so they add their light one by one.
    pub bricks: Vec<GpuBrick>,
    /// All loaded chunks with a star that could be a dot, wherever they are: their numbers, and all of their stars.
    pub with_dots: Vec<(u32, GpuBrick)>,
}

/// The blobs of chunks with dots, see `chunk_haze.wgsl`. The buffers grow when needed.
struct Own {
    layout: wgpu::BindGroupLayout,
    grow: wgpu::ComputePipeline,
    bricks: wgpu::Buffer,
    nodes: wgpu::Buffer,
    /// Where the blobs of each chunk are, and places that are free again.
    places: HashMap<u32, u32>,
    free: Vec<u32>,
}

/// Bytes for the blobs of a chunk with dots.
const OWN_BYTES: u64 = 512 * NODE as u64;

/// What `rest.wgsl` works with. The buffers grow when needed.
struct Rest {
    layout: wgpu::BindGroupLayout,
    choose: wgpu::ComputePipeline,
    frame: wgpu::Buffer,
    bricks: wgpu::Buffer,
    list: wgpu::Buffer,
    draw_layout: wgpu::BindGroupLayout,
    draw: wgpu::RenderPipeline,
}

/// What brings pieces to their places, see `place.wgsl`. The buffers grow when needed.
struct Arrivals {
    layout: wgpu::BindGroupLayout,
    link: wgpu::ComputePipeline,
    place: wgpu::ComputePipeline,
    links: wgpu::Buffer,
    places: wgpu::Buffer,
    pieces: wgpu::Buffer,
}

/// What a frame needed.
#[derive(Default)]
struct Wanted {
    /// The number of the frame.
    frame: u64,
    /// `HazeGpu::coarser` of it.
    coarser: f32,
    /// Nodes that it had to look at, and blobs that it had to draw, whether or not there was room.
    visited: u32,
    chosen: u32,
    /// How many pieces and pages were missing. The list has only some if there are too many.
    num_missed: u32,
    missed: Vec<Missed>,
    /// A bit for each place that it used.
    in_use: Vec<u32>,
    free: Vec<wgpu::Buffer>,
    made: usize,
    /// The last frame could not tell what it needed, because all buffers were on their way.
    is_unknown: bool,
}

/// Compressed pages. In the browser, they stay outside of the program's own memory, because web workers need them.
#[cfg(target_arch = "wasm32")]
pub type Packed = js_sys::Uint8Array;
#[cfg(not(target_arch = "wasm32"))]
pub type Packed = Vec<u8>;

fn part_of(data: &Packed, range: Range<usize>) -> Packed {
    #[cfg(target_arch = "wasm32")]
    return data.slice(range.start as u32, range.end as u32);
    #[cfg(not(target_arch = "wasm32"))]
    data[range].to_vec()
}

#[cfg(target_arch = "wasm32")]
fn join(parts: &[&Packed]) -> Packed {
    let (all, mut at) = (Packed::new_with_length(parts.iter().map(|p| p.length()).sum()), 0);
    for part in parts {
        all.set(part, at);
        at += part.length();
    }
    all
}

#[cfg(not(target_arch = "wasm32"))]
fn join(parts: &[&Packed]) -> Packed {
    parts.iter().flat_map(|p| p.iter().copied()).collect()
}

/// A compressed page.
struct Held {
    data: Packed,
    /// The last frame that needed something of it.
    last_used: u64,
}

/// Pages with the pieces to load of them, and the compressed pages one after the other if they are here.
pub struct NextPieces {
    pub pages: Vec<(u32, Vec<Request>)>,
    pub held: Option<Packed>,
}

/// The images, for one size of the view.
struct Images {
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    id: u64,
    size: [u32; 2],
    cell_px: f32,
    levels: Vec<[f32; 4]>,
    atlas_px: [f32; 2],
    copies: Image,
    atlas: Image,
    sum: Image,
    copies_group: wgpu::BindGroup,
    add_group: wgpu::BindGroup,
}

/// Buffers that grow with what views need.
struct Pool {
    nodes: wgpu::Buffer,
    visited: wgpu::Buffer,
    chosen: wgpu::Buffer,
    prepare_group: wgpu::BindGroup,
    descend_group: wgpu::BindGroup,
    blobs_group: wgpu::BindGroup,
}

impl Pool {
    fn retire(self) -> [Old; 3] {
        [self.nodes, self.visited, self.chosen].map(Old::Buffer)
    }
}

impl Images {
    fn retire(self) -> [Old; 3] {
        [self.copies, self.atlas, self.sum].map(Old::Image)
    }
}

pub struct HazeGpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    ctx: egui::Context,
    header: HazeHeader,
    /// Where each page starts if all files are put together, and the end.
    offsets: Vec<u64>,

    pieces: Pieces,
    held: HashMap<u32, Held>,
    /// Pages that are being downloaded. More pieces of them have to wait for that.
    downloading: HashSet<u32>,
    wanted: Arc<Mutex<Wanted>>,
    /// The last frame whose list was looked at, and how much it needed: pieces, visited and chosen.
    seen: u64,
    needed: [u64; 3],
    /// The tolerance is this many times that of the quality, see [`next_coarser`].
    coarser: f32,
    /// The share of the room that the last frame needed.
    need: f32,
    arrivals: Arrivals,
    own: Own,
    rest: Rest,
    /// See `StarGpu::old`.
    pub old: Vec<Old>,

    pool: Option<Pool>,
    uniform: wgpu::Buffer,
    tables: wgpu::Buffer,
    marks: wgpu::Buffer,
    state: wgpu::Buffer,
    next_step: wgpu::Buffer,
    prepare: wgpu::ComputePipeline,
    descend: wgpu::ComputePipeline,
    blobs: wgpu::RenderPipeline,
    add_copies: wgpu::RenderPipeline,
    add_levels: wgpu::RenderPipeline,
    /// For the groups of [`Pool`], in the same order.
    layouts: [wgpu::BindGroupLayout; 3],
    add_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    images: Option<Images>,
    #[cfg(not(target_arch = "wasm32"))]
    debug: DebugPipe,
}

fn texture(device: &wgpu::Device, [width, height]: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("haze"),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: LIGHT_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

impl HazeGpu {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, ctx: egui::Context, header: HazeHeader) -> Self {
        use wgpu::{BufferUsages as U, ShaderStages as S};
        let source = wgpu::ShaderSource::Wgsl(include_str!("haze.wgsl").into());
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("haze"), source });
        let buffer = |size: u64, usage| {
            device.create_buffer(&wgpu::BufferDescriptor { label: Some("haze"), size, usage, mapped_at_creation: false })
        };
        let uniform = buffer(std::mem::size_of::<HazeFrame>() as u64, U::UNIFORM | U::COPY_DST);
        let above = header.above();
        let tables = buffer(4 * (above + MAX_CHUNKS) as u64, U::STORAGE | U::COPY_DST);
        // Until there is a pool.
        let marks = buffer(4 * above as u64, U::STORAGE | U::COPY_DST | U::COPY_SRC);
        let state = buffer((STATE + WANTED * MAX_WANTED) as u64, U::STORAGE | U::COPY_DST | U::COPY_SRC);
        let next_step = buffer(32, U::STORAGE | U::INDIRECT);

        let is_uniform = wgpu::BufferBindingType::Uniform;
        let storage = |read_only| wgpu::BufferBindingType::Storage { read_only };
        let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let layout = |entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("haze"), entries })
        };
        let prepare_layout = layout(&[
            entry(3, S::COMPUTE, storage(false)),
            entry(4, S::COMPUTE, storage(false)),
            entry(5, S::COMPUTE, storage(false)),
            entry(6, S::COMPUTE, storage(false)),
        ]);
        let descend_layout = layout(&[
            entry(0, S::COMPUTE, is_uniform),
            entry(1, S::COMPUTE, storage(true)),
            entry(2, S::COMPUTE, storage(true)),
            entry(3, S::COMPUTE, storage(false)),
            entry(4, S::COMPUTE, storage(false)),
            entry(5, S::COMPUTE, storage(false)),
            entry(10, S::COMPUTE, storage(false)),
            entry(12, S::COMPUTE, storage(true)),
        ]);
        let blobs_layout = layout(&[
            entry(0, S::VERTEX, is_uniform),
            entry(1, S::VERTEX, storage(true)),
            entry(7, S::VERTEX, storage(true)),
            entry(12, S::VERTEX, storage(true)),
        ]);
        let add_layout = layout(&[
            entry(0, S::FRAGMENT, is_uniform),
            wgpu::BindGroupLayoutEntry {
                binding: 8,
                visibility: S::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 9,
                visibility: S::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ]);
        let pipeline_layout = |layout: &wgpu::BindGroupLayout| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("haze"),
                bind_group_layouts: &[layout],
                push_constant_ranges: &[],
            })
        };
        let compute = |name, layout: &wgpu::BindGroupLayout| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(name),
                layout: Some(&pipeline_layout(layout)),
                module: &shader,
                entry_point: Some(name),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let render = |layout: &wgpu::BindGroupLayout, [vertex, fragment]: [&str; 2], blend, topology| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(vertex),
                layout: Some(&pipeline_layout(layout)),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState { topology, ..Default::default() },
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: LIGHT_FORMAT,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview: None,
                cache: None,
            })
        };
        let sum = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let sum = Some(wgpu::BlendState { color: sum, alpha: sum });
        let rest_layout = layout(&[
            entry(0, S::COMPUTE, is_uniform),
            entry(1, S::COMPUTE, is_uniform),
            entry(2, S::COMPUTE, storage(true)),
            entry(3, S::COMPUTE, storage(true)),
            entry(4, S::COMPUTE, storage(false)),
        ]);
        let own_layout = layout(&[
            entry(0, S::COMPUTE, is_uniform),
            entry(1, S::COMPUTE, is_uniform),
            entry(2, S::COMPUTE, storage(true)),
            entry(3, S::COMPUTE, storage(true)),
            entry(4, S::COMPUTE, storage(true)),
            entry(5, S::COMPUTE, storage(false)),
        ]);
        let source = wgpu::ShaderSource::Wgsl([&stars_shader(), include_str!("chunk_haze.wgsl")].concat().into());
        let own_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("haze"), source });
        let own = Own {
            grow: device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("grow"),
                layout: Some(&pipeline_layout(&own_layout)),
                module: &own_shader,
                entry_point: Some("grow"),
                compilation_options: Default::default(),
                cache: None,
            }),
            layout: own_layout,
            bricks: buffer(1 << 16, U::STORAGE | U::COPY_DST),
            nodes: buffer(64 * OWN_BYTES, U::STORAGE),
            places: HashMap::new(),
            free: Vec::new(),
        };
        let place_layout = layout(&[
            entry(0, S::COMPUTE, storage(false)),
            entry(1, S::COMPUTE, storage(true)),
            entry(2, S::COMPUTE, storage(true)),
            entry(3, S::COMPUTE, storage(true)),
        ]);
        let source = wgpu::ShaderSource::Wgsl(include_str!("place.wgsl").into());
        let place_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("haze"), source });
        let of_place = |name| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(name),
                layout: Some(&pipeline_layout(&place_layout)),
                module: &place_shader,
                entry_point: Some(name),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let arrivals = Arrivals {
            link: of_place("change_links"),
            place: of_place("place"),
            links: buffer(1 << 14, U::STORAGE | U::COPY_DST),
            places: buffer(1 << 12, U::STORAGE | U::COPY_DST),
            pieces: buffer(1 << 18, U::STORAGE | U::COPY_DST),
            layout: place_layout,
        };
        let draw_layout = layout(&[entry(0, S::VERTEX, is_uniform), entry(11, S::VERTEX, storage(true))]);
        let source = wgpu::ShaderSource::Wgsl([&stars_shader(), include_str!("rest.wgsl")].concat().into());
        let rest_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("haze"), source });
        let rest = Rest {
            choose: device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("list_rest"),
                layout: Some(&pipeline_layout(&rest_layout)),
                module: &rest_shader,
                entry_point: Some("list_rest"),
                compilation_options: Default::default(),
                cache: None,
            }),
            draw: render(&draw_layout, ["rest", "rest_fragment"], sum, wgpu::PrimitiveTopology::TriangleStrip),
            layout: rest_layout,
            draw_layout,
            frame: buffer(std::mem::size_of::<Frame>() as u64, U::UNIFORM | U::COPY_DST),
            bricks: buffer(1 << 16, U::STORAGE | U::COPY_DST),
            list: buffer(1 << 20, U::STORAGE | U::INDIRECT | U::COPY_DST),
        };
        #[cfg(not(target_arch = "wasm32"))]
        let debug = {
            let debug_layout = layout(&[
                entry(1, S::COMPUTE, storage(true)),
                entry(4, S::COMPUTE, storage(false)),
                entry(7, S::COMPUTE, storage(true)),
                entry(12, S::COMPUTE, storage(true)),
                entry(13, S::COMPUTE, storage(false)),
            ]);
            DebugPipe {
                gather: compute("gather_debug", &debug_layout),
                layout: debug_layout,
                out: buffer((MAX_DEBUG_BLOBS * NODE) as u64, U::STORAGE | U::COPY_SRC),
                shared: Arc::default(),
            }
        };
        Self {
            prepare: compute("prepare", &prepare_layout),
            descend: compute("descend", &descend_layout),
            blobs: render(&blobs_layout, ["blob", "blob_fragment"], sum, wgpu::PrimitiveTopology::TriangleStrip),
            add_copies: render(&add_layout, ["everywhere", "add_copies"], None, wgpu::PrimitiveTopology::TriangleList),
            add_levels: render(&add_layout, ["everywhere", "add_levels"], None, wgpu::PrimitiveTopology::TriangleList),
            layouts: [prepare_layout, descend_layout, blobs_layout],
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            device: device.clone(),
            queue: queue.clone(),
            ctx,
            header,
            offsets: Vec::new(),
            pieces: Pieces::new(above),
            held: HashMap::new(),
            downloading: HashSet::new(),
            wanted: Arc::default(),
            seen: 0,
            needed: [0; 3],
            coarser: 1.0,
            need: 0.0,
            arrivals,
            own,
            rest,
            old: Vec::new(),
            pool: None,
            uniform,
            tables,
            marks,
            state,
            next_step,
            add_layout,
            images: None,
            #[cfg(not(target_arch = "wasm32"))]
            debug,
        }
    }

    pub fn header(&self) -> &HazeHeader {
        &self.header
    }

    /// Everything large that it has, to be destroyed.
    pub fn retire(self) -> Vec<Old> {
        let Rest { bricks, list, .. } = self.rest;
        let Arrivals { links, places, pieces, .. } = self.arrivals;
        let buffers = [bricks, list, self.own.bricks, self.own.nodes, self.tables, self.marks, links, places, pieces];
        #[cfg(not(target_arch = "wasm32"))]
        let debug_buf = std::iter::once(Old::Buffer(self.debug.out));
        #[cfg(target_arch = "wasm32")]
        let debug_buf = std::iter::empty();
        let buffers = buffers.map(Old::Buffer);
        let pool = self.pool.into_iter().flat_map(Pool::retire);
        self.old
            .into_iter()
            .chain(buffers)
            .chain(debug_buf)
            .chain(pool)
            .chain(self.images.into_iter().flat_map(Images::retire))
            .collect()
    }

    // ------------------------------------------------------------------ Pages

    /// How many pieces, nodes to look at and blobs to draw can fit at most.
    fn most(&self) -> [u64; 3] {
        let limits = self.device.limits();
        let bytes = (limits.max_storage_buffer_binding_size as u64).min(limits.max_buffer_size).min(MOST_BYTES);
        let above = (self.header.above() * PAGE_BYTES) as u64;
        [bytes.saturating_sub(above) / PIECE_BYTES as u64, VISITED[1], CHOSEN[1]]
    }

    /// Make room for what the last frame needed.
    pub fn grow(&mut self) {
        use wgpu::BufferUsages as U;
        let most = self.most();
        let now = self.pool.as_ref().map_or([0; 3], |p| {
            [self.pieces.num_places() as u64, p.visited.size() / 4, p.chosen.size() / 4]
        });
        let least = [LEAST_PIECES as u64, VISITED[0], CHOSEN[0]];
        // Copying takes a moment, so there is some more room each time.
        let next: [u64; 3] = std::array::from_fn(|i| {
            let is_enough = now[i] >= least[i].min(most[i]) && (self.needed[i] * 8 <= now[i] * 7 || now[i] >= most[i]);
            if is_enough { now[i] } else { least[i].max(self.needed[i] * 3 / 2).max(now[i]).min(most[i]) }
        });
        if next == now {
            return;
        }
        let buffer = |size: u64, usage| {
            let descriptor = wgpu::BufferDescriptor { label: Some("haze"), size, usage, mapped_at_creation: false };
            self.device.create_buffer(&descriptor)
        };
        let mut old = self.pool.take();
        let (mut nodes, mut visited, mut chosen) = (None, None, None);
        if let Some(Pool { nodes: a, visited: b, chosen: c, .. }) = old.take() {
            (nodes, visited, chosen) = (Some(a), Some(b), Some(c));
        }
        if next[0] != now[0] || nodes.is_none() {
            let bytes = (self.header.above() * PAGE_BYTES) as u64 + next[0] * PIECE_BYTES as u64;
            let larger = buffer(bytes, U::STORAGE | U::COPY_DST | U::COPY_SRC);
            let words = self.header.above() as u64 + next[0].div_ceil(32);
            let bits = buffer(4 * words, U::STORAGE | U::COPY_DST | U::COPY_SRC);
            if let Some(old) = nodes.replace(larger) {
                let mut encoder = self.device.create_command_encoder(&Default::default());
                encoder.copy_buffer_to_buffer(&old, 0, nodes.as_ref().unwrap(), 0, old.size());
                self.queue.submit([encoder.finish()]);
                self.old.push(Old::Buffer(old));
            }
            self.old.push(Old::Buffer(std::mem::replace(&mut self.marks, bits)));
            self.pieces.grow(next[0] as usize);
        }
        for (list, (now, next)) in [&mut visited, &mut chosen].into_iter().zip(now.into_iter().zip(next).skip(1)) {
            if next != now || list.is_none() {
                self.old.extend(list.replace(buffer(4 * next, U::STORAGE | U::COPY_DST)).map(Old::Buffer));
            }
        }
        self.pool = Some(self.make_pool(nodes.unwrap(), visited.unwrap(), chosen.unwrap()));
    }

    /// A pool with these buffers.
    fn make_pool(&self, nodes: wgpu::Buffer, visited: wgpu::Buffer, chosen: wgpu::Buffer) -> Pool {
        let [prepare, descend, blobs] = &self.layouts;
        let own = &self.own.nodes;
        let descend_buffers = [
            (0, &self.uniform),
            (1, &nodes),
            (2, &self.tables),
            (3, &visited),
            (4, &self.state),
            (5, &chosen),
            (10, &self.marks),
            (12, own),
        ];
        let prepare_buffers = [(3, &visited), (4, &self.state), (5, &chosen), (6, &self.next_step)];
        Pool {
            prepare_group: self.group(prepare, &prepare_buffers),
            descend_group: self.group(descend, &descend_buffers),
            blobs_group: self.group(blobs, &[(0, &self.uniform), (1, &nodes), (7, &chosen), (12, own)]),
            nodes,
            visited,
            chosen,
        }
    }

    fn group(&self, layout: &wgpu::BindGroupLayout, buffers: &[(u32, &wgpu::Buffer)]) -> wgpu::BindGroup {
        let entries: Vec<_> = buffers
            .iter()
            .map(|(binding, b)| wgpu::BindGroupEntry { binding: *binding, resource: b.as_entire_binding() })
            .collect();
        self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("haze"), layout, entries: &entries })
    }

    /// Whether anything can be drawn.
    pub fn is_ready(&self) -> bool {
        self.pieces.is_loaded(0)
    }

    pub fn has_index(&self) -> bool {
        !self.offsets.is_empty()
    }

    /// The sizes of all pages.
    pub fn set_index(&mut self, sizes: &[u8]) -> Result<()> {
        ensure!(sizes.len() == 4 * self.header.num_pages(), "the index of the haze has the wrong size");
        let mut at = 0;
        self.offsets = vec![0];
        self.offsets.extend(sizes.chunks_exact(4).map(|s| {
            at += u32::from_le_bytes(s.try_into().unwrap()) as u64;
            at
        }));
        // The top of the trees, at once. Everything else follows from views.
        let first = self.header.layers.get(3).map_or(1, |&l| l.min(128));
        self.pieces.want_pages(0..first.min(self.header.above() as u32));
        Ok(())
    }

    /// Which file has a page, and where.
    pub fn place(&self, page: u32) -> (String, Range<u64>) {
        let file = self.header.files.partition_point(|&first| first <= page) - 1;
        let [start, from, to] = [self.header.files[file], page, page + 1].map(|p| self.offsets[p as usize]);
        (self.header.file(format_args!("{file:04}")), from - start..to - start)
    }

    /// How large the file with this page is.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn file_bytes(&self, page: u32) -> u64 {
        let next = self.header.files.partition_point(|&first| first <= page);
        let end = self.header.files.get(next).map_or(self.header.num_pages(), |&p| p as usize);
        self.offsets[end] - self.offsets[self.header.files[next - 1] as usize]
    }

    /// Pieces in video memory.
    pub fn loaded_pieces(&self) -> usize {
        self.pieces.num_loaded()
    }

    /// Pieces that the view needs and that are not loaded, and those that are on their way.
    pub fn unloaded_pieces(&self) -> (usize, usize) {
        self.pieces.num_unloaded()
    }

    /// Whether the most recently drawn haze frame is still waiting for its GPU `wanted` readback.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn has_pending_wanted(&self) -> bool {
        self.seen < self.pieces.frame()
    }

    /// Unique identity of the current haze output texture (changes only when reallocated).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn texture_id(&self) -> u64 {
        self.images.as_ref().map_or(0, |i| i.id)
    }

    /// The quality that fits, if it is less than this one.
    pub fn quality_that_fits(&self, quality: f32) -> Option<f32> {
        (self.coarser > 1.0).then(|| (quality - self.coarser.log(4.0)).max(0.0))
    }

    /// The share of the room at most that is needed.
    pub fn need(&self) -> f32 {
        self.need
    }

    /// The bytes that the last view used of [`Self::bytes`].
    pub fn bytes_in_use(&self) -> u64 {
        let [pieces, visited, chosen] = self.needed;
        let above = (self.header.above() * PAGE_BYTES) as u64;
        above + pieces * PIECE_BYTES as u64 + 4 * (visited + chosen) + self.own.places.len() as u64 * OWN_BYTES
    }

    /// Video memory in bytes, without the images.
    pub fn bytes(&self) -> u64 {
        self.pool.as_ref().map_or(0, |p| p.nodes.size() + p.visited.size() + p.chosen.size() + self.own.nodes.size())
    }

    /// For another quality.
    pub fn forget_what_fits(&mut self) {
        self.coarser = 1.0;
    }

    /// Look at what the last frame asked for. Returns whether the haze has to be drawn again.
    pub fn take_wanted(&mut self) -> bool {
        let mut wanted = self.wanted.lock().unwrap();
        if wanted.is_unknown && !wanted.free.is_empty() {
            wanted.is_unknown = false;
            return true;
        }
        // That of a frame with another tolerance says nothing about the next ones.
        if wanted.frame <= self.seen || wanted.coarser != self.coarser {
            return false;
        }
        self.seen = wanted.frame;
        self.pieces.take_wanted(wanted.frame, &wanted.in_use, &wanted.missed);
        let in_use: u32 = wanted.in_use.iter().map(|w| w.count_ones()).sum();
        self.needed = [in_use as u64 + wanted.num_missed as u64, wanted.visited as u64, wanted.chosen as u64];
        drop(wanted);
        let most = self.most();
        self.need = (0..3).map(|i| self.needed[i] as f32 / most[i].max(1) as f32).fold(0.0, f32::max);
        let is_complete = self.pieces.num_unloaded() == (0, 0);
        let before = self.coarser;
        self.coarser = next_coarser(before, self.need, is_complete);
        if self.coarser > before {
            // Much of this is not needed any more.
            self.pieces.forget_missing();
        }
        self.coarser != before
    }

    /// What to load now, of about this many pages. Pages that are here come first. For the others, neighbors that are
    /// needed as well come along, because one request for all of them takes hardly longer. `free` says whether there may
    /// be another job for either kind.
    pub fn next_pieces(&mut self, enough: usize, free: [bool; 2]) -> Option<NextPieces> {
        let held = &self.held;
        let pages = if free[0] {
            self.pieces.next(2 * enough, |page| held.contains_key(&page).then_some(0))
        } else {
            Vec::new()
        };
        if pages.is_empty() && !free[1] {
            return None;
        }
        if pages.is_empty() {
            let downloading = &self.downloading;
            let can_wait = |page| held.contains_key(&page) || downloading.contains(&page);
            let pages = self.pieces.next(enough, |page| (!can_wait(page)).then_some(NEAR_PAGES));
            self.downloading.extend(pages.iter().map(|p| p.0));
            return (!pages.is_empty()).then_some(NextPieces { pages, held: None });
        }
        let frame = self.pieces.frame();
        for (page, _) in &pages {
            self.held.get_mut(page).unwrap().last_used = frame;
        }
        let all = join(&pages.iter().map(|(page, _)| &self.held[page].data).collect::<Vec<_>>());
        Some(NextPieces { pages, held: Some(all) })
    }

    /// What a worker needs to know about these pages: compressed bytes, the first page of the layer below, and which
    /// pieces, or `None` for whole pages.
    pub fn describe(&self, (page, requests): &(u32, Vec<Request>)) -> HazePage {
        let first = |r: &Request| r.key % PAGE_PAIRS as u32;
        HazePage {
            page: *page,
            bytes: (self.offsets[*page as usize + 1] - self.offsets[*page as usize]) as u32,
            next: self.header.layers_below(*page)[0],
            pieces: (!self.pieces.is_above(*page)).then(|| requests.iter().map(first).collect()),
        }
    }

    /// The job is over, whether it worked or not.
    pub fn is_back(&mut self, pages: &[(u32, Vec<Request>)]) {
        for (page, requests) in pages {
            self.pieces.is_back(requests);
            self.downloading.remove(page);
        }
    }

    /// Keep these compressed pages, which are one after the other.
    pub fn hold(&mut self, pages: &[(u32, Vec<Request>)], data: &Packed) {
        let (last_used, mut at) = (self.pieces.frame(), 0);
        for &(page, _) in pages {
            let end = at + (self.offsets[page as usize + 1] - self.offsets[page as usize]) as usize;
            if !self.pieces.is_above(page) {
                self.held.insert(page, Held { data: part_of(data, at..end), last_used });
            }
            at = end;
        }
        if self.held.len() > MAX_HELD {
            let mut ages: Vec<u64> = self.held.values().map(|h| h.last_used).collect();
            let (_, &mut oldest, _) = ages.select_nth_unstable(MAX_HELD / 4);
            self.held.retain(|_, h| h.last_used > oldest);
        }
    }

    fn write_table(&self, at: usize, words: &[u32]) {
        self.queue.write_buffer(&self.tables, 4 * at as u64, bytemuck::cast_slice(words));
    }

    /// Take in what a worker has unpacked. The next frame brings it to the graphics card.
    pub fn insert(&mut self, pages: &[(u32, Vec<Request>)], mut data: &[u8]) {
        if self.pool.is_none() {
            self.grow();
        }
        let Some(pool) = &self.pool else { return };
        for (page, requests) in pages {
            if self.pieces.is_above(*page) {
                let Some((this, rest)) = data.split_at_checked(PAGE_BYTES) else { return };
                data = rest;
                self.queue.write_buffer(&pool.nodes, *page as u64 * PAGE_BYTES as u64, this);
                self.write_table(*page as usize, &[1]);
                self.pieces.insert_page(*page);
                continue;
            }
            for request in requests {
                let Some((this, rest)) = data.split_at_checked(PIECE_BYTES) else { return };
                data = rest;
                self.pieces.insert(request, this);
            }
        }
    }

    /// Record that everything that has arrived gets to its place.
    fn place_arrivals(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let Changes { links, places, data } = self.pieces.begin_frame();
        let Some(pool) = self.pool.as_ref().filter(|_| !links.is_empty()) else { return };
        let mut list = vec![[links.len() as u32, 0]];
        list.extend(&links);
        let arrivals = &mut self.arrivals;
        for (buffer, bytes) in [
            (&mut arrivals.links, bytemuck::cast_slice(&list)),
            (&mut arrivals.places, bytemuck::cast_slice(&places)),
            (&mut arrivals.pieces, &data[..]),
        ] {
            if buffer.size() < bytes.len() as u64 {
                let (size, usage) = ((bytes.len() as u64).next_power_of_two(), buffer.usage());
                let descriptor = wgpu::BufferDescriptor { label: Some("haze"), size, usage, mapped_at_creation: false };
                let larger = self.device.create_buffer(&descriptor);
                self.old.push(Old::Buffer(std::mem::replace(buffer, larger)));
            }
            self.queue.write_buffer(buffer, 0, bytes);
        }
        let arrivals = &self.arrivals;
        let buffers = [(0, &pool.nodes), (1, &arrivals.links), (2, &arrivals.places), (3, &arrivals.pieces)];
        let group = self.group(&arrivals.layout, &buffers);
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_bind_group(0, &group, &[]);
        pass.set_pipeline(&arrivals.link);
        pass.dispatch_workgroups((links.len() as u32).div_ceil(64), 1, 1);
        if !places.is_empty() {
            pass.set_pipeline(&arrivals.place);
            pass.dispatch_workgroups(places.len() as u32, 1, 1);
        }
    }

    /// Give each chunk with dots a place for its blobs. Returns what to make them with, if there are any, and how
    /// many. `frame` is the same as in [`Self::prepare_rest`], which has to come first.
    fn prepare_own(
        &mut self,
        with_dots: &[(u32, GpuBrick)],
        [palette, stars, order]: [&wgpu::Buffer; 3],
    ) -> Option<(wgpu::BindGroup, u32)> {
        let first = self.header.above();
        // More would not fit in one call of the shader, and are more stars than fit.
        let with_dots = &with_dots[..with_dots.len().min(65_535)];
        let now: HashSet<u32> = with_dots.iter().map(|(chunk, _)| *chunk).collect();
        let gone: Vec<u32> = self.own.places.keys().copied().filter(|chunk| !now.contains(chunk)).collect();
        for chunk in gone {
            self.own.free.extend(self.own.places.remove(&chunk));
            self.write_table(first + chunk as usize, &[0]);
        }
        let mut bricks = Vec::with_capacity(with_dots.len());
        for (chunk, brick) in with_dots.iter().filter(|(chunk, _)| (*chunk as usize) < MAX_CHUNKS) {
            let place = match self.own.places.get(chunk) {
                Some(&place) => place,
                None => {
                    // All places up to the number of chunks are in use if none is free.
                    let place = self.own.free.pop().unwrap_or(self.own.places.len() as u32);
                    self.own.places.insert(*chunk, place);
                    self.write_table(first + *chunk as usize, &[place + 1]);
                    place
                }
            };
            bricks.push(GpuBrick { first_chunk: place, ..*brick });
        }
        let larger = |buffer: &wgpu::Buffer, bytes: u64| {
            // With some room, so that it does not happen for every few chunks.
            let (size, usage) = ((bytes + bytes / 4).next_multiple_of(1 << 16), buffer.usage());
            let descriptor = wgpu::BufferDescriptor { label: Some("haze"), size, usage, mapped_at_creation: false };
            (buffer.size() < bytes).then(|| self.device.create_buffer(&descriptor))
        };
        let new_bricks = larger(&self.own.bricks, std::mem::size_of_val(&bricks[..]) as u64);
        let num_places = self.own.places.len() + self.own.free.len();
        let new_nodes = larger(&self.own.nodes, num_places as u64 * OWN_BYTES);
        if let Some(new) = new_bricks {
            self.old.push(Old::Buffer(std::mem::replace(&mut self.own.bricks, new)));
        }
        if let Some(new) = new_nodes {
            self.old.push(Old::Buffer(std::mem::replace(&mut self.own.nodes, new)));
            if let Some(Pool { nodes, visited, chosen, .. }) = self.pool.take() {
                self.pool = Some(self.make_pool(nodes, visited, chosen));
            }
        }
        if bricks.is_empty() {
            return None;
        }
        self.queue.write_buffer(&self.own.bricks, 0, bytemuck::cast_slice(&bricks));
        let own = &self.own;
        let buffers =
            [(0, &self.rest.frame), (1, palette), (2, stars), (3, &own.bricks), (4, order), (5, &own.nodes)];
        Some((self.group(&own.layout, &buffers), bricks.len() as u32))
    }

    // ------------------------------------------------------------------ Drawing

    fn images(&mut self, size: [u32; 2], cell_px: f32) -> &Images {
        if self.images.as_ref().is_none_or(|i| i.size != size || i.cell_px != cell_px) {
            let cells = size.map(|v| (v as f32 / cell_px).ceil() as u32);
            let mut levels = Vec::new();
            let (mut top, mut width) = (0, 0);
            for level in 0..MAX_LEVELS as u32 {
                let [w, h] = cells.map(|v| v.div_ceil(1 << level) + 2 * MARGIN);
                if level == 0 {
                    levels.push([0, 0, w, h]);
                    width = w;
                } else {
                    levels.push([width, top, w, h]);
                    top += h;
                }
            }
            let sum_size = [levels[0][2], levels[0][3]];
            let atlas_size = [width + levels[1][2], sum_size[1].max(top)];
            let copies_size = [0, 1].map(|i| atlas_size[i] * COPIES[i]);
            let [copies, atlas] =
                [copies_size, atlas_size].map(|s| Image::new(texture(&self.device, s)));
            let group = |from: &wgpu::TextureView| {
                self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("haze"),
                    layout: &self.add_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: self.uniform.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(from) },
                        wgpu::BindGroupEntry { binding: 9, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    ],
                })
            };
            let (copies_group, add_group) = (group(&copies), group(&atlas));
            static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let replaced = self.images.replace(Images {
                id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                size,
                cell_px,
                levels: levels.into_iter().map(|l| l.map(|v| v as f32)).collect(),
                atlas_px: atlas_size.map(|v| v as f32),
                copies,
                atlas,
                copies_group,
                sum: Image::new(texture(&self.device, sum_size)),
                add_group,
            });
            self.old.extend(replaced.into_iter().flat_map(Images::retire));
        }
        self.images.as_ref().unwrap()
    }

    /// What to multiply the images with.
    pub fn exposure(frame: &Frame) -> f32 {
        2f32.powf(frame.exposure_ev) / SCALE
    }

    pub fn cell_px(frame: &Frame, quality: f32) -> f32 {
        detail(quality).cell * frame.px_per_point
    }

    /// Make the images for this size. Returns the one with the haze, and whether it is a new one.
    pub fn prepare(&mut self, size: [u32; 2], cell_px: f32) -> (wgpu::TextureView, bool) {
        let is_new = self.images.as_ref().is_none_or(|i| i.size != size || i.cell_px != cell_px);
        (self.images(size, cell_px).sum.view.clone(), is_new)
    }

    /// Fill the buffers for `rest.wgsl`. Returns what to choose stars with, what to draw them with, and the
    /// number of workgroups.
    fn prepare_rest(
        &mut self,
        frame: &Frame,
        bricks: &[GpuBrick],
        palette: &wgpu::Buffer,
        stars: &wgpu::Buffer,
    ) -> (wgpu::BindGroup, wgpu::BindGroup, (u32, u32)) {
        let (mut chunks, mut num_stars) = (0, 0);
        let bricks: Vec<GpuBrick> = bricks
            .iter()
            .map(|b| {
                let first_chunk = chunks;
                chunks += b.num_stars.div_ceil(CHUNK);
                num_stars += b.num_stars as u64;
                GpuBrick { first_chunk, ..*b }
            })
            .collect();
        let frame = Frame { num_chunks: chunks, num_bricks: bricks.len() as u32, ..*frame };
        let rest = &mut self.rest;
        for (buffer, bytes) in [
            (&mut rest.bricks, std::mem::size_of_val(&bricks[..]) as u64),
            (&mut rest.list, LIST + REST * num_stars),
        ] {
            if buffer.size() < bytes {
                let size = bytes.next_power_of_two();
                let descriptor =
                    wgpu::BufferDescriptor { label: Some("haze"), size, usage: buffer.usage(), mapped_at_creation: false };
                let larger = self.device.create_buffer(&descriptor);
                self.old.push(Old::Buffer(std::mem::replace(buffer, larger)));
            }
        }
        self.queue.write_buffer(&rest.frame, 0, bytemuck::bytes_of(&frame));
        self.queue.write_buffer(&rest.bricks, 0, bytemuck::cast_slice(&bricks));
        self.queue.write_buffer(&rest.list, 0, bytemuck::cast_slice(&[4u32, 0, 0, 0]));
        let group = |layout: &wgpu::BindGroupLayout, buffers: &[(u32, &wgpu::Buffer)]| {
            let entries: Vec<_> = buffers
                .iter()
                .map(|(binding, b)| wgpu::BindGroupEntry { binding: *binding, resource: b.as_entire_binding() })
                .collect();
            let descriptor = wgpu::BindGroupDescriptor { label: Some("haze"), layout, entries: &entries };
            self.device.create_bind_group(&descriptor)
        };
        let choose =
            group(&rest.layout, &[(0, &rest.frame), (1, palette), (2, stars), (3, &rest.bricks), (4, &rest.list)]);
        let draw = group(&rest.draw_layout, &[(0, &self.uniform), (11, &rest.list)]);
        (choose, draw, (256.min(chunks), chunks.div_ceil(256)))
    }

    /// Record everything that makes the haze of this view. `times` are for the three passes.
    pub fn draw<'a>(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &Frame,
        size: [u32; 2],
        view: &HazeView,
        [palette, stars, order]: [&wgpu::Buffer; 3],
        times: impl Fn(u32) -> Option<(&'a wgpu::QuerySet, u32, u32)>,
    ) -> bool {
        self.place_arrivals(encoder);
        let cell_px = Self::cell_px(frame, view.quality);
        let first_chunk = self.header.above();
        let tolerance = detail(view.quality).tolerance * self.coarser;
        let images = self.images(size, cell_px);
        let mut levels = [[0.0; 4]; 8];
        levels[..images.levels.len()].copy_from_slice(&images.levels);
        let [width, height] = frame.target_px;
        let [x, y] = frame.center_px;
        let uniform = HazeFrame {
            eye: view.eye,
            focal_px: frame.focal_px,
            right: frame.right,
            faintest_mag: frame.faintest_mag,
            up: frame.up,
            tolerance,
            forward: frame.forward,
            scale: SCALE * frame.px_per_point * frame.px_per_point,
            center_px: frame.center_px,
            half_view: [x.max(width - x) / frame.focal_px, y.max(height - y) / frame.focal_px],
            atlas_px: images.atlas_px,
            cell_px,
            focal_points: frame.focal_px / frame.px_per_point,
            num_levels: images.levels.len() as u32,
            first_chunk: first_chunk as u32,
            target_px: frame.target_px,
            levels,
        };
        let (rest_group, draw_group, rest_size) = self.prepare_rest(frame, &view.bricks, palette, stars);
        let own = self.prepare_own(&view.with_dots, [palette, stars, order]);
        let Some(pool) = &self.pool else { return false };
        self.queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
        // The pairs at the top of the trees, which are in the first page.
        let tops = self.header.tops.iter().map(|&t| 2 * t);
        let tops: Vec<u32> = tops.flat_map(|t| [t, t + 1]).collect();
        self.queue.write_buffer(&pool.visited, 0, bytemuck::cast_slice(&tops));
        self.queue.write_buffer(&self.state, 0, bytemuck::cast_slice(&[tops.len() as u32, 0, 0, 0, 0, 0, 0, 0]));
        encoder.clear_buffer(&self.marks, 0, None);

        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("choose haze"),
                timestamp_writes: times(0).map(|(query_set, a, b)| wgpu::ComputePassTimestampWrites {
                    query_set,
                    beginning_of_pass_write_index: Some(a),
                    end_of_pass_write_index: Some(b),
                }),
            });
            if rest_size.0 > 0 {
                pass.set_pipeline(&self.rest.choose);
                pass.set_bind_group(0, &rest_group, &[]);
                pass.dispatch_workgroups(rest_size.0, rest_size.1, 1);
            }
            if let Some((group, chunks)) = &own {
                pass.set_pipeline(&self.own.grow);
                pass.set_bind_group(0, group, &[]);
                pass.dispatch_workgroups(*chunks, 1, 1);
            }
            for step in 0..=MAX_DEPTH {
                pass.set_pipeline(&self.prepare);
                pass.set_bind_group(0, &pool.prepare_group, &[]);
                pass.dispatch_workgroups(1, 1, 1);
                // The last time only tells how many blobs there are.
                if step < MAX_DEPTH {
                    pass.set_pipeline(&self.descend);
                    pass.set_bind_group(0, &pool.descend_group, &[]);
                    pass.dispatch_workgroups_indirect(&self.next_step, 0);
                }
            }
        }
        let images = self.images.as_ref().unwrap();
        let steps = [(&images.copies, 1, [true, true]), (&images.atlas, 2, [true, false]), (&images.sum, 2, [false, true])];
        for (step, (target, time, [begins, ends])) in steps.into_iter().enumerate() {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("haze"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                timestamp_writes: times(time).map(|(query_set, a, b)| wgpu::RenderPassTimestampWrites {
                    query_set,
                    beginning_of_pass_write_index: begins.then_some(a),
                    end_of_pass_write_index: ends.then_some(b),
                }),
                ..Default::default()
            });
            match step {
                0 => {
                    pass.set_pipeline(&self.blobs);
                    pass.set_bind_group(0, &pool.blobs_group, &[]);
                    pass.draw_indirect(&self.next_step, DRAW);
                    pass.set_pipeline(&self.rest.draw);
                    pass.set_bind_group(0, &draw_group, &[]);
                    pass.draw_indirect(&self.rest.list, 0);
                }
                1 => {
                    pass.set_pipeline(&self.add_copies);
                    pass.set_bind_group(0, &images.copies_group, &[]);
                    pass.draw(0..3, 0..1);
                }
                _ => {
                    pass.set_pipeline(&self.add_levels);
                    pass.set_bind_group(0, &images.add_group, &[]);
                    pass.draw(0..3, 0..1);
                }
            }
        }
        true
    }

    /// Re-render the exact frozen `chosen` blobs from a new camera viewpoint without running `descend`,
    /// `own.grow`, or piece arrivals.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn draw_frozen(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &Frame,
        size: [u32; 2],
        view: &HazeView,
    ) {
        let cell_px = Self::cell_px(frame, view.quality);
        let first_chunk = self.header.above();
        let tolerance = detail(view.quality).tolerance * self.coarser;
        let images = self.images(size, cell_px);
        let mut levels = [[0.0; 4]; 8];
        levels[..images.levels.len()].copy_from_slice(&images.levels);
        let [width, height] = frame.target_px;
        let [x, y] = frame.center_px;
        let uniform = HazeFrame {
            eye: view.eye,
            focal_px: frame.focal_px,
            right: frame.right,
            faintest_mag: frame.faintest_mag,
            up: frame.up,
            tolerance,
            forward: frame.forward,
            scale: SCALE * frame.px_per_point * frame.px_per_point,
            center_px: frame.center_px,
            half_view: [x.max(width - x) / frame.focal_px, y.max(height - y) / frame.focal_px],
            atlas_px: images.atlas_px,
            cell_px,
            focal_points: frame.focal_px / frame.px_per_point,
            num_levels: images.levels.len() as u32,
            first_chunk: first_chunk as u32,
            target_px: frame.target_px,
            levels,
        };
        let Some(pool) = &self.pool else { return };
        self.queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
        let images = self.images.as_ref().unwrap();
        let steps = [&images.copies, &images.atlas, &images.sum];
        for (step, target) in steps.into_iter().enumerate() {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("haze_frozen"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                timestamp_writes: None,
                ..Default::default()
            });
            match step {
                0 => {
                    pass.set_pipeline(&self.blobs);
                    pass.set_bind_group(0, &pool.blobs_group, &[]);
                    pass.draw_indirect(&self.next_step, DRAW);
                }
                1 => {
                    pass.set_pipeline(&self.add_copies);
                    pass.set_bind_group(0, &images.copies_group, &[]);
                    pass.draw(0..3, 0..1);
                }
                _ => {
                    pass.set_pipeline(&self.add_levels);
                    pass.set_bind_group(0, &images.add_group, &[]);
                    pass.draw(0..3, 0..1);
                }
            }
        }
    }

    /// Record that the list of pieces comes back. Returns what [`Self::read_wanted`] needs.
    pub fn copy_wanted(&self, encoder: &mut wgpu::CommandEncoder) -> Option<wgpu::Buffer> {
        let mut wanted = self.wanted.lock().unwrap();
        let size = self.state.size() + self.marks.size();
        let free = wanted.free.len();
        wanted.free.retain(|b| b.size() == size);
        wanted.made -= free - wanted.free.len();
        let buffer = wanted.free.pop().or_else(|| {
            let more = wanted.made < MAX_READBACKS;
            wanted.made += more as usize;
            let usage = wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST;
            let descriptor = wgpu::BufferDescriptor { label: None, size, usage, mapped_at_creation: false };
            more.then(|| self.device.create_buffer(&descriptor))
        });
        wanted.is_unknown = buffer.is_none();
        let buffer = buffer?;
        encoder.copy_buffer_to_buffer(&self.state, 0, &buffer, 0, self.state.size());
        encoder.copy_buffer_to_buffer(&self.marks, 0, &buffer, self.state.size(), self.marks.size());
        Some(buffer)
    }

    /// After that was submitted.
    pub fn read_wanted(&self, buffer: Option<wgpu::Buffer>) {
        let Some(buffer) = buffer else { return };
        let (shared, mapped, ctx) = (self.wanted.clone(), buffer.clone(), self.ctx.clone());
        let (coarser, frame) = (self.coarser, self.pieces.frame());
        let marks = self.state.size() as usize + 4 * self.header.above();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |outcome| {
            let mut wanted = shared.lock().unwrap();
            if outcome.is_err() {
                wanted.made -= 1;
                return;
            }
            {
                let data = mapped.slice(..).get_mapped_range();
                let words: &[u32] = bytemuck::cast_slice(&data);
                let word = |i: usize| words[i];
                (wanted.frame, wanted.coarser, wanted.visited, wanted.chosen) = (frame, coarser, word(0), word(3));
                wanted.num_missed = word(4);
                let missed = |i: usize| {
                    let at = STATE / 4 + WANTED / 4 * i;
                    Missed { key: word(at), parent: word(at + 1), matters: f32::from_bits(word(at + 2)) }
                };
                wanted.missed = (0..(word(4) as usize).min(MAX_WANTED)).map(missed).collect();
                wanted.in_use = words[marks / 4..].to_vec();
            }
            mapped.unmap();
            wanted.free.push(mapped);
            ctx.request_repaint();
        });
    }

    /// For tests: the image of the haze, for `read_image`.
    pub fn image(&self) -> Option<&wgpu::Texture> {
        self.images.as_ref().map(|images| &images.sum.texture)
    }

    /// Counters of the last frame.
    pub fn state(&self) -> &wgpu::Buffer {
        &self.state
    }

    /// Gather up to [`MAX_DEBUG_BLOBS`] active blobs into a staging buffer for the debug overlay.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn copy_debug(&self, encoder: &mut wgpu::CommandEncoder) -> Option<wgpu::Buffer> {
        let pool = self.pool.as_ref()?;
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("haze_debug"),
            layout: &self.debug.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 1, resource: pool.nodes.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: self.state.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 7, resource: pool.chosen.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 12, resource: self.own.nodes.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 13, resource: self.debug.out.as_entire_binding() },
            ],
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("haze_debug_gather"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.debug.gather);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups((MAX_DEBUG_BLOBS as u32).div_ceil(64), 1, 1);
        }
        let size = 16 + (MAX_DEBUG_BLOBS * NODE) as u64;
        let mut shared = self.debug.shared.lock().unwrap();
        let buffer = shared.free.pop().or_else(|| {
            if shared.made >= MAX_READBACKS {
                return None;
            }
            shared.made += 1;
            Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("haze_debug_readback"),
                size,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }))
        })?;
        encoder.copy_buffer_to_buffer(&self.state, 0, &buffer, 0, 16);
        encoder.copy_buffer_to_buffer(&self.debug.out, 0, &buffer, 16, (MAX_DEBUG_BLOBS * NODE) as u64);
        Some(buffer)
    }

    /// Decode the staged active blobs after submission.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn read_debug(&self, buffer: Option<wgpu::Buffer>, cell_px: f32, exposure: f32, quality: f32) {
        let Some(buffer) = buffer else { return };
        let (shared, mapped, ctx) = (self.debug.shared.clone(), buffer.clone(), self.ctx.clone());
        let tolerance = detail(quality).tolerance * self.coarser;
        let num_levels = self.images.as_ref().map_or(1, |i| i.levels.len() as u32);
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |outcome| {
            let mut st = shared.lock().unwrap();
            if outcome.is_err() {
                st.made = st.made.saturating_sub(1);
                return;
            }
            {
                let data = mapped.slice(..).get_mapped_range();
                let words: &[u32] = bytemuck::cast_slice(&data);
                let total_drawn = words[3];
                let count = (total_drawn as usize).min(MAX_DEBUG_BLOBS);
                let mut blobs = Vec::with_capacity(count);
                for k in 0..count {
                    let o = 4 + k * (NODE / 4);
                    let center = [
                        f32::from_bits(words[o]),
                        f32::from_bits(words[o + 1]),
                        f32::from_bits(words[o + 2]),
                    ];
                    let light = f32::from_bits(words[o + 3]);
                    let s_xy = words[o + 4];
                    let s_zr = words[o + 5];
                    let size = [
                        f16_to_f32((s_xy & 0xffff) as u16),
                        f16_to_f32((s_xy >> 16) as u16),
                        f16_to_f32((s_zr & 0xffff) as u16),
                    ];
                    let ch = words[o + 7];
                    let kind = if (ch & 0x0800_0000) != 0 {
                        DebugBlobKind::OwnChunk
                    } else if (ch & crate::haze_tree::ABOVE_CHUNKS) != 0 {
                        DebugBlobKind::AboveChunks
                    } else if (ch & crate::haze_tree::IS_CHUNK) != 0 {
                        DebugBlobKind::WholeChunk
                    } else if (ch & 1) == 0 {
                        DebugBlobKind::Leaf4Star
                    } else {
                        DebugBlobKind::BelowInternal
                    };
                    blobs.push(DebugHazeBlob { center, light, size, kind });
                }
                st.latest = Some(DebugHazeSnapshot {
                    total_drawn,
                    blobs,
                    cell_px,
                    exposure,
                    tolerance,
                    num_levels,
                });
            }
            mapped.unmap();
            st.free.push(mapped);
            ctx.request_repaint();
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn debug_snapshot(&self) -> Option<DebugHazeSnapshot> {
        self.debug.shared.lock().unwrap().latest.clone()
    }
}
