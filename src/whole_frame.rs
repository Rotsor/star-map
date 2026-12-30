//! How long whole frames take: from their start until the graphics card has finished the picture. That includes the
//! panels, what is sent to the graphics card, and its own work.
//!
//! The time from one frame to the next says more about how smooth motion is, because the processor already works on the
//! next frame while the graphics card is busy. But it says nothing about a frame with a pause after it.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// Some time in milliseconds that only grows.
fn clock_ms() -> f64 {
    #[cfg(target_arch = "wasm32")]
    return js_sys::Date::now();
    #[cfg(not(target_arch = "wasm32"))]
    {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64() * 1e3
    }
}

/// Numbers of frames, with their start and end.
type Done = Arc<Mutex<Vec<(u64, f64, f64)>>>;

/// How long a finished frame took, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Whole {
    pub ms: f32,
    /// How much of that earlier frames were not finished yet. Browsers can have up to three waiting for the screen, also
    /// if each one is done quickly: it took 4, 17, 35 or 49 ms for the same view (measured on 2026-12-30).
    pub waited_ms: f32,
    /// Whether there was a pause after it.
    pub is_alone: bool,
}

pub struct WholeFrames {
    frame: u64,
    start_ms: f64,
    done: Done,
    /// When the last finished frame was.
    last_end_ms: f64,
    /// The latest frames with a pause after them.
    alone: VecDeque<u64>,
    #[cfg(not(target_arch = "wasm32"))]
    queue: wgpu::Queue,
    /// Wakes the thread that asks the graphics driver for news.
    #[cfg(not(target_arch = "wasm32"))]
    watch: std::sync::mpsc::Sender<std::sync::mpsc::Receiver<()>>,
    #[cfg(target_arch = "wasm32")]
    marks: Marks,
}

impl WholeFrames {
    /// Call this at the start of a frame.
    pub fn begin(&mut self) {
        (self.frame, self.start_ms) = (self.frame + 1, clock_ms());
    }

    /// Nothing asks for a frame after the last one that began.
    pub fn is_alone(&mut self) {
        self.alone.push_back(self.frame);
        if self.alone.len() > 8 {
            self.alone.pop_front();
        }
    }

