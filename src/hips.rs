use crate::catalog::{HdrSurveyMode, SkySurvey, SurveyFrame};
use crate::wcs::{galactic_to_icrs, icrs_to_galactic, radec_rad_to_vec, vec_to_radec_rad, CameraView, Vec3};
use crossbeam_channel::{unbounded, Receiver};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

const HIPS_NUM_WORKERS: usize = 8;
/// Cap pending off-screen jobs so panning/network drops can NEVER pile up a 776-deep FIFO backlog.
const HIPS_MAX_PENDING_JOBS: usize = 160;
/// Cap raw floating-point HDR tiles kept in RAM (~3 MB each for RGB FITS).
const HIPS_MAX_RAW_HDR_TILES: usize = 160;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HdrColormap {
    Inferno,
    GoldBlue,
    Ice,
    Grayscale,
}

impl HdrColormap {
    pub const ALL: [HdrColormap; 4] = [
        HdrColormap::Inferno,
        HdrColormap::GoldBlue,
        HdrColormap::Ice,
        HdrColormap::Grayscale,
    ];

    pub fn label(self) -> &'static str {
        crate::i18n::t(match self {
            HdrColormap::Inferno => "Inferno",
            HdrColormap::GoldBlue => "Gold / Blue",
            HdrColormap::Ice => "Deep Ice",
            HdrColormap::Grayscale => "Grayscale",
        })
    }
}

/// Live HDR tone-mapping & mip-blending settings for 32-bit floating-point FITS HiPS layers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HdrToneSettings {
    /// Exposure shift in EV stops (-3.0..+3.5)
    pub exposure_ev: f32,
    /// Lupton asinh stretch softness Q (1.0..40.0)
    pub asinh_q: f32,
    /// Output gamma (0.5..2.0)
    pub gamma: f32,
    /// Smooth per-order EV boost for sparse high-order Gaia tiles (0.0..1.5)
    pub zoom_boost_ev: f32,
    /// Linear-light Gaussian star PSF bloom before tonemapping on high-order Gaia tiles (0.0..1.5)
    pub star_bloom: f32,
    /// Colormap used for scalar float FITS (e.g. Gaia Star Density)
    pub colormap: HdrColormap,
    /// Smoothly cross-fade between `Norder` and `Norder - 1` instead of stepping abruptly
    pub mip_crossfade: bool,
}

impl Default for HdrToneSettings {
    fn default() -> Self {
        Self {
            exposure_ev: 0.0,
            asinh_q: 12.0,
            gamma: 1.0,
            zoom_boost_ev: 0.0,
            star_bloom: 0.20,
            colormap: HdrColormap::Inferno,
            mip_crossfade: true,
        }
    }
}

#[derive(Clone)]
enum RawHdrTile {
    Rgb {
        r: Arc<Vec<f32>>,
        g: Arc<Vec<f32>>,
        b: Arc<Vec<f32>>,
    },
    Scalar(Arc<Vec<f32>>),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HipsTileKey {
    pub survey_id: String,
    pub order: u8,
    pub ipix: u64,
}

enum FetchKind {
    Image {
        url: String,
        cache_path: PathBuf,
    },
    FitsScalar {
        url: String,
        cache_path: PathBuf,
    },
    FitsRgb {
        urls: [String; 3],
        cache_paths: [PathBuf; 3],
    },
}

struct FetchJob {
    key: HipsTileKey,
    kind: FetchKind,
    generation: u64,
}

enum TileOutcome {
    Loaded {
        image: egui::ColorImage,
        raw_hdr: Option<RawHdrTile>,
        tonemap_version: u64,
        from_disk: bool,
    },
    NotFound,
    Cancelled,
    TransientError(String),
}

struct FetchResult {
    key: HipsTileKey,
    outcome: TileOutcome,
}

struct CachedTexture {
    handle: egui::TextureHandle,
    last_used_frame: u64,
    bytes: usize,
    raw_hdr: Option<RawHdrTile>,
    tonemap_version: u64,
}

#[derive(Debug, Clone)]
pub struct NetworkErrorEntry {
    pub elapsed_secs: f32,
    pub source: String,
    pub message: String,
}

fn build_hips_http_client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(25))
        .pool_idle_timeout(Duration::from_secs(30))
        .user_agent("RomanStarMapExplorer/0.1 (Rust; Astronomy Viewer)")
        .build()
        .expect("HTTP client")
}

pub struct HipsManager {
    cache_root: PathBuf,
    pending_queue: Arc<(Mutex<VecDeque<FetchJob>>, Condvar)>,
    queue_generation: Arc<AtomicU64>,
    http_client: Arc<RwLock<reqwest::blocking::Client>>,
    hdr_state: Arc<RwLock<(HdrToneSettings, u64)>>,
    active_workers: Arc<AtomicUsize>,
    result_rx: Receiver<FetchResult>,
    textures: HashMap<HipsTileKey, CachedTexture>,
    in_flight: HashSet<HipsTileKey>,
    /// Tiles on sparse overlays (Rubin, Hubble) that returned HTTP 404 (empty sky — never retry, prune descendants!).
    empty_tiles: HashSet<HipsTileKey>,
    failed: HashMap<HipsTileKey, u64>,
    max_gpu_tiles: usize,
    started_at: Instant,
    pub total_fetched_disk_or_net: usize,
    pub total_net_ok: usize,
    pub total_disk_hits: usize,
    pub total_not_found: usize,
    pub total_errors: usize,
    pub recent_errors: VecDeque<NetworkErrorEntry>,
    pub in_flight_count: usize,
    pub queued_count: usize,
    pub active_worker_count: usize,
    /// When true, serves already-cached disk tiles normally but pauses all new network HTTP fetches.
    pub offline_mode: bool,
}

impl HipsManager {
    pub fn new(cache_root: impl AsRef<Path>, ctx_repaint: Option<egui::Context>) -> Self {
        let cache_root = cache_root.as_ref().to_path_buf();
        let pending_queue = Arc::new((Mutex::new(VecDeque::<FetchJob>::new()), Condvar::new()));
        let queue_generation = Arc::new(AtomicU64::new(1));
        let http_client = Arc::new(RwLock::new(build_hips_http_client()));
        let hdr_state = Arc::new(RwLock::new((HdrToneSettings::default(), 1u64)));
        let active_workers = Arc::new(AtomicUsize::new(0));
        let (result_tx, result_rx) = unbounded::<FetchResult>();

        for _ in 0..HIPS_NUM_WORKERS {
            let queue = Arc::clone(&pending_queue);
            let gen_ctr = Arc::clone(&queue_generation);
            let client_lock = Arc::clone(&http_client);
            let hdr_lock = Arc::clone(&hdr_state);
            let active_ctr = Arc::clone(&active_workers);
            let tx = result_tx.clone();
            let repaint_ctx = ctx_repaint.clone();

            thread::spawn(move || loop {
                let job = {
                    let (lock, cvar) = &*queue;
                    let mut q = lock.lock().unwrap();
                    while q.is_empty() {
                        q = cvar.wait(q).unwrap();
                    }
                    // Pop from the BACK (LIFO) so tiles requested by the current viewport
                    // ALWAYS execute ahead of stale tiles from earlier panning!
                    q.pop_back().unwrap()
                };

                if job.generation < gen_ctr.load(Ordering::Relaxed) {
                    let _ = tx.send(FetchResult {
                        key: job.key,
                        outcome: TileOutcome::Cancelled,
                    });
                    continue;
                }

                active_ctr.fetch_add(1, Ordering::Relaxed);
                let client = client_lock.read().unwrap().clone();
                let (hdr_cfg, hdr_ver) = *hdr_lock.read().unwrap();
                let outcome = match &job.kind {
                    FetchKind::Image { url, cache_path } => {
                        load_or_fetch_hips_tile(&client, url, cache_path)
                    }
                    FetchKind::FitsScalar { url, cache_path } => load_or_fetch_fits_scalar_tile(
                        &client,
                        url,
                        cache_path,
                        job.key.order,
                        &hdr_cfg,
                        hdr_ver,
                    ),
                    FetchKind::FitsRgb { urls, cache_paths } => load_or_fetch_fits_rgb_tile(
                        &client,
                        urls,
                        cache_paths,
                        job.key.order,
                        &hdr_cfg,
                        hdr_ver,
                    ),
                };
                active_ctr.fetch_sub(1, Ordering::Relaxed);

                let _ = tx.send(FetchResult {
                    key: job.key,
                    outcome,
                });
                if let Some(c) = &repaint_ctx {
                    c.request_repaint();
                }
            });
        }

        Self {
            cache_root,
            pending_queue,
            queue_generation,
            http_client,
            hdr_state,
            active_workers,
            result_rx,
            textures: HashMap::new(),
            in_flight: HashSet::new(),
            empty_tiles: HashSet::new(),
            failed: HashMap::new(),
            max_gpu_tiles: 1024,
            started_at: Instant::now(),
            total_fetched_disk_or_net: 0,
            total_net_ok: 0,
            total_disk_hits: 0,
            total_not_found: 0,
            total_errors: 0,
            recent_errors: VecDeque::new(),
            in_flight_count: 0,
            queued_count: 0,
            active_worker_count: 0,
            offline_mode: false,
        }
    }

