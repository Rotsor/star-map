//! What shaders need of single stars, in the web version and for the haze of the desktop app: the stars in video memory,
//! and the camera and settings of a frame.

use crate::dr4_store::bp_rp;
use crate::gaia3d::bp_rp_to_rgb;
use crate::night_sky::{DOT_PEAK, FULL_COLOR_LUM};
use crate::wcs::Vec3;
use crate::web::decode::{BrickHeader, GPU_STAR, ORDER};
use bytemuck::{Pod, Zeroable};
use std::collections::BTreeMap;

/// Stars in one chunk, `CHUNK` in `stars.wgsl`.
pub const CHUNK: u32 = 256;

/// `Frame` in `stars.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct Frame {
    pub right: [f32; 3],
    pub focal_px: f32,
    pub up: [f32; 3],
    pub px_per_point: f32,
    pub forward: [f32; 3],
    /// Filled in by what draws it, like the number of bricks.
    pub num_chunks: u32,
    pub center_px: [f32; 2],
    pub target_px: [f32; 2],
    pub bounds: [f32; 4],
    pub glow_bounds: [f32; 4],
    pub focus: [f32; 4],
    pub dist_range: [f32; 2],
    pub max_plx_rel_err_pct: f32,
    pub max_kind: u32,
    pub jitter_scale: f32,
    pub jitter_seed: u32,
    /// `Gaia3DSettings::night_fade_steepness`
    pub fade_steepness: f32,
    pub mode: u32,
    pub pointer_px: [f32; 2],
    pub num_bricks: u32,
    pub bar_sigma: f32,
    pub mag_limit: f32,
    pub brightness: f32,
    pub star_size: f32,
    pub bright_lum: f32,
    pub faintest_mag: f32,
    pub flux_one_mag: f32,
    pub exposure_ev: f32,
    pub invisible: f32,
    pub glow_mag: f32,
    pub halo_peak: f32,
    pub halo_scale_px: f32,
    pub max_halo_px: f32,
    pub eye_max: f32,
    pub hidden_radius2: f32,
    pub spike_scale_px: f32,
    pub max_spike_px: f32,
    pub num_spikes: u32,
    pub has_eye: u32,
    pub dot_reach: u32,
    pub star_colors: u32,
    pub spikes: [[f32; 4]; 4],
    // Previous camera for analytic line-segment motion blur (`motion_shutter == 0` disables).
    pub prev_right: [f32; 3],
    pub prev_focal_px: f32,
    pub prev_up: [f32; 3],
    pub motion_shutter: f32,
    pub prev_forward: [f32; 3],
    pub sigma_eff: f32,
    pub eye_delta: [f32; 3],
    pub _pad_motion: f32,
    pub prev_center_px: [f32; 2],
    pub _pad_motion2: [f32; 2],
}

/// `Brick` in `stars.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct GpuBrick {
    pub from_eye: [f32; 3],
    pub step: f32,
    pub from_sun: [f32; 3],
    pub err_step: f32,
    pub first_star: u32,
    pub num_stars: u32,
    /// Filled in by what draws it.
    pub first_chunk: u32,
    pub flags: u32,
}

pub const FADES_LATE: u32 = 1;
pub const HAS_ERRORS: u32 = 4;

/// An image on the graphics card that can be destroyed.
pub struct Image {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
}

impl Image {
    pub fn new(texture: wgpu::Texture) -> Self {
        let view = texture.create_view(&Default::default());
        Self { texture, view }
    }
}

impl std::ops::Deref for Image {
    type Target = wgpu::TextureView;

    fn deref(&self) -> &wgpu::TextureView {
        &self.view
    }
}

/// What has been replaced, but may still be needed for the frame that is being drawn.
pub enum Old {
    Image(Image),
    Buffer(wgpu::Buffer),
}

/// What all shaders that look at stars begin with.
pub fn stars_shader() -> String {
    format!(
        "const FULL_COLOR_LUM = {FULL_COLOR_LUM:?};\nconst DOT_PEAK = {DOT_PEAK:?};\n{}",
        include_str!("../web/stars.wgsl")
    )
}

pub fn make_buffer(device: &wgpu::Device, size: u64, usage: wgpu::BufferUsages) -> wgpu::Buffer {
    let descriptor = wgpu::BufferDescriptor { label: None, size, usage, mapped_at_creation: false };
    device.create_buffer(&descriptor)
}

/// Free parts of the star buffer as `start -> length`. Neighboring parts are always merged.
#[derive(Default)]
struct FreeSpans(BTreeMap<u32, u32>);

