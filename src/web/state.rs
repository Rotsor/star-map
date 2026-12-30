//! Which stars to load for the current view, and everything that the page remembers.

use super::decode::{mark_replaced, BrickHeader, ChunksJob, HazeJob, Identity, IdentifyJob, GPU_STAR, ORDER};
use super::gpu::{StarGpu, MODE_COUNT};
use super::loader::{Failure, FileError, Loader, Output, Part};
use super::ticks::Ticks;
use super::view::{passes_cutoffs, Frames, PickedStar};
use crate::constellations::{all_constellations, Constellation};
use crate::controls::Controls;
use crate::dr4_chunks::{ChunkIndex, SETS};
use crate::dr4_packed::Manifest;
use crate::dr4_store::{Dr4Cube, Dr4Distances, Dr4Version};
use crate::gaia3d::{
    all_3d_landmarks, view_penalty, CacheBackend3D, Camera3D, Camera3DAnimation, ErrorBarMode,
    Gaia3DFrameStats, Gaia3DSettings, Landmark3D, Star3D, View3D, NEARBY_EXTRA_MAG, SPRITE_PAD,
};
use crate::haze::gpu::{HazeGpu, HazeHeader, NextPieces, BOTH_FIT};
use crate::haze::pieces::Request;
use crate::star_names;
use crate::wcs::Vec3;
use anyhow::{ensure, Result};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Most neighboring chunks to load with one job, about 1.4 MB, and most pages of the index.
const MAX_CHUNKS: usize = 64;
/// A job goes on with chunks from elsewhere until it has this many. Most have few neighbors that are needed
/// as well, and waiting for one request after the other takes longer than the downloads.
const ENOUGH_CHUNKS: usize = 24;
const MAX_PAGES: usize = 32;
const RETRY_S: f64 = 2.0;
const MAX_RETRY_S: f64 = 60.0;
/// How long the stars of the other files may stay after a switch.
const MAX_SWITCH_S: f64 = 3.0;
/// How long the pointer has to rest on a star before its number is looked up.
const HOVER_S: f64 = 0.12;
/// About how many bytes of stars and haze to move to the graphics card per frame. More would make moving the
/// camera less smooth.
const UPLOAD_BYTES: usize = 6 << 20;
/// Stars to keep, whether or not the view needs them. Room for more is only made for those that it needs,
/// because moving hundreds of megabytes to a larger buffer stops everything for a moment.
const KEPT_STARS: u32 = 1 << 23;
/// What the haze needs first, see [`crate::haze`]. The map works without it.
/// The second one is for views without dust.
const HAZE_FILES: [&str; 2] = ["dust/haze.json", "nodust/haze.json"];
/// Pages of the haze to load pieces of with one job, about 6 KB each, and jobs at the same time, with and without
/// stars to load.
const HAZE_PAGES: usize = 64;
const HAZE_JOBS: [usize; 2] = [2, 8];
/// More jobs for pieces of pages that were downloaded before.
const HELD_JOBS: usize = 6;
/// What the page needs first. `web/index.html` knows where they are.
const FIRST_FILES: [&str; 2] = ["dust/manifest.json", "dust/root.bin"];
/// The first two of the files for views without dust.
const DUST_FREE_FILES: [&str; 2] = ["nodust/manifest.json", "nodust/root.bin"];

/// Stars in video memory that belong together.
pub struct Brick {
    pub header: BrickHeader,
    /// Number of its first star there.
    pub start: u32,
    /// The stars of `src/bright_stars.rs`.
    pub is_bright: bool,
    /// Frame in which it was needed last.
    last_needed: u64,
}

/// Gaia DR4 and what is known about it.
pub struct Dr4State {
    /// The files in use.
    pub open: Option<ChunkIndex>,
    /// The others of the usual files and those for views without dust, once they were needed.
    other: Option<ChunkIndex>,
    pub distances: Dr4Distances,
    /// What the user chose. The files for it may still have to be opened.
    wants_no_dust: bool,
    without_dust: bool,
    dust_free: DustFree,
    is_paused: bool,
    /// Visible chunks whose stars are not loaded yet, and whether they are on their way.
    pub unloaded_visible: Vec<(Dr4Cube, bool)>,
    error: Option<String>,
}

/// The stars of the other files stay until as many of the new ones are there, so that the sky does not go dark.
struct Switch {
    stars: usize,
    until: Option<f64>,
}

/// The files for views without dust.
#[derive(Clone, Copy, PartialEq)]
enum DustFree {
    NotAskedFor,
    /// This many files are on their way.
    Opening { left: usize, failed: bool },
    Open,
    /// The usual files have to do, which takes longer.
    Missing,
}

impl Dr4State {
    /// The index that a chunk or page belongs to.
    fn index_of(&mut self, dust_free: bool) -> Option<&mut ChunkIndex> {
        self.open.iter_mut().chain(&mut self.other).find(|index| index.dust_free == dust_free)
    }

    /// Whether the files for views without dust have to be opened first.
    fn needs_dust_free(&self) -> bool {
        self.open.is_some()
            && self.wants_no_dust
            && matches!(self.dust_free, DustFree::NotAskedFor | DustFree::Opening { .. })
    }

    /// What to show until the map is there.
    /// The desktop app also reads files that do not.
    pub fn knows_dust(&self) -> bool {
        true
    }

    pub fn wants_no_dust(&self) -> bool {
        self.wants_no_dust
    }

    /// Whether stars are shown as they would look without the dust in front of them. This follows
    /// [`Self::wants_no_dust`] when the files for it are open.
    pub fn is_without_dust(&self) -> bool {
        self.without_dust
    }

    pub fn opening_text(&self) -> Option<String> {
        use crate::i18n::t;
        if self.needs_dust_free() && self.error.is_none() {
            let text = if self.is_paused {
                t("Downloads are paused, so the dust cannot be removed yet")
            } else {
                t("Opening the stars without dust...")
            };
            return Some(text.to_string());
        }
        let is_opening = self.open.is_none() && self.error.is_none();
        is_opening.then(|| t("Opening Gaia DR4...").to_string())
    }

    /// What is wrong with the server, if anything.
    pub fn problem(&self) -> Option<String> {
        self.error.clone()
    }
}

/// What is known about the haze of some chunk files.
enum HazeFile {
    Unknown,
    Missing,
    Known(HazeHeader),
}

enum Job {
    Chunks { cubes: Vec<Dr4Cube>, canceled: bool },
    /// Pages of the index.
    Pages { dust_free: bool, pages: Vec<usize> },
    Identify(StarKey),
    /// Sizes of all pages of the haze. As above, there is one for each kind of files.
    HazeIndex { dust_free: bool },
    /// `is_held` if nothing has to be downloaded.
    Haze { dust_free: bool, pages: Vec<(u32, Vec<Request>)>, is_held: bool },
}

/// Position of a star, which tells it from all others.
pub type StarKey = [u32; 3];

pub fn star_key(star: &Star3D) -> StarKey {
    [star.x, star.y, star.z].map(f32::to_bits)
}