    pub fn set_offline_mode(&mut self, offline: bool) {
        if self.offline_mode == offline {
            return;
        }
        self.offline_mode = offline;
        if offline {
            // Flush queued network jobs immediately while preserving disk cache
            self.queue_generation.fetch_add(1, Ordering::Relaxed);
            let (lock, _) = &*self.pending_queue;
            let mut q = lock.lock().unwrap();
            for job in q.drain(..) {
                self.in_flight.remove(&job.key);
            }
            self.queued_count = 0;
        }
    }

    /// Update live HDR tone-mapping parameters. Cached raw 32-bit float FITS tiles will
    /// instantaneously re-tonemap in RAM on the next frames with ZERO network traffic!
    pub fn set_hdr_settings(&mut self, settings: HdrToneSettings) {
        if let Ok(mut guard) = self.hdr_state.write() {
            if guard.0 != settings {
                guard.0 = settings;
                guard.1 += 1;
            }
        }
    }

    /// Immediately flush any stale queued HiPS requests, replace the HTTP connection pool
    /// (dropping any zombie TCP sockets after a network outage), and clear retry cooldowns.
    pub fn reset_and_retry(&mut self, clear_empty_404s: bool) {
        self.queue_generation.fetch_add(1, Ordering::Relaxed);
        {
            let (lock, _) = &*self.pending_queue;
            let mut q = lock.lock().unwrap();
            for job in q.drain(..) {
                self.in_flight.remove(&job.key);
            }
        }
        // Also clear `in_flight` & `failed` so currently visible tiles immediately re-enqueue
        // on the fresh HTTP client without waiting for any wedged worker socket.
        self.in_flight.clear();
        self.failed.clear();
        if clear_empty_404s {
            self.empty_tiles.clear();
        }
        if let Ok(mut guard) = self.http_client.write() {
            *guard = build_hips_http_client();
        }
        self.in_flight_count = 0;
        self.queued_count = 0;
    }

    pub fn clear_error_log(&mut self) {
        self.recent_errors.clear();
    }

    /// Drain newly decoded tiles and upload up to `max_uploads` per frame to the GPU.
    pub fn poll_uploads(&mut self, ctx: &egui::Context, frame_idx: u64) -> bool {
        let mut uploaded_any = false;
        let max_uploads = 16;
        let mut uploads = 0;
        let mut drained = 0;

        while uploads < max_uploads && drained < 256 {
            match self.result_rx.try_recv() {
                Ok(res) => {
                    drained += 1;
                    self.in_flight.remove(&res.key);
                    match res.outcome {
                        TileOutcome::Loaded {
                            image: color_img,
                            raw_hdr,
                            tonemap_version,
                            from_disk,
                        } => {
                            let bytes = color_img.size[0] * color_img.size[1] * 4;
                            let name = format!(
                                "hips_{}_{}_{}",
                                res.key.survey_id, res.key.order, res.key.ipix
                            );
                            let handle =
                                ctx.load_texture(name, color_img, egui::TextureOptions::LINEAR);
                            self.textures.insert(
                                res.key,
                                CachedTexture {
                                    handle,
                                    last_used_frame: frame_idx,
                                    bytes,
                                    raw_hdr,
                                    tonemap_version,
                                },
                            );
                            self.total_fetched_disk_or_net += 1;
                            if from_disk {
                                self.total_disk_hits += 1;
                            } else {
                                self.total_net_ok += 1;
                            }
                            uploaded_any = true;
                            uploads += 1;
                        }
                        TileOutcome::NotFound => {
                            self.total_not_found += 1;
                            self.empty_tiles.insert(res.key);
                        }
                        TileOutcome::Cancelled => {}
                        TileOutcome::TransientError(err_msg) => {
                            self.total_errors += 1;
                            let src = format!(
                                "{}/N{}/{}",
                                res.key.survey_id, res.key.order, res.key.ipix
                            );
                            self.recent_errors.push_front(NetworkErrorEntry {
                                elapsed_secs: self.started_at.elapsed().as_secs_f32(),
                                source: src,
                                message: err_msg,
                            });
                            while self.recent_errors.len() > 14 {
                                self.recent_errors.pop_back();
                            }
                            self.failed.insert(res.key, frame_idx);
                        }
                    }
                }
                Err(_) => break,
            }
        }

        self.active_worker_count = self.active_workers.load(Ordering::Relaxed);
        self.queued_count = {
            let (lock, _) = &*self.pending_queue;
            lock.lock().map(|q| q.len()).unwrap_or(0)
        };
        self.in_flight_count = self.queued_count + self.active_worker_count;

        // Live HDR re-tonemapping: if the user dragged any HDR slider, re-tonemap up to 8
        // most-recently-used HDR tiles per frame directly from cached 32-bit floats (0 network!).
        let (hdr_cfg, hdr_ver) = *self.hdr_state.read().unwrap();
        let mut stale_hdr: Vec<(HipsTileKey, u64)> = self
            .textures
            .iter()
            .filter(|(_, v)| v.raw_hdr.is_some() && v.tonemap_version != hdr_ver)
            .map(|(k, v)| (k.clone(), v.last_used_frame))
            .collect();
        if !stale_hdr.is_empty() {
            // Re-tonemap visible (most-recently-used) tiles first so dragging sliders feels instant!
            stale_hdr.sort_by(|a, b| b.1.cmp(&a.1));
            for (k, _) in stale_hdr.into_iter().take(8) {
                if let Some(tex) = self.textures.get_mut(&k) {
                    if let Some(raw) = &tex.raw_hdr {
                        let img = tonemap_hdr_tile(raw, k.order, &hdr_cfg);
                        tex.handle.set(img, egui::TextureOptions::LINEAR);
                        tex.tonemap_version = hdr_ver;
                        uploaded_any = true;
                    }
                }
            }
        }

        // Cap raw float HDR tiles in RAM (~3 MB each for RGB FITS) so memory stays tidy
        let hdr_count = self
            .textures
            .values()
            .filter(|v| v.raw_hdr.is_some())
            .count();
        if hdr_count > HIPS_MAX_RAW_HDR_TILES {
            let mut hdr_cands: Vec<(HipsTileKey, u64)> = self
                .textures
                .iter()
                .filter(|(k, v)| {
                    v.raw_hdr.is_some() && k.order >= 1 && v.last_used_frame + 3 < frame_idx
                })
                .map(|(k, v)| (k.clone(), v.last_used_frame))
                .collect();
            hdr_cands.sort_by_key(|(_, f)| *f);
            let drop_n = hdr_count.saturating_sub(HIPS_MAX_RAW_HDR_TILES - 16);
            for (k, _) in hdr_cands.into_iter().take(drop_n) {
                self.textures.remove(&k);
            }
        }

        // Thrash-proof LRU eviction: never evict order 0/1 base tiles OR tiles used in the last 3 frames
        if self.textures.len() > self.max_gpu_tiles {
            let mut candidates: Vec<(HipsTileKey, u64)> = self
                .textures
                .iter()
                .filter(|(k, v)| k.order >= 2 && v.last_used_frame + 3 < frame_idx)
                .map(|(k, v)| (k.clone(), v.last_used_frame))
                .collect();
            candidates.sort_by_key(|(_, f)| *f);
            let to_remove = self.textures.len().saturating_sub(self.max_gpu_tiles - 48);
            for (k, _) in candidates.into_iter().take(to_remove) {
                self.textures.remove(&k);
            }
        }

        uploaded_any
    }

