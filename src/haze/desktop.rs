//! The haze of the desktop app, rendered with the same [`super::gpu`] compute shaders as the web version.
//! Shares the window's `wgpu::Device` so the resulting cell image stays in VRAM when GPU star rendering
//! is active, and falls back to CPU readback for `--cpu-stars` and `--haze-light`.

use super::files::{HazeFiles, Opened, PagePart};
use super::gpu::{DebugHazeSnapshot, HazeGpu, HazeView, NextPieces, BOTH_FIT, MOST_BYTES};
use super::pieces::Request;
use super::stars::{make_buffer, palette, Frame, GpuBrick, Old, StarStore};
use crate::dr4_source::{Dr4Map, Dr4Source};
use crate::dr4_store::{Dr4Distances, Dr4Version};
use crate::gaia3d::{CacheBackend3D, Gaia3DSettings, Gaia3DState, View3D};
use crate::night_sky::{NightImage, FLUX_ONE_MAG};
use crate::star_bricks::{StarBrick, MAX_STARS_IN_RAM};
use crate::star_render::min_distance;
use crate::web::decode::{load_haze, pack, space_order, BrickHeader, HazeJob, PlacedStar};
use crate::strain::GpuTimes;
use crate::wcs::Vec3;
use crate::web::timers::{self, Timers};
use anyhow::{anyhow, Context, Result};
use bytemuck::Zeroable;
use crossbeam_channel::{bounded, unbounded, Receiver, Sender, TryRecvError};
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

/// Pages to load pieces of with one job, and jobs at the same time: with compressed pages that are here already, and
/// with others while stars are loading, and when they are not.
const PAGES: usize = 64;
const HELD_JOBS: usize = 4;
const JOBS: [usize; 2] = [2, 8];
/// Threads for the first kind.
const HELD_THREADS: usize = 4;
/// About how long to take in what has been loaded, and to ask for more, in each frame. While the camera turns quickly,
/// there is always more, and long frames would be worse than haze that gets sharp a bit later.
const RECEIVE_TIME: Duration = Duration::from_micros(1_500);
const LAUNCH_TIME: Duration = Duration::from_micros(1_000);
/// How long a long list of missing pieces is good enough. Looking through it takes a while too.
const LIST_TIME: Duration = Duration::from_millis(25);
/// Stars that the shaders can have at a time. All that are in main memory fit, and some that are gone from there.
const MAX_STARS: u32 = MAX_STARS_IN_RAM as u32 + (4 << 20);
/// Stars to pack and upload per frame, which takes a few milliseconds.
const STARS_PER_FRAME: usize = 1 << 20;
/// Parts of the size of a brick that positions count, the most that fit in 24 bits.
const STEPS: f64 = ((1 << 24) - 1) as f64;
const RETRY: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(60)];

/// The light of the haze in cells of a few pixels, first row on top. It may still be on its way from the graphics card.
pub struct HazeImage {
    /// Never used by another image.
    pub number: u64,
    /// Cells, with a margin of two on each side.
    pub size: [u32; 2],
    /// Pixels of the image of the night sky per cell.
    pub cell_px: f32,
    /// What to multiply the light with.
    pub exposure: f32,
    /// Direct GPU view on the shared `wgpu::Device`, so GPU rendering avoids CPU readback.
    pub texture_view: Option<wgpu::TextureView>,
    /// Identity of the underlying `wgpu::Texture` (only changes when reallocated).
    pub texture_id: u64,
    device: wgpu::Device,
    buffer: Mutex<Option<wgpu::Buffer>>,
    /// Where the buffer goes when it has been read.
    free: Arc<Mutex<Vec<wgpu::Buffer>>>,
    has_failed: Arc<AtomicBool>,
    data: OnceLock<Vec<u8>>,
}

impl HazeImage {
    /// Whether this image has CPU readback data (or a pending readback buffer).
    fn has_cpu_data(&self) -> bool {
        self.data.get().is_some_and(|d| !d.is_empty()) || self.buffer.lock().unwrap().is_some()
    }
    /// Four half floats for each cell. This waits for the graphics card. `None` if that has failed.
    pub fn data(&self) -> Option<&[u8]> {
        let data = self.data.get_or_init(|| {
            let Some(buffer) = self.buffer.lock().unwrap().take() else { return Vec::new() };
            self.device.poll(wgpu::Maintain::Wait);
            if self.has_failed.load(std::sync::atomic::Ordering::SeqCst) {
                return Vec::new();
            }
            let [width, _] = self.size.map(|v| v as usize);
            let data = {
                let rows = buffer.slice(..).get_mapped_range();
                rows.chunks_exact(row_bytes(self.size) as usize).flat_map(|row| &row[..8 * width]).copied().collect()
            };
            buffer.unmap();
            self.free.lock().unwrap().push(buffer);
            data
        });
        (!data.is_empty()).then_some(data)
    }

    /// The light of each cell with its margin, without the exposure.
    pub fn cells(&self) -> Option<Vec<[f32; 3]>> {
        let number = |b: &[u8]| half::f16::from_le_bytes([b[0], b[1]]).to_f32();
        let cell = |c: &[u8]| [number(&c[0..]), number(&c[2..]), number(&c[4..])];
        Some(self.data()?.chunks_exact(8).map(cell).collect())
    }