/// Everything that decides what to load. While it stays the same, nothing has to be done.
#[derive(Clone, Copy, PartialEq)]
struct Signature {
    epoch: u64,
    online: bool,
    camera: [f64; 7],
    viewport: egui::Vec2,
    limits: (f64, f64),
    dist_cutoff: Option<(f32, f32)>,
    focus_radius: Option<f32>,
    needs_errors: bool,
    /// 0 without haze.
    haze_quality: f32,
}

/// What [`Gaia3DState::count_stars_in_cutoff`] depends on.
#[derive(Clone, Copy, PartialEq)]
struct CountSignature {
    epoch: u64,
    max_plx_rel_err_pct: f32,
    dist_cutoff: Option<(f32, f32)>,
    focus: Option<(f32, [f64; 3])>,
}

#[derive(Default)]
struct Count {
    counted: Option<CountSignature>,
    is_running: bool,
    stars: usize,
}

/// Cadence gate for `fps_limit` on the web.
///
/// Browser pointer/wheel events and async GPU readbacks wake `eframe` at 60–240 Hz, so
/// `request_repaint_after` alone cannot cap the framerate. This gate holds the displayed 3D camera
/// and cached GPU texture between `1 / fps_limit` ticks while letting input accumulate smoothly,
/// so both motion-blur streak lengths and `measured_fps` reflect the chosen FPS cap.
#[derive(Default)]
pub(super) struct FrameGate {
    pub(super) holding: bool,
    pub(super) disabled: bool,
    displayed: Option<Camera3D>,
    last_rect: Option<egui::Rect>,
    last_realistic: Option<bool>,
    last_fps_limit: f32,
    next_due: f64,
    last_advance: Option<f64>,
}

pub struct Gaia3DState {
    pub dr4: Dr4State,
    pub cache_backend: CacheBackend3D,
    pub camera: Camera3D,
    pub animation: Option<Camera3DAnimation>,
    pub settings: Gaia3DSettings,
    pub landmarks: Vec<Landmark3D>,
    pub constellations: Vec<Constellation>,
    pub selected_landmark: Option<usize>,
    pub visit: Option<crate::visits::Visit>,
    pub selected_star: Option<Star3D>,
    pub search: crate::star_search::Search,
    /// Which of [`star_names::FILES`] were asked for.
    asked_for_names: [bool; 2],
    pub controls: Controls,
    pub loading_keys: HashSet<String>,
    pub offline_mode: bool,
    pub last_stats: Gaia3DFrameStats,
    /// Camera view from the previous rendered frame, for analytic line motion blur.
    pub prev_view: Option<View3D>,
    /// Adaptive frame-time guard so motion blur scales down or skips on slow GPUs / stalls.
    pub motion_blur_throttle: crate::night_sky::MotionBlurThrottle,
    /// Smoothed measured frames per second (updated by the app loop).
    pub measured_fps: f32,
    /// Rolling 1-second frame timing stats.
    pub frame_perf: crate::gaia3d::FramePerf,
    pub strain: crate::strain::Strain,
    pub(super) frame_gate: FrameGate,
    pub(super) ticks: Ticks,
    pub(crate) star_sprite: Option<egui::TextureHandle>,

    ctx: egui::Context,
    pub(super) gpu: StarGpu,
    pub(super) frames: Frames,
    loader: Loader,
    jobs: HashMap<u32, Job>,
    /// The stars of `src/bright_stars.rs`: as they look, and without dust.
    bright_bricks: [Option<Brick>; 2],
    pub(super) chunks: BTreeMap<Dr4Cube, Brick>,
    /// Whether the chunks that are drawn are those of the files for views without dust.
    pub(super) shows_dust_free: bool,
    switch: Option<Switch>,
    /// Loaded stars of the chunks that the view needs.
    stars_in_view: usize,
    /// Chunks that are being loaded.
    in_flight: HashSet<Dr4Cube>,
    /// Chunks for this view that are not loaded or lack parallax errors, most important first.
    missing: Vec<Dr4Cube>,
    /// The same for pages of the index, which say what chunks there are.
    missing_pages: Vec<usize>,
    /// With whether they are of the files for views without dust.
    pages_in_flight: HashSet<(bool, usize)>,
    /// How often loading a chunk failed. These go last, so that one that is damaged does not stop the rest.
    failures: HashMap<Dr4Cube, u32>,
    /// Chunks and pages that need a download while downloads are paused.
    not_kept: HashSet<Dr4Cube>,
    pages_not_kept: HashSet<(bool, usize)>,
    retry_at: f64,
    retry_delay: f64,
    /// Those of [`FIRST_FILES`] and [`DUST_FREE_FILES`] that have arrived.
    first_files: HashMap<&'static str, Vec<u8>>,
    /// Whether there are more stars in view than the graphics card can keep.
    pub(super) is_full: bool,
    /// Share of the video memory for stars that a view may need.
    usable: f64,
    frame: u64,
    /// Bumped whenever loaded stars or running jobs change.
    pub(super) epoch: u64,
    signature: Option<Signature>,
    count: Count,
    pub(super) identities: HashMap<StarKey, Option<Identity>>,
    /// The star under the pointer and since when it is there.
    pub(super) hovered: Option<(PickedStar, f64)>,
    selected: Option<PickedStar>,
    /// Bytes from the server so far.
    pub downloaded: u64,
    /// As in [`HAZE_FILES`].
    haze_files: [HazeFile; 2],
    /// Whether all stars of a view have been there once. The haze waits for that.
    had_all_stars: bool,
    shown_haze_quality: f32,
    /// Frame of the last plan.
    planned: u64,
    /// Chunks that frames before this one needed last, and when. The oldest is at the end.
    unneeded: (u64, Vec<(u64, Dr4Cube)>),
}