    /// Continuous fractional HiPS order for smooth trilinear-like mip cross-fading.
    /// For heavy 32-bit FITS layers, biases slightly coarser (-0.45) so mip transitions happen
    /// cleanly inside the cross-fade window instead of hitting `max_visible_tiles` abruptly!
    pub fn choose_order_continuous(survey: &SkySurvey, view: &CameraView) -> f64 {
        let deg_per_px = view.deg_per_physical_pixel().max(1e-8);
        let bias = if survey.hdr_mode().is_some() { -0.45 } else { 0.0 };
        let ideal = ((58.632 / 512.0) / deg_per_px).log2() + bias;
        ideal.clamp(survey.min_order as f64, survey.max_order as f64)
    }

    /// Choose optimal HiPS HEALPix order for the current viewport physical pixel resolution.
    /// Switches up to the next order as soon as it outperforms the coarser order (>= 1.0 texel/phys px).
    pub fn choose_order(survey: &SkySurvey, view: &CameraView) -> u8 {
        Self::choose_order_continuous(survey, view)
            .ceil()
            .clamp(survey.min_order as f64, survey.max_order as f64) as u8
    }

    /// Compute the optimal HiPS order and the COMPLETE list of visible HEALPix cells for `view`.
    /// Never truncates visible cells (which would leave Morton Z-order black zigzags!): instead,
    /// frustum-culls off-screen cells and steps down `order` by 1 if on-screen cell count exceeds budget.
    pub fn choose_order_and_visible_cells(
        survey: &SkySurvey,
        view: &CameraView,
        rect: egui::Rect,
    ) -> (u8, Vec<u64>) {
        let mut order = Self::choose_order(survey, view);
        // Generous enough for 4K HiDPI monitors so mip transitions stay inside the smooth
        // cross-fade band instead of getting forcibly stepped down and skipping the fade!
        let max_visible_tiles = match survey.hdr_mode() {
            Some(HdrSurveyMode::GaiaRgb { .. }) => 80usize,
            Some(HdrSurveyMode::ScalarFits) => 110usize,
            None => 180usize,
        };

        loop {
            let candidates = Self::cone_cells(survey, view, order);
            let visible: Vec<u64> = candidates
                .into_iter()
                .filter(|&ipix| hips_cell_intersects_rect(order, ipix, survey.frame, view, rect))
                .collect();

            if visible.len() <= max_visible_tiles || order <= survey.min_order {
                return (order, visible);
            }
            // Step down 1 order (4x fewer tiles) while preserving 100% full-viewport sky coverage!
            order -= 1;
        }
    }

    /// Compute raw HEALPix cells covering the viewport cone at `order` (used by verifier & culling).
    pub fn visible_cells(survey: &SkySurvey, view: &CameraView, order: u8) -> Vec<u64> {
        Self::cone_cells(survey, view, order)
    }

    fn cone_cells(survey: &SkySurvey, view: &CameraView, order: u8) -> Vec<u64> {
        let radius_rad = view.bounding_radius_rad();
        if order <= 1 && radius_rad > 0.75 {
            let count = 12u64 * (1u64 << (2 * order));
            return (0..count).collect();
        }
        if order == 2 && radius_rad > 1.35 {
            return (0..192u64).collect();
        }

        // Convert camera center to the survey's native coordinate frame (ICRS or Galactic)
        let center_in_frame = match survey.frame {
            SurveyFrame::Equatorial => view.center,
            SurveyFrame::Galactic => icrs_to_galactic(view.center),
        };
        let (lon_rad, lat_rad) = vec_to_radec_rad(center_in_frame);

        if radius_rad >= std::f64::consts::FRAC_PI_2 * 1.45 {
            let count = 12u64 * (1u64 << (2 * order));
            if count <= 768 {
                return (0..count).collect();
            }
        }

        // Add one cell-radius safety margin so large coarse cells straddling the cone edge are never missed
        let cell_radius_rad = (std::f64::consts::PI / 3.0) / (1u64 << order) as f64;
        let query_radius = (radius_rad + cell_radius_rad).min(std::f64::consts::PI);

        let layer = cdshealpix::nested::get(order);
        let bmoc = layer.cone_coverage_approx(lon_rad, lat_rad, query_radius);
        bmoc.flat_iter().collect()
    }

    /// Returns true if `(order, ipix)` itself OR any coarser ancestor returned HTTP 404.
    /// Used to avoid issuing redundant HTTP requests for empty sky or beyond an image's max order.
    pub fn is_known_empty(&self, survey: &SkySurvey, order: u8, ipix: u64) -> bool {
        if !survey.is_sparse_overlay {
            return false;
        }
        let mut cur_order = order;
        let mut cur_ipix = ipix;
        loop {
            let k = HipsTileKey {
                survey_id: survey.id.to_string(),
                order: cur_order,
                ipix: cur_ipix,
            };
            if self.empty_tiles.contains(&k) {
                return true;
            }
            if cur_order <= survey.min_order {
                break;
            }
            cur_order -= 1;
            cur_ipix >>= 2;
        }
        false
    }

    /// For a sparse overlay tile `(order, ipix)` that returned 404 (e.g. zooming deeper than a
    /// specific Hubble mosaic's native `Norder`), walk UP to find the highest ancestor order that
    /// actually exists:
    /// - If already loaded in GPU cache, returns `Some((TextureId, uv_min, uv_max))` so the image
    ///   NEVER disappears when zooming in past its max resolution!
    /// - If the highest non-404 ancestor isn't loaded yet, queues it automatically so jumping
    ///   straight to deep zoom discovers and fetches the target's exact best available `Norder`!
    pub fn resolve_best_sparse_ancestor(
        &mut self,
        survey: &SkySurvey,
        order: u8,
        ipix: u64,
        frame_idx: u64,
    ) -> Option<(egui::TextureId, (f32, f32), (f32, f32))> {
        let mut cur_order = order;
        let mut cur_ipix = ipix;
        let mut dx0 = 0.0_f64;
        let mut dy0 = 0.0_f64;
        let mut span = 1.0_f64;
        let mut requested_one = false;

        while cur_order > survey.min_order {
            let child_bits = (cur_ipix & 0b11) as u8;
            let bx = (child_bits & 1) as f64;
            let by = ((child_bits >> 1) & 1) as f64;
            dx0 = (dx0 + bx) * 0.5;
            dy0 = (dy0 + by) * 0.5;
            span *= 0.5;
            cur_order -= 1;
            cur_ipix >>= 2;

            let anc_key = HipsTileKey {
                survey_id: survey.id.to_string(),
                order: cur_order,
                ipix: cur_ipix,
            };
            if let Some(tex) = self.textures.get_mut(&anc_key) {
                tex.last_used_frame = frame_idx;
                let u_min = dy0 as f32;
                let u_max = (dy0 + span) as f32;
                let v_min = dx0 as f32;
                let v_max = (dx0 + span) as f32;
                return Some((tex.handle.id(), (u_min, v_min), (u_max, v_max)));
            }
            // If this ancestor hasn't been proven empty yet, request it (at most 1 per walk)
            // so jumping straight to Norder 14 automatically discovers a Norder 11/12 Hubble image!
            if !requested_one && !self.is_known_empty(survey, cur_order, cur_ipix) {
                self.request_tile(survey, cur_order, cur_ipix, frame_idx);
                requested_one = true;
            }
        }
        None
    }