    /// Light for each pixel of an image of this size, for `night_sky::render_with`. As `haze_at` in `tone.wgsl`.
    pub fn enlarge(&self, [width, height]: [usize; 2]) -> Option<Vec<[f32; 4]>> {
        let cells = self.cells()?;
        let across = self.size[0] as usize;
        // The first of four cells, and the weight of each.
        let weights = |size: u32, px: usize| {
            let p = ((px as f32 + 0.5) / self.cell_px + 2.0).clamp(1.0, size as f32 - 1.0) - 0.5;
            (p as isize - 1, spline(p.fract()))
        };
        let columns: Vec<_> = (0..width).map(|x| weights(self.size[0], x)).collect();
        let last = self.size.map(|v| v as isize - 1);
        let mut out = vec![[0.0; 4]; width * height];
        out.par_chunks_mut(width).enumerate().for_each(|(y, row)| {
            let (first, down) = weights(self.size[1], y);
            let mut sums = vec![[0.0; 3]; across];
            for (i, w) in down.into_iter().enumerate() {
                let from = &cells[(first + i as isize).clamp(0, last[1]) as usize * across..][..across];
                sums.iter_mut().zip(from).for_each(|(s, c)| (0..3).for_each(|k| s[k] += w * c[k]));
            }
            for (px, (first, along)) in row.iter_mut().zip(&columns) {
                for (i, w) in along.iter().enumerate() {
                    let c = sums[(first + i as isize).clamp(0, last[0]) as usize];
                    (0..3).for_each(|k| px[k] += w * c[k] * self.exposure);
                }
            }
        });
        Some(out)
    }
}

/// The weights of four cells in a row for a place this far from the second to the third one: a cubic B-spline.
fn spline(f: f32) -> [f32; 4] {
    let near = |t: f32| (t * t * (3.0 * t - 6.0) + 4.0) / 6.0;
    let far = |t: f32| t * t * t / 6.0;
    [far(1.0 - f), near(f), near(1.0 - f), far(f)]
}

/// Rows of the buffer that an image is copied to.
fn row_bytes(size: [u32; 2]) -> u32 {
    (8 * size[0]).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

/// The device, and the stars that its shaders need.
struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// The graphics card and its driver.
    name: String,
    palette: wgpu::Buffer,
    stars: StarStore,
    /// By the ID of the first brick of a chunk.
    stored: HashMap<u64, Stored>,
    old: Vec<Old>,
    has_failed: Arc<AtomicBool>,
    failure: Arc<Mutex<Option<String>>>,
    free: Arc<Mutex<Vec<wgpu::Buffer>>>,
    timers: Option<Timers>,
}

/// The stars of a chunk in video memory.
struct Stored {
    header: BrickHeader,
    start: u32,
    brick: Weak<StarBrick>,
    last_used: u64,
}

impl Gpu {
    fn from_shared(device: wgpu::Device, queue: wgpu::Queue, name: String) -> Self {
        let colors = make_buffer(&device, 1024, wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST);
        queue.write_buffer(&colors, 0, bytemuck::cast_slice(&palette()));
        Self {
            stars: StarStore::new(&device, &queue, MAX_STARS),
            palette: colors,
            name,
            stored: HashMap::new(),
            old: Vec::new(),
            has_failed: Arc::new(AtomicBool::new(false)),
            failure: Arc::new(Mutex::new(None)),
            free: Arc::default(),
            timers: Timers::new(&device, &queue),
            device,
            queue,
        }
    }