impl Gaia3DState {
    pub fn new(ctx: egui::Context, gpu: StarGpu) -> Self {
        let mut state = Self {
            dr4: Dr4State {
                open: None,
                other: None,
                // The same choice as in the desktop app.
                distances: Dr4Distances::Spectrum,
                wants_no_dust: false,
                without_dust: false,
                dust_free: DustFree::NotAskedFor,
                is_paused: false,
                unloaded_visible: Vec::new(),
                error: None,
            },
            cache_backend: CacheBackend3D::Dr4,
            camera: Camera3D::default(),
            animation: None,
            settings: Gaia3DSettings::default(),
            landmarks: all_3d_landmarks(),
            constellations: all_constellations(),
            selected_landmark: None,
            visit: None,
            selected_star: None,
            search: Default::default(),
            asked_for_names: [false; 2],
            controls: Controls::default(),
            loading_keys: HashSet::new(),
            offline_mode: false,
            last_stats: Gaia3DFrameStats::default(),
            prev_view: None,
            motion_blur_throttle: crate::night_sky::MotionBlurThrottle::default(),
            measured_fps: 0.0,
            frame_perf: crate::gaia3d::FramePerf::default(),
            strain: Default::default(),
            frame_gate: FrameGate::default(),
            ticks: Ticks::listen(),
            star_sprite: None,
            gpu,
            frames: Frames::default(),
            loader: Loader::new(ctx.clone()),
            jobs: HashMap::new(),
            bright_bricks: [None, None],
            chunks: BTreeMap::new(),
            shows_dust_free: false,
            switch: None,
            stars_in_view: 0,
            in_flight: HashSet::new(),
            missing: Vec::new(),
            missing_pages: Vec::new(),
            pages_in_flight: HashSet::new(),
            failures: HashMap::new(),
            not_kept: HashSet::new(),
            pages_not_kept: HashSet::new(),
            retry_at: 0.0,
            retry_delay: RETRY_S,
            first_files: HashMap::new(),
            is_full: false,
            usable: 0.9,
            frame: 0,
            epoch: 0,
            signature: None,
            count: Count::default(),
            identities: HashMap::new(),
            hovered: None,
            selected: None,
            downloaded: 0,
            haze_files: [HazeFile::Unknown, HazeFile::Unknown],
            had_all_stars: false,
            shown_haze_quality: 0.0,
            planned: 0,
            unneeded: (0, Vec::new()),
            ctx,
        };
        state.selected_landmark = state.landmarks.iter().position(|l| l.id == "solar_system");
        FIRST_FILES.iter().chain(&HAZE_FILES[..1]).for_each(|name| state.loader.fetch(name));
        state
    }

    pub fn set_cache_backend(&mut self, _: CacheBackend3D) {}

    /// Enforce `fps_limit` before drawing the 3D viewport. When holding between cadence ticks,
    /// temporarily swaps `self.camera` with the last displayed camera and returns the live camera
    /// so [`Self::end_viewport_frame`] can restore it after overlays finish painting.
    pub fn begin_viewport_frame(&mut self, _ctx: &egui::Context, rect: egui::Rect, now: f64) -> Option<Camera3D> {
        let fps_limit = self.settings.fps_cap();
        if fps_limit <= 0.0 || self.frame_gate.disabled {
            self.frame_gate.holding = false;
            self.frame_gate.displayed = None;
            self.frame_gate.next_due = 0.0;
            self.frame_gate.last_advance = None;
            self.frame_gate.last_fps_limit = 0.0;
            return None;
        }
        let period = 1.0 / fps_limit as f64;
        // 2 ms tolerance keeps 30/60 FPS phase-locked to browser rAF ticks without slipping a frame.
        let due = self.frame_gate.displayed.is_none()
            || self.frame_gate.last_rect != Some(rect)
            || self.frame_gate.last_realistic != Some(self.settings.realistic_photometry)
            || (self.frame_gate.last_fps_limit - fps_limit).abs() > 0.1
            || now + 0.002 >= self.frame_gate.next_due;
        if due {
            let limit_changed = (self.frame_gate.last_fps_limit - fps_limit).abs() > 0.1;
            if limit_changed {
                self.measured_fps = 0.0;
                self.frame_gate.last_advance = None;
            }
            // Pauses in which nothing had to be drawn are not slow frames.
            let was_idle = self.ticks.was_idle_since(self.frame_gate.next_due);
            self.frame_gate.holding = false;
            self.frame_gate.last_fps_limit = fps_limit;
            self.frame_gate.next_due = if self.frame_gate.next_due > 0.0
                && now >= self.frame_gate.next_due - 0.002
                && now - self.frame_gate.next_due < period
            {
                self.frame_gate.next_due + period
            } else {
                now + period
            };
            if let Some(prev) = self.frame_gate.last_advance {
                let dt = now - prev;
                self.motion_blur_throttle.record_frame(dt, fps_limit);
                if !was_idle && dt > 1e-4 && dt < 2.0 {
                    self.frame_perf.record(now, Some((dt * 1000.0) as f32), 0.0);
                    self.measured_fps = self.frame_perf.avg_fps;
                }
            }
            self.frame_gate.last_advance = Some(now);
            self.frame_gate.displayed = Some(self.camera.clone());
            self.frame_gate.last_rect = Some(rect);
            self.frame_gate.last_realistic = Some(self.settings.realistic_photometry);
            None
        } else {
            self.frame_gate.holding = true;
            let displayed = self.frame_gate.displayed.clone().unwrap();
            Some(std::mem::replace(&mut self.camera, displayed))
        }
    }

