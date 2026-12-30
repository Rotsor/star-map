//! How long the graphics card takes for each step of a frame. The panel shows it, and [`crate::strain`] uses it to find
//! out what makes the map slow. Tests get the details, with `?stats` in the address.

use crate::strain::GpuTimes;
use std::ops::Range;
use std::sync::{Arc, Mutex};

/// Steps that are measured. The first three are those of [`crate::haze::gpu`].
pub const STEPS: [&str; 5] = ["haze_choose", "haze_blobs", "haze_add", "stars_choose", "stars_draw"];
/// Those of the haze, and those of the stars.
pub const HAZE: Range<u32> = 0..3;
pub const STARS: Range<u32> = 3..5;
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
    /// About the last ten frames. Never reset.
    pub recent: GpuTimes,
}

/// What [`Timers::finish`] has recorded: a buffer with the times of these steps.
pub struct Recorded {
    buffer: wgpu::Buffer,
    steps: Range<u32>,
    has_counts: bool,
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
        let times = &mut self.shared.lock().unwrap().times;
        *times = Times { recent: times.recent, ..Default::default() };
    }

    /// Record the end of a frame in which these steps took place. Others must not be in there, because some drivers
    /// would wait for their times forever. `state` has the counts of the haze.
    pub fn finish(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        steps: Range<u32>,
        state: Option<&wgpu::Buffer>,
    ) -> Option<Recorded> {
        let mut shared = self.shared.lock().unwrap();
        let buffer = shared.free.pop().or_else(|| {
            let more = shared.made < MAX_READBACKS;
            shared.made += more as usize;
            let usage = wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST;
            let descriptor = wgpu::BufferDescriptor { label: None, size: BYTES, usage, mapped_at_creation: false };
            more.then(|| self.device.create_buffer(&descriptor))
        })?;
        let queries = 2 * steps.start..2 * steps.end;
        let bytes = 8 * queries.len() as u64;
        encoder.resolve_query_set(&self.set, queries, &self.resolved, 0);
        encoder.copy_buffer_to_buffer(&self.resolved, 0, &buffer, 0, bytes);
        if let Some(state) = state {
            encoder.copy_buffer_to_buffer(state, 0, &buffer, 8 * QUERIES as u64, 16);
        }
        Some(Recorded { buffer, steps, has_counts: state.is_some() })
    }

    /// Read what [`Self::finish`] returned, after it was submitted.
    pub fn read(&self, recorded: Option<Recorded>) {
        let Some(Recorded { buffer, steps, has_counts }) = recorded else { return };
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
                data[..16 * steps.len()].chunks_exact(8).map(|b| u64::from_le_bytes(b.try_into().unwrap())).collect();
            let count = |i: usize| {
                let at = 8 * QUERIES as usize + 4 * i;
                u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
            };
            let times = &mut shared.times;
            times.frames += 1;
            let mut of_kinds = [0.0; 2];
            for (step, t) in steps.clone().zip(ticks.chunks_exact(2)) {
                let time = t[1].saturating_sub(t[0]) as f64 * ms;
                times.sums[step as usize] += time;
                of_kinds[STARS.contains(&step) as usize] += time as f32;
            }
            let recent = &mut times.recent;
            for (kind, to, time) in [(HAZE, &mut recent.haze, of_kinds[0]), (STARS, &mut recent.stars, of_kinds[1])] {
                if steps.contains(&kind.start) {
                    *to = Some(to.map_or(time, |before| before + 0.1 * (time - before)));
                }
            }
            let total = ticks.iter().max().unwrap() - ticks.iter().min().unwrap();
            times.total += total as f64 * ms;
            times.worst = times.worst.max(total as f64 * ms);
            if has_counts {
                (times.visited, times.blobs) = (count(0), count(3));
            }
        });
    }
}