    fn new() -> Result<Self> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            // `WGPU_BACKEND=dx12` tries another one than the best.
            backends: wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY),
            flags: wgpu::InstanceFlags::empty(),
            ..Default::default()
        });
        let options =
            wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default() };
        let adapter = pollster::block_on(instance.request_adapter(&options))
            .context("this graphics card has no driver for Vulkan, DirectX 12 or Metal")?;
        let info = adapter.get_info();
        anyhow::ensure!(
            info.device_type != wgpu::DeviceType::Cpu,
            "there is no driver for the graphics card"
        );
        let has = adapter.limits();
        let usual = wgpu::Limits::default();
        let bytes = |most: u64, usual: u64| most.min(MOST_BYTES).max(usual);
        let descriptor = wgpu::DeviceDescriptor {
            label: Some("haze"),
            required_limits: wgpu::Limits {
                max_texture_dimension_2d: has.max_texture_dimension_2d.max(usual.max_texture_dimension_2d),
                max_buffer_size: bytes(has.max_buffer_size, usual.max_buffer_size),
                max_storage_buffer_binding_size: bytes(
                    has.max_storage_buffer_binding_size as u64,
                    usual.max_storage_buffer_binding_size as u64,
                ) as u32,
                ..usual
            },
            ..Default::default()
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&descriptor, None))?;
        let (has_failed, failure) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None)));
        let fail = {
            let (has_failed, failure) = (has_failed.clone(), failure.clone());
            move |text: String| {
                has_failed.store(true, std::sync::atomic::Ordering::SeqCst);
                failure.lock().unwrap().get_or_insert(text);
            }
        };
        // Without this, the app would stop.
        let on_error = fail.clone();
        device.on_uncaptured_error(Box::new(move |e| on_error(e.to_string())));
        device.set_device_lost_callback(move |reason, text| {
            if reason != wgpu::DeviceLostReason::Destroyed {
                fail(format!("lost the graphics card: {text}"));
            }
        });
        let colors = make_buffer(&device, 1024, wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST);
        queue.write_buffer(&colors, 0, bytemuck::cast_slice(&palette()));
        Ok(Self {
            stars: StarStore::new(&device, &queue, MAX_STARS),
            palette: colors,
            name: format!("{} ({})", info.name, info.backend),
            stored: HashMap::new(),
            old: Vec::new(),
            has_failed,
            failure,
            free: Arc::default(),
            timers: Timers::new(&device, &queue),
            device,
            queue,
        })
    }

    /// Bring the stars of these chunks to video memory, as far as that is quick. Returns whether that is all of them.
    fn upload(&mut self, chunks: &[Vec<&Arc<StarBrick>>], frame: u64) -> bool {
        let mut left = STARS_PER_FRAME;
        let mut is_complete = true;
        let mut missing = Vec::new();
        for bricks in chunks {
            if let Some(stored) = self.stored.get_mut(&bricks[0].id) {
                stored.last_used = frame;
                continue;
            }
            let stars = bricks.iter().map(|b| b.stars.len()).sum::<usize>();
            if missing.is_empty() || stars <= left {
                left = left.saturating_sub(stars);
                missing.push(bricks);
            } else {
                is_complete = false;
            }
        }
        if missing.is_empty() {
            return is_complete;
        }
        let packed: Vec<_> = missing.par_iter().map(|bricks| pack_stars(bricks)).collect();
        for (bricks, (header, data, order)) in missing.into_iter().zip(packed) {
            let start = match self.stars.upload(&data, &order, u32::MAX, true, &mut self.old) {
                Some(start) => Some(start),
                None => {
                    self.forget_stars(|s| s.last_used < frame);
                    self.stars.upload(&data, &order, u32::MAX, true, &mut self.old)
                }
            };
            // Without room, the whole chunk stays haze.
            if let Some(start) = start {
                let stored = Stored { header, start, brick: Arc::downgrade(bricks[0]), last_used: frame };
                self.stored.insert(bricks[0].id, stored);
            }
        }
        is_complete
    }

    fn forget_stars(&mut self, is_unneeded: impl Fn(&Stored) -> bool) {
        let stars = &mut self.stars;
        self.stored.retain(|_, s| {
            let stays = !is_unneeded(s);
            if !stays {
                stars.release(s.start, s.header.stars);
            }
            stays
        });
    }

    fn brick(&self, id: u64, eye: Vec3, is_base: bool) -> Option<GpuBrick> {
        let stored = self.stored.get(&id)?;
        Some(GpuBrick::new(&stored.header, eye, stored.start, stored.header.stars, is_base))
    }

    /// Record that an image comes back to main memory.
    fn copy_back(&self, encoder: &mut wgpu::CommandEncoder, image: &wgpu::Texture) -> wgpu::Buffer {
        let extent = image.size();
        let size = [extent.width, extent.height];
        let bytes = row_bytes(size) as u64 * size[1] as u64;
        let mut free = self.free.lock().unwrap();
        free.retain(|b| b.size() == bytes);
        let usage = wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST;
        let buffer = free.pop().unwrap_or_else(|| make_buffer(&self.device, bytes, usage));
        let layout =
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row_bytes(size)), rows_per_image: None };
        encoder.copy_texture_to_buffer(
            image.as_image_copy(),
            wgpu::TexelCopyBufferInfo { buffer: &buffer, layout },
            extent,
        );
        buffer
    }
}

/// The stars of a chunk as the shaders read them, and their order in space.
fn pack_stars(bricks: &[&Arc<StarBrick>]) -> (BrickHeader, Vec<u8>, Vec<u8>) {
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for brick in bricks {
        let (x, y, z) = brick.aabb;
        for (i, (from, to)) in [x, y, z].into_iter().enumerate() {
            (lo[i], hi[i]) = (lo[i].min(from), hi[i].max(to));
        }
    }
    let step = ((0..3).map(|i| hi[i] - lo[i]).fold(0.0, f64::max) / STEPS).max(1e-12);
    let place = |v: f32, i: usize| ((v as f64 - lo[i]) / step).round().clamp(0.0, STEPS) as u32;
    let stars: Vec<PlacedStar> = bricks
        .iter()
        .flat_map(|b| &b.stars)
        .map(|s| PlacedStar {
            steps: [place(s.x, 0), place(s.y, 1), place(s.z, 2)],
            // The opposites of `abs_mag` and `bp_rp`.
            mag: ((s.abs_mag + 20.0) * 1000.0).round().clamp(0.0, 65_535.0) as u16,
            color: ((s.bp_rp + 1.0) * 36.0).floor().clamp(1.0, 255.0) as u8,
            // The limits that need it hide the haze.
            quality: 0,
            err: 0,
            // This makes no difference for the haze.
            is_replaced: false,
        })
        .collect();
    let mut data = Vec::new();
    let header = pack(&stars, lo, step, 0.0, false, &mut data);
    (header, data, bytemuck::cast_slice(&space_order(&stars)).to_vec())
}

enum Graphics {
    Unused,
    Starting(Receiver<Result<Gpu>>),
    Ready(Box<Gpu>),
    Failed(String),
}

/// The haze of one set of star files.
struct OpenHaze {
    /// Each time that one is opened, it gets another number.
    number: u64,
    gpu: HazeGpu,
    files: Arc<HazeFiles>,
}

#[derive(Default)]
enum Files {
    #[default]
    Unknown,
    Opening(Receiver<Result<Option<OpenHaze>>>),
    /// The server or folder has none.
    Missing,
    Open(Box<OpenHaze>),
}

/// The haze for stars with or without dust, for a specific release checksum and distance mode.
struct Slot {
    /// Of the star files.
    checksum: u64,
    distances: Dr4Distances,
    files: Files,
}

impl Default for Slot {
    fn default() -> Self {
        Self { checksum: 0, distances: Dr4Distances::Spectrum, files: Files::Unknown }
    }
}

struct Done {
    slot: usize,
    /// [`OpenHaze::number`]
    number: u64,
    pages: Vec<(u32, Vec<Request>)>,
    /// Compressed, if they were not held.
    packed: Option<Vec<u8>>,
    pieces: Result<Vec<u8>>,
}

type Job = Box<dyn FnOnce() + Send>;

/// What the haze needs to know of the map.
struct Scene<'a> {
    view: &'a View3D,
    image: &'a NightImage,
    state: &'a Gaia3DState,
}

