//! The haze of the Milky Way in video memory. `haze.wgsl` chooses and draws it, see `docs/dr4/haze.md`.
//!
//! The file is far too large to load all of it. While the graphics card goes down the trees, it lists the
//! pages that the view needs, and [`HazeGpu::next_pages`] says which of those to load next. Until they are
//! there, it draws the larger blobs above them.
//!
//! Views without dust have their own chunk files with their own haze, see [`super::gpu::StarGpu::use_haze`].

use super::gpu::{stars_shader, Frame, GpuBrick, Image, NightImage, Old, CHUNK};
use crate::haze_tree::{FORMAT, MAX_PAGES, PAGE_BYTES, PAGE_PAIRS};
use anyhow::{ensure, Result};
use bytemuck::{Pod, Zeroable};
use serde::Deserialize;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, Mutex};

/// The finest blobs of a chunk have about four stars. For a chunk with this many times the tolerance, those are too
/// blurry as well, so its stars are drawn one by one. That is what a blob with a 512th of the light and an eighth
/// of the size has. Stars are not spread evenly, so about 0.5% of the light stays too blurry. With half of this, it
/// is almost none, but there are twice as many stars to load and draw.
const COARSE: f32 = 32768.0;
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
/// Least and most video memory for pages.
const POOL_BYTES: [u64; 2] = [128 << 20, 1 << 30];
pub const MOST_BYTES: u64 = POOL_BYTES[1];
/// Up to this quality, the pages for views with and without dust both stay in video memory.
pub const BOTH_FIT: f32 = 3.5;
/// Nodes in video memory for each that a frame can look at, and for each blob that it can draw. Those take 4
/// bytes each.
const PER_VISITED: u64 = 4;
const PER_CHOSEN: u64 = 8;
/// Pages that a frame can ask for. More than fit in video memory, so that those that are needed never replace
/// each other.
const MAX_WANTED: usize = 1 << 16;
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
    pub fn is_known(&self) -> bool {
        self.format == FORMAT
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
    /// Video memory for pages. Views need about 120 MB, 180 MB, 270 MB, 420 MB and so on.
    pool: u64,
}

fn detail(quality: f32) -> Detail {
    let [least, most] = POOL_BYTES;
    Detail {
        tolerance: 32.0 * 0.25f32.powf(quality),
        cell: if quality < 1.5 { 8.0 } else if quality < 3.5 { 4.0 } else { 2.0 },
        pool: match quality {
            q if q <= 1.0 => least,
            q if q <= 2.0 => 2 * least,
            q if q <= 4.0 => 4 * least,
            _ => most,
        },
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
    coarse: f32,
    unused: u32,
    target_px: [f32; 2],
    unused_2: [f32; 2],
    levels: [[f32; 4]; 8],
}

/// The blobs of this chunk are left out, because all of its stars add their light one by one.
pub const STAR_BY_STAR: u32 = 1;

/// Some stars of this chunk are dots, so its blobs lose the share of their light that such stars have in dots.
/// `abs_mag` is the typical one of its stars. In quarters of a magnitude, which `haze.wgsl` reads.
pub fn dimmed(abs_mag: f64) -> u32 {
    STAR_BY_STAR + 1 + ((abs_mag + 10.0) * 4.0).round().clamp(0.0, 126.0) as u32
}

/// The share of the light of stars that is not in dots, if this is their typical brightness as they appear.
/// `rest_share` in `haze.wgsl`.
pub fn rest_share(app_mag: f64, faintest_mag: f64) -> f64 {
    let t = ((faintest_mag - app_mag - 0.5) / 1.63 + 0.5).clamp(0.0, 1.0);
    1.0 - t * t * (3.0 - 2.0 * t)
}

/// What the haze needs to know about a view besides [`Frame`].
pub struct HazeView {
    pub eye: [f32; 3],
    pub quality: f32,
    /// Bricks in view whose stars add their light one by one, with all of their stars.
    pub bricks: Vec<GpuBrick>,
}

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

/// A page in video memory.
#[derive(Clone, Copy)]
struct Place {
    page: u32,
    /// The last list that had it.
    last_wanted: u64,
}

/// Pages that a frame needed, and how much they matter.
#[derive(Default)]
struct Wanted {
    lists: u64,
    /// Chunks whose stars are needed.
    chunks: Vec<u32>,
    pages: Vec<(u32, f32)>,
    free: Vec<wgpu::Buffer>,
    made: usize,
}

/// The images, for one size of the view.
struct Images {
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

/// Buffers that grow with the quality.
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
    without_dust: bool,
    /// Where each page starts if all files are put together, and the end.
    offsets: Vec<u64>,

    places: Vec<Option<Place>>,
    /// Those to use next, until there is a new list. See [`Self::oldest_places`].
    unneeded: Vec<usize>,
    by_page: HashMap<u32, usize>,
    in_flight: HashSet<u32>,
    /// Pages to load for the last list, the most important ones first.
    missing: Vec<u32>,
    wanted: Arc<Mutex<Wanted>>,
    /// The last list that was looked at.
    lists: u64,
    /// See [`Self::set_split`]. Then the chunks that are too blurry for blobs, loaded or not, in order.
    split: Vec<(u32, u32)>,
    chunks_to_split: Vec<u32>,
    rest: Rest,
    /// See `StarGpu::old`.
    pub old: Vec<Old>,

    pool: Option<Pool>,
    uniform: wgpu::Buffer,
    tables: wgpu::Buffer,
    is_listed: wgpu::Buffer,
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
}

fn texture(device: &wgpu::Device, [width, height]: [u32; 2]) -> wgpu::Texture {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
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
    });
    texture
}