impl FreeSpans {
    fn take(&mut self, len: u32) -> Option<u32> {
        let (&start, &available) = self.0.iter().find(|(_, &available)| available >= len)?;
        self.0.remove(&start);
        if available > len {
            self.0.insert(start + len, available - len);
        }
        Some(start)
    }

    fn give_back(&mut self, mut start: u32, mut len: u32) {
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

/// Stars in video memory.
pub struct StarStore {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pub stars: wgpu::Buffer,
    /// See [`crate::web::decode::space_order`].
    pub order: wgpu::Buffer,
    /// Stars that fit now, and at most.
    capacity: u32,
    max_stars: u32,
    free: FreeSpans,
}

impl StarStore {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, max_stars: u32) -> Self {
        use wgpu::BufferUsages as U;
        let limits = device.limits();
        let fits = (limits.max_storage_buffer_binding_size as u64).min(limits.max_buffer_size);
        let max_stars = max_stars.min((fits / GPU_STAR as u64) as u32);
        let capacity = (1u32 << 20).min(max_stars);
        let buffer = |bytes| make_buffer(device, capacity as u64 * bytes as u64, U::STORAGE | U::COPY_DST | U::COPY_SRC);
        Self {
            stars: buffer(GPU_STAR),
            order: buffer(ORDER),
            capacity,
            max_stars,
            free: FreeSpans(BTreeMap::from([(0, capacity)])),
            device: device.clone(),
            queue: queue.clone(),
        }
    }

    pub fn max_stars(&self) -> usize {
        self.max_stars as usize
    }

    /// Video memory in bytes.
    pub fn bytes(&self) -> u64 {
        self.capacity as u64 * (GPU_STAR + ORDER) as u64
    }

    /// Put stars into video memory. Returns where they are, or `None` if there is no room. Beyond `enough` stars,
    /// room is only added if `may_grow`. `order` is empty for stars that no blob has. If there are new buffers now, the
    /// ones before go to `old`.
    pub fn upload(&mut self, data: &[u8], order: &[u8], enough: u32, may_grow: bool, old: &mut Vec<Old>) -> Option<u32> {
        let len = (data.len() / GPU_STAR) as u32;
        if len == 0 {
            return Some(0);
        }
        let start = loop {
            match self.free.take(len) {
                Some(start) => break start,
                None if self.capacity == self.max_stars => return None,
                None if self.capacity >= enough && !may_grow => return None,
                None => self.grow(len, old),
            }
        };
        self.queue.write_buffer(&self.stars, start as u64 * GPU_STAR as u64, data);
        self.queue.write_buffer(&self.order, start as u64 * ORDER as u64, order);
        Some(start)
    }

    fn grow(&mut self, by: u32, old: &mut Vec<Old>) {
        let capacity = self.capacity.saturating_mul(2).max(self.capacity + by).min(self.max_stars);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        for (buffer, bytes) in [(&mut self.stars, GPU_STAR), (&mut self.order, ORDER)] {
            let larger = make_buffer(&self.device, capacity as u64 * bytes as u64, buffer.usage());
            encoder.copy_buffer_to_buffer(buffer, 0, &larger, 0, buffer.size());
            old.push(Old::Buffer(std::mem::replace(buffer, larger)));
        }
        self.queue.submit([encoder.finish()]);
        self.free.give_back(self.capacity, capacity - self.capacity);
        self.capacity = capacity;
    }

    pub fn release(&mut self, start: u32, stars: usize) {
        if stars > 0 {
            self.free.give_back(start, stars as u32);
        }
    }
}

impl GpuBrick {
    /// The first stars of a brick that begins at `first_star` in video memory.
    pub fn new(h: &BrickHeader, eye: Vec3, first_star: u32, num_stars: usize, fades_late: bool) -> Self {
        let [x, y, z] = h.corner;
        Self {
            from_eye: [x - eye.x, y - eye.y, z - eye.z].map(|v| v as f32),
            step: h.step as f32,
            from_sun: [x, y, z].map(|v| v as f32),
            err_step: h.err_step,
            first_star,
            num_stars: num_stars as u32,
            first_chunk: 0,
            flags: if fades_late { FADES_LATE } else { 0 } | if h.has_errors { HAS_ERRORS } else { 0 },
        }
    }
}

/// Colors for all codes of `BP - RP`.
pub fn palette() -> [[u8; 4]; 256] {
    std::array::from_fn(|code| {
        let [r, g, b] = bp_rp_to_rgb(bp_rp(code as u8));
        [r, g, b, 255]
    })
}