pub struct Haze {
    ctx: egui::Context,
    graphics: Graphics,
    slots: [Slot; 2],
    /// Which slot belongs to the stars that are shown. While others load, it is not that of the open files.
    shown: usize,
    /// Whether all stars of a view have been there once. The haze waits for that.
    had_all_stars: bool,
    quality: f32,
    frame: u64,
    /// Jobs with compressed pages that were here already, and others.
    running: [usize; 2],
    /// One queue for each kind. Not the threads that `rayon` has for all, because every frame needs those.
    held_jobs: Sender<Job>,
    jobs: Sender<Job>,
    done_tx: Sender<Done>,
    done_rx: Receiver<Done>,
    error: Option<String>,
    retry_at: Instant,
    retry_delay: Duration,
    listed_at: Instant,
    /// What the last image was made from, so that the same is not made again.
    last: Option<(usize, Frame, HazeView, Arc<HazeImage>)>,
    /// Something else has changed since then.
    has_changed: bool,
    is_settled: bool,
    /// Whether the active `chosen` haze blobs are currently frozen for 3D inspection.
    frozen_captured: bool,
}

impl Haze {
    fn new(ctx: egui::Context) -> Self {
        let [held_jobs, jobs] = [HELD_THREADS, JOBS[1]].map(|threads| {
            let (jobs, waiting) = unbounded::<Job>();
            for _ in 0..threads {
                let waiting = waiting.clone();
                // They end with this.
                std::thread::spawn(move || waiting.into_iter().for_each(|job| job()));
            }
            jobs
        });
        let (done_tx, done_rx) = unbounded();
        Self {
            ctx,
            graphics: Graphics::Unused,
            slots: Default::default(),
            shown: 0,
            had_all_stars: false,
            quality: 0.0,
            frame: 0,
            running: [0; 2],
            held_jobs,
            jobs,
            done_tx,
            done_rx,
            error: None,
            retry_at: Instant::now(),
            retry_delay: RETRY[0],
            listed_at: Instant::now(),
            last: None,
            has_changed: false,
            is_settled: false,
            frozen_captured: false,
        }
    }

    fn new_with_wgpu(ctx: egui::Context, device: wgpu::Device, queue: wgpu::Queue, name: String) -> Self {
        let mut haze = Self::new(ctx);
        haze.graphics = Graphics::Ready(Box::new(Gpu::from_shared(device, queue, name)));
        haze
    }