    /// Queue a HiPS tile for background download/load if not already cached, empty, or in flight.
    pub fn request_tile(&mut self, survey: &SkySurvey, order: u8, ipix: u64, frame_idx: u64) {
        if self.is_known_empty(survey, order, ipix) {
            return;
        }
        let key = HipsTileKey {
            survey_id: survey.id.to_string(),
            order,
            ipix,
        };
        if let Some(tex) = self.textures.get_mut(&key) {
            tex.last_used_frame = frame_idx;
            return;
        }
        if self.in_flight.contains(&key) {
            return;
        }
        if let Some(&fail_frame) = self.failed.get(&key) {
            // Retry failed tiles occasionally after ~600 frames (~10s)
            if frame_idx.saturating_sub(fail_frame) < 600 {
                return;
            }
        }

        let dir_idx = (ipix / 10_000) * 10_000;
        let kind = match survey.hdr_mode() {
            Some(HdrSurveyMode::GaiaRgb {
                rp_url,
                g_url,
                bp_url,
            }) => {
                let urls = [
                    format!("{}/Norder{}/Dir{}/Npix{}.fits", rp_url, order, dir_idx, ipix),
                    format!("{}/Norder{}/Dir{}/Npix{}.fits", g_url, order, dir_idx, ipix),
                    format!("{}/Norder{}/Dir{}/Npix{}.fits", bp_url, order, dir_idx, ipix),
                ];
                let cache_paths = [
                    self.cache_root
                        .join("gaia_dr3_rp_fits")
                        .join(format!("Norder{}", order))
                        .join(format!("Dir{}", dir_idx))
                        .join(format!("Npix{}.fits", ipix)),
                    self.cache_root
                        .join("gaia_dr3_g_fits")
                        .join(format!("Norder{}", order))
                        .join(format!("Dir{}", dir_idx))
                        .join(format!("Npix{}.fits", ipix)),
                    self.cache_root
                        .join("gaia_dr3_bp_fits")
                        .join(format!("Norder{}", order))
                        .join(format!("Dir{}", dir_idx))
                        .join(format!("Npix{}.fits", ipix)),
                ];
                FetchKind::FitsRgb { urls, cache_paths }
            }
            Some(HdrSurveyMode::ScalarFits) => {
                let url = format!(
                    "{}/Norder{}/Dir{}/Npix{}.fits",
                    survey.base_url, order, dir_idx, ipix
                );
                let cache_path = self
                    .cache_root
                    .join(survey.id)
                    .join(format!("Norder{}", order))
                    .join(format!("Dir{}", dir_idx))
                    .join(format!("Npix{}.fits", ipix));
                FetchKind::FitsScalar { url, cache_path }
            }
            None => {
                let url = format!(
                    "{}/Norder{}/Dir{}/Npix{}.{}",
                    survey.base_url, order, dir_idx, ipix, survey.tile_ext
                );
                let cache_path = self
                    .cache_root
                    .join(survey.id)
                    .join(format!("Norder{}", order))
                    .join(format!("Dir{}", dir_idx))
                    .join(format!("Npix{}.{}", ipix, survey.tile_ext));
                FetchKind::Image { url, cache_path }
            }
        };

        if self.offline_mode {
            let on_disk = match &kind {
                FetchKind::Image { cache_path, .. } => cache_path.exists(),
                FetchKind::FitsScalar { cache_path, .. } => cache_path.exists(),
                FetchKind::FitsRgb { cache_paths, .. } => cache_paths.iter().all(|p| p.exists()),
            };
            if !on_disk {
                return;
            }
        }

        let generation = self.queue_generation.load(Ordering::Relaxed);
        let (lock, cvar) = &*self.pending_queue;
        {
            let mut q = lock.lock().unwrap();
            // If the queue is full (e.g. rapid panning or slow/dropped connection), evict the
            // OLDEST stale job from the front so current on-screen tiles NEVER stall behind dead requests!
            while q.len() >= HIPS_MAX_PENDING_JOBS {
                if let Some(evicted) = q.pop_front() {
                    self.in_flight.remove(&evicted.key);
                }
            }
            q.push_back(FetchJob {
                key: key.clone(),
                kind,
                generation,
            });
            self.in_flight.insert(key);
            self.queued_count = q.len();
        }
        cvar.notify_one();
    }

    /// Ensure all 12 order-0 base tiles of the active survey are always warm in cache.
    pub fn warm_base_tiles(&mut self, survey: &SkySurvey, frame_idx: u64) {
        if survey.min_order == 0 {
            for ipix in 0..12u64 {
                self.request_tile(survey, 0, ipix, frame_idx);
            }
        }
    }

    /// Peek if a specific HiPS tile is already uploaded to the GPU without issuing a fetch.
    pub fn peek_tile(
        &mut self,
        survey_id: &str,
        order: u8,
        ipix: u64,
        frame_idx: u64,
    ) -> Option<egui::TextureId> {
        let key = HipsTileKey {
            survey_id: survey_id.to_string(),
            order,
            ipix,
        };
        if let Some(tex) = self.textures.get_mut(&key) {
            tex.last_used_frame = frame_idx;
            return Some(tex.handle.id());
        }
        None
    }

    /// Look up a texture for `(order, ipix)`, or walk up ancestors `(order-k, ipix >> 2k)`
    /// returning `(TextureId, uv_min, uv_max)` in the ancestor's JPEG UV space!
    pub fn resolve_tile_or_ancestor(
        &mut self,
        survey: &SkySurvey,
        order: u8,
        ipix: u64,
        frame_idx: u64,
    ) -> Option<(egui::TextureId, (f32, f32), (f32, f32))> {
        // Fast path: exact tile is loaded
        let exact_key = HipsTileKey {
            survey_id: survey.id.to_string(),
            order,
            ipix,
        };
        if let Some(tex) = self.textures.get_mut(&exact_key) {
            tex.last_used_frame = frame_idx;
            return Some((tex.handle.id(), (0.0, 0.0), (1.0, 1.0)));
        }

        // Request exact tile
        self.request_tile(survey, order, ipix, frame_idx);

        // Walk up ancestors to find a loaded coarse tile and compute exact sub-UV rect
        let mut cur_order = order;
        let mut cur_ipix = ipix;
        let mut dx0 = 0.0_f64;
        let mut dy0 = 0.0_f64;
        let mut span = 1.0_f64;

        while cur_order > survey.min_order {
            let child_bits = (cur_ipix & 0b11) as u8;
            // In HEALPix NESTED Morton Z-order:
            // bit 0 = x (dx), bit 1 = y (dy):
            // 0 -> (0,0), 1 -> (1,0), 2 -> (0,1), 3 -> (1,1)
            let bx = (child_bits & 1) as f64;
            let by = ((child_bits >> 1) & 1) as f64;
            dx0 = (dx0 + bx) * 0.5;
            dy0 = (dy0 + by) * 0.5;
            span *= 0.5;
            cur_order -= 1;
            cur_ipix >>= 2;

            let anc_key = HipsTileKey {
                survey_id: survey.id.to_string(),
                order: cur_order,
                ipix: cur_ipix,
            };
            if let Some(tex) = self.textures.get_mut(&anc_key) {
                tex.last_used_frame = frame_idx;
                // Verified IVOA HiPS JPEG UV mapping: u = dy, v = dx
                let u_min = dy0 as f32;
                let u_max = (dy0 + span) as f32;
                let v_min = dx0 as f32;
                let v_max = (dx0 + span) as f32;
                return Some((tex.handle.id(), (u_min, v_min), (u_max, v_max)));
            }
        }

        None
    }

    /// Look up the nearest already-in-GPU coarser ancestor (`order - 1` or higher) WITHOUT
    /// triggering any new network fetches. Used for smooth trilinear-like mip cross-fading!
    pub fn peek_coarser_ancestor(
        &mut self,
        survey: &SkySurvey,
        order: u8,
        ipix: u64,
        frame_idx: u64,
    ) -> Option<(egui::TextureId, (f32, f32), (f32, f32))> {
        let mut cur_order = order;
        let mut cur_ipix = ipix;
        let mut dx0 = 0.0_f64;
        let mut dy0 = 0.0_f64;
        let mut span = 1.0_f64;

        while cur_order > survey.min_order {
            let child_bits = (cur_ipix & 0b11) as u8;
            let bx = (child_bits & 1) as f64;
            let by = ((child_bits >> 1) & 1) as f64;
            dx0 = (dx0 + bx) * 0.5;
            dy0 = (dy0 + by) * 0.5;
            span *= 0.5;
            cur_order -= 1;
            cur_ipix >>= 2;

            let anc_key = HipsTileKey {
                survey_id: survey.id.to_string(),
                order: cur_order,
                ipix: cur_ipix,
            };
            if let Some(tex) = self.textures.get_mut(&anc_key) {
                tex.last_used_frame = frame_idx;
                return Some((
                    tex.handle.id(),
                    (dy0 as f32, dx0 as f32),
                    ((dy0 + span) as f32, (dx0 + span) as f32),
                ));
            }
        }
        None
    }