    /// Frames that were finished since the last call.
    pub fn take(&mut self) -> Vec<Whole> {
        let done = std::mem::take(&mut *self.done.lock().unwrap());
        let whole = |(frame, start, end): (u64, f64, f64)| {
            let waited = (self.last_end_ms.min(end) - start).max(0.0);
            self.last_end_ms = end;
            Whole { ms: (end - start) as f32, waited_ms: waited as f32, is_alone: self.alone.contains(&frame) }
        };
        done.into_iter().map(whole).collect()
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl WholeFrames {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        use std::sync::mpsc::{channel, Receiver, TryRecvError};
        let (watch, frames) = channel::<Receiver<()>>();
        let device = device.clone();
        // It ends with the sender. The driver only tells when somebody asks. Waiting inside of the driver would keep
        // the next frame from being sent.
        std::thread::spawn(move || {
            for frame in frames {
                while frame.try_recv() == Err(TryRecvError::Empty) {
                    device.poll(wgpu::Maintain::Poll);
                    std::thread::sleep(std::time::Duration::from_micros(500));
                }
            }
        });
        Self { frame: 0, start_ms: clock_ms(), done: Done::default(), last_end_ms: 0.0, alone: VecDeque::new(), queue: queue.clone(), watch }
    }

    /// Call this soon after the last frame that began was sent to the graphics card.
    pub fn sent(&self) {
        let (frame, start, done) = (self.frame, self.start_ms, self.done.clone());
        let (tell, is_done) = std::sync::mpsc::channel();
        self.queue.on_submitted_work_done(move || {
            done.lock().unwrap().push((frame, start, clock_ms()));
            let _ = tell.send(());
        });
        let _ = self.watch.send(is_done);
    }
}

/// Buffers that the graphics card fills after a frame. wgpu cannot ask browsers whether it is done.
#[cfg(target_arch = "wasm32")]
#[derive(Clone)]
struct Marks {
    device: wgpu::Device,
    queue: wgpu::Queue,
    free: Arc<Mutex<Vec<wgpu::Buffer>>>,
}

#[cfg(target_arch = "wasm32")]
impl WholeFrames {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let make = |_| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("frame is done"),
                size: 4,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            })
        };
        let marks = Marks { device: device.clone(), queue: queue.clone(), free: Arc::new(Mutex::new((0..4).map(make).collect())) };
        Self { frame: 0, start_ms: clock_ms(), done: Done::default(), last_end_ms: 0.0, alone: VecDeque::new(), marks }
    }

    /// Call this anywhere in the frame that began. The browser goes on with this once the frame is sent.
    pub fn sent(&self) {
        let (frame, start, done, marks) = (self.frame, self.start_ms, self.done.clone(), self.marks.clone());
        wasm_bindgen_futures::spawn_local(async move {
            let Some(mark) = marks.free.lock().unwrap().pop() else { return };
            let mut encoder = marks.device.create_command_encoder(&Default::default());
            encoder.clear_buffer(&mark, 0, None);
            marks.queue.submit([encoder.finish()]);
            let again = mark.clone();
            mark.slice(..).map_async(wgpu::MapMode::Read, move |result| {
                if result.is_ok() {
                    done.lock().unwrap().push((frame, start, clock_ms()));
                    again.unmap();
                    marks.free.lock().unwrap().push(again);
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn test_the_work_of_the_graphics_card_counts() {
        let options = wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default() };
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor { backends: wgpu::Backends::PRIMARY, ..Default::default() });
        let Some(adapter) = pollster::block_on(instance.request_adapter(&options)) else {
            return eprintln!("no graphics card");
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default(), None)).unwrap();
        let shader = "@group(0) @binding(0) var<storage, read_write> sum: array<u32>;
            @compute @workgroup_size(64) fn main(@builtin(global_invocation_id) id: vec3u) {
                var x = id.x + sum[id.x % 64u];
                for (var i = 0u; i < 20000u; i++) { x = x * 1664525u + 1013904223u + (x >> 7u); }
                sum[id.x % 64u] = x;
            }";
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(shader.into()) });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None, layout: None, module: &module, entry_point: None, compilation_options: Default::default(), cache: None,
        });
        let buffer = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 256, usage: wgpu::BufferUsages::STORAGE, mapped_at_creation: false });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None, layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() }],
        });
        let work = |times: u32| {
            for _ in 0..times {
                let mut encoder = device.create_command_encoder(&Default::default());
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &group, &[]);
                pass.dispatch_workgroups(4000, 1, 1);
                drop(pass);
                queue.submit([encoder.finish()]);
            }
        };
        // As many times as take about 60 ms on this one.
        work(1);
        device.poll(wgpu::Maintain::Wait);
        let start = Instant::now();
        work(4);
        device.poll(wgpu::Maintain::Wait);
        let times = (4.0 * 0.06 / start.elapsed().as_secs_f64()).ceil().clamp(1.0, 400.0) as u32;

        let mut frames = WholeFrames::new(&device, &queue);
        let mut run = |times: u32, is_alone: bool| {
            frames.begin();
            let start = Instant::now();
            work(times);
            let sending = start.elapsed().as_secs_f32() * 1e3;
            frames.sent();
            if is_alone {
                frames.is_alone();
            }
            device.poll(wgpu::Maintain::Wait);
            let until_done = start.elapsed().as_secs_f32() * 1e3;
            loop {
                std::thread::sleep(Duration::from_millis(1));
                if let [Whole { ms, waited_ms, is_alone: alone }] = frames.take()[..] {
                    assert_eq!((alone, waited_ms), (is_alone, 0.0));
                    break (ms, sending, until_done);
                }
                assert!(start.elapsed().as_secs() < 10, "the graphics card is never done");
            }
        };
        run(0, false);
        // Other tests can use the graphics card too, so how long this takes is not known.
        let (ms, sending, until_done) = run(times, true);
        println!("{times} times: {ms} ms, done after {until_done} ms, {sending} ms to send");
        // One that starts while the first two are not finished.
        frames.done.lock().unwrap().extend([(7, 1e9, 1e9 + 20.0), (8, 1e9 + 5.0, 1e9 + 40.0), (9, 1e9 + 100.0, 1e9 + 130.0)]);
        let waits: Vec<_> = frames.take().iter().map(|w| (w.ms, w.waited_ms)).collect();
        assert_eq!(waits, [(20.0, 0.0), (35.0, 15.0), (30.0, 0.0)]);
        assert!(ms >= sending && (ms - until_done).abs() < 5.0 + 0.2 * until_done, "{ms} {sending} {until_done}");
    }
}