    /// The device, once it is there.
    fn start(&mut self) -> bool {
        match &self.graphics {
            Graphics::Ready(gpu) => {
                gpu.device.poll(wgpu::Maintain::Poll);
                let failure = gpu.failure.lock().unwrap().take();
                !failure.is_some_and(|e| self.give_up(&e))
            }
            Graphics::Failed(_) => false,
            Graphics::Unused => {
                let (tx, rx) = bounded(1);
                let ctx = self.ctx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(Gpu::new());
                    ctx.request_repaint();
                });
                self.graphics = Graphics::Starting(rx);
                false
            }
            Graphics::Starting(rx) => {
                let gpu = match rx.try_recv() {
                    Err(TryRecvError::Empty) => return false,
                    Ok(gpu) => gpu,
                    Err(TryRecvError::Disconnected) => Err(anyhow!("starting the graphics card has failed")),
                };
                self.graphics = match gpu {
                    Ok(gpu) => Graphics::Ready(Box::new(gpu)),
                    Err(e) => Graphics::Failed(format!("{e:#}")),
                };
                matches!(self.graphics, Graphics::Ready(_))
            }
        }
    }

    /// Stop drawing the haze because of an error on the graphics card. Returns whether it had been using it.
    pub fn give_up(&mut self, error: &str) -> bool {
        if !matches!(self.graphics, Graphics::Ready(_)) {
            return false;
        }
        eprintln!("The haze is off after an error on the graphics card: {error}");
        self.slots = Default::default();
        self.last = None;
        self.graphics = Graphics::Failed(error.to_string());
        true
    }

    fn fail(&mut self, e: &anyhow::Error) {
        self.error = Some(format!("Haze: {e:#}"));
        // Jobs that ran at the same time often fail together, which counts once.
        if Instant::now() >= self.retry_at {
            self.retry_at = Instant::now() + self.retry_delay;
            self.retry_delay = (self.retry_delay * 2).min(RETRY[1]);
        }
    }

    /// Open the files of a slot, or see whether that is done.
    fn open(
        &mut self,
        slot: usize,
        checksum: u64,
        distances: Dr4Distances,
        place: &Dr4Source,
        cache_dir: &Path,
        online: &Arc<AtomicBool>,
    ) {
        let Graphics::Ready(gpu) = &self.graphics else { return };
        let this = &mut self.slots[slot];
        if this.checksum != checksum || this.distances != distances {
            *this = Slot { checksum, distances, files: Files::Unknown };
            self.last = None;
            self.has_changed = true;
        }
        match &this.files {
            Files::Unknown if Instant::now() >= self.retry_at => {
                let (tx, rx) = bounded(1);
                let (place, cache_dir, online) = (place.clone(), cache_dir.to_path_buf(), online.clone());
                let (device, queue, ctx) = (gpu.device.clone(), gpu.queue.clone(), self.ctx.clone());
                let number = self.frame;
                std::thread::spawn(move || {
                    let open = || -> Result<Option<OpenHaze>> {
                        let Some(opened) = HazeFiles::open(&place, checksum, distances, &cache_dir, online)? else {
                            return Ok(None);
                        };
                        let Opened { files, header, sizes } = opened;
                        // Drivers take a moment for the shaders, so this is not for the thread that draws.
                        let mut gpu = HazeGpu::new(&device, &queue, ctx.clone(), header);
                        gpu.set_index(&sizes)?;
                        Ok(Some(OpenHaze { number, gpu, files: Arc::new(files) }))
                    };
                    let _ = tx.send(open());
                    ctx.request_repaint();
                });
                this.files = Files::Opening(rx);
            }
            Files::Opening(rx) => match rx.try_recv() {
                Err(TryRecvError::Empty) => {}
                Ok(Ok(open)) => {
                    let mut open = open;
                    if let Some(h) = open.as_mut() {
                        h.gpu.grow();
                    }
                    this.files = open.map_or(Files::Missing, |open| Files::Open(Box::new(open)));
                    (self.error, self.retry_delay) = (None, RETRY[0]);
                    self.last = None;
                    self.has_changed = true;
                }
                Ok(Err(e)) => {
                    this.files = Files::Unknown;
                    self.fail(&e);
                }
                Err(TryRecvError::Disconnected) => {
                    this.files = Files::Unknown;
                    self.fail(&anyhow!("opening the files has failed"));
                }
            },
            _ => {}
        }
    }

    /// Take in what has been loaded.
    fn receive(&mut self) {
        let start = Instant::now();
        while start.elapsed() < RECEIVE_TIME {
            let Ok(done) = self.done_rx.try_recv() else { return };
            self.running[done.packed.is_some() as usize] -= 1;
            let slot = &mut self.slots[done.slot];
            let Files::Open(haze) = &mut slot.files else { continue };
            if haze.number != done.number {
                continue;
            }
            haze.gpu.is_back(&done.pages);
            match done.pieces {
                Ok(pieces) => {
                    if let Some(packed) = &done.packed {
                        haze.gpu.hold(&done.pages, packed);
                        (self.error, self.retry_delay) = (None, RETRY[0]);
                    }
                    haze.gpu.insert(&done.pages, &pieces);
                    self.has_changed = true;
                }
                Err(e) => self.fail(&e),
            }
        }
        // There may be more.
        self.ctx.request_repaint();
    }

    /// Load the pieces that the last frame asked for.
    fn launch(&mut self, is_loading_stars: bool) {
        let slot = &mut self.slots[self.shown];
        let Files::Open(haze) = &mut slot.files else { return };
        let most = [HELD_JOBS, JOBS[!is_loading_stars as usize]];
        let is_free = |running: &[usize; 2]| [running[0] < most[0], running[1] < most[1]];
        if is_free(&self.running) == [false; 2] {
            // What the last frame needs can wait. The next one says it again.
            return;
        }
        if haze.gpu.bytes() == 0
            || haze.gpu.unloaded_pieces().0 == 0
            || self.listed_at.elapsed() > LIST_TIME
        {
            self.listed_at = Instant::now();
            let bytes = haze.gpu.bytes();
            self.has_changed |= haze.gpu.take_wanted();
            haze.gpu.grow();
            self.has_changed |= haze.gpu.bytes() != bytes;
        }
        let wait = self.retry_at.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            self.ctx.request_repaint_after(wait);
            return;
        }
        let start = Instant::now();
        while start.elapsed() < LAUNCH_TIME {
            let free = is_free(&self.running);
            if free == [false; 2] {
                return;
            }
            let Some(NextPieces { pages, held }) = haze.gpu.next_pieces(PAGES, free) else { return };
            let job = HazeJob::Pages(pages.iter().map(|p| haze.gpu.describe(p)).collect(), haze.gpu.header().layers_below(0)[1]);
            let (tx, ctx) = (self.done_tx.clone(), self.ctx.clone());
            let (slot, number) = (self.shown, haze.number);
            let finish = move |packed, pieces| {
                let _ = tx.send(Done { slot, number, pages, packed, pieces });
                ctx.request_repaint();
            };
            if let Some(held) = held {
                self.running[0] += 1;
                let _ = self.held_jobs.send(Box::new(move || finish(None, load_haze(&job, &held))));
                continue;
            }
            let HazeJob::Pages(list, _) = &job else { unreachable!() };
            let part = |page: u32| {
                let (file, range) = haze.gpu.place(page);
                PagePart { page, file, range, file_bytes: haze.gpu.file_bytes(page) }
            };
            let parts: Vec<PagePart> = list.iter().map(|p| part(p.page)).collect();
            let files = haze.files.clone();
            self.running[1] += 1;
            let _ = self.jobs.send(Box::new(move || {
                let load = || {
                    let packed = files.read(&parts)?;
                    let pieces = load_haze(&job, &packed)?;
                    anyhow::Ok((packed, pieces))
                };
                // What was kept on disk may be damaged.
                let loaded = load().or_else(|e| if files.forget(&parts) { load() } else { Err(e) });
                match loaded {
                    Ok((packed, pieces)) => finish(Some(packed), Ok(pieces)),
                    Err(e) => finish(Some(Vec::new()), Err(e)),
                }
            }));
        }
        // There may be more.
        self.ctx.request_repaint();
    }

    /// The haze of a view, as far as it is loaded. When `want_cpu_copy` is false, the haze stays on the GPU
    /// with zero CPU readback.
    fn make(&mut self, scene: &Scene, want_cpu_copy: bool) -> Option<Arc<HazeImage>> {
        let Scene { view, image, state } = scene;
        let quality = state.settings.night_haze_quality;
        self.frame += 1;
        self.is_settled = false;
        if !self.start() {
            return None;
        }
        let want_freeze = state.settings.freeze_selection;
        if !want_freeze && self.frozen_captured {
            self.frozen_captured = false;
            self.last = None;
            self.has_changed = true;
        }
        if state.settings.continuous_redraw {
            self.has_changed = true;
        }
        if !self.frozen_captured {
            self.receive();
        }

        let open = state.dr4.open.as_ref()?;
        let Dr4Version::Chunks { checksum, .. } = open.index.version() else { return None };
        let current = open.index.is_dust_free() as usize;
        let is_switching = state.bricks.has_old();
        if !self.frozen_captured {
            if !is_switching && self.shown != current {
                if quality > BOTH_FIT {
                    self.slots[self.shown].files = Files::Unknown;
                }
                self.shown = current;
            }
            if std::mem::replace(&mut self.quality, quality) != quality {
                for slot in &mut self.slots {
                    if let Files::Open(haze) = &mut slot.files {
                        haze.gpu.forget_what_fits();
                    }
                }
                self.has_changed = true;
            }
        }
        let is_loading_stars = state.disk_loads_pending > 0 || state.active_unloaded_count() > 0;
        self.had_all_stars |= !is_loading_stars;
        if !self.frozen_captured && self.had_all_stars && !is_switching {
            self.open(current, checksum, state.dr4.distances, &open.place, &state.cache_dir, state.dr4.online());
            self.launch(is_loading_stars);
        }

        let Graphics::Ready(gpu) = &mut self.graphics else { return None };
        gpu.old.clear();
        if !self.frozen_captured {
            gpu.forget_stars(|s| s.brick.strong_count() == 0);
        }
        let Files::Open(haze) = &mut self.slots[self.shown].files else { return None };
        haze.gpu.old.clear();
        if !haze.gpu.is_ready() {
            return None;
        }

        // Fast path while frozen: re-project the exact frozen blobs from the live flying camera.
        if self.frozen_captured {
            let frame = frame_of(view, image, &state.settings);
            let haze_view = HazeView {
                eye: [view.eye.x, view.eye.y, view.eye.z].map(|v| v as f32),
                quality,
                bricks: Vec::new(),
                with_dots: Vec::new(),
            };
            let is_same = |(slot, f, v, img): &&(usize, Frame, HazeView, Arc<HazeImage>)| {
                (*slot, f, v) == (self.shown, &frame, &haze_view) && (!want_cpu_copy || img.has_cpu_data())
            };
            if let Some((.., same)) = self.last.as_ref().filter(is_same).filter(|_| !self.has_changed) {
                self.is_settled = true;
                return Some(same.clone());
            }
            self.has_changed = false;
            let size = image.size.map(|v| v as u32);
            let cell_px = HazeGpu::cell_px(&frame, quality);
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            haze.gpu.draw_frozen(&mut encoder, &frame, size, &haze_view);
            let made = haze.gpu.image()?;
            let (width, height) = (made.width(), made.height());
            let texture_view = Some(made.create_view(&Default::default()));
            let texture_id = haze.gpu.texture_id();
            let buffer = want_cpu_copy.then(|| gpu.copy_back(&mut encoder, made));
            gpu.queue.submit([encoder.finish()]);
            if let Some(buffer) = &buffer {
                let has_failed = gpu.has_failed.clone();
                buffer.slice(..).map_async(wgpu::MapMode::Read, move |mapped| {
                    if mapped.is_err() {
                        has_failed.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                });
            }
            let made = Arc::new(HazeImage {
                number: self.frame,
                size: [width, height],
                cell_px,
                exposure: HazeGpu::exposure(&frame),
                texture_view,
                texture_id,
                device: gpu.device.clone(),
                buffer: Mutex::new(buffer),
                free: gpu.free.clone(),
                has_failed: gpu.has_failed.clone(),
                data: OnceLock::new(),
            });
            self.last = Some((self.shown, frame, haze_view, made.clone()));
            self.is_settled = true;
            return Some(made);
        }

        // Wherever they are, because blobs that reach into the view can be of chunks that do not.
        let faintest_mag = state.settings.faintest_night_mag();
        let has_dots = |b: &Arc<StarBrick>| {
            let nearest = min_distance(view, b.aabb).max(0.05) as f32;
            b.count_brighter_than(faintest_mag + 5.0 - 5.0 * nearest.log10() + 0.01) > 0
        };
        let (numbers, mut chunks): (Vec<u32>, Vec<Vec<&Arc<StarBrick>>>) = state
            .bricks
            .chunks()
            .filter(|(_, bricks)| bricks.clone().any(has_dots))
            .map(|(number, bricks)| (number, bricks.collect()))
            .unzip();
        let base = &state.stars;
        let shows_base = !base.stars.is_empty() && view.frustum_of(view.rect.expand(16.0)).touches(base.aabb);
        if shows_base {
            chunks.push(vec![base]);
        }
        let has_all_stars = gpu.upload(&chunks, self.frame);
        let with_dots = numbers.iter().zip(&chunks);
        let haze_view = HazeView {
            eye: [view.eye.x, view.eye.y, view.eye.z].map(|v| v as f32),
            quality,
            bricks: shows_base.then(|| gpu.brick(base.id, view.eye, true)).flatten().into_iter().collect(),
            with_dots: with_dots
                .filter_map(|(&number, bricks)| Some((number, gpu.brick(bricks[0].id, view.eye, false)?)))
                .collect(),
        };
        let want_debug = state.settings.debug_haze_blocks || want_freeze;
        let need_debug = (state.settings.debug_haze_blocks && haze.gpu.debug_snapshot().is_none()) || want_freeze;
        let frame = frame_of(view, image, &state.settings);
        let is_same = |(slot, f, v, img): &&(usize, Frame, HazeView, Arc<HazeImage>)| {
            (*slot, f, v) == (self.shown, &frame, &haze_view)
                && (!want_cpu_copy || img.has_cpu_data())
                && !need_debug
        };
        if let Some((.., same)) = self.last.as_ref().filter(is_same).filter(|_| !self.has_changed) {
            let is_loading = self.running != [0; 2]
                || haze.gpu.unloaded_pieces() != (0, 0)
                || haze.gpu.has_pending_wanted();
            self.is_settled = has_all_stars && !is_loading && !is_loading_stars && !is_switching;
            return Some(same.clone());
        }
        self.has_changed = false;
        if !has_all_stars {
            self.ctx.request_repaint();
        }

        let size = image.size.map(|v| v as u32);
        let cell_px = HazeGpu::cell_px(&frame, quality);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let buffers = [&gpu.palette, &gpu.stars.stars, &gpu.stars.order];
        let timers = gpu.timers.as_ref();
        let is_drawn = haze.gpu.draw(&mut encoder, &frame, size, &haze_view, buffers, |step| timers.map(|t| t.of(step)));
        let times = timers.filter(|_| is_drawn).and_then(|t| t.finish(&mut encoder, timers::HAZE, Some(haze.gpu.state())));
        let wanted = haze.gpu.copy_wanted(&mut encoder);
        let debug_buf = want_debug.then(|| haze.gpu.copy_debug(&mut encoder)).flatten();
        let made = haze.gpu.image()?;
        let (width, height) = (made.width(), made.height());
        let texture_view = Some(made.create_view(&Default::default()));
        let texture_id = haze.gpu.texture_id();
        let buffer = want_cpu_copy.then(|| gpu.copy_back(&mut encoder, made));
        gpu.queue.submit([encoder.finish()]);
        if let Some(timers) = &gpu.timers {
            timers.read(times);
        }
        haze.gpu.read_wanted(wanted);
        haze.gpu.read_debug(debug_buf, cell_px, HazeGpu::exposure(&frame), quality);
        if want_freeze {
            self.frozen_captured = true;
        }
        if let Some(buffer) = &buffer {
            let has_failed = gpu.has_failed.clone();
            buffer.slice(..).map_async(wgpu::MapMode::Read, move |mapped| {
                if mapped.is_err() {
                    has_failed.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            });
        }
        let made = Arc::new(HazeImage {
            number: self.frame,
            size: [width, height],
            cell_px,
            exposure: HazeGpu::exposure(&frame),
            texture_view,
            texture_id,
            device: gpu.device.clone(),
            buffer: Mutex::new(buffer),
            free: gpu.free.clone(),
            has_failed: gpu.has_failed.clone(),
            data: OnceLock::new(),
        });
        self.last = Some((self.shown, frame, haze_view, made.clone()));
        Some(made)
    }
}

/// What the shaders for the haze read of it.
fn frame_of(view: &View3D, image: &NightImage, settings: &Gaia3DSettings) -> Frame {
    let single = |v: Vec3| [v.x as f32, v.y as f32, v.z as f32];
    let ppp = image.px_per_point;
    Frame {
        right: single(view.right),
        up: single(view.up),
        forward: single(view.forward),
        focal_px: (view.focal_px * ppp as f64) as f32,
        px_per_point: ppp,
        center_px: ((view.center - image.origin) * ppp).into(),
        target_px: image.size.map(|v| v as f32),
        faintest_mag: settings.faintest_night_mag(),
        fade_steepness: settings.night_fade_steepness(),
        flux_one_mag: FLUX_ONE_MAG,
        exposure_ev: settings.exposure_ev,
        // There is no haze with limits that hide stars.
        focus: [0.0, 0.0, 0.0, 1e30],
        dist_range: [0.0, 1e30],
        max_plx_rel_err_pct: 1e30,
        max_kind: 2,
        ..Frame::zeroed()
    }
}

/// For the panel and for checks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HazeStats {
    /// Video memory, and the part of it that the view needs.
    pub bytes: [u64; 2],
    pub downloaded: u64,
    /// The quality that fits, if it is less than the chosen one.
    pub fits: Option<f32>,
}