    pub fn has_stale_hdr_tiles(&self) -> bool {
        let ver = self.hdr_state.read().map(|g| g.1).unwrap_or(0);
        self.textures
            .values()
            .any(|v| v.raw_hdr.is_some() && v.tonemap_version != ver)
    }

    pub fn cached_gpu_count(&self) -> usize {
        self.textures.len()
    }

    pub fn cached_gpu_bytes(&self) -> usize {
        self.textures.values().map(|t| t.bytes).sum()
    }

    pub fn failed_count(&self) -> usize {
        self.failed.len()
    }

    pub fn empty_404_count(&self) -> usize {
        self.empty_tiles.len()
    }
}

/// Map a point `(dx, dy) in [0, 1]^2` (inclusive of corners/edges!) inside HEALPix nested cell
/// `(order, ipix)` to an ICRS unit vector.
/// Verified IVOA HiPS JPEG UV convention: `u = dy`, `v = dx`.
#[inline]
pub fn healpix_cell_dxdy_to_icrs(
    order: u8,
    ipix: u64,
    dx: f64,
    dy: f64,
    frame: SurveyFrame,
) -> Vec3 {
    let layer = cdshealpix::nested::get(order);
    let (xc, yc) = layer.center_of_projected_cell(ipix);
    let t = 1.0 / (1u64 << order) as f64;

    // Exact HEALPix projected diamond mapping (identical to cdshealpix::Layer::sph_coo
    // but safely supporting closed boundaries dx == 1.0 and dy == 1.0 without panicking).
    let x = (xc + (dx - dy) * t).rem_euclid(8.0);
    let y = (yc + (dx + dy - 1.0) * t).clamp(-2.0, 2.0);
    let (lon_rad, lat_rad) = cdshealpix::unproj(x, y);
    let v_frame = radec_rad_to_vec(lon_rad, lat_rad);
    match frame {
        SurveyFrame::Equatorial => v_frame,
        SurveyFrame::Galactic => galactic_to_icrs(v_frame),
    }
}

/// Conservative frustum check for a HEALPix cell against the screen viewport.
/// Checks the bounding box of the cell's 4 corners + edge midpoints + center so tiles
/// that cover the entire screen (with all corners outside `rect`) are never falsely culled!
pub fn hips_cell_intersects_rect(
    order: u8,
    ipix: u64,
    frame: SurveyFrame,
    view: &CameraView,
    rect: egui::Rect,
) -> bool {
    // Base order-0/1 cells cover huge regions of the sphere; keep them conservatively
    if order <= 1 {
        return true;
    }
    let expanded = rect.expand(64.0);
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut valid = 0u32;

    for &(dx, dy) in &[
        (0.0, 0.0),
        (1.0, 0.0),
        (1.0, 1.0),
        (0.0, 1.0),
        (0.5, 0.0),
        (1.0, 0.5),
        (0.5, 1.0),
        (0.0, 0.5),
        (0.5, 0.5),
    ] {
        let sky = healpix_cell_dxdy_to_icrs(order, ipix, dx, dy, frame);
        if let Some(p) = view.project_pos2(sky) {
            valid += 1;
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
    }
    if valid == 0 {
        return false;
    }
    // If some points were behind the horizon, keep conservatively so horizon-straddling cells render cleanly
    if valid < 9 {
        return true;
    }
    let bbox = egui::Rect::from_min_max(egui::pos2(min_x, min_y), egui::pos2(max_x, max_y));
    bbox.intersects(expanded)
}

/// Build a subdivided GPU triangle mesh for a single HEALPix cell `(order, ipix)`.
/// Uses exact double-precision spherical projection at every grid vertex so there is zero distortion.
pub fn build_hips_cell_mesh(
    order: u8,
    ipix: u64,
    frame: SurveyFrame,
    view: &CameraView,
    texture_id: egui::TextureId,
    uv_min: (f32, f32),
    uv_max: (f32, f32),
    tint: egui::Color32,
) -> Option<egui::Mesh> {
    // Adaptive mesh subdivision: coarser orders curve strongly on the sphere, high orders are nearly flat
    let sub: usize = match order {
        0 => 14,
        1 => 10,
        2 => 6,
        3 => 4,
        4..=5 => 3,
        _ => 2,
    };

    let stride = sub + 1;
    let mut positions: Vec<Option<egui::Pos2>> = Vec::with_capacity(stride * stride);
    let mut uvs: Vec<egui::Pos2> = Vec::with_capacity(stride * stride);

    let view_rect = egui::Rect::from_center_size(
        egui::pos2(view.cx as f32, view.cy as f32),
        egui::vec2(view.width as f32 + 96.0, view.height as f32 + 96.0),
    );
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut any_valid = false;

    for iy in 0..=sub {
        let dy = iy as f64 / sub as f64;
        // HiPS JPEG: u increases with dy
        let u = uv_min.0 + (uv_max.0 - uv_min.0) * (dy as f32);
        for ix in 0..=sub {
            let dx = ix as f64 / sub as f64;
            // Verified IVOA HiPS JPEG UV mapping: u = dy, v = dx
            let v = uv_min.1 + (uv_max.1 - uv_min.1) * (dx as f32);
            let sky_vec = healpix_cell_dxdy_to_icrs(order, ipix, dx, dy, frame);
            let p = view.project_pos2(sky_vec);
            if let Some(pt) = p {
                any_valid = true;
                min_x = min_x.min(pt.x);
                min_y = min_y.min(pt.y);
                max_x = max_x.max(pt.x);
                max_y = max_y.max(pt.y);
            }
            positions.push(p);
            uvs.push(egui::pos2(u, v));
        }
    }

    if !any_valid {
        return None;
    }
    let mesh_bbox = egui::Rect::from_min_max(egui::pos2(min_x, min_y), egui::pos2(max_x, max_y));
    if !mesh_bbox.intersects(view_rect) {
        return None;
    }

    let mut mesh = egui::Mesh::with_texture(texture_id);
    let mut vert_map: Vec<Option<u32>> = vec![None; positions.len()];
    for (i, pos_opt) in positions.iter().enumerate() {
        if let Some(pos) = *pos_opt {
            let idx = mesh.vertices.len() as u32;
            mesh.vertices.push(egui::epaint::Vertex {
                pos,
                uv: uvs[i],
                color: tint,
            });
            vert_map[i] = Some(idx);
        }
    }

    // Guard against antipode-wrapping triangles ONLY at wide FOVs (>= 45°).
    // At deep arcsecond zoom (e.g. fov = 0.0005°), a single Norder9 HiPS cell spans 200,000+ pixels!
    let check_antipode_edge = view.fov_deg >= 45.0;
    let max_edge = (view.width.max(view.height) as f32) * 3.0;

    for iy in 0..sub {
        for ix in 0..sub {
            let i00 = iy * stride + ix;
            let i10 = i00 + 1;
            let i01 = i00 + stride;
            let i11 = i01 + 1;

            if let (Some(v00), Some(v10), Some(v01), Some(v11)) =
                (vert_map[i00], vert_map[i10], vert_map[i01], vert_map[i11])
            {
                let emit = if !check_antipode_edge {
                    true
                } else {
                    let p00 = mesh.vertices[v00 as usize].pos;
                    let p10 = mesh.vertices[v10 as usize].pos;
                    let p01 = mesh.vertices[v01 as usize].pos;
                    let p11 = mesh.vertices[v11 as usize].pos;
                    p00.distance(p10) < max_edge
                        && p00.distance(p01) < max_edge
                        && p11.distance(p10) < max_edge
                        && p11.distance(p01) < max_edge
                };
                if emit {
                    mesh.indices.extend_from_slice(&[v00, v10, v11, v00, v11, v01]);
                }
            }
        }
    }

    if mesh.indices.is_empty() {
        None
    } else {
        Some(mesh)
    }
}

/// Synchronously fetch a HiPS tile (used by both background workers and our alignment verifier).
pub fn fetch_hips_tile_image(
    client: &reqwest::blocking::Client,
    survey: &SkySurvey,
    order: u8,
    ipix: u64,
    cache_root: &Path,
) -> Option<image::RgbaImage> {
    let dir_idx = (ipix / 10_000) * 10_000;
    let url = format!(
        "{}/Norder{}/Dir{}/Npix{}.{}",
        survey.base_url, order, dir_idx, ipix, survey.tile_ext
    );
    let cache_path = cache_root
        .join(survey.id)
        .join(format!("Norder{}", order))
        .join(format!("Dir{}", dir_idx))
        .join(format!("Npix{}.{}", ipix, survey.tile_ext));

    let bytes = if cache_path.exists() {
        fs::read(&cache_path).ok()?
    } else {
        let resp = client.get(&url).send().ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let b = resp.bytes().ok()?.to_vec();
        if let Some(parent) = cache_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let tmp = cache_path.with_extension("part");
        if fs::write(&tmp, &b).is_ok() {
            let _ = fs::rename(&tmp, &cache_path);
        }
        b
    };

    let dyn_img = image::load_from_memory(&bytes).ok()?;
    Some(dyn_img.to_rgba8())
}

fn load_or_fetch_hips_tile(
    client: &reqwest::blocking::Client,
    url: &str,
    cache_path: &Path,
) -> TileOutcome {
    let (bytes, from_disk) = if cache_path.exists() {
        match fs::read(cache_path) {
            Ok(b) => (b, true),
            Err(e) => return TileOutcome::TransientError(format!("disk read: {}", e)),
        }
    } else {
        let resp = match client.get(url).send() {
            Ok(r) => r,
            Err(e) => {
                let reason = if e.is_timeout() {
                    "timed out".to_string()
                } else if e.is_connect() {
                    "connection failed".to_string()
                } else {
                    format!("{}", e)
                };
                return TileOutcome::TransientError(reason);
            }
        };
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return TileOutcome::NotFound;
        }
        if !resp.status().is_success() {
            return TileOutcome::TransientError(format!("HTTP {}", resp.status().as_u16()));
        }
        let b = match resp.bytes() {
            Ok(b) => b.to_vec(),
            Err(e) => {
                let reason = if e.is_timeout() {
                    "body read timed out".to_string()
                } else {
                    format!("body read: {}", e)
                };
                return TileOutcome::TransientError(reason);
            }
        };
        if let Some(parent) = cache_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let tmp = cache_path.with_extension("part");
        if fs::write(&tmp, &b).is_ok() {
            let _ = fs::rename(&tmp, cache_path);
        }
        (b, false)
    };

    let dyn_img = match image::load_from_memory(&bytes) {
        Ok(i) => i,
        Err(e) => {
            if from_disk {
                // Corrupt cached file — remove so next retry re-downloads cleanly
                let _ = fs::remove_file(cache_path);
            }
            return TileOutcome::TransientError(format!("image decode: {}", e));
        }
    };
    let rgba = dyn_img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    TileOutcome::Loaded {
        image: egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()),
        raw_hdr: None,
        tonemap_version: 0,
        from_disk,
    }
}