    /// Restore the live camera after a held frame, and come back when the next one is due. Always, because not only the
    /// camera may have changed: also settings, the pointer, or stars and haze that have just been loaded. If nothing
    /// has, that one frame draws nothing new and asks for no other.
    pub fn end_viewport_frame(&mut self, ctx: &egui::Context, held_live_camera: Option<Camera3D>, now: f64) {
        if let Some(live) = held_live_camera {
            self.camera = live;
            self.frame_gate.holding = false;
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(self.frame_gate_wait(now)));
        }
    }

    /// Seconds until the next capped frame is due (or `1 / fps_limit` if not yet armed).
    pub fn frame_gate_wait(&self, now: f64) -> f64 {
        if self.frame_gate.next_due > now {
            (self.frame_gate.next_due - now).max(0.001)
        } else if self.settings.fps_cap() > 0.0 {
            1.0 / self.settings.fps_cap() as f64
        } else {
            0.0
        }
    }

    /// Camera currently shown on screen (equals `self.camera` unless holding between capped frames).
    pub fn displayed_camera(&self) -> &Camera3D {
        if self.settings.fps_cap() > 0.0 {
            self.frame_gate.displayed.as_ref().unwrap_or(&self.camera)
        } else {
            &self.camera
        }
    }

    pub fn set_dr4_distances(&mut self, distances: Dr4Distances) {
        if self.dr4.distances != distances {
            self.dr4.distances = distances;
            // A chunk has only one kind of distance, so those that are loaded stay useful.
            self.epoch += 1;
        }
    }

    pub fn set_without_dust(&mut self, without_dust: bool) {
        if self.dr4.wants_no_dust != without_dust {
            self.dr4.wants_no_dust = without_dust;
            if self.dr4.dust_free == DustFree::Missing {
                // Look again each time.
                self.dr4.dust_free = DustFree::NotAskedFor;
            }
            if self.dr4.open.is_some() {
                self.dr4.error = None;
            }
            (self.retry_at, self.retry_delay) = (0.0, RETRY_S);
            self.follow_dust_choice();
        }
    }

    /// Use the files that suit the user's choice, if they are open.
    fn follow_dust_choice(&mut self) {
        let without_dust = self.dr4.wants_no_dust;
        if self.dr4.open.is_none() || self.dr4.needs_dust_free() {
            return;
        }
        let dust_free = without_dust && self.dr4.dust_free == DustFree::Open;
        if self.dr4.open.as_ref().is_some_and(|open| open.dust_free != dust_free) {
            std::mem::swap(&mut self.dr4.open, &mut self.dr4.other);
            let stars = self.stars_in_view;
            self.switch = (self.shows_dust_free != dust_free).then_some(Switch { stars, until: None });
        }
        if self.dr4.without_dust != without_dust {
            self.dr4.without_dust = without_dust;
            self.cancel_jobs(|_| true);
            self.epoch += 1;
        }
    }

    /// Get the files for views without dust if they are needed. Returns whether they are on their way.
    fn open_dust_free(&mut self, now: f64) -> bool {
        if !self.dr4.needs_dust_free() {
            return false;
        }
        if self.dr4.dust_free == DustFree::NotAskedFor {
            if now < self.retry_at {
                self.repaint_after(self.retry_at - now);
                return false;
            }
            DUST_FREE_FILES.iter().chain(&HAZE_FILES[1..]).for_each(|name| self.loader.fetch(name));
            self.dr4.dust_free = DustFree::Opening { left: DUST_FREE_FILES.len(), failed: false };
        }
        true
    }

    fn take_in_dust_free(&mut self, name: &'static str, file: Result<Vec<u8>, FileError>, now: f64) {
        let DustFree::Opening { left, mut failed } = self.dr4.dust_free else { return };
        match file {
            Ok(file) => {
                self.first_files.insert(name, file);
            }
            Err(e) if e.is_missing => {}
            Err(e) => {
                failed = true;
                self.dr4.error = Some(format!("{name}: {}", e.text));
                self.retry_at = now + self.retry_delay;
                self.retry_delay = (self.retry_delay * 2.0).min(MAX_RETRY_S);
            }
        }
        if left > 1 {
            self.dr4.dust_free = DustFree::Opening { left: left - 1, failed };
            return;
        }
        let files = DUST_FREE_FILES.map(|name| self.first_files.remove(name));
        self.dr4.dust_free = if failed {
            DustFree::NotAskedFor
        } else if let Some(index) = self.read_dust_free(files) {
            self.dr4.other = Some(index);
            self.dr4.error = None;
            DustFree::Open
        } else {
            DustFree::Missing
        };
        self.follow_dust_choice();
    }

    /// `None` if these are not files with the same stars in another order.
    fn read_dust_free(&self, files: [Option<Vec<u8>>; 2]) -> Option<ChunkIndex> {
        let [Some(manifest), Some(root)] = files else { return None };
        let manifest = Manifest::read(&manifest).ok().filter(|m| m.has_chunks())?;
        let mut index = ChunkIndex::read(&manifest, &root).ok()?;
        index.dust_free = true;
        let usual = self.dr4.open.as_ref()?;
        (index.num_stars(Dr4Distances::All) == usual.num_stars(Dr4Distances::All)).then_some(index)
    }

    /// The chunks of one kind of files. The others stay in video memory as long as there is room.
    pub(super) fn shown_chunks(&self) -> impl Iterator<Item = (&Dr4Cube, &Brick)> {
        self.chunks.iter().filter(move |(cube, _)| cube.is_dust_free() == self.shows_dust_free)
    }

    /// Show the stars of the files in use once there are enough of them.
    fn finish_switch(&mut self, now: f64) {
        let (Some(switch), Some(open)) = (&mut self.switch, &self.dr4.open) else { return };
        let until = *switch.until.get_or_insert(now + MAX_SWITCH_S);
        let is_complete = self.missing.is_empty() && self.missing_pages.is_empty();
        if is_complete || self.stars_in_view >= switch.stars || now >= until {
            self.shows_dust_free = open.dust_free;
            self.gpu.use_haze(open.dust_free, self.settings.night_haze_quality <= BOTH_FIT);
            self.switch = None;
            self.epoch += 1;
            self.ctx.request_repaint();
        } else {
            self.repaint_after(until - now);
        }
    }

    pub fn set_offline_mode(&mut self, offline: bool) {
        self.offline_mode = offline;
        if offline {
            self.cancel_jobs(|_| true);
        }
        if self.dr4.open.is_some() {
            self.dr4.error = None;
        }
        (self.retry_at, self.retry_delay) = (0.0, RETRY_S);
        self.not_kept.clear();
        self.pages_not_kept.clear();
        self.epoch += 1;
    }

    fn is_online(&self) -> bool {
        !self.offline_mode
    }

    // ------------------------------------------------------------------ Numbers for the panel

    pub fn loaded_star_count(&self) -> usize {
        let distances = self.dr4.distances as usize;
        let chunks = self.shown_chunks().map(|(_, b)| b).filter(|b| b.header.kind <= distances);
        crate::bright_stars::stars(false).len() + chunks.map(|b| b.header.stars).sum::<usize>()
    }

    /// Pages of the index that are there.
    pub fn loaded_pages(&self) -> usize {
        self.dr4.open.as_ref().map_or(0, |open| (0..open.pages.len()).filter(|&p| open.is_loaded(p)).count())
    }

    /// Loaded stars that pass the user's cutoffs. The graphics card counts them, so the number can be late.
    pub fn count_stars_in_cutoff(&mut self) -> usize {
        let (s, pivot) = (&self.settings, self.camera.target);
        let signature = CountSignature {
            epoch: self.epoch,
            max_plx_rel_err_pct: s.max_plx_rel_err_pct,
            dist_cutoff: s.use_dist_cutoff.then_some((s.min_dist_pc, s.max_dist_pc)),
            focus: s.use_focus_cutoff.then_some((s.focus_radius_pc, [pivot.x, pivot.y, pivot.z])),
        };
        let is_limited = signature.dist_cutoff.is_some() || signature.focus.is_some();
        if !is_limited && s.plx_err_limit_pct().is_none() {
            return self.loaded_star_count();
        }
        if !self.count.is_running && self.count.counted != Some(signature) {
            self.count.is_running = self.start_count();
            self.count.counted = Some(signature);
        }
        self.count.stars
    }

    pub fn active_unloaded_count(&self) -> usize {
        self.dr4.unloaded_visible.len()
    }

    pub fn active_streaming_unloaded_count(&self) -> usize {
        self.dr4.unloaded_visible.iter().filter(|(_, in_flight)| *in_flight).count()
    }

    pub fn active_queue_len(&self) -> usize {
        self.missing.len() + self.missing_pages.len()
    }

    pub fn active_tiered_jobs_count(&self) -> usize {
        self.jobs.values().filter(|j| !matches!(j, Job::Identify(_))).count()
    }

    pub fn in_flight_leaf_cells(&self) -> usize {
        self.active_streaming_unloaded_count()
    }

    pub fn disk_cached_cells_count(&self) -> usize {
        self.shown_chunks().count()
    }

    // ------------------------------------------------------------------ What has arrived

    fn open(&mut self) -> Result<()> {
        let [manifest, root] = FIRST_FILES.map(|name| &self.first_files[name]);
        let manifest = Manifest::read(manifest)?;
        ensure!(manifest.has_chunks(), "the server has star files of an older format");
        let index = ChunkIndex::read(&manifest, root)?;
        self.loader.start_workers(&format!("{:016x}", manifest.checksum))?;
        self.dr4.open = Some(index);
        for without_dust in [false, true] {
            let mut stars = Vec::new();
            let header = super::view::bright_brick(crate::bright_stars::stars(without_dust), &mut stars);
            self.bright_bricks[without_dust as usize] =
                self.upload(&stars, &[]).map(|start| Brick { header, start, is_bright: true, last_needed: u64::MAX });
        }
        self.first_files.clear();
        Ok(())
    }

    fn receive_files(&mut self, now: f64) {
        while let Some((name, file)) = self.loader.next_file() {
            let file = file.map(|file| js_sys::Uint8Array::new(&file).to_vec());
            self.epoch += 1;
            if let Some(kind) = HAZE_FILES.iter().position(|&n| n == name) {
                let header = file.ok().and_then(|file| serde_json::from_slice::<HazeHeader>(&file).ok());
                self.haze_files[kind] = header.filter(HazeHeader::is_known).map_or(HazeFile::Missing, HazeFile::Known);
                continue;
            }
            if let Some(kind) = star_names::FILES.iter().position(|&n| n == name) {
                let taken = file.map_err(|e| anyhow::anyhow!("{}", e.text)).and_then(|f| star_names::take_in(kind, &f));
                if let Err(e) = taken {
                    star_names::set_problem(Some(format!("{name}: {e:#}")));
                }
                continue;
            }
            if name.starts_with(SETS[1]) {
                self.take_in_dust_free(name, file, now);
                continue;
            }
            let opened = file.map_err(|e| anyhow::anyhow!("{name}: {}", e.text)).and_then(|file| {
                self.first_files.insert(name, file);
                if self.first_files.len() == FIRST_FILES.len() { self.open() } else { Ok(()) }
            });
            if let Err(e) = opened {
                self.dr4.error = Some(crate::i18n::tf1("{0}. Please reload the page", format!("{e:#}")));
            }
        }
    }

    fn receive(&mut self, now: f64) {
        self.receive_files(now);
        let mut bytes = 0;
        while bytes < UPLOAD_BYTES {
            let Some(done) = self.loader.next_done() else { return };
            self.epoch += 1;
            self.downloaded += done.downloaded;
            let Some(job) = self.jobs.remove(&done.id) else { continue };
            // A canceled one may have been started again.
            match &job {
                Job::Chunks { cubes, canceled: false } => cubes.iter().for_each(|c| {
                    self.in_flight.remove(c);
                }),
                Job::Pages { dust_free, pages } => pages.iter().for_each(|&p| {
                    self.pages_in_flight.remove(&(*dust_free, p));
                }),
                Job::Haze { dust_free, pages, .. } => {
                    self.gpu.hazes[*dust_free as usize].iter_mut().for_each(|h| h.is_back(pages));
                }
                _ => {}
            }
            match done.result {
                Ok(output) => {
                    bytes += output.stars.len();
                    if let Err(e) = self.take_in(job, output) {
                        self.dr4.error = Some(format!("{e:#}"));
                    } else if done.downloaded > 0 {
                        self.dr4.error = None;
                        self.retry_delay = RETRY_S;
                    }
                }
                Err(Failure::Canceled) => {}
                Err(Failure::Paused) => match job {
                    Job::Chunks { cubes, .. } => self.not_kept.extend(cubes),
                    Job::Pages { dust_free, pages } => {
                        self.pages_not_kept.extend(pages.into_iter().map(|p| (dust_free, p)));
                    }
                    Job::Identify(_) | Job::HazeIndex { .. } | Job::Haze { .. } => {}
                },
                Err(Failure::Error(e)) => {
                    if let Job::Chunks { cubes, .. } = job {
                        cubes.into_iter().for_each(|c| *self.failures.entry(c).or_default() += 1);
                    }
                    self.dr4.error = Some(e);
                    // Jobs that ran at the same time often fail together, which counts once.
                    if now >= self.retry_at {
                        self.retry_at = now + self.retry_delay;
                        self.retry_delay = (self.retry_delay * 2.0).min(MAX_RETRY_S);
                    }
                }
            }
        }
        self.ctx.request_repaint();
    }

    /// The stars that never come from files, as the user wants to see them.
    pub(super) fn bright_brick(&self) -> Option<&Brick> {
        self.bright_bricks[self.dr4.is_without_dust() as usize].as_ref()
    }

    fn take_in(&mut self, job: Job, Output { header, mut stars, pages: packed }: Output) -> Result<()> {
        match job {
            Job::Pages { dust_free, pages } => {
                let Some(open) = self.dr4.index_of(dust_free) else { return Ok(()) };
                let mut rest = &stars[..];
                for page in pages {
                    let bytes = open.pages[page].num_chunks() * crate::dr4_chunks::CHUNK_ENTRY;
                    let (this, others) = rest.split_at_checked(bytes).unwrap_or((rest, &[]));
                    rest = others;
                    open.set_page(page, this)?;
                }
                Ok(())
            }
            Job::HazeIndex { dust_free } => {
                self.gpu.hazes[dust_free as usize].as_mut().map_or(Ok(()), |haze| haze.set_index(&stars))
            }
            Job::Haze { dust_free, pages, .. } => {
                if let Some(haze) = &mut self.gpu.hazes[dust_free as usize] {
                    if let Some(packed) = packed {
                        haze.hold(&pages, &packed);
                    }
                    haze.insert(&pages, &stars);
                    self.gpu.draw_again();
                }
                Ok(())
            }
            Job::Identify(key) => {
                self.identities.insert(key, serde_json::from_str(&header)?);
                Ok(())
            }
            Job::Chunks { cubes, .. } => {
                let headers: Vec<BrickHeader> = serde_json::from_str(&header)?;
                ensure!(headers.len() == cubes.len(), "a web worker lost some chunks");
                let num_stars: usize = headers.iter().map(|h| h.stars).sum();
                let (mut rest, mut orders) = stars.split_at_mut(num_stars * GPU_STAR);
                for (cube, header) in cubes.into_iter().zip(headers) {
                    let (this, others) = rest.split_at_mut(header.stars * GPU_STAR);
                    rest = others;
                    if let Some(open) = self.dr4.index_of(cube.is_dust_free()) {
                        mark_replaced(&header, this, &open.replaced);
                    }
                    let (order, others) = orders.split_at_mut(header.stars * ORDER);
                    orders = others;
                    self.failures.remove(&cube);
                    if let Some(old) = self.chunks.remove(&cube) {
                        self.gpu.release(old.start, old.header.stars);
                    }
                    if let Some(start) = self.upload(this, order) {
                        let last_needed = self.frame;
                        let brick = Brick { header, start, is_bright: false, last_needed };
                        self.chunks.insert(cube, brick);
                    }
                }
                Ok(())
            }
        }
    }

    /// Move stars to the graphics card, instead of those that were not needed for the longest time.
    fn upload(&mut self, stars: &[u8], order: &[u8]) -> Option<u32> {
        let mut may_grow = false;
        loop {
            if let Some(start) = self.gpu.upload(stars, order, KEPT_STARS, may_grow) {
                return Some(start);
            }
            if self.unneeded.0 != self.frame {
                let mut old: Vec<(u64, Dr4Cube)> = self.chunks.iter().map(|(&c, b)| (b.last_needed, c)).collect();
                old.retain(|(last_needed, _)| *last_needed < self.frame);
                old.sort_unstable_by(|a, b| b.cmp(a));
                self.unneeded = (self.frame, old);
            }
            // Those that the last plan needs only have to go if there is no other way.
            let is_old = |(last_needed, _): &(u64, Dr4Cube)| *last_needed < self.planned || may_grow;
            let Some((_, cube)) = self.unneeded.1.pop_if(|c| is_old(c)) else {
                if !may_grow {
                    may_grow = true;
                    continue;
                }
                // There is room, but not in one piece.
                self.usable = (self.usable * 0.9).max(0.3);
                return None;
            };
            if let Some(brick) = self.chunks.remove(&cube) {
                self.gpu.release(brick.start, brick.header.stars);
            }
        }
    }

    // ------------------------------------------------------------------ What to load

    fn cancel_jobs(&mut self, is_unwanted: impl Fn(&[Dr4Cube]) -> bool) {
        for (&id, job) in &mut self.jobs {
            if let Job::Chunks { cubes, canceled } = job {
                if !*canceled && is_unwanted(cubes) {
                    *canceled = true;
                    self.loader.cancel(id);
                    cubes.iter().for_each(|c| {
                        self.in_flight.remove(c);
                    });
                }
            }
        }
    }

    /// Take in what has arrived, and load what the view needs.
    pub fn update_visible_cell_streaming(&mut self, rect: egui::Rect, now: f64) {
        self.frame += 1;
        self.receive(now);
        self.receive_from_gpu(now);
        self.look_up_stars(now);
        if self.dr4.open.is_none() {
            return;
        }
        let online = self.is_online();
        self.dr4.is_paused = !online;
        // Until then, what is shown stays, and more of it is not worth a download.
        if online && self.open_dust_free(now) {
            return;
        }
        let (c, s) = (&self.camera, &self.settings);
        let limit = s.streaming_mag_limit();
        let extra = if s.realistic_photometry { 0.0 } else { NEARBY_EXTRA_MAG as f64 };
        let needs_errors = s.plx_err_limit_pct().is_some()
            || s.error_bar_mode == ErrorBarMode::AllVisible
            || (s.transverse_jitter_experiment && s.transverse_jitter_scale > 0.0);
        let signature = Signature {
            epoch: self.epoch,
            online,
            camera: [c.target.x, c.target.y, c.target.z, c.distance, c.yaw, c.pitch, c.fov_deg],
            viewport: rect.size(),
            limits: (limit, limit + extra),
            dist_cutoff: s.use_dist_cutoff.then_some((s.min_dist_pc, s.max_dist_pc)),
            focus_radius: s.use_focus_cutoff.then_some(s.focus_radius_pc),
            needs_errors,
            haze_quality: self.haze_quality(),
        };
        if self.signature != Some(signature) {
            self.signature = Some(signature);
            let view = self.camera.build_view(rect);
            self.plan(&view, signature.limits, needs_errors, online);
            self.planned = self.frame;
        }
        self.finish_switch(now);
        self.load_names(online);
        if online && now < self.retry_at {
            self.repaint_after(self.retry_at - now);
        } else {
            self.launch(needs_errors, online);
            self.launch_haze(online);
        }
    }

    /// Get the names of stars once the first view is complete, or as soon as somebody searches. The names of less
    /// known stars are only for those who search or pin a star.
    fn load_names(&mut self, online: bool) {
        let is_complete = self.missing.is_empty() && self.missing_pages.is_empty();
        let is_asked = self.search.is_used || self.selected_star.is_some();
        for (i, wanted) in [is_complete || is_asked, is_asked].into_iter().enumerate() {
            if online && wanted && !std::mem::replace(&mut self.asked_for_names[i], true) {
                self.loader.fetch(star_names::FILES[i]);
            }
        }
    }

    /// How long the graphics card takes for a frame.
    pub fn gpu_times(&self) -> crate::strain::GpuTimes {
        self.gpu.timers.as_ref().map(|t| t.times().recent).unwrap_or_default()
    }

    /// Why there is no haze, whatever its quality.
    pub fn no_haze_because(&self) -> Option<&'static str> {
        use crate::i18n::t;
        let s = &self.settings;
        // Without the files for them, views without dust use the usual ones, but not their haze.
        let is_makeshift = self.dr4.without_dust && !self.shows_dust_free && self.switch.is_none();
        if is_makeshift || matches!(self.haze_files[self.shows_dust_free as usize], HazeFile::Missing) {
            Some(t("The server has no haze for these stars"))
        } else if s.use_dist_cutoff || s.use_focus_cutoff || s.plx_err_limit_pct().is_some() {
            Some(t("Not with limits that hide stars, because it is the light of all of them"))
        } else if self.dr4.distances == Dr4Distances::Parallax {
            Some(t("Not without the stars whose distance is from their spectrum"))
        } else {
            None
        }
    }

    pub fn shows_haze(&self) -> bool {
        self.haze_quality() > 0.0
    }

    /// 0 if there is none.
    fn haze_quality(&self) -> f32 {
        let is_shown = self.settings.realistic_photometry && self.gpu.haze().is_some() && self.no_haze_because().is_none();
        if is_shown { self.settings.night_haze_quality } else { 0.0 }
    }

    /// Load the pages of the haze that the last frame asked for.
    fn launch_haze(&mut self, online: bool) {
        let quality = self.settings.night_haze_quality;
        if std::mem::replace(&mut self.shown_haze_quality, quality) != quality {
            self.gpu.hazes.iter_mut().flatten().for_each(HazeGpu::forget_what_fits);
            self.gpu.draw_again();
        }
        let is_loading = !self.missing.is_empty() || !self.missing_pages.is_empty();
        self.had_all_stars |= !is_loading;
        let is_shown = quality > 0.0 && self.settings.realistic_photometry;
        // Soon, it will be that of the other files.
        let is_switching = self.switch.is_some();
        if !is_shown || !self.had_all_stars || is_switching || self.no_haze_because().is_some() {
            return;
        }
        let dust_free = self.shows_dust_free;
        let Some(open) = self.dr4.index_of(dust_free) else { return };
        let haze = &mut self.gpu.hazes[dust_free as usize];
        if haze.is_none() {
            let file = &mut self.haze_files[dust_free as usize];
            let HazeFile::Known(header) = file else { return };
            if version(open) != header.checksum {
                *file = HazeFile::Missing;
                return;
            }
            let header = header.clone();
            let (device, queue) = self.gpu.device();
            let made = HazeGpu::new(device, queue, self.ctx.clone(), header);
            self.gpu.hazes[dust_free as usize] = Some(made);
        }
        let Some(haze) = &mut self.gpu.hazes[dust_free as usize] else { return };
        let is_job = |j: &&Job, held| matches!(j, Job::Haze { is_held, .. } if *is_held == held);
        let mut held = self.jobs.values().filter(|j| is_job(j, true)).count();
        let mut running = self.jobs.values().filter(|j| is_job(j, false) || matches!(j, Job::HazeIndex { .. })).count();
        let most = HAZE_JOBS[!is_loading as usize];
        if (held >= HELD_JOBS && running >= most) || self.loader.is_busy(true) {
            // What the last frame needs can wait. The next one says it again.
            return;
        }
        let is_coarser = haze.take_wanted();
        haze.grow();
        if is_coarser {
            self.gpu.draw_again();
            self.ctx.request_repaint();
            return;
        }
        while (held < HELD_JOBS || running < most) && !self.loader.is_busy(true) {
            let (job, work, parts, data) = if !haze.has_index() {
                if running > 0 {
                    return;
                }
                let (file, range) = haze.header().index();
                let part = part(open, format!("{file}.bin"), &file, String::new(), range);
                (Job::HazeIndex { dust_free }, HazeJob::Index(haze.header().num_pages()), vec![part], None)
            } else {
                let free = [held < HELD_JOBS, running < most];
                let Some(NextPieces { pages, held: data }) = haze.next_pieces(HAZE_PAGES, free) else { return };
                let to_part = |&(page, _): &(u32, Vec<Request>)| {
                    let (file, range) = haze.place(page);
                    part(open, format!("{file}.bin"), &file, page.to_string(), range)
                };
                let parts: Vec<Part> = pages.iter().map(to_part).collect();
                let below_chunks = haze.header().layers_below(0)[1];
                let list = pages.iter().map(|p| haze.describe(p)).collect();
                (Job::Haze { dust_free, pages, is_held: data.is_some() }, HazeJob::Pages(list, below_chunks), parts, data)
            };
            let files = [Some(&parts[..]), None];
            match self.loader.start_with("haze", &work, files, &version(open), !online, data.as_ref()) {
                Ok(id) => self.jobs.insert(id, job),
                Err(e) => {
                    self.dr4.error = Some(format!("{e:#}"));
                    return;
                }
            };
            *if data.is_some() { &mut held } else { &mut running } += 1;
        }
    }

    fn repaint_after(&self, seconds: f64) {
        self.ctx.request_repaint_after(std::time::Duration::from_secs_f64(seconds + 0.01));
    }

    /// Find out which chunks this view needs.
    fn plan(&mut self, view: &View3D, limits: (f64, f64), needs_errors: bool, online: bool) {
        let Some(open) = &self.dr4.open else { return };
        let (settings, pivot) = (&self.settings, self.camera.target);
        let frustum = view.frustum_of(view.rect.expand(SPRITE_PAD));
        let (distances, without_dust) = (self.dr4.distances, self.dr4.without_dust);
        let keep = |aabb| passes_cutoffs(settings, pivot, aabb);
        let mut ranked = Vec::new();
        // Until all pages are there, more chunks can turn out to be needed.
        self.missing_pages =
            open.visible(view.eye, &frustum, distances, without_dust, limits, keep, |app_mag, cube, aabb| {
                let ((x0, x1), (y0, y1), (z0, z1)) = aabb;
                let center = Vec3::new(x0 + x1, y0 + y1, z0 + z1).scale(0.5);
                ranked.push((app_mag + view_penalty(view, center), cube));
            });
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut wanted: Vec<Dr4Cube> = ranked.into_iter().map(|(_, cube)| cube).collect();
        // Only as many as fit on the graphics card.
        let room = self.gpu.max_stars().saturating_sub(2 * crate::bright_stars::stars(false).len());
        let mut room = (room as f64 * self.usable) as u64;
        let fits = wanted.iter().position(|&cube| {
            let stars = open.stars_in(cube, distances);
            let is_too_much = stars > room;
            room = room.saturating_sub(stars);
            is_too_much
        });
        let too_many = wanted.split_off(fits.unwrap_or(wanted.len()));
        self.is_full = !too_many.is_empty();

        let is_missing = |cube: &Dr4Cube| {
            self.chunks.get(cube).is_none_or(|b| {
                (needs_errors && !b.header.has_errors) || b.header.without_dust != without_dust
            })
        };
        let mut missing: Vec<Dr4Cube> = wanted.iter().copied().filter(is_missing).collect();
        missing.sort_by_key(|c| self.failures.get(c).copied().unwrap_or(0));
        let unloaded: Vec<Dr4Cube> =
            wanted.iter().copied().chain(too_many).filter(|c| !self.chunks.contains_key(c)).collect();
        let wanted: HashSet<Dr4Cube> = wanted.into_iter().collect();
        // Stars with the other look stay until they are replaced, unless none of the chunk should be visible.
        let (gpu, dust_free) = (&mut self.gpu, open.dust_free);
        self.chunks.retain(|cube, b| {
            let stays = cube.is_dust_free() != dust_free
                || b.header.without_dust == without_dust
                || wanted.contains(cube);
            if !stays {
                gpu.release(b.start, b.header.stars);
            }
            stays
        });
        self.stars_in_view = 0;
        for cube in &wanted {
            if let Some(brick) = self.chunks.get_mut(cube) {
                brick.last_needed = self.frame;
                self.stars_in_view += brick.header.stars;
            }
        }
        self.cancel_jobs(|cubes| !cubes.iter().any(|c| wanted.contains(c)));
        self.missing = missing;
        self.dr4.unloaded_visible =
            unloaded.into_iter().map(|c| (c, online && self.in_flight.contains(&c))).collect();
        let is_loading = !self.missing_pages.is_empty();
        self.loading_keys = is_loading.then(|| "index".to_string()).into_iter().collect();
    }

    /// Give the workers something to do.
    fn launch(&mut self, needs_errors: bool, online: bool) {
        // Pages come first, because they say what else to load.
        loop {
            let Some(open) = &self.dr4.open else { return };
            let dust_free = open.dust_free;
            let wanted = |p: &&usize| {
                let page = (dust_free, **p);
                !self.pages_in_flight.contains(&page) && (online || !self.pages_not_kept.contains(&page))
            };
            let mut pages: Vec<usize> =
                self.missing_pages.iter().filter(wanted).take(MAX_PAGES).copied().collect();
            if pages.is_empty() || self.loader.is_busy(true) {
                break;
            }
            // Neighbors become one request.
            pages.sort_unstable();
            let parts: Vec<Part> =
                pages.iter().filter_map(|&p| star_part(open, 0, format!("p{p}"), open.pages[p].range())).collect();
            let job: Vec<(usize, u32)> =
                pages.iter().zip(&parts).map(|(&p, part)| (open.pages[p].num_chunks(), part.bytes)).collect();
            match self.loader.start("pages", &job, [Some(&parts), None], &version(open), !online) {
                Ok(id) => {
                    self.pages_in_flight.extend(pages.iter().map(|&p| (dust_free, p)));
                    self.jobs.insert(id, Job::Pages { dust_free, pages });
                }
                Err(e) => {
                    self.dr4.error = Some(format!("{e:#}"));
                    return;
                }
            }
        }
        if self.missing.is_empty() || self.loader.is_busy(false) {
            return;
        }
        let Some(open) = &self.dr4.open else { return };
        let is_free = |c: &Dr4Cube| !self.in_flight.contains(c) && (online || !self.not_kept.contains(c));
        let number = |c: &Dr4Cube| c.chunk_number().unwrap_or(0);
        let mut free: BTreeMap<u32, Dr4Cube> =
            self.missing.iter().filter(|c| is_free(c)).map(|c| (number(c), *c)).collect();
        let mut launched = false;
        let mut most_important = self.missing.iter();
        while !free.is_empty() && !self.loader.is_busy(false) {
            let mut cubes = Vec::new();
            while cubes.len() < ENOUGH_CHUNKS {
                let Some(first) = most_important.next() else { break };
                let Some(first) = free.remove(&number(first)) else { continue };
                // Neighbors in the files become one request.
                let mut run = std::collections::VecDeque::from([first]);
                while cubes.len() + run.len() < MAX_CHUNKS {
                    if let Some(next) = free.remove(&(number(&run[run.len() - 1]) + 1)) {
                        run.push_back(next);
                    } else if let Some(next) = number(&run[0]).checked_sub(1).and_then(|n| free.remove(&n)) {
                        run.push_front(next);
                    } else {
                        break;
                    }
                }
                cubes.extend(run);
            }
            if cubes.is_empty() {
                break;
            }
            let chunks = cubes.iter().filter_map(|&c| open.chunk(c)).map(|c| (c.stars, c.bytes)).collect();
            let job = ChunksJob { chunks, without_dust: self.dr4.without_dust };
            let render = parts_of(open, &cubes, 0);
            let detail = needs_errors.then(|| parts_of(open, &cubes, 1));
            let files = [Some(&render[..]), detail.as_deref()];
            match self.loader.start("chunks", &job, files, &version(open), !online) {
                Ok(id) => {
                    self.in_flight.extend(&cubes);
                    self.jobs.insert(id, Job::Chunks { cubes, canceled: false });
                    launched = true;
                }
                Err(e) => {
                    self.dr4.error = Some(format!("{e:#}"));
                    return;
                }
            }
        }
        if launched {
            for (cube, in_flight) in &mut self.dr4.unloaded_visible {
                *in_flight |= self.in_flight.contains(cube);
            }
        }
    }

    // ------------------------------------------------------------------ Which star is it?

    fn receive_from_gpu(&mut self, now: f64) {
        for (mode, found) in self.gpu.found() {
            if mode == MODE_COUNT {
                self.count.is_running = false;
                self.count.stars = found.counts[0];
            } else {
                self.take_in_frame(&found, now);
            }
        }
    }

    /// Look up the numbers of the star under the pointer and of the pinned one.
    fn look_up_stars(&mut self, now: f64) {
        let is_same = |a: &PickedStar, b: &Star3D| star_key(&a.star) == star_key(b);
        // The map has pinned what was under the pointer.
        if let Some(pinned) = &self.selected_star {
            if !self.selected.as_ref().is_some_and(|s| is_same(s, pinned)) {
                let hovered = self.hovered.as_ref().map(|(star, _)| star);
                self.selected = hovered.filter(|h| is_same(h, pinned)).cloned();
            }
        } else {
            self.selected = None;
        }
        if let (Some(picked), Some(pinned)) = (&self.selected, &mut self.selected_star) {
            *pinned = picked.identified(&self.identities, self.dr4.without_dust);
        } else if let Some(pinned) = &mut self.selected_star {
            // From the search.
            *pinned = star_names::as_it_looks(pinned, self.dr4.without_dust).unwrap_or(*pinned);
        }
        let mut wait = None;
        let hovered = self.hovered.as_ref().and_then(|(star, since)| {
            let rest = HOVER_S - (now - since);
            if rest > 0.0 {
                wait = Some(rest);
                return None;
            }
            Some(star)
        });
        let picked = self.selected.iter().chain(hovered);
        let unknown = picked.filter(|p| p.star.catalog_id == 0 && p.chunk.is_some());
        let unknown = unknown.filter(|p| !self.identities.contains_key(&star_key(&p.star)));
        let unknown: Vec<PickedStar> = unknown.cloned().collect();
        if let Some(rest) = wait {
            self.repaint_after(rest);
        }
        for picked in unknown {
            self.look_up(&picked, now);
        }
    }

    fn look_up(&mut self, picked: &PickedStar, now: f64) {
        let key = star_key(&picked.star);
        let is_looked_up = self.jobs.values().any(|j| matches!(j, Job::Identify(k) if *k == key));
        let online = self.is_online();
        if is_looked_up || self.loader.is_busy(true) || (online && now < self.retry_at) {
            return;
        }
        let Some(cube) = picked.chunk else { return };
        // The pinned star may be from the files that are not in use.
        let Some(open) = self.dr4.index_of(cube.is_dust_free()) else { return };
        let Some(chunk) = open.chunk(cube) else { return };
        let job = IdentifyJob {
            stars: chunk.stars,
            steps: std::array::from_fn(|i| picked.words[i] & 0xff_ffff),
            mag: picked.words[3] as u16,
        };
        let (render, detail) = (parts_of(open, &[cube], 0), parts_of(open, &[cube], 1));
        let version = version(open);
        match self.loader.start("identify", &job, [Some(&render), Some(&detail)], &version, !online) {
            Ok(id) => {
                self.jobs.insert(id, Job::Identify(key));
            }
            Err(e) => self.dr4.error = Some(format!("{e:#}")),
        }
    }
}