impl Gaia3DState {
    /// Show the haze of the Milky Way. Shares the window's `wgpu` device when available so haze stays in VRAM.
    pub fn enable_haze(&mut self, ctx: &egui::Context) {
        if let Some(gpu) = &self.star_gpu {
            let (device, queue) = gpu.device_and_queue();
            self.haze = Some(Haze::new_with_wgpu(ctx.clone(), device, queue, gpu.adapter_name().to_string()));
        } else {
            self.haze = Some(Haze::new(ctx.clone()));
        }
    }

    /// Why there is no haze, whatever its quality.
    pub fn no_haze_because(&self) -> Option<String> {
        use crate::i18n::{t, tf1};
        let s = &self.settings;
        let because = |text: &'static str| Some(t(text).to_string());
        let Some(haze) = &self.haze else { return because("Not available here") };
        if self.cache_backend != CacheBackend3D::Dr4 {
            return because("Only the stars of Gaia DR4 have it");
        }
        if let Graphics::Failed(e) = &haze.graphics {
            return Some(tf1("Your graphics card cannot draw it: {0}", e));
        }
        let (is_makeshift, is_missing_mode) = self
            .dr4
            .open
            .as_ref()
            .map_or((false, false), |open| {
                let Dr4Map::Chunks(index) = &open.index else { return (true, false) };
                // Without the files for them, views without dust use the usual ones, but not their haze.
                let makeshift = self.dr4.is_without_dust() && !index.dust_free && !self.bricks.has_old();
                let slot = &haze.slots[index.dust_free as usize];
                let missing = matches!(slot.files, Files::Missing)
                    && slot.checksum == checksum_of(&open.index)
                    && slot.distances == self.dr4.distances;
                (makeshift, missing)
            });
        if is_makeshift {
            because("There is no haze for these star files")
        } else if is_missing_mode {
            because(match self.dr4.distances {
                Dr4Distances::Parallax => "Not without the stars whose distance is from their spectrum",
                _ => "There is no haze for these star files",
            })
        } else if s.use_dist_cutoff || s.use_focus_cutoff || s.plx_err_limit_pct().is_some() {
            because("Not with limits that hide stars, because it is the light of all of them")
        } else {
            None
        }
    }