/// Fetch or load raw bytes for a single `.fits` tile from disk cache or CDS server.
fn fetch_raw_bytes(
    client: &reqwest::blocking::Client,
    url: &str,
    cache_path: &Path,
) -> Result<(Vec<u8>, bool), Result<(), String>> {
    if cache_path.exists() {
        return match fs::read(cache_path) {
            Ok(b) => Ok((b, true)),
            Err(e) => Err(Err(format!("disk read: {}", e))),
        };
    }
    let resp = match client.get(url).send() {
        Ok(r) => r,
        Err(e) => {
            let reason = if e.is_timeout() {
                "timed out".to_string()
            } else if e.is_connect() {
                "connection failed".to_string()
            } else {
                format!("{}", e)
            };
            return Err(Err(reason));
        }
    };
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(Ok(())); // 404 Not Found
    }
    if !resp.status().is_success() {
        return Err(Err(format!("HTTP {}", resp.status().as_u16())));
    }
    let b = match resp.bytes() {
        Ok(b) => b.to_vec(),
        Err(e) => {
            let reason = if e.is_timeout() {
                "body read timed out".to_string()
            } else {
                format!("body read: {}", e)
            };
            return Err(Err(reason));
        }
    };
    if let Some(parent) = cache_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = cache_path.with_extension("part");
    if fs::write(&tmp, &b).is_ok() {
        let _ = fs::rename(&tmp, cache_path);
    }
    Ok((b, false))
}

/// Parse a 512×512 big-endian IEEE 32-bit float (`BITPIX = -32`) HiPS `.fits` tile,
/// flipping Y from FITS bottom-up to IVOA HiPS top-down (`r = +0.941` verified vs JPEG!).
pub fn parse_fits_f32_512(bytes: &[u8]) -> Result<Vec<f32>, String> {
    const N: usize = 512;
    let mut hdr_end = 0usize;
    let mut blk = 0usize;
    while blk + 2880 <= bytes.len() {
        let chunk = &bytes[blk..blk + 2880];
        for i in (0..2880).step_by(80) {
            if &chunk[i..i + 4] == b"END " {
                hdr_end = blk + 2880;
                break;
            }
        }
        if hdr_end != 0 {
            break;
        }
        blk += 2880;
    }
    if hdr_end == 0 {
        return Err("FITS header END card not found".to_string());
    }
    let needed = hdr_end + N * N * 4;
    if bytes.len() < needed {
        return Err(format!(
            "FITS payload truncated ({} < {})",
            bytes.len(),
            needed
        ));
    }
    let payload = &bytes[hdr_end..needed];
    let mut out = vec![0.0_f32; N * N];
    for fy in 0..N {
        let out_y = N - 1 - fy; // FITS bottom-up -> HiPS top-down
        let src_row = &payload[fy * N * 4..(fy + 1) * N * 4];
        let dst_row = &mut out[out_y * N..(out_y + 1) * N];
        for x in 0..N {
            let off = x * 4;
            let v = f32::from_be_bytes([
                src_row[off],
                src_row[off + 1],
                src_row[off + 2],
                src_row[off + 3],
            ]);
            dst_row[x] = if v.is_finite() && v > 0.0 { v } else { 0.0 };
        }
    }
    Ok(out)
}

fn load_or_fetch_fits_scalar_tile(
    client: &reqwest::blocking::Client,
    url: &str,
    cache_path: &Path,
    order: u8,
    hdr: &HdrToneSettings,
    hdr_ver: u64,
) -> TileOutcome {
    let (bytes, from_disk) = match fetch_raw_bytes(client, url, cache_path) {
        Ok(v) => v,
        Err(Ok(())) => return TileOutcome::NotFound,
        Err(Err(e)) => return TileOutcome::TransientError(e),
    };
    let data = match parse_fits_f32_512(&bytes) {
        Ok(d) => Arc::new(d),
        Err(e) => {
            if from_disk {
                let _ = fs::remove_file(cache_path);
            }
            return TileOutcome::TransientError(e);
        }
    };
    let raw = RawHdrTile::Scalar(data);
    let image = tonemap_hdr_tile(&raw, order, hdr);
    TileOutcome::Loaded {
        image,
        raw_hdr: Some(raw),
        tonemap_version: hdr_ver,
        from_disk,
    }
}

fn load_or_fetch_fits_rgb_tile(
    client: &reqwest::blocking::Client,
    urls: &[String; 3],
    cache_paths: &[PathBuf; 3],
    order: u8,
    hdr: &HdrToneSettings,
    hdr_ver: u64,
) -> TileOutcome {
    let mut chans: Vec<Arc<Vec<f32>>> = Vec::with_capacity(3);
    let mut all_disk = true;
    for i in 0..3 {
        let (bytes, from_disk) = match fetch_raw_bytes(client, &urls[i], &cache_paths[i]) {
            Ok(v) => v,
            Err(Ok(())) => return TileOutcome::NotFound,
            Err(Err(e)) => return TileOutcome::TransientError(e),
        };
        all_disk &= from_disk;
        let data = match parse_fits_f32_512(&bytes) {
            Ok(d) => Arc::new(d),
            Err(e) => {
                if from_disk {
                    let _ = fs::remove_file(&cache_paths[i]);
                }
                return TileOutcome::TransientError(e);
            }
        };
        chans.push(data);
    }
    let raw = RawHdrTile::Rgb {
        r: Arc::clone(&chans[0]),
        g: Arc::clone(&chans[1]),
        b: Arc::clone(&chans[2]),
    };
    let image = tonemap_hdr_tile(&raw, order, hdr);
    TileOutcome::Loaded {
        image,
        raw_hdr: Some(raw),
        tonemap_version: hdr_ver,
        from_disk: all_disk,
    }
}