impl HazeGpu {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, ctx: egui::Context, header: HazeHeader, without_dust: bool) -> Self {
        use wgpu::{BufferUsages as U, ShaderStages as S};
        let source = wgpu::ShaderSource::Wgsl(include_str!("haze.wgsl").into());
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("haze"), source });
        let buffer = |size: u64, usage| {
            device.create_buffer(&wgpu::BufferDescriptor { label: Some("haze"), size, usage, mapped_at_creation: false })
        };
        let uniform = buffer(std::mem::size_of::<HazeFrame>() as u64, U::UNIFORM | U::COPY_DST);
        let pages = header.num_pages();
        let tables = buffer(4 * (pages + MAX_CHUNKS) as u64, U::STORAGE | U::COPY_DST);
        let is_listed = buffer(4 * pages as u64, U::STORAGE | U::COPY_DST);
        let state = buffer((STATE + 8 * MAX_WANTED) as u64, U::STORAGE | U::COPY_DST | U::COPY_SRC);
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
        ]);
        let blobs_layout = layout(&[
            entry(0, S::VERTEX, is_uniform),
            entry(1, S::VERTEX, storage(true)),
            entry(7, S::VERTEX, storage(true)),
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
            without_dust,
            offsets: Vec::new(),
            places: Vec::new(),
            unneeded: Vec::new(),
            by_page: HashMap::new(),
            in_flight: HashSet::new(),
            missing: Vec::new(),
            wanted: Arc::default(),
            lists: 0,
            split: Vec::new(),
            chunks_to_split: Vec::new(),
            rest,
            old: Vec::new(),
            pool: None,
            uniform,
            tables,
            is_listed,
            state,
            next_step,
            add_layout,
            images: None,
        }
    }

    pub fn header(&self) -> &HazeHeader {
        &self.header
    }

    /// Everything large that it has, to be destroyed.
    pub fn retire(self) -> Vec<Old> {
        let Rest { bricks, list, .. } = self.rest;
        let buffers = [bricks, list, self.tables, self.is_listed].map(Old::Buffer);
        let pool = self.pool.into_iter().flat_map(Pool::retire);
        self.old.into_iter().chain(buffers).chain(pool).chain(self.images.into_iter().flat_map(Images::retire)).collect()
    }

    // ------------------------------------------------------------------ Pages

    /// Make room for the pages that this quality needs.
    pub fn grow(&mut self, quality: f32) {
        use wgpu::BufferUsages as U;
        let limits = self.device.limits();
        let most = (limits.max_storage_buffer_binding_size as u64).min(limits.max_buffer_size);
        let pool = detail(quality).pool;
        // More light gets here without dust, so more places need small blobs.
        let pool = if self.without_dust { (pool + pool / 2).min(MOST_BYTES) } else { pool };
        let room = (most.min(pool) / PAGE_BYTES as u64).min(self.header.num_pages() as u64);
        if room as usize <= self.places.len() {
            return;
        }
        let buffer = |size: u64, usage| {
            let descriptor = wgpu::BufferDescriptor { label: Some("haze"), size, usage, mapped_at_creation: false };
            self.device.create_buffer(&descriptor)
        };
        let nodes = buffer(room * PAGE_BYTES as u64, U::STORAGE | U::COPY_DST | U::COPY_SRC);
        let num_nodes = room * 2 * PAGE_PAIRS as u64;
        let visited = buffer(4 * (num_nodes / PER_VISITED), U::STORAGE | U::COPY_DST);
        let chosen = buffer(4 * (num_nodes / PER_CHOSEN), U::STORAGE);
        if let Some(old) = &self.pool {
            let mut encoder = self.device.create_command_encoder(&Default::default());
            encoder.copy_buffer_to_buffer(&old.nodes, 0, &nodes, 0, old.nodes.size());
            self.queue.submit([encoder.finish()]);
        }
        let group = |layout: &wgpu::BindGroupLayout, buffers: &[(u32, &wgpu::Buffer)]| {
            let entries: Vec<_> = buffers
                .iter()
                .map(|(binding, b)| wgpu::BindGroupEntry { binding: *binding, resource: b.as_entire_binding() })
                .collect();
            let descriptor = wgpu::BindGroupDescriptor { label: Some("haze"), layout, entries: &entries };
            self.device.create_bind_group(&descriptor)
        };
        let [prepare, descend, blobs] = &self.layouts;
        let descend_buffers = [
            (0, &self.uniform),
            (1, &nodes),
            (2, &self.tables),
            (3, &visited),
            (4, &self.state),
            (5, &chosen),
            (10, &self.is_listed),
        ];
        let prepare_buffers = [(3, &visited), (4, &self.state), (5, &chosen), (6, &self.next_step)];
        let replaced = self.pool.replace(Pool {
            prepare_group: group(prepare, &prepare_buffers),
            descend_group: group(descend, &descend_buffers),
            blobs_group: group(blobs, &[(0, &self.uniform), (1, &nodes), (7, &chosen)]),
            nodes,
            visited,
            chosen,
        });
        self.old.extend(replaced.into_iter().flat_map(Pool::retire));
        self.places.resize(room as usize, None);
        self.unneeded.clear();
    }

    /// Whether anything can be drawn.
    pub fn is_ready(&self) -> bool {
        self.by_page.contains_key(&0)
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
        self.missing = (0..self.header.layers.get(3).map_or(1, |&l| l.min(128))).collect();
        Ok(())
    }

    /// Which file has a page, and where.
    pub fn place(&self, page: u32) -> (String, Range<u64>) {
        let file = self.header.files.partition_point(|&first| first <= page) - 1;
        let [start, from, to] = [self.header.files[file], page, page + 1].map(|p| self.offsets[p as usize]);
        (self.header.file(format_args!("{file:04}")), from - start..to - start)
    }

    pub fn loaded_pages(&self) -> usize {
        self.by_page.len()
    }

    /// Pages that the view needs and that are not loaded, and those that are on their way.
    pub fn unloaded_pages(&self) -> (usize, usize) {
        (self.missing.len(), self.in_flight.len())
    }

    /// Chunks whose light times squared size in points is larger than this are drawn star by star.
    pub fn coarse(quality: f32) -> f32 {
        COARSE * detail(quality).tolerance
    }

    /// The largest light times squared size in points of a single blob.
    pub fn tolerance(quality: f32) -> f32 {
        detail(quality).tolerance
    }

    /// Chunks that the last list of [`Self::take_wanted`] would rather have as stars.
    pub fn chunks_to_split(&self) -> &[u32] {
        &self.chunks_to_split
    }

    /// Look at what the last frame asked for. Returns whether there was a new list.
    pub fn take_wanted(&mut self) -> bool {
        let wanted = self.wanted.lock().unwrap();
        if wanted.lists == self.lists {
            return false;
        }
        self.lists = wanted.lists;
        self.unneeded.clear();
        let mut missing = Vec::new();
        for &(page, matters) in &wanted.pages {
            match self.by_page.get(&page) {
                Some(&at) => {
                    if let Some(place) = &mut self.places[at] {
                        place.last_wanted = self.lists;
                    }
                }
                None => missing.push((page, matters)),
            }
        }
        self.chunks_to_split.clone_from(&wanted.chunks);
        if wanted.pages.len() + wanted.chunks.len() >= MAX_WANTED {
            // Some that are needed may not be in the list, and would be replaced.
            missing.clear();
        }
        missing.sort_by(|a, b| b.1.total_cmp(&a.1));
        self.missing = missing.into_iter().map(|m| m.0).collect();
        true
    }

    /// About this many pages to load now, in the order of the file. Neighbors of the most important ones that
    /// are needed as well come along, because one request for all of them takes hardly longer.
    pub fn next_pages(&mut self, enough: usize) -> Vec<u32> {
        let unneeded = self.places.iter().filter(|p| p.is_none_or(|p| p.last_wanted < self.lists)).count();
        let room = unneeded.saturating_sub(self.in_flight.len()).min(2 * enough);
        let is_free = |p: &u32| !self.in_flight.contains(p) && !self.by_page.contains_key(p);
        self.missing.retain(is_free);
        let mut free: BTreeSet<u32> = self.missing.iter().copied().collect();
        let mut pages = Vec::new();
        for &first in &self.missing {
            if pages.len() >= enough.min(room) {
                break;
            }
            if !free.remove(&first) {
                continue;
            }
            pages.push(first);
            let (mut low, mut high) = (first, first);
            while pages.len() < room {
                if let Some(&next) = free.range(high..=high + NEAR_PAGES).next() {
                    high = next;
                } else if let Some(&next) = free.range(low.saturating_sub(NEAR_PAGES)..low).next_back() {
                    low = next;
                } else {
                    break;
                }
                let next = if free.remove(&high) { high } else { low };
                free.remove(&next);
                pages.push(next);
            }
        }
        self.in_flight.extend(&pages);
        pages.sort_unstable();
        pages
    }

    /// The job is over, whether it worked or not.
    pub fn is_back(&mut self, pages: &[u32]) {
        pages.iter().for_each(|p| {
            self.in_flight.remove(p);
        });
    }

    fn write_table(&self, at: usize, words: &[u32]) {
        self.queue.write_buffer(&self.tables, 4 * at as u64, bytemuck::cast_slice(words));
    }

    /// Some places that are free or whose pages the last list did not have. The best one to use comes last.
    fn oldest_places(&self) -> Vec<usize> {
        // Looking at all of them for each page would take longer than anything else in a frame.
        const ENOUGH: usize = 1024;
        let age = |p: &Option<Place>| p.map_or(0, |p| p.last_wanted + 1);
        let all = self.places.iter().map(age).enumerate();
        let mut places: Vec<(u64, usize)> = all.filter(|(_, a)| *a <= self.lists).map(|(i, a)| (a, i)).collect();
        if places.len() > ENOUGH {
            places.select_nth_unstable(ENOUGH);
            places.truncate(ENOUGH);
        }
        places.sort_unstable_by(|a, b| b.cmp(a));
        places.into_iter().map(|(_, i)| i).collect()
    }

    /// Move a page to the graphics card, instead of the one that was not needed for the longest time.
    pub fn upload(&mut self, page: u32, data: &[u8]) {
        if self.by_page.contains_key(&page) {
            return;
        }
        let Some(pool) = &self.pool else { return };
        if self.unneeded.is_empty() {
            self.unneeded = self.oldest_places();
        }
        let Some(at) = self.unneeded.pop() else { return };
        if let Some(old) = self.places[at] {
            self.by_page.remove(&old.page);
            self.write_table(old.page as usize, &[0]);
        }
        self.queue.write_buffer(&pool.nodes, (at * PAGE_BYTES) as u64, data);
        self.write_table(page as usize, &[at as u32 + 1]);
        self.places[at] = Some(Place { page, last_wanted: self.lists });
        self.by_page.insert(page, at);
    }

    /// Loaded chunks with a star that could be a dot, or that would be too blurry, and what to do with them:
    /// [`STAR_BY_STAR`], or [`dimmed`].
    pub fn set_split(&mut self, mut split: Vec<(u32, u32)>) {
        split.sort_unstable();
        let first = self.header.num_pages();
        // Both are in order, so this finds the differences in one go. Nearly all of them stay the same.
        let (mut old, mut new) = (self.split.iter().peekable(), split.iter().peekable());
        loop {
            let (chunk, what) = match (old.peek(), new.peek()) {
                (None, None) => break,
                (Some(a), Some(b)) if a == b => {
                    old.next();
                    new.next();
                    continue;
                }
                (Some(a), Some(b)) if a.0 == b.0 => {
                    old.next();
                    *new.next().unwrap()
                }
                (Some(a), b) if b.is_none_or(|b| a.0 < b.0) => (old.next().unwrap().0, 0),
                _ => *new.next().unwrap(),
            };
            if (chunk as usize) < MAX_CHUNKS {
                self.write_table(first + chunk as usize, &[what]);
            }
        }
        self.split = split;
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
            let replaced = self.images.replace(Images {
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
    pub fn prepare(&mut self, image: NightImage, cell_px: f32) -> (wgpu::TextureView, bool) {
        let is_new = self.images.as_ref().is_none_or(|i| i.size != image.size || i.cell_px != cell_px);
        (self.images(image.size, cell_px).sum.view.clone(), is_new)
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
        image: NightImage,
        view: &HazeView,
        [palette, stars]: [&wgpu::Buffer; 2],
        times: impl Fn(u32) -> Option<(&'a wgpu::QuerySet, u32, u32)>,
    ) {
        let cell_px = Self::cell_px(frame, view.quality);
        let first_chunk = self.header.num_pages();
        let images = self.images(image.size, cell_px);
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
            tolerance: detail(view.quality).tolerance,
            forward: frame.forward,
            scale: SCALE * frame.px_per_point * frame.px_per_point,
            center_px: frame.center_px,
            half_view: [x.max(width - x) / frame.focal_px, y.max(height - y) / frame.focal_px],
            atlas_px: images.atlas_px,
            cell_px,
            focal_points: frame.focal_px / frame.px_per_point,
            num_levels: images.levels.len() as u32,
            first_chunk: first_chunk as u32,
            coarse: Self::coarse(view.quality),
            unused: 0,
            target_px: frame.target_px,
            unused_2: [0.0; 2],
            levels,
        };
        let (rest_group, draw_group, rest_size) = self.prepare_rest(frame, &view.bricks, palette, stars);
        let Some(pool) = &self.pool else { return };
        self.queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
        // The pairs at the top of the trees, which are in the first page.
        let first = PAGE_PAIRS * self.by_page.get(&0).copied().unwrap_or(0);
        let tops = self.header.tops.iter().map(|&t| 2 * (first as u32 + t));
        let tops: Vec<u32> = tops.flat_map(|t| [t, t + 1]).collect();
        self.queue.write_buffer(&pool.visited, 0, bytemuck::cast_slice(&tops));
        self.queue.write_buffer(&self.state, 0, bytemuck::cast_slice(&[tops.len() as u32, 0, 0, 0, 0, 0, 0, 0]));
        encoder.clear_buffer(&self.is_listed, 0, None);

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
    }

    /// Record that the list of pages comes back. Returns what [`Self::read_wanted`] needs.
    pub fn copy_wanted(&self, encoder: &mut wgpu::CommandEncoder) -> Option<wgpu::Buffer> {
        let mut wanted = self.wanted.lock().unwrap();
        let buffer = wanted.free.pop().or_else(|| {
            let more = wanted.made < MAX_READBACKS;
            wanted.made += more as usize;
            let usage = wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST;
            let size = self.state.size();
            let descriptor = wgpu::BufferDescriptor { label: None, size, usage, mapped_at_creation: false };
            more.then(|| self.device.create_buffer(&descriptor))
        })?;
        encoder.copy_buffer_to_buffer(&self.state, 0, &buffer, 0, buffer.size());
        Some(buffer)
    }

    /// After that was submitted.
    pub fn read_wanted(&self, buffer: Option<wgpu::Buffer>) {
        let Some(buffer) = buffer else { return };
        let (shared, mapped, ctx) = (self.wanted.clone(), buffer.clone(), self.ctx.clone());
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |outcome| {
            let mut wanted = shared.lock().unwrap();
            if outcome.is_err() {
                wanted.made -= 1;
                return;
            }
            {
                let data = mapped.slice(..).get_mapped_range();
                let count = u32::from_le_bytes(data[16..20].try_into().unwrap()) as usize;
                let float = |b: &[u8]| f32::from_le_bytes(b.try_into().unwrap());
                let list = data[STATE..].chunks_exact(8).take(count);
                (wanted.pages, wanted.chunks) = (Vec::new(), Vec::new());
                for (number, matters) in list.map(|b| (float(&b[..4]) as u32, float(&b[4..]))) {
                    if matters < 0.0 {
                        wanted.chunks.push(number);
                    } else {
                        wanted.pages.push((number, matters));
                    }
                }
                wanted.chunks.sort_unstable();
            }
            mapped.unmap();
            wanted.free.push(mapped);
            wanted.lists += 1;
            ctx.request_repaint();
        });
    }

    /// For tests: copy the haze of the last frame for the CPU, as half floats. Calls `done` with its width in
    /// pixels, the bytes per row, and the data.
    pub fn read(&self, done: impl FnOnce(u32, u32, Vec<u8>) + Send + 'static) {
        let Some(images) = &self.images else { return };
        let size = images.sum.texture.size();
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
        encoder.copy_texture_to_buffer(images.sum.texture.as_image_copy(), to, size);
        self.queue.submit([encoder.finish()]);
        let mapped = buffer.clone();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |outcome| {
            if outcome.is_ok() {
                done(size.width, row, mapped.slice(..).get_mapped_range().to_vec());
            }
        });
    }

    /// Counts of the last frame: nodes looked at, and blobs drawn.
    pub fn state(&self) -> &wgpu::Buffer {
        &self.state
    }
}
