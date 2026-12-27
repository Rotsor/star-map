//! Which stars to load for the current view, and everything that the page remembers.

use super::decode::{BrickHeader, CubesJob, Identity, IdentifyJob};
use super::gpu::{StarGpu, MODE_COUNT};
use super::loader::{Failure, Loader, Output, Part};
use super::start_files::{
    checksum_text, read_cubes, read_details, CubesHeader, HipparcosStar, ShellHeader, NEAREST_PC, NUM_SHELLS,
    SHELL_G,
};
use super::view::{passes_cutoffs, Frames, PickedStar};
use crate::constellations::{all_constellations, Constellation};
use crate::controls::Controls;
use crate::dr4_packed::Contents;
use crate::dr4_store::{distance_range, Aabb, Dr4Cube, Dr4Distances, Dr4Index, NEARBY_PC};
use crate::gaia3d::{
    all_3d_landmarks, view_penalty, CacheBackend3D, Camera3D, Camera3DAnimation, ErrorBarMode,
    Gaia3DFrameStats, Gaia3DSettings, Landmark3D, Star3D, View3D, NEARBY_EXTRA_MAG, SPRITE_PAD,
};
use crate::wcs::Vec3;
use anyhow::{ensure, Context, Result};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;

/// Where the packed files are, on the same server as the page.
const DR4_URL: &str = "/gaia-dr4/";
/// Most blocks to load at once, about 1.4 MB.
const MAX_BLOCKS: usize = 16;
const RETRY_S: f64 = 2.0;
const MAX_RETRY_S: f64 = 60.0;
/// How long the pointer has to rest on a star before its number is looked up.
const HOVER_S: f64 = 0.12;
/// Stars to move to the graphics card per frame. More would make moving the camera less smooth.
const UPLOAD_BYTES: usize = 24 << 20;
const SUN: Vec3 = Vec3 { x: 0.0, y: 0.0, z: 0.0 };

/// Stars in video memory that belong together.
pub struct Brick {
    pub header: BrickHeader,
    /// Number of its first star there.
    pub start: u32,
    /// Stars that Gaia lacks.
    pub is_hipparcos: bool,
    /// Frame in which it was needed last.
    last_needed: u64,
}

pub struct OpenDr4 {
    pub index: Dr4Index,
    pub contents: Contents,
    header: CubesHeader,
}

/// Gaia DR4 and what is known about it.
pub struct Dr4State {
    pub open: Option<OpenDr4>,
    pub distances: Dr4Distances,
    /// Visible cubes whose stars are not loaded yet, and whether they are on their way.
    pub unloaded_visible: Vec<(Dr4Cube, bool)>,
    error: Option<String>,
}

impl Dr4State {
    /// What to show until the map is there.
    pub fn opening_text(&self) -> Option<String> {
        let is_opening = self.open.is_none() && self.error.is_none();
        is_opening.then(|| "Opening Gaia DR4...".to_string())
    }

    /// What is wrong with the server, if anything.
    pub fn problem(&self) -> Option<String> {
        self.error.clone()
    }
}

/// How far a file with bright stars is.
#[derive(Clone, Copy, PartialEq)]
enum ShellState {
    Missing,
    Pending,
    Loaded,
}

enum Job {
    Shell(u8),
    Cubes { cubes: Vec<Dr4Cube>, distances: Dr4Distances, canceled: bool },
    Identify(StarKey),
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

pub struct Gaia3DState {
    pub dr4: Dr4State,
    pub cache_backend: CacheBackend3D,
    pub camera: Camera3D,
    pub animation: Option<Camera3DAnimation>,
    pub settings: Gaia3DSettings,
    pub landmarks: Vec<Landmark3D>,
    pub constellations: Vec<Constellation>,
    pub selected_landmark: Option<usize>,
    pub selected_star: Option<Star3D>,
    pub controls: Controls,
    pub loading_keys: HashSet<String>,
    pub offline_mode: bool,
    pub last_stats: Gaia3DFrameStats,
    pub(crate) star_sprite: Option<egui::TextureHandle>,