    /// The haze for an image of the night sky, as far as it is loaded.
    pub fn haze_image(&mut self, view: &View3D, image: &NightImage, want_cpu_copy: bool) -> Option<Arc<HazeImage>> {
        if self.settings.night_haze_quality <= 0.0 || self.no_haze_because().is_some() {
            return None;
        }
        let mut haze = self.haze.take()?;
        let made = haze.make(&Scene { view, image, state: self }, want_cpu_copy);
        self.haze = Some(haze);
        made
    }

    /// Whether the last image of the haze has all that it needs.
    pub fn is_haze_settled(&self) -> bool {
        self.haze.as_ref().is_some_and(|haze| haze.is_settled)
    }

    /// What has gone wrong while loading it, until it works again.
    pub fn haze_error(&self) -> Option<&str> {
        self.haze.as_ref()?.error.as_deref()
    }

    /// How long the graphics card takes for a frame.
    pub fn gpu_times(&self) -> GpuTimes {
        let haze = match self.haze.as_ref().map(|haze| &haze.graphics) {
            Some(Graphics::Ready(gpu)) => gpu.timers.as_ref().and_then(|t| t.times().recent.haze),
            _ => None,
        };
        GpuTimes { haze, stars: self.star_gpu.as_ref().and_then(|gpu| gpu.star_time()) }
    }