/// Fast separable 5-tap linear-light Gaussian blur `[1, 4, 6, 4, 1] / 16` on a 512×512 float buffer.
/// Conserves 100% of total linear stellar photon flux!
fn blur_linear_512(src: &[f32], passes: usize) -> Vec<f32> {
    const N: usize = 512;
    let mut cur = src.to_vec();
    let mut tmp = vec![0.0_f32; N * N];
    for _ in 0..passes {
        // Horizontal pass
        tmp.par_chunks_mut(N).enumerate().for_each(|(y, out_row)| {
            let row = &cur[y * N..(y + 1) * N];
            for x in 0..N {
                let xm2 = x.saturating_sub(2);
                let xm1 = x.saturating_sub(1);
                let xp1 = (x + 1).min(N - 1);
                let xp2 = (x + 2).min(N - 1);
                out_row[x] = (row[xm2] + 4.0 * row[xm1] + 6.0 * row[x] + 4.0 * row[xp1] + row[xp2])
                    * 0.0625;
            }
        });
        // Vertical pass
        cur.par_chunks_mut(N).enumerate().for_each(|(y, out_row)| {
            let ym2 = y.saturating_sub(2) * N;
            let ym1 = y.saturating_sub(1) * N;
            let y0 = y * N;
            let yp1 = (y + 1).min(N - 1) * N;
            let yp2 = (y + 2).min(N - 1) * N;
            for x in 0..N {
                out_row[x] = (tmp[ym2 + x]
                    + 4.0 * tmp[ym1 + x]
                    + 6.0 * tmp[y0 + x]
                    + 4.0 * tmp[yp1 + x]
                    + tmp[yp2 + x])
                    * 0.0625;
            }
        });
    }
    cur
}

#[inline]
fn lin_to_srgb_u8(val: f32, inv_gamma: f32) -> u8 {
    let c = val.clamp(0.0, 1.0).powf(inv_gamma);
    (c * 255.0).round().clamp(0.0, 255.0) as u8
}

fn eval_colormap(t: f32, cmap: HdrColormap) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    match cmap {
        HdrColormap::Grayscale => [t, t, t],
        HdrColormap::Ice => {
            let r = (t * t * 1.15).min(1.0);
            let g = (t.powf(1.15) * 1.1).min(1.0);
            let b = (t.powf(0.65) * 1.05).min(1.0);
            [r, g, b]
        }
        HdrColormap::GoldBlue => {
            // Deep cosmic navy -> warm gold -> incandescent white
            let stops: [(f32, [f32; 3]); 5] = [
                (0.00, [0.01, 0.02, 0.06]),
                (0.28, [0.10, 0.22, 0.48]),
                (0.58, [0.68, 0.50, 0.22]),
                (0.84, [0.98, 0.80, 0.36]),
                (1.00, [1.00, 0.98, 0.92]),
            ];
            interp_stops(t, &stops)
        }
        HdrColormap::Inferno => {
            let stops: [(f32, [f32; 3]); 6] = [
                (0.00, [0.00, 0.00, 0.02]),
                (0.22, [0.22, 0.04, 0.34]),
                (0.45, [0.62, 0.14, 0.36]),
                (0.68, [0.92, 0.42, 0.12]),
                (0.88, [0.99, 0.80, 0.22]),
                (1.00, [1.00, 0.99, 0.86]),
            ];
            interp_stops(t, &stops)
        }
    }
}

fn interp_stops(t: f32, stops: &[(f32, [f32; 3])]) -> [f32; 3] {
    for w in stops.windows(2) {
        let (t0, c0) = w[0];
        let (t1, c1) = w[1];
        if t <= t1 {
            let f = ((t - t0) / (t1 - t0).max(1e-6)).clamp(0.0, 1.0);
            return [
                c0[0] + (c1[0] - c0[0]) * f,
                c0[1] + (c1[1] - c0[1]) * f,
                c0[2] + (c1[2] - c0[2]) * f,
            ];
        }
    }
    stops.last().unwrap().1
}