    ctx: egui::Context,
    pub(super) gpu: StarGpu,
    pub(super) frames: Frames,
    loader: Loader,
    jobs: HashMap<u32, Job>,
    /// Stars from the files with bright stars. The last brick of the first file has those of Hipparcos.
    pub(super) shells: Vec<(u8, Brick)>,
    shell_states: [ShellState; NUM_SHELLS as usize],
    pub(super) hipparcos: Vec<HipparcosStar>,
    pub(super) cubes: BTreeMap<Dr4Cube, Brick>,
    /// Cubes that are being loaded.
    in_flight: HashSet<Dr4Cube>,
    /// Cubes for this view that are not loaded or lack parallax errors, most important first.
    missing: Vec<Dr4Cube>,
    /// How often loading a cube failed. These go last, so that one damaged block does not stop the rest.
    failures: HashMap<Dr4Cube, u32>,
    /// Cubes that need a download while downloads are paused.
    not_kept: HashSet<Dr4Cube>,
    retry_at: f64,
    retry_delay: f64,
    /// Files that are being downloaded.
    fetching: HashSet<&'static str>,
    has_details: bool,
    /// Whether there are more stars in view than the graphics card can keep.
    pub(super) is_full: bool,
    /// Share of the video memory for stars that a view may need.
    usable: f64,
    frame: u64,
    /// Bumped whenever loaded stars or running jobs change.
    epoch: u64,
    signature: Option<Signature>,
    count: Count,
    pub(super) identities: HashMap<StarKey, Option<Identity>>,
    /// The star under the pointer and since when it is there.
    pub(super) hovered: Option<(PickedStar, f64)>,
    selected: Option<PickedStar>,
    /// Bytes from the server so far.
    pub downloaded: u64,
}

impl Gaia3DState {
    pub fn new(ctx: egui::Context, gpu: StarGpu) -> Self {
        let mut state = Self {
            dr4: Dr4State {
                open: None,
                // The same choice as in the desktop app.
                distances: Dr4Distances::Spectrum,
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
            selected_star: None,
            controls: Controls::default(),
            loading_keys: HashSet::new(),
            offline_mode: false,
            last_stats: Gaia3DFrameStats::default(),
            star_sprite: None,
            gpu,
            frames: Frames::default(),
            loader: Loader::new(ctx.clone()),
            jobs: HashMap::new(),
            shells: Vec::new(),
            shell_states: [ShellState::Missing; NUM_SHELLS as usize],
            hipparcos: Vec::new(),
            cubes: BTreeMap::new(),
            in_flight: HashSet::new(),
            missing: Vec::new(),
            failures: HashMap::new(),
            not_kept: HashSet::new(),
            retry_at: 0.0,
            retry_delay: RETRY_S,
            fetching: HashSet::new(),
            has_details: false,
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
            ctx,
        };
        state.selected_landmark = state.landmarks.iter().position(|l| l.id == "solar_system");
        state.fetch("cubes.bin");
        state
    }

    fn fetch(&mut self, name: &'static str) {
        if self.fetching.insert(name) {
            self.loader.fetch(name);
        }
    }

    pub fn set_cache_backend(&mut self, _: CacheBackend3D) {}

    pub fn set_dr4_distances(&mut self, distances: Dr4Distances) {
        if self.dr4.distances != distances {
            self.dr4.distances = distances;
            // The new choice needs other cubes, and other stars of the same ones.
            for (_, brick) in std::mem::take(&mut self.cubes) {
                self.gpu.release(brick.start, brick.header.stars);
            }
            self.cancel_jobs(|_| true);
            self.epoch += 1;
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
        self.epoch += 1;
    }

    fn is_online(&self) -> bool {
        !self.offline_mode && self.settings.stream_visible_cells
    }

    // ------------------------------------------------------------------ Numbers for the panel

    /// The number of files with bright stars that are complete. Only then do they replace stars of cubes.
    pub(super) fn num_shells(&self) -> u8 {
        self.shell_states.iter().take_while(|s| **s == ShellState::Loaded).count() as u8
    }

    pub fn loaded_star_count(&self) -> usize {
        let (shells, kinds) = (self.num_shells(), self.dr4.distances as usize + 1);
        let bright = self.shells.iter().filter(|(shell, _)| *shell < shells);
        let bright: usize = bright.map(|(_, b)| b.header.kinds[..kinds].iter().sum::<usize>()).sum();
        let in_cubes = |b: &Brick| {
            b.header.stars - b.header.in_shells[..shells as usize].iter().sum::<usize>()
        };
        bright + self.cubes.values().map(in_cubes).sum::<usize>()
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
        self.missing.len()
    }

    pub fn active_tiered_jobs_count(&self) -> usize {
        self.jobs.values().filter(|j| !matches!(j, Job::Identify(_))).count()
    }

    pub fn in_flight_leaf_cells(&self) -> usize {
        self.active_streaming_unloaded_count()
    }

    pub fn disk_cached_cells_count(&self) -> usize {
        self.cubes.len()
    }

    // ------------------------------------------------------------------ What has arrived

    fn open(&mut self, file: &[u8]) -> Result<()> {
        let (header, contents, index) = read_cubes(file)?;
        self.loader.start_workers(&checksum_text(contents.checksum))?;
        self.dr4.open = Some(OpenDr4 { index, contents, header });
        self.shell_states[0] = ShellState::Pending;
        self.fetch(SHELL_FILES[0]);
        Ok(())
    }

    fn receive_files(&mut self) {
        while let Some((name, file)) = self.loader.next_file() {
            self.fetching.remove(name);
            let shell = SHELL_FILES.iter().position(|n| *n == name);
            let used = file.map_err(anyhow::Error::msg).and_then(|file| {
                if let Some(shell) = shell {
                    let id = self.loader.start_shell(shell as u8, &file)?;
                    self.jobs.insert(id, Job::Shell(shell as u8));
                    return Ok(());
                }
                let file = js_sys::Uint8Array::new(&file).to_vec();
                if name == "cubes.bin" {
                    return self.open(&file);
                }
                let open = self.dr4.open.as_mut().context("details.bin came too early")?;
                read_details(&file, &mut open.contents)?;
                self.has_details = true;
                Ok(())
            });
            if let Err(e) = used {
                self.dr4.error = Some(format!("{name}: {e:#}. Please reload the page"));
            }
            self.epoch += 1;
        }
    }

    fn receive(&mut self, now: f64) {
        self.receive_files();
        let mut bytes = 0;
        while bytes < UPLOAD_BYTES {
            let Some(done) = self.loader.next_done() else { return };
            self.epoch += 1;
            self.downloaded += done.downloaded;
            let Some(job) = self.jobs.remove(&done.id) else { continue };
            // A canceled one may have been started again.
            if let Job::Cubes { cubes, canceled: false, .. } = &job {
                cubes.iter().for_each(|c| {
                    self.in_flight.remove(c);
                });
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
                Err(Failure::Paused) => {
                    if let Job::Cubes { cubes, .. } = job {
                        self.not_kept.extend(cubes);
                    }
                }
                Err(Failure::Error(e)) => {
                    if let Job::Cubes { cubes, .. } = job {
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

    fn take_in(&mut self, job: Job, Output { header, stars }: Output) -> Result<()> {
        match job {
            Job::Shell(shell) => self.take_in_shell(shell, &header, &stars),
            Job::Identify(key) => {
                self.identities.insert(key, serde_json::from_str(&header)?);
                Ok(())
            }
            Job::Cubes { distances, .. } if distances != self.dr4.distances => Ok(()),
            Job::Cubes { cubes, .. } => {
                let headers: Vec<BrickHeader> = serde_json::from_str(&header)?;
                ensure!(headers.len() == cubes.len(), "a web worker lost some cubes");
                let mut rest = &stars[..];
                for (cube, header) in cubes.into_iter().zip(headers) {
                    let (this, others) = rest.split_at(header.stars * super::decode::GPU_STAR);
                    rest = others;
                    self.failures.remove(&cube);
                    if let Some(old) = self.cubes.remove(&cube) {
                        self.gpu.release(old.start, old.header.stars);
                    }
                    if let Some(start) = self.upload(this) {
                        let last_needed = self.frame;
                        let brick = Brick { header, start, is_hipparcos: false, last_needed };
                        self.cubes.insert(cube, brick);
                    }
                }
                Ok(())
            }
        }
    }

    fn take_in_shell(&mut self, shell: u8, header: &str, stars: &[u8]) -> Result<()> {
        let (header, bricks): (ShellHeader, Vec<BrickHeader>) = serde_json::from_str(header)?;
        let open = self.dr4.open.as_ref().context("no index")?;
        ensure!(
            header.checksum == checksum_text(open.contents.checksum),
            "the files of this page do not belong together. Please reload it"
        );
        let mut rest = stars;
        let add = |state: &mut Self, header: BrickHeader, stars: &[u8], is_hipparcos| {
            let start = state.upload(stars).context("the graphics card has too little memory")?;
            state.shells.push((shell, Brick { header, start, is_hipparcos, last_needed: u64::MAX }));
            anyhow::Ok(())
        };
        for header in bricks {
            let (this, others) = rest.split_at(header.stars * super::decode::GPU_STAR);
            rest = others;
            add(self, header, this, false)?;
        }
        if !header.hipparcos.is_empty() {
            let mut stars = Vec::new();
            let brick = super::view::hipparcos_brick(&header.hipparcos, &mut stars);
            add(self, brick, &stars, true)?;
            self.hipparcos = header.hipparcos;
        }
        self.shell_states[shell as usize] = ShellState::Loaded;
        Ok(())
    }

    /// Move stars to the graphics card, instead of those that were not needed for the longest time.
    fn upload(&mut self, stars: &[u8]) -> Option<u32> {
        loop {
            if let Some(start) = self.gpu.upload(stars) {
                return Some(start);
            }
            let unneeded = self.cubes.iter().filter(|(_, b)| b.last_needed < self.frame);
            let Some((&cube, _)) = unneeded.min_by_key(|(_, b)| b.last_needed) else {
                // There is room, but not in one piece.
                self.usable = (self.usable * 0.9).max(0.3);
                return None;
            };
            let brick = self.cubes.remove(&cube)?;
            self.gpu.release(brick.start, brick.header.stars);
        }
    }

    // ------------------------------------------------------------------ What to load

    fn cancel_jobs(&mut self, is_unwanted: impl Fn(&[Dr4Cube]) -> bool) {
        for (&id, job) in &mut self.jobs {
            if let Job::Cubes { cubes, canceled, .. } = job {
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
        };
        if self.signature != Some(signature) {
            self.signature = Some(signature);
            let view = self.camera.build_view(rect);
            self.plan(&view, signature.limits, needs_errors, online);
        }
        if online && now < self.retry_at {
            self.repaint_after(self.retry_at - now);
        } else {
            self.launch(needs_errors, online);
        }
    }

    fn repaint_after(&self, seconds: f64) {
        self.ctx.request_repaint_after(std::time::Duration::from_secs_f64(seconds + 0.01));
    }

    /// Find out which cubes and files with bright stars this view needs.
    fn plan(&mut self, view: &View3D, limits: (f64, f64), needs_errors: bool, online: bool) {
        let Some(open) = &self.dr4.open else { return };
        let is_missing = |cube: &Dr4Cube| {
            self.cubes.get(cube).is_none_or(|b| needs_errors && !b.header.has_errors)
        };
        let loaded = self.num_shells();
        let pending = self.shell_states.iter().take_while(|s| **s != ShellState::Missing).count() as u8;
        // More files with bright stars may cost less than the cubes that they replace.
        let mut best: Option<(u64, u8, Vec<Dr4Cube>)> = None;
        let mut bytes = 0;
        for shells in pending..=if online { NUM_SHELLS } else { pending } {
            if shells > pending {
                bytes += open.header.shell_bytes[shells as usize - 1];
                if best.as_ref().is_some_and(|(least, ..)| *least <= bytes) {
                    break;
                }
            }
            let cubes = self.cubes_in_view(open, view, limits, shells);
            let needed: Vec<Dr4Cube> = cubes.iter().copied().filter(is_missing).collect();
            let cost = bytes + open.bytes_of(&needed, needs_errors);
            if best.as_ref().is_none_or(|(least, ..)| cost < *least) {
                best = Some((cost, shells, cubes));
            }
        }
        let Some((_, shells, mut wanted)) = best else { return };

        // Only as many as fit on the graphics card.
        let distances = self.dr4.distances;
        let bright: usize = self.shells.iter().map(|(_, b)| b.header.stars).sum();
        let mut room = (self.gpu.max_stars().saturating_sub(bright) as f64 * self.usable) as u64;
        let fits = wanted.iter().position(|&cube| {
            let stars = open.index.stars_in(cube, distances);
            let is_too_much = stars > room;
            room = room.saturating_sub(stars);
            is_too_much
        });
        let too_many = wanted.split_off(fits.unwrap_or(wanted.len()));
        self.is_full = !too_many.is_empty();

        let mut missing: Vec<Dr4Cube> = wanted.iter().copied().filter(is_missing).collect();
        missing.sort_by_key(|c| self.failures.get(c).copied().unwrap_or(0));
        let wanted: HashSet<Dr4Cube> = wanted.into_iter().collect();
        // Until all bright stars are there, more cubes lack some.
        let shown = if shells == loaded { None } else { Some(self.cubes_in_view(open, view, limits, loaded)) };
        let shown = shown.unwrap_or_else(|| wanted.iter().copied().chain(too_many).collect());
        let unloaded: Vec<Dr4Cube> =
            shown.into_iter().filter(|c| !self.cubes.contains_key(c)).collect();

        for i in pending..shells {
            self.shell_states[i as usize] = ShellState::Pending;
            self.fetch(SHELL_FILES[i as usize]);
        }
        for cube in &wanted {
            if let Some(brick) = self.cubes.get_mut(cube) {
                brick.last_needed = self.frame;
            }
        }
        self.cancel_jobs(|cubes| !cubes.iter().any(|c| wanted.contains(c)));
        self.missing = missing;
        self.dr4.unloaded_visible = unloaded
            .into_iter()
            .map(|c| (c, online && (self.in_flight.contains(&c) || !wanted.contains(&c))))
            .collect();
        let is_loading = self.shell_states.contains(&ShellState::Pending) || loaded == 0;
        self.loading_keys = is_loading.then(|| "bright".to_string()).into_iter().collect();
    }

    /// Cubes that a view needs, most important first, if this many files with bright stars are loaded.
    fn cubes_in_view(
        &self,
        open: &OpenDr4,
        view: &View3D,
        limits: (f64, f64),
        shells: u8,
    ) -> Vec<Dr4Cube> {
        let (settings, pivot) = (&self.settings, self.camera.target);
        let frustum = view.frustum_of(view.rect.expand(SPRITE_PAD));
        let from_sun = view.eye.norm();
        // Whether any star that is not in these files can be bright enough.
        let has_more = |aabb: Aabb| {
            let Some(shell) = shells.checked_sub(1) else { return true };
            let (near, far) = distance_range(aabb, SUN);
            let limit = if near <= NEARBY_PC { limits.1 } else { limits.0 };
            let least = distance_range(aabb, view.eye).0;
            // The lowest possible ratio of the distances from here and from the Sun.
            let ratio = (1.0 - from_sun / near.max(NEAREST_PC)).max(least / far.max(0.05)).max(1e-9);
            SHELL_G[shell as usize] + 5.0 * ratio.log10() < limit
        };
        let keep = |aabb| passes_cutoffs(settings, pivot, aabb) && has_more(aabb);
        let mut ranked = Vec::new();
        open.index.visible(view.eye, &frustum, self.dr4.distances, limits, keep, |app_mag, cube| {
            let ((x0, x1), (y0, y1), (z0, z1)) = cube.aabb();
            let center = Vec3::new(x0 + x1, y0 + y1, z0 + z1).scale(0.5);
            ranked.push((app_mag + view_penalty(view, center), cube));
        });
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        ranked.into_iter().map(|(_, cube)| cube).collect()
    }

    /// Give the workers something to do.
    fn launch(&mut self, needs_errors: bool, online: bool) {
        if needs_errors && !self.has_details && !self.missing.is_empty() {
            self.fetch("details.bin");
            return;
        }
        let mut launched = false;
        while !self.loader.is_busy(false) {
            let wanted = |c: &&Dr4Cube| {
                !self.in_flight.contains(c) && (online || !self.not_kept.contains(c))
            };
            let Some(open) = &self.dr4.open else { return };
            let Some(&first) = self.missing.iter().find(wanted) else { break };
            // Cubes that share blocks or have neighboring ones are loaded together.
            let mut others: Vec<Dr4Cube> = self.missing.iter().filter(wanted).copied().collect();
            others.sort_unstable();
            let at = others.partition_point(|c| *c < first);
            let mut blocks = open.contents.blocks_of(first);
            let (mut start, mut end) = (at, at + 1);
            loop {
                let fits = |more: Range<usize>| {
                    let both = blocks.start.min(more.start)..blocks.end.max(more.end);
                    let touch = more.start <= blocks.end && blocks.start <= more.end;
                    (touch && both.len() <= MAX_BLOCKS).then_some(both)
                };
                let blocks_at = |i: usize| others.get(i).map(|&c| open.contents.blocks_of(c));
                if let Some(both) = blocks_at(end).and_then(fits) {
                    (blocks, end) = (both, end + 1);
                } else if let Some(both) = start.checked_sub(1).and_then(blocks_at).and_then(fits) {
                    (blocks, start) = (both, start - 1);
                } else {
                    break;
                }
            }
            let cubes = others[start..end].to_vec();
            let distances = self.dr4.distances;
            let job = CubesJob {
                blocks: open.contents.blocks[blocks.clone()].to_vec(),
                cubes: cubes.iter().map(|c| (c.first, c.level)).collect(),
                distances: distances as usize,
            };
            let render = open.parts(0, blocks.clone());
            let detail = needs_errors.then(|| open.parts(1, blocks));
            match self.loader.start("cubes", &job, [Some(&render), detail.as_deref()], !online) {
                Ok(id) => {
                    self.in_flight.extend(&cubes);
                    self.jobs.insert(id, Job::Cubes { cubes, distances, canceled: false });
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
            if pinned.catalog_id == 0 {
                *pinned = picked.identified(&self.identities);
            }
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
        let unknown = picked.filter(|p| p.star.catalog_id == 0 && p.brick_step > 0.0);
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
        if !self.has_details {
            self.fetch("details.bin");
            return;
        }
        let Some(open) = &self.dr4.open else { return };
        let p = picked.position;
        let mag = picked.words[3] as u16;
        // Positions are rounded once more for the graphics card.
        let tolerance = picked.brick_step + 1e-9 * p.norm();
        let blocks = open.contents.blocks_near(mag, p, tolerance);
        let job = IdentifyJob {
            blocks: blocks.iter().map(|&b| open.contents.blocks[b]).collect(),
            position: [p.x, p.y, p.z],
            tolerance,
            mag,
            color: (picked.words[0] >> 24) as u8,
            quality: (picked.words[1] >> 24) as u8,
        };
        let parts = |file| -> Vec<Part> {
            blocks.iter().flat_map(|&b| open.parts(file, b..b + 1)).collect()
        };
        let (render, detail) = (parts(0), parts(1));
        match self.loader.start("identify", &job, [Some(&render), Some(&detail)], !online) {
            Ok(id) => {
                self.jobs.insert(id, Job::Identify(key));
            }
            Err(e) => self.dr4.error = Some(format!("{e:#}")),
        }
    }
}

const SHELL_FILES: [&str; NUM_SHELLS as usize] = ["stars0.bin", "stars1.bin", "stars2.bin"];

impl OpenDr4 {
    /// Where these blocks are in `render.bin` (0) or `detail.bin` (1).
    fn parts(&self, file: usize, blocks: Range<usize>) -> Vec<Part> {
        let name = ["render", "detail"][file];
        let part = |b: usize| {
            let block = &self.contents.blocks[b];
            Part {
                url: format!("{DR4_URL}{name}.bin"),
                key: format!("{DR4_URL}{name}.bin/{b}"),
                offset: block.offsets[file],
                bytes: block.bytes[file],
            }
        };
        blocks.map(part).collect()
    }

    /// Size of the download for some cubes.
    fn bytes_of(&self, cubes: &[Dr4Cube], with_details: bool) -> u64 {
        let mut ranges: Vec<Range<usize>> = cubes.iter().map(|&c| self.contents.blocks_of(c)).collect();
        ranges.sort_unstable_by_key(|r| r.start);
        let (mut sum, mut done) = (0u64, 0);
        for r in ranges {
            let blocks = &self.contents.blocks[r.start.max(done)..r.end.max(done).max(r.start)];
            sum += blocks.iter().map(|b| b.bytes[0] as u64).sum::<u64>();
            done = done.max(r.end);
        }
        // `detail.bin` is a bit smaller.
        if with_details { sum * 7 / 4 } else { sum }
    }
}
