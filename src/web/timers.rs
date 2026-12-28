//! How long the graphics card takes for each step of a frame, for tests (`?stats` in the address).

use std::sync::{Arc, Mutex};

/// Steps that are measured. The first three are those of [`crate::haze::gpu`].
pub const STEPS: [&str; 5] = ["haze_choose", "haze_blobs", "haze_add", "stars_choose", "stars_draw"];
const QUERIES: u32 = 2 * STEPS.len() as u32;
/// The times, then the counts of the haze.
const BYTES: u64 = 8 * QUERIES as u64 + 16;
const MAX_READBACKS: usize = 4;

/// Frames since the last reset.
#[derive(Default, Clone)]
pub struct Times {
    pub frames: u32,
    /// Sum for each step in ms.
    pub sums: [f64; STEPS.len()],
    /// Time from the start of the first step to the end of the last one.
    pub total: f64,
    pub worst: f64,
    /// Of the last frame: nodes looked at and blobs drawn.
    pub visited: u32,
    pub blobs: u32,
}

#[derive(Default)]
struct Shared {
    times: Times,
    free: Vec<wgpu::Buffer>,
    made: usize,
}

pub struct Timers {
    set: wgpu::QuerySet,
    resolved: wgpu::Buffer,
    device: wgpu::Device,
    /// Nanoseconds per tick.
    period: f32,
    shared: Arc<Mutex<Shared>>,
}

impl Timers {
    /// `None` if the graphics card cannot measure times.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Self> {
        device.features().contains(wgpu::Features::TIMESTAMP_QUERY).then(|| Self {
            set: device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("times"),
                ty: wgpu::QueryType::Timestamp,
                count: QUERIES,
            }),
            resolved: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("times"),
                size: 8 * QUERIES as u64,
                usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            device: device.clone(),
            period: queue.get_timestamp_period(),
            shared: Arc::default(),
        })
    }

    pub fn of(&self, step: u32) -> (&wgpu::QuerySet, u32, u32) {
        (&self.set, 2 * step, 2 * step + 1)
    }

    pub fn times(&self) -> Times {
        self.shared.lock().unwrap().times.clone()
    }

    pub fn reset(&self) {
        self.shared.lock().unwrap().times = Times::default();
    }

    /// Record the end of a frame in which all steps took place. `state` has the counts of the haze.
    pub fn finish(&self, encoder: &mut wgpu::CommandEncoder, state: &wgpu::Buffer) -> Option<wgpu::Buffer> {
        let mut shared = self.shared.lock().unwrap();
        let buffer = shared.free.pop().or_else(|| {
            let more = shared.made < MAX_READBACKS;
            shared.made += more as usize;
            let usage = wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST;
            let descriptor = wgpu::BufferDescriptor { label: None, size: BYTES, usage, mapped_at_creation: false };
            more.then(|| self.device.create_buffer(&descriptor))
        })?;
        encoder.resolve_query_set(&self.set, 0..QUERIES, &self.resolved, 0);
        encoder.copy_buffer_to_buffer(&self.resolved, 0, &buffer, 0, 8 * QUERIES as u64);
        encoder.copy_buffer_to_buffer(state, 0, &buffer, 8 * QUERIES as u64, 16);
        Some(buffer)
    }

    /// Read what [`Self::finish`] returned, after it was submitted.
    pub fn read(&self, buffer: Option<wgpu::Buffer>) {
        let Some(buffer) = buffer else { return };
        let (shared, mapped, ms) = (self.shared.clone(), buffer.clone(), self.period as f64 * 1e-6);
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |outcome| {
            let mut shared = shared.lock().unwrap();
            if outcome.is_err() {
                shared.made -= 1;
                return;
            }
            let data = mapped.slice(..).get_mapped_range().to_vec();
            mapped.unmap();
            shared.free.push(mapped);
            let ticks: Vec<u64> =
                data[..8 * QUERIES as usize].chunks_exact(8).map(|b| u64::from_le_bytes(b.try_into().unwrap())).collect();
            let count = |i: usize| {
                let at = 8 * QUERIES as usize + 4 * i;
                u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
            };
            let times = &mut shared.times;
            times.frames += 1;
            for (sum, t) in times.sums.iter_mut().zip(ticks.chunks_exact(2)) {
                *sum += t[1].saturating_sub(t[0]) as f64 * ms;
            }
            let total = ticks.iter().max().unwrap() - ticks.iter().min().unwrap();
            times.total += total as f64 * ms;
            times.worst = times.worst.max(total as f64 * ms);
            (times.visited, times.blobs) = (count(0), count(3));
        });
    }
}