/// Convert raw linear 32-bit float Gaia FITS tile to sRGB `ColorImage` using true linear-light
/// PSF bloom + Lupton color-preserving `asinh` HDR tone-mapping (parallelized with rayon).
fn tonemap_hdr_tile(raw: &RawHdrTile, order: u8, cfg: &HdrToneSettings) -> egui::ColorImage {
    const N: usize = 512;
    let q = cfg.asinh_q.max(0.2);
    let inv_asinh_q = 1.0 / q.asinh();
    let inv_gamma = 1.0 / cfg.gamma.clamp(0.35, 2.5);
    // Gaia DR3 Norder 0..=3 are 100% dense (identical flux/density per steradian!), so only
    // engage `zoom_boost_ev` on genuinely sparse higher orders (Norder 4..=7) to avoid creating
    // artificial brightness steps between dense low orders!
    let order_boost =
        2.0_f32.powf(cfg.exposure_ev + cfg.zoom_boost_ev * (order as f32 - 3.0).max(0.0));

    // Energy-conserving linear PSF softening (blends `(1 - w)*orig + w*blur` so total photon flux
    // is NEVER artificially amplified when zooming into high-order Gaia tiles!).
    let bloom_ramp = ((order as f32 - 3.0) / 3.0).clamp(0.0, 1.0);
    let bloom_w = (cfg.star_bloom.clamp(0.0, 1.0) * 0.65) * bloom_ramp;
    let blur_passes = 1usize;

    let mut rgba = vec![0u8; N * N * 4];

    match raw {
        RawHdrTile::Rgb { r, g, b } => {
            let rb = if bloom_w > 0.01 {
                Some(blur_linear_512(r, blur_passes))
            } else {
                None
            };
            let gb = if bloom_w > 0.01 {
                Some(blur_linear_512(g, blur_passes))
            } else {
                None
            };
            let bb = if bloom_w > 0.01 {
                Some(blur_linear_512(b, blur_passes))
            } else {
                None
            };

            // Calibrated to actual measured Gaia DR3 Rp/G/Bp linear flux scale (~2.0e7)
            let norm = 2.0e7_f32 / order_boost;
            let keep_w = 1.0 - bloom_w;
            rgba.par_chunks_mut(N * 4).enumerate().for_each(|(y, out_row)| {
                let row_off = y * N;
                for x in 0..N {
                    let i = row_off + x;
                    // Energy-conserving linear-light Gaussian PSF softening
                    let mut rv = r[i];
                    let mut gv = g[i];
                    let mut bv = b[i];
                    if let (Some(br), Some(bg), Some(bb)) = (&rb, &gb, &bb) {
                        rv = rv * keep_w + br[i] * bloom_w;
                        gv = gv * keep_w + bg[i] * bloom_w;
                        bv = bv * keep_w + bb[i] * bloom_w;
                    }
                    // Natural star white-balance calibrated to Gaia Rp : G : Bp (~1.0 : 1.1 : 0.43)
                    let rl = (rv * 1.08) / norm;
                    let gl = (gv * 0.96) / norm;
                    let bl = (bv * 2.15) / norm;

                    // Lupton color-preserving asinh HDR stretch
                    let intensity = (rl + gl + bl) * (1.0 / 3.0);
                    let (ro, go, bo) = if intensity > 1e-9 {
                        let m = (intensity * q).asinh() * inv_asinh_q;
                        let s = m / intensity;
                        let mut cr = rl * s;
                        let mut cg = gl * s;
                        let mut cb = bl * s;
                        // Soft highlight roll-off toward white when > 1.0 so bright cores look natural
                        let max_c = cr.max(cg).max(cb);
                        if max_c > 1.0 {
                            let excess = (max_c - 1.0) / (1.0 + (max_c - 1.0));
                            cr = cr / max_c * (1.0 - excess) + excess;
                            cg = cg / max_c * (1.0 - excess) + excess;
                            cb = cb / max_c * (1.0 - excess) + excess;
                        }
                        (cr, cg, cb)
                    } else {
                        (0.0, 0.0, 0.0)
                    };

                    let p = x * 4;
                    out_row[p] = lin_to_srgb_u8(ro, inv_gamma);
                    out_row[p + 1] = lin_to_srgb_u8(go, inv_gamma);
                    out_row[p + 2] = lin_to_srgb_u8(bo, inv_gamma);
                    out_row[p + 3] = 255;
                }
            });
        }
        RawHdrTile::Scalar(vals) => {
            let blurred = if bloom_w > 0.01 {
                Some(blur_linear_512(vals, blur_passes))
            } else {
                None
            };
            // Calibrated to actual measured Gaia DR3 density-map scale (`hips_pixel_cut = 0..20000`)
            let norm = 20_000.0_f32 / order_boost;
            let keep_w = 1.0 - bloom_w;
            let cmap = cfg.colormap;
            rgba.par_chunks_mut(N * 4).enumerate().for_each(|(y, out_row)| {
                let row_off = y * N;
                for x in 0..N {
                    let i = row_off + x;
                    let mut v = vals[i];
                    if let Some(bv) = &blurred {
                        v = v * keep_w + bv[i] * bloom_w;
                    }
                    let t = ((v / norm) * q).asinh() * inv_asinh_q;
                    let [cr, cg, cb] = eval_colormap(t, cmap);
                    let p = x * 4;
                    out_row[p] = lin_to_srgb_u8(cr, inv_gamma);
                    out_row[p + 1] = lin_to_srgb_u8(cg, inv_gamma);
                    out_row[p + 2] = lin_to_srgb_u8(cb, inv_gamma);
                    out_row[p + 3] = 255;
                }
            });
        }
    }

    egui::ColorImage::from_rgba_unmultiplied([N, N], &rgba)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wcs::{Projection, SkyCamera};

    #[test]
    fn test_healpix_cell_boundaries_and_mesh_no_panic() {
        // Test all 12 order-0 cells (including poles & x=0/8 seam) across closed [0, 1]^2 boundaries
        for ipix in 0..12u64 {
            for &dx in &[0.0, 0.25, 0.5, 0.75, 1.0] {
                for &dy in &[0.0, 0.25, 0.5, 0.75, 1.0] {
                    let v = healpix_cell_dxdy_to_icrs(0, ipix, dx, dy, SurveyFrame::Equatorial);
                    assert!(v.x.is_finite() && v.y.is_finite() && v.z.is_finite());
                    assert!((v.norm() - 1.0).abs() < 1e-9);
                }
            }
        }

        // Verify build_hips_cell_mesh produces valid meshes across orders 0..=9
        let cam = SkyCamera {
            ra_deg: 266.4168,
            dec_deg: -29.0078,
            fov_deg: 8.0,
            roll_deg: 0.0,
            projection: Projection::Stereographic,
        };
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1280.0, 800.0));
        let view = cam.build_view(rect, 1.0);
        let dummy_tex = egui::TextureId::Managed(0);

        for order in 0..=9u8 {
            let (lon, lat) = vec_to_radec_rad(view.center);
            let ipix = cdshealpix::nested::get(order).hash(lon, lat);
            let mesh = build_hips_cell_mesh(
                order,
                ipix,
                SurveyFrame::Equatorial,
                &view,
                dummy_tex,
                (0.0, 0.0),
                (1.0, 1.0),
                egui::Color32::WHITE,
            );
            assert!(mesh.is_some(), "Expected visible mesh at order {}", order);
        }
    }

    #[test]
    fn test_full_viewport_coverage_no_missing_cells() {
        let surveys = crate::catalog::all_sky_surveys();
        let dss = &surveys[0];
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1920.0, 1080.0));

        // Test wide, medium, and deep FOVs at 1.5x HiDPI (previously triggered cells.truncate(220) zigzags!)
        for &(ra, dec, fov) in &[
            (266.4168, -29.0078, 130.0),
            (266.4168, -29.0078, 55.0),
            (83.82, -5.39, 25.0),
            (159.5, -58.5, 8.0),
            (80.1, -69.4, 1.5),
            (50.65, -37.16, 0.1),
        ] {
            let cam = SkyCamera {
                ra_deg: ra,
                dec_deg: dec,
                fov_deg: fov,
                roll_deg: 0.0,
                projection: Projection::Stereographic,
            };
            let view = cam.build_view(rect, 1.5);
            let (order, cells) = HipsManager::choose_order_and_visible_cells(dss, &view, rect);
            let cell_set: std::collections::HashSet<u64> = cells.iter().copied().collect();
            let layer = cdshealpix::nested::get(order);

            // Sample an 11x11 grid across the entire viewport and assert EVERY point is covered!
            for iy in 0..=10 {
                let sy = rect.top() as f64 + rect.height() as f64 * (iy as f64 / 10.0);
                for ix in 0..=10 {
                    let sx = rect.left() as f64 + rect.width() as f64 * (ix as f64 / 10.0);
                    if let Some(sky) = view.unproject(sx, sy) {
                        let (lon, lat) = vec_to_radec_rad(sky);
                        let ipix = layer.hash(lon, lat);
                        assert!(
                            cell_set.contains(&ipix),
                            "Missing HiPS cell {} at order {} for fov={}° screen=({:.0},{:.0})",
                            ipix,
                            order,
                            fov,
                            sx,
                            sy
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn test_fits_f32_parser_and_lupton_hdr_tonemap() {
        // Build a synthetic 2880-byte FITS header + 512x512 big-endian float32 payload
        let mut bytes = vec![0u8; 2880 + 512 * 512 * 4];
        bytes[0..2880].fill(b' ');
        bytes[0..8].copy_from_slice(b"SIMPLE  ");
        bytes[80..84].copy_from_slice(b"END ");
        // Write a bright star at FITS row 0, col 10 -> should land at top-down row 511, col 10!
        let star_val = 2.0e7_f32.to_be_bytes();
        let off = 2880 + 10 * 4;
        bytes[off..off + 4].copy_from_slice(&star_val);

        let parsed = parse_fits_f32_512(&bytes).expect("parse synthetic FITS");
        assert_eq!(parsed.len(), 512 * 512);
        assert!((parsed[511 * 512 + 10] - 2.0e7).abs() < 1.0);
        assert_eq!(parsed[10], 0.0);

        let arc = Arc::new(parsed);
        let raw_rgb = RawHdrTile::Rgb {
            r: Arc::clone(&arc),
            g: Arc::clone(&arc),
            b: Arc::clone(&arc),
        };
        let img = tonemap_hdr_tile(&raw_rgb, 5, &HdrToneSettings::default());
        assert_eq!(img.size, [512, 512]);
        let px = img.pixels[511 * 512 + 10];
        assert!(
            px.r() > 150 && px.g() > 150 && px.b() > 220,
            "Expected bright star pixel, got {:?}",
            px
        );
        // Energy-conserving linear PSF softening at Norder 5 softly illuminates immediate neighbor
        let nb = img.pixels[511 * 512 + 11];
        assert!(
            nb.b() > 10,
            "Expected linear PSF softening on neighbor pixel, got {:?}",
            nb
        );

        // Verify Gaia HDR Density stays in the exact same order (no step down!) between fov=39.2° and 32.9°
        let surveys = crate::catalog::all_sky_surveys();
        let hdr_den = surveys
            .iter()
            .find(|s| s.id == "gaia_dr3_hdr_density")
            .unwrap();
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(2203.0, 1343.0));
        let v1 = SkyCamera {
            ra_deg: 271.482607,
            dec_deg: -19.445513,
            fov_deg: 39.204282,
            roll_deg: 0.0,
            projection: Projection::Stereographic,
        }
        .build_view(rect, 1.5);
        let v2 = SkyCamera {
            ra_deg: 271.540791,
            dec_deg: -20.587902,
            fov_deg: 32.877416,
            roll_deg: 0.0,
            projection: Projection::Stereographic,
        }
        .build_view(rect, 1.5);
        let (o1, _) = HipsManager::choose_order_and_visible_cells(hdr_den, &v1, rect);
        let (o2, _) = HipsManager::choose_order_and_visible_cells(hdr_den, &v2, rect);
        assert_eq!(o1, o2, "Unexpected HDR order jump between fov=39.2° and 32.9°!");
    }
}