fn version(index: &ChunkIndex) -> String {
    let Dr4Version::Chunks { checksum, .. } = index.version else { return String::new() };
    format!("{checksum:016x}")
}

/// The browser keeps a part by its name in a list, no matter which file it is from. These names stay as they once
/// were, so that visitors keep what they have.
fn part(open: &ChunkIndex, path: String, list: &str, name: String, range: std::ops::Range<u64>) -> Part {
    let kept_in = if open.dust_free { "without-dust/" } else { "" };
    let key = format!("{kept_in}{list}.bin/{}/{name}", version(open));
    Part { key, url: format!("{}/{path}", SETS[open.dust_free as usize]), offset: range.start, bytes: (range.end - range.start) as u32 }
}

/// A part of the index (0), the render (1) or the detail files (2). Must be within a page.
fn star_part(open: &ChunkIndex, list: usize, name: String, range: std::ops::Range<u64>) -> Option<Part> {
    let piece = open.files[list].pieces(range).next()?;
    Some(part(open, piece.path.to_string(), ["index", "render", "detail"][list], name, piece.range))
}

/// Where chunks are in the render (0) or the detail files (1).
fn parts_of(open: &ChunkIndex, cubes: &[Dr4Cube], file: usize) -> Vec<Part> {
    let at = |&cube: &Dr4Cube| {
        star_part(open, 1 + file, cube.chunk_number()?.to_string(), open.range(cube, file)?)
    };
    cubes.iter().filter_map(at).collect()
}