    /// What draws it, for checks.
    pub fn haze_device(&self) -> Option<&str> {
        match &self.haze.as_ref()?.graphics {
            Graphics::Ready(gpu) => Some(&gpu.name),
            _ => None,
        }
    }

    /// Latest active haze blocks read back from the GPU when `debug_haze_blocks` is enabled.
    pub fn haze_debug_snapshot(&self) -> Option<DebugHazeSnapshot> {
        let haze = self.haze.as_ref()?;
        let Files::Open(open) = &haze.slots[haze.shown].files else { return None };
        open.gpu.debug_snapshot()
    }

    /// `None` while there is no haze.
    pub fn haze_stats(&self) -> Option<HazeStats> {
        let haze = self.haze.as_ref()?;
        let Files::Open(open) = &haze.slots[haze.shown].files else { return None };
        let hazes = haze.slots.iter().filter_map(|slot| match &slot.files {
            Files::Open(open) => Some(open.gpu.bytes()),
            _ => None,
        });
        Some(HazeStats {
            bytes: [hazes.sum(), open.gpu.bytes_in_use()],
            downloaded: open.files.downloaded(),
            fits: open.gpu.quality_that_fits(self.settings.night_haze_quality),
        })
    }
}

fn checksum_of(index: &Dr4Map) -> u64 {
    match index.version() {
        Dr4Version::Chunks { checksum, .. } => checksum,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dr4_store::{abs_mag, bp_rp};
    use crate::gaia3d::{Star3D, LAYER_DR4};

    #[test]
    fn test_packed_stars_are_where_and_what_they_were() {
        let codes = [1u8, 65, 128, 255];
        let stars: Vec<Star3D> = (0..1_000)
            .map(|i| {
                let (ra, dec) = (100.0 + i as f64 * 0.01, 20.0 - (i % 37) as f64 * 0.01);
                Star3D::from_icrs(i, ra, dec, 500.0 + (i % 11) as f64, 0.02, 9.0, bp_rp(codes[i as usize % 4]), LAYER_DR4)
            })
            .map(|s| Star3D { abs_mag: abs_mag((s.catalog_id * 60) as u16) as f32, ..s })
            .collect();
        let (first, second) = stars.split_at(400);
        let bricks = [first, second].map(|stars| Arc::new(StarBrick::new(stars.to_vec())));
        let (header, data, order) = pack_stars(&bricks.iter().collect::<Vec<_>>());
        let mut order: Vec<u32> = bytemuck::pod_collect_to_vec(&order);
        order.sort_unstable();
        assert!(order.into_iter().eq(0..1_000));
        let words: Vec<[u32; 4]> = bytemuck::pod_collect_to_vec(&data);
        assert_eq!((header.stars, words.len()), (1_000, 1_000));
        for (star, w) in bricks.iter().flat_map(|b| &b.stars).zip(words) {
            for (i, v) in [star.x, star.y, star.z].into_iter().enumerate() {
                let there = header.corner[i] + (w[i] & 0xff_ffff) as f64 * header.step;
                assert!((there - v as f64).abs() < 1e-4, "{there} for {v}");
            }
            assert_eq!((w[0] >> 24) as u8, codes[star.catalog_id as usize % 4]);
            assert_eq!(w[3], star.catalog_id as u32 * 60);
        }
        // All at the same place.
        let same = Arc::new(StarBrick::new(vec![stars[0]; 3]));
        assert_eq!(pack_stars(&[&same]).0.stars, 3);
    }

    #[test]
    fn test_weights_of_the_enlarged_haze_add_up() {
        // Without a graphics card, this can only look at the numbers.
        for f in [0.0f32, 0.1, 0.5, 0.9] {
            let weights = spline(f);
            assert!((weights.iter().sum::<f32>() - 1.0).abs() < 1e-6, "{weights:?}");
            let middle: f32 = weights.iter().zip([-1.0, 0.0, 1.0, 2.0]).map(|(w, at)| w * at).sum();
            assert!((middle - f).abs() < 1e-6, "{weights:?} are around {middle} instead of {f}");
        }
    }
}
