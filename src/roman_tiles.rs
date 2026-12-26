use crate::catalog::{DziSource, JpegDownloadTier, RomanTarget};
use crate::hips::NetworkErrorEntry;
use crate::wcs::{parse_avm_wcs_from_bytes, CameraView, TanWcs};
use anyhow::{Context, Result};
use crossbeam_channel::{unbounded, Receiver, Sender};
use image::{GenericImageView, RgbaImage};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

const ROMAN_NUM_WORKERS: usize = 8;
const ROMAN_MAX_PENDING_JOBS: usize = 192;

pub const PYRAMID_TILE_SIZE: u32 = 256;
/// Generate pre-filtered mip levels all the way down to <= 16px so zoomed-out views
/// never suffer GPU bilinear downscaling / star-shimmering artifacts.
pub const MIN_MIP_DIM: u32 = 16;
pub const PYRAMID_SCHEMA_VERSION: u32 = 2;

/// Metadata saved alongside a local JPEG's sliced tile pyramid.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalPyramidMeta {
    #[serde(default)]
    pub schema_version: u32,
    pub target_id: String,
    pub tier_id: String,
    pub source_jpeg: String,
    pub width: u32,
    pub height: u32,
    pub tile_size: u32,
    /// Number of pyramid levels: level 0 is coarsest (<= 16px), `levels - 1` is full source JPEG.
    pub levels: u32,
    /// Optional WCS parsed directly from embedded AVM XMP in the downloaded JPEG.
    pub avm_wcs: Option<TanWcs>,
}

impl LocalPyramidMeta {
    pub fn level_size(&self, level: u32) -> (u32, u32) {
        let max_lvl = self.levels.saturating_sub(1);
        if level >= max_lvl {
            return (self.width, self.height);
        }
        let shift = max_lvl - level;
        let div = 1u32 << shift;
        let w = ((self.width + div - 1) / div).max(1);
        let h = ((self.height + div - 1) / div).max(1);
        (w, h)
    }

    pub fn level_grid(&self, level: u32) -> (u32, u32) {
        let (w, h) = self.level_size(level);
        let cols = (w + self.tile_size - 1) / self.tile_size;
        let rows = (h + self.tile_size - 1) / self.tile_size;
        (cols.max(1), rows.max(1))
    }
}

/// Live progress tracker for an active Roman/Hubble/JWST JPEG download & pyramid build.
#[derive(Debug, Clone)]
pub struct DownloadProgress {
    pub stage: DownloadStage,
    pub downloaded: Arc<AtomicU64>,
    pub total: Arc<AtomicU64>,
    pub cancel: Arc<AtomicBool>,
    pub started_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadStage {
    Downloading,
    BuildingPyramid,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RomanTileKey {
    Local {
        target_id: String,
        tier_id: String,
        level: u32,
        col: u32,
        row: u32,
    },
    Dzi {
        target_id: String,
        level: u32,
        col: u32,
        row: u32,
    },
}

struct TileLoadJob {
    key: RomanTileKey,
    path: PathBuf,
    dzi_url: Option<String>,
    mask_black: bool,
    pinned: bool,
    generation: u64,
}

enum RomanTileOutcome {
    Loaded {
        image: egui::ColorImage,
        from_disk: bool,
    },
    Cancelled,
    Error(String),
}

struct TileLoadResult {
    key: RomanTileKey,
    outcome: RomanTileOutcome,
    pinned: bool,
}

struct DownloadComplete {
    target_id: String,
    tier_id: String,
    meta: Result<LocalPyramidMeta, String>,
}

struct CachedTex {
    handle: egui::TextureHandle,
    last_used_frame: u64,
    pinned: bool,
    bytes: usize,
}

fn build_roman_http_client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .pool_idle_timeout(Duration::from_secs(30))
        .user_agent("RomanStarMapExplorer/0.1 (Rust; Astronomy Viewer)")
        .build()
        .expect("HTTP client")
}

pub struct RomanTileManager {
    pub roman_jpeg_dir: PathBuf,
    pub pyramid_cache_dir: PathBuf,
    pub dzi_cache_dir: PathBuf,

    /// Highest-resolution local pyramid currently ready on disk for each `target_id`.
    pub local_pyramids: HashMap<String, LocalPyramidMeta>,
    /// Active downloads keyed by `target_id`.
    pub active_downloads: HashMap<String, DownloadProgress>,
    /// Last download error message if any.
    pub last_error: Option<String>,

    pending_queue: Arc<(Mutex<VecDeque<TileLoadJob>>, Condvar)>,
    queue_generation: Arc<AtomicU64>,
    http_client: Arc<RwLock<reqwest::blocking::Client>>,
    active_workers: Arc<AtomicUsize>,
    result_rx: Receiver<TileLoadResult>,
    dl_done_tx: Sender<DownloadComplete>,
    dl_done_rx: Receiver<DownloadComplete>,

    textures: HashMap<RomanTileKey, CachedTex>,
    in_flight: HashSet<RomanTileKey>,
    failed: HashMap<RomanTileKey, u64>,
    max_gpu_tiles: usize,
    repaint_ctx: Option<egui::Context>,
    started_at: Instant,
    pub dzi_in_flight: usize,
    pub queued_count: usize,
    pub active_worker_count: usize,
    pub total_dzi_net_ok: usize,
    pub total_disk_hits: usize,
    pub total_errors: usize,
    pub recent_errors: VecDeque<NetworkErrorEntry>,
    /// When true, serves cached local pyramids & disk DZI tiles but pauses all new network downloads.
    pub offline_mode: bool,
}

impl RomanTileManager {
    pub fn new(data_root: impl AsRef<Path>, repaint_ctx: Option<egui::Context>) -> Self {
        let data_root = data_root.as_ref().to_path_buf();
        let roman_jpeg_dir = data_root.join("roman");
        let pyramid_cache_dir = data_root.join("cache").join("roman_pyramid");
        let dzi_cache_dir = data_root.join("cache").join("dzi");

        let _ = fs::create_dir_all(&roman_jpeg_dir);
        let _ = fs::create_dir_all(&pyramid_cache_dir);
        let _ = fs::create_dir_all(&dzi_cache_dir);

        let pending_queue = Arc::new((Mutex::new(VecDeque::<TileLoadJob>::new()), Condvar::new()));
        let queue_generation = Arc::new(AtomicU64::new(1));
        let http_client = Arc::new(RwLock::new(build_roman_http_client()));
        let active_workers = Arc::new(AtomicUsize::new(0));
        let (result_tx, result_rx) = unbounded::<TileLoadResult>();
        let (dl_done_tx, dl_done_rx) = unbounded::<DownloadComplete>();

        for _ in 0..ROMAN_NUM_WORKERS {
            let queue = Arc::clone(&pending_queue);
            let gen_ctr = Arc::clone(&queue_generation);
            let client_lock = Arc::clone(&http_client);
            let active_ctr = Arc::clone(&active_workers);
            let tx = result_tx.clone();
            let ctx_clone = repaint_ctx.clone();

            thread::spawn(move || loop {
                let job = {
                    let (lock, cvar) = &*queue;
                    let mut q = lock.lock().unwrap();
                    while q.is_empty() {
                        q = cvar.wait(q).unwrap();
                    }
                    // LIFO so the most recent viewport's tiles always load ahead of stale pans!
                    q.pop_back().unwrap()
                };

                if job.generation < gen_ctr.load(Ordering::Relaxed) {
                    let _ = tx.send(TileLoadResult {
                        key: job.key,
                        outcome: RomanTileOutcome::Cancelled,
                        pinned: job.pinned,
                    });
                    continue;
                }

                active_ctr.fetch_add(1, Ordering::Relaxed);
                let client = client_lock.read().unwrap().clone();
                let outcome = load_or_fetch_roman_tile(
                    &client,
                    &job.path,
                    job.dzi_url.as_deref(),
                    job.mask_black,
                );
                active_ctr.fetch_sub(1, Ordering::Relaxed);

                let _ = tx.send(TileLoadResult {
                    key: job.key,
                    outcome,
                    pinned: job.pinned,
                });
                if let Some(c) = &ctx_clone {
                    c.request_repaint();
                }
            });
        }

        let mut mgr = Self {
            roman_jpeg_dir,
            pyramid_cache_dir,
            dzi_cache_dir,
            local_pyramids: HashMap::new(),
            active_downloads: HashMap::new(),
            last_error: None,
            pending_queue,
            queue_generation,
            http_client,
            active_workers,
            result_rx,
            dl_done_tx,
            dl_done_rx,
            textures: HashMap::new(),
            in_flight: HashSet::new(),
            failed: HashMap::new(),
            max_gpu_tiles: 4096,
            repaint_ctx,
            started_at: Instant::now(),
            dzi_in_flight: 0,
            queued_count: 0,
            active_worker_count: 0,
            total_dzi_net_ok: 0,
            total_disk_hits: 0,
            total_errors: 0,
            recent_errors: VecDeque::new(),
            offline_mode: false,
        };
        mgr.scan_existing_pyramids();
        mgr
    }

    pub fn set_offline_mode(&mut self, offline: bool) {
        if self.offline_mode == offline {
            return;
        }
        self.offline_mode = offline;
        if offline {
            self.queue_generation.fetch_add(1, Ordering::Relaxed);
            let (lock, _) = &*self.pending_queue;
            let mut q = lock.lock().unwrap();
            for job in q.drain(..) {
                self.in_flight.remove(&job.key);
            }
            self.queued_count = 0;
            self.dzi_in_flight = 0;
        }
    }

    /// Flush stale DZI/local tile queue, reset HTTP connection pool, and clear failure cooldowns.
    pub fn reset_and_retry(&mut self) {
        self.queue_generation.fetch_add(1, Ordering::Relaxed);
        {
            let (lock, _) = &*self.pending_queue;
            let mut q = lock.lock().unwrap();
            for job in q.drain(..) {
                self.in_flight.remove(&job.key);
            }
        }
        self.in_flight.clear();
        self.failed.clear();
        if let Ok(mut guard) = self.http_client.write() {
            *guard = build_roman_http_client();
        }
        self.dzi_in_flight = 0;
        self.queued_count = 0;
    }

    pub fn cancel_download(&mut self, target_id: &str) {
        if let Some(prog) = self.active_downloads.remove(target_id) {
            prog.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub fn cancel_all_downloads(&mut self) {
        for (_, prog) in self.active_downloads.drain() {
            prog.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub fn clear_error_log(&mut self) {
        self.recent_errors.clear();
        self.last_error = None;
    }

    pub fn failed_count(&self) -> usize {
        self.failed.len()
    }

    /// Scan `data/cache/roman_pyramid/` and `data/roman/` to register any already-downloaded Roman JPEGs.
    pub fn scan_existing_pyramids(&mut self) {
        if let Ok(entries) = fs::read_dir(&self.pyramid_cache_dir) {
            for entry in entries.flatten() {
                let meta_path = entry.path().join("pyramid.json");
                if meta_path.exists() {
                    if let Ok(text) = fs::read_to_string(&meta_path) {
                        if let Ok(meta) = serde_json::from_str::<LocalPyramidMeta>(&text) {
                            let replace = match self.local_pyramids.get(&meta.target_id) {
                                Some(existing) => meta.width >= existing.width,
                                None => true,
                            };
                            if replace {
                                self.local_pyramids.insert(meta.target_id.clone(), meta);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Check if a specific tier JPEG already exists on disk.
    pub fn jpeg_path(&self, target_id: &str, tier_id: &str) -> PathBuf {
        self.roman_jpeg_dir
            .join(format!("{}_{}.jpg", target_id, tier_id))
    }

    pub fn pyramid_dir(&self, target_id: &str, tier_id: &str) -> PathBuf {
        self.pyramid_cache_dir
            .join(format!("{}_{}", target_id, tier_id))
    }

    /// Start downloading a Roman/Hubble/JWST JPEG tier and building its local tile pyramid in a background thread.
    pub fn start_download(&mut self, target: &RomanTarget, tier: &JpegDownloadTier) {
        if self.active_downloads.contains_key(target.id) {
            return;
        }
        let downloaded = Arc::new(AtomicU64::new(0));
        let total = Arc::new(AtomicU64::new((tier.size_mb * 1_048_576.0) as u64));
        let cancel = Arc::new(AtomicBool::new(false));

        self.active_downloads.insert(
            target.id.to_string(),
            DownloadProgress {
                stage: DownloadStage::Downloading,
                downloaded: Arc::clone(&downloaded),
                total: Arc::clone(&total),
                cancel: Arc::clone(&cancel),
                started_at: Instant::now(),
            },
        );

        let target_id = target.id.to_string();
        let tier_id = tier.id.to_string();
        let url = tier.url.to_string();
        let jpeg_path = self.jpeg_path(&target_id, &tier_id);
        let pyr_dir = self.pyramid_dir(&target_id, &tier_id);
        let done_tx = self.dl_done_tx.clone();
        let ctx_clone = self.repaint_ctx.clone();

        thread::spawn(move || {
            let res = download_and_build_pyramid_sync(
                &target_id,
                &tier_id,
                &url,
                &jpeg_path,
                &pyr_dir,
                Some((&downloaded, &total)),
                ctx_clone.as_ref(),
                Some(&cancel),
            );
            let _ = done_tx.send(DownloadComplete {
                target_id,
                tier_id,
                meta: res.map_err(|e| format!("{:#}", e)),
            });
            if let Some(c) = ctx_clone {
                c.request_repaint();
            }
        });
    }

    /// Poll completed downloads and tile decodes, uploading ready textures to GPU.
    pub fn poll_uploads(&mut self, ctx: &egui::Context, frame_idx: u64) -> bool {
        let mut changed = false;

        // Check completed downloads
        while let Ok(done) = self.dl_done_rx.try_recv() {
            self.active_downloads.remove(&done.target_id);
            match done.meta {
                Ok(meta) => {
                    // Evict old tier tiles for this target if upgrading
                    self.textures.retain(|k, _| match k {
                        RomanTileKey::Local { target_id, .. } => target_id != &done.target_id,
                        _ => true,
                    });
                    self.local_pyramids.insert(done.target_id, meta);
                    self.last_error = None;
                    changed = true;
                }
                Err(err) => {
                    if !err.contains("cancelled by user") {
                        self.total_errors += 1;
                        self.recent_errors.push_front(NetworkErrorEntry {
                            elapsed_secs: self.started_at.elapsed().as_secs_f32(),
                            source: format!("JPEG {}", done.target_id),
                            message: err.clone(),
                        });
                        while self.recent_errors.len() > 14 {
                            self.recent_errors.pop_back();
                        }
                        self.last_error = Some(format!(
                            "Failed to download {} ({}): {}",
                            done.target_id, done.tier_id, err
                        ));
                    }
                }
            }
        }

        // Update stage indicator if download finished and is now building pyramid
        for prog in self.active_downloads.values_mut() {
            let d = prog.downloaded.load(Ordering::Relaxed);
            let t = prog.total.load(Ordering::Relaxed);
            if t > 0 && d >= t {
                prog.stage = DownloadStage::BuildingPyramid;
            }
        }

        // Upload up to 16 decoded tile textures per frame (draining up to 256 non-upload results)
        let max_uploads = 16;
        let mut uploads = 0;
        let mut drained = 0;
        while uploads < max_uploads && drained < 256 {
            match self.result_rx.try_recv() {
                Ok(res) => {
                    drained += 1;
                    self.in_flight.remove(&res.key);
                    match res.outcome {
                        RomanTileOutcome::Loaded {
                            image: color_img,
                            from_disk,
                        } => {
                            let bytes = color_img.size[0] * color_img.size[1] * 4;
                            let name = format!("roman_{:?}", res.key);
                            let handle =
                                ctx.load_texture(name, color_img, egui::TextureOptions::LINEAR);
                            self.textures.insert(
                                res.key,
                                CachedTex {
                                    handle,
                                    last_used_frame: frame_idx,
                                    pinned: res.pinned,
                                    bytes,
                                },
                            );
                            if from_disk {
                                self.total_disk_hits += 1;
                            } else {
                                self.total_dzi_net_ok += 1;
                            }
                            changed = true;
                            uploads += 1;
                        }
                        RomanTileOutcome::Cancelled => {}
                        RomanTileOutcome::Error(err_msg) => {
                            self.total_errors += 1;
                            let src = match &res.key {
                                RomanTileKey::Dzi {
                                    target_id,
                                    level,
                                    col,
                                    row,
                                } => format!("DZI {}/L{}/{}_{}", target_id, level, col, row),
                                RomanTileKey::Local {
                                    target_id,
                                    level,
                                    col,
                                    row,
                                    ..
                                } => format!("Local {}/L{}/{}_{}", target_id, level, col, row),
                            };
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
        self.dzi_in_flight = self
            .in_flight
            .iter()
            .filter(|k| matches!(k, RomanTileKey::Dzi { .. }))
            .count();

        // Thrash-proof LRU eviction: NEVER evict pinned single-tile mips OR any tile used
        // within the last 3 frames, making infinite reload/evict oscillation impossible!
        if self.textures.len() > self.max_gpu_tiles {
            let mut candidates: Vec<(RomanTileKey, u64)> = self
                .textures
                .iter()
                .filter(|(_, v)| !v.pinned && v.last_used_frame + 3 < frame_idx)
                .map(|(k, v)| (k.clone(), v.last_used_frame))
                .collect();
            candidates.sort_by_key(|(_, f)| *f);
            let to_remove = self.textures.len().saturating_sub(self.max_gpu_tiles - 64);
            for (k, _) in candidates.into_iter().take(to_remove) {
                self.textures.remove(&k);
            }
        }

        changed
    }

    /// Clear cached DZI GPU textures when the user toggles black-border transparency so they reload cleanly.
    pub fn invalidate_dzi_gpu_cache(&mut self) {
        self.textures
            .retain(|k, _| !matches!(k, RomanTileKey::Dzi { .. }));
    }

    /// Check if a local pyramid tile is already uploaded to the GPU without triggering a disk load.
    pub fn peek_local_tile(
        &mut self,
        meta: &LocalPyramidMeta,
        level: u32,
        col: u32,
        row: u32,
        frame_idx: u64,
    ) -> Option<egui::TextureId> {
        let key = RomanTileKey::Local {
            target_id: meta.target_id.clone(),
            tier_id: meta.tier_id.clone(),
            level,
            col,
            row,
        };
        if let Some(tex) = self.textures.get_mut(&key) {
            tex.last_used_frame = frame_idx;
            return Some(tex.handle.id());
        }
        None
    }

    fn enqueue_tile_job(&mut self, job: TileLoadJob) {
        let (lock, cvar) = &*self.pending_queue;
        {
            let mut q = lock.lock().unwrap();
            while q.len() >= ROMAN_MAX_PENDING_JOBS {
                if let Some(evicted) = q.pop_front() {
                    self.in_flight.remove(&evicted.key);
                }
            }
            self.in_flight.insert(job.key.clone());
            q.push_back(job);
            self.queued_count = q.len();
        }
        cvar.notify_one();
    }

    pub fn get_local_tile(
        &mut self,
        meta: &LocalPyramidMeta,
        level: u32,
        col: u32,
        row: u32,
        frame_idx: u64,
    ) -> Option<egui::TextureId> {
        let key = RomanTileKey::Local {
            target_id: meta.target_id.clone(),
            tier_id: meta.tier_id.clone(),
            level,
            col,
            row,
        };
        if let Some(tex) = self.textures.get_mut(&key) {
            tex.last_used_frame = frame_idx;
            return Some(tex.handle.id());
        }
        if !self.in_flight.contains(&key) {
            let (gc, gr) = meta.level_grid(level);
            let is_single_tile_mip = gc == 1 && gr == 1;
            let path = self
                .pyramid_dir(&meta.target_id, &meta.tier_id)
                .join(format!("L{}", level))
                .join(format!("{}_{}.png", col, row));
            let generation = self.queue_generation.load(Ordering::Relaxed);
            self.enqueue_tile_job(TileLoadJob {
                key,
                path,
                dzi_url: None,
                mask_black: false, // Already masked cleanly during pyramid build!
                pinned: is_single_tile_mip,
                generation,
            });
        }
        None
    }

    /// Check if a DZI tile is already uploaded to the GPU without triggering a network fetch.
    pub fn peek_dzi_tile(
        &mut self,
        target_id: &str,
        level: u32,
        col: u32,
        row: u32,
        frame_idx: u64,
    ) -> Option<egui::TextureId> {
        let key = RomanTileKey::Dzi {
            target_id: target_id.to_string(),
            level,
            col,
            row,
        };
        if let Some(tex) = self.textures.get_mut(&key) {
            tex.last_used_frame = frame_idx;
            return Some(tex.handle.id());
        }
        None
    }

    pub fn get_dzi_tile(
        &mut self,
        target_id: &str,
        dzi: &DziSource,
        level: u32,
        col: u32,
        row: u32,
        mask_black: bool,
        frame_idx: u64,
    ) -> Option<egui::TextureId> {
        let key = RomanTileKey::Dzi {
            target_id: target_id.to_string(),
            level,
            col,
            row,
        };
        if let Some(tex) = self.textures.get_mut(&key) {
            tex.last_used_frame = frame_idx;
            return Some(tex.handle.id());
        }
        if let Some(&fail_f) = self.failed.get(&key) {
            if frame_idx.saturating_sub(fail_f) < 600 {
                return None;
            }
        }
        if !self.in_flight.contains(&key) {
            let path = self
                .dzi_cache_dir
                .join(target_id)
                .join(format!("L{}", level))
                .join(format!("{}_{}.{}", col, row, dzi.format));
            if self.offline_mode && !path.exists() {
                return None;
            }
            let url = dzi.tile_url(level, col, row);
            let generation = self.queue_generation.load(Ordering::Relaxed);
            self.enqueue_tile_job(TileLoadJob {
                key,
                path,
                dzi_url: Some(url),
                mask_black,
                pinned: false,
                generation,
            });
        }
        None
    }

    pub fn cached_gpu_count(&self) -> usize {
        self.textures.len()
    }

    pub fn cached_gpu_bytes(&self) -> usize {
        self.textures.values().map(|t| t.bytes).sum()
    }
}

/// Synchronously download a Roman JPEG (if not already present on disk) and build its local
/// multi-resolution RGBA tile pyramid with border-black transparency masking.
pub fn download_and_build_pyramid_sync(
    target_id: &str,
    tier_id: &str,
    url: &str,
    jpeg_path: &Path,
    pyramid_dir: &Path,
    progress: Option<(&AtomicU64, &AtomicU64)>,
    repaint_ctx: Option<&egui::Context>,
    cancel: Option<&AtomicBool>,
) -> Result<LocalPyramidMeta> {
    if let Some(parent) = jpeg_path.parent() {
        fs::create_dir_all(parent)?;
    }

    // Step 1: Download the high-res JPEG if not already on disk
    if !jpeg_path.exists() {
        let client = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(300))
            .tcp_keepalive(Some(Duration::from_secs(15)))
            .user_agent("RomanStarMapExplorer/0.1 (Rust; Astronomy Viewer)")
            .build()?;

        let mut resp = client
            .get(url)
            .send()
            .with_context(|| format!("HTTP GET {}", url))?;
        if !resp.status().is_success() {
            anyhow::bail!("HTTP {} downloading {}", resp.status(), url);
        }

        if let Some(len) = resp.content_length() {
            if let Some((_, tot)) = progress {
                tot.store(len, Ordering::Relaxed);
            }
        }

        let part_path = jpeg_path.with_extension("jpg.part");
        let mut file = fs::File::create(&part_path)?;
        let mut buf = vec![0u8; 256 * 1024];
        let mut written = 0u64;
        let mut last_repaint = 0u64;

        loop {
            if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
                drop(file);
                let _ = fs::remove_file(&part_path);
                anyhow::bail!("cancelled by user");
            }
            let n = resp.read(&mut buf)?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n])?;
            written += n as u64;
            if let Some((dl, _)) = progress {
                dl.store(written, Ordering::Relaxed);
            }
            if written - last_repaint >= 512 * 1024 {
                last_repaint = written;
                if let Some(c) = repaint_ctx {
                    c.request_repaint();
                }
            }
        }
        file.flush()?;
        drop(file);

        if let Some((dl, tot)) = progress {
            tot.store(written, Ordering::Relaxed);
            dl.store(written, Ordering::Relaxed);
        }
        fs::rename(&part_path, jpeg_path)?;
    } else if let Some((dl, tot)) = progress {
        let sz = fs::metadata(jpeg_path).map(|m| m.len()).unwrap_or(1);
        tot.store(sz, Ordering::Relaxed);
        dl.store(sz, Ordering::Relaxed);
    }

    if let Some(c) = repaint_ctx {
        c.request_repaint();
    }

    // Step 2: Check if up-to-date pyramid already exists
    let meta_path = pyramid_dir.join("pyramid.json");
    if meta_path.exists() {
        if let Ok(text) = fs::read_to_string(&meta_path) {
            if let Ok(meta) = serde_json::from_str::<LocalPyramidMeta>(&text) {
                if meta.schema_version >= PYRAMID_SCHEMA_VERSION {
                    return Ok(meta);
                }
            }
        }
    }

    // Step 3: Decode JPEG + parse embedded AVM XMP WCS
    let jpeg_bytes = fs::read(jpeg_path).with_context(|| format!("read {:?}", jpeg_path))?;
    let avm_wcs = parse_avm_wcs_from_bytes(&jpeg_bytes);

    let dyn_img = image::load_from_memory(&jpeg_bytes)
        .with_context(|| format!("decode JPEG {:?}", jpeg_path))?;
    let mut rgba = dyn_img.to_rgba8();
    let (full_w, full_h) = rgba.dimensions();

    // Step 4: Smart border flood-fill alpha mask so Roman's black mosaic padding becomes transparent
    // while keeping dark dust lanes INSIDE the nebula/galaxy 100% opaque!
    // Full-bleed rectangular Hubble/JWST press JPEGs have real dark sky/dust touching the edges,
    // so only apply border black masking to multi-detector Roman mosaics (and at a conservative threshold).
    if !target_id.starts_with("hst_") && !target_id.starts_with("jwst_") {
        apply_border_black_transparency(&mut rgba, 6);
    }

    // Step 5: Compute full mip pyramid levels all the way down to <= 16px
    // so zoomed-out views pick pre-filtered mip textures with zero render-time downscaling shimmer.
    let max_dim = full_w.max(full_h);
    let levels = if max_dim <= MIN_MIP_DIM {
        1
    } else {
        ((max_dim as f64 / MIN_MIP_DIM as f64).log2().ceil() as u32) + 1
    };

    if pyramid_dir.exists() {
        let _ = fs::remove_dir_all(pyramid_dir);
    }
    fs::create_dir_all(pyramid_dir)?;

    // Build levels from highest (full res) down to level 0 (<= 16px), slicing tiles in parallel with rayon
    let mut current_img = rgba;
    for level in (0..levels).rev() {
        let (lw, lh) = current_img.dimensions();
        let cols = (lw + PYRAMID_TILE_SIZE - 1) / PYRAMID_TILE_SIZE;
        let rows = (lh + PYRAMID_TILE_SIZE - 1) / PYRAMID_TILE_SIZE;
        let lvl_dir = pyramid_dir.join(format!("L{}", level));
        fs::create_dir_all(&lvl_dir)?;

        let coords: Vec<(u32, u32)> = (0..rows)
            .flat_map(|r| (0..cols).map(move |c| (c, r)))
            .collect();

        let img_ref = &current_img;
        coords.par_iter().try_for_each(|&(c, r)| -> Result<()> {
            let x0 = c * PYRAMID_TILE_SIZE;
            let y0 = r * PYRAMID_TILE_SIZE;
            let tw = PYRAMID_TILE_SIZE.min(lw - x0);
            let th = PYRAMID_TILE_SIZE.min(lh - y0);
            let sub = img_ref.view(x0, y0, tw, th).to_image();
            let tile_path = lvl_dir.join(format!("{}_{}.png", c, r));
            sub.save(&tile_path)?;
            Ok(())
        })?;

        if level > 0 {
            current_img = downsample_half_premul_box(&current_img);
        }
    }

    let meta = LocalPyramidMeta {
        schema_version: PYRAMID_SCHEMA_VERSION,
        target_id: target_id.to_string(),
        tier_id: tier_id.to_string(),
        source_jpeg: jpeg_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string(),
        width: full_w,
        height: full_h,
        tile_size: PYRAMID_TILE_SIZE,
        levels,
        avm_wcs,
    };

    let meta_json = serde_json::to_string_pretty(&meta)?;
    let tmp_meta = meta_path.with_extension("json.part");
    fs::write(&tmp_meta, meta_json)?;
    fs::rename(&tmp_meta, &meta_path)?;

    Ok(meta)
}

/// Linear-light premultiplied-alpha 2×2 area-box halving filter (parallelized with rayon).
/// Converts sRGB -> linear light before averaging and back to sRGB after, conserving 100% of
/// pinpoint stellar photon flux (no darkening of stars on mip halving!) with zero Lanczos ringing
/// halos and zero dark fringes along the transparent mosaic boundary!
pub fn downsample_half_premul_box(src: &RgbaImage) -> RgbaImage {
    let sw = src.width() as usize;
    let sh = src.height() as usize;
    let dw = ((sw + 1) / 2).max(1);
    let dh = ((sh + 1) / 2).max(1);
    let src_raw = src.as_raw();
    let mut dst_raw = vec![0u8; dw * dh * 4];

    // Exact sRGB -> linear lookup table (256 entries)
    let mut srgb_to_lin = [0.0_f32; 256];
    for i in 0..256 {
        let c = i as f32 / 255.0;
        srgb_to_lin[i] = if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        };
    }
    let lin_to_srgb_u8 = |lin: f32| -> u8 {
        let c = lin.clamp(0.0, 1.0);
        let s = if c <= 0.0031308 {
            c * 12.92
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        };
        (s * 255.0).round().clamp(0.0, 255.0) as u8
    };

    dst_raw
        .par_chunks_mut(dw * 4)
        .enumerate()
        .for_each(|(dy, dst_row)| {
            let sy0 = dy * 2;
            let sy1 = (sy0 + 1).min(sh - 1);
            for dx in 0..dw {
                let sx0 = dx * 2;
                let sx1 = (sx0 + 1).min(sw - 1);

                let idxs = [
                    (sy0 * sw + sx0) * 4,
                    (sy0 * sw + sx1) * 4,
                    (sy1 * sw + sx0) * 4,
                    (sy1 * sw + sx1) * 4,
                ];

                let mut r_acc = 0.0_f32;
                let mut g_acc = 0.0_f32;
                let mut b_acc = 0.0_f32;
                let mut a_acc = 0.0_f32;

                for &p in &idxs {
                    let a = src_raw[p + 3] as f32 / 255.0;
                    r_acc += srgb_to_lin[src_raw[p] as usize] * a;
                    g_acc += srgb_to_lin[src_raw[p + 1] as usize] * a;
                    b_acc += srgb_to_lin[src_raw[p + 2] as usize] * a;
                    a_acc += a;
                }

                let out = dx * 4;
                if a_acc > 1e-4 {
                    dst_row[out] = lin_to_srgb_u8(r_acc / a_acc);
                    dst_row[out + 1] = lin_to_srgb_u8(g_acc / a_acc);
                    dst_row[out + 2] = lin_to_srgb_u8(b_acc / a_acc);
                    dst_row[out + 3] = ((a_acc * 0.25) * 255.0).round().clamp(0.0, 255.0) as u8;
                } else {
                    dst_row[out] = 0;
                    dst_row[out + 1] = 0;
                    dst_row[out + 2] = 0;
                    dst_row[out + 3] = 0;
                }
            }
        });

    RgbaImage::from_raw(dw as u32, dh as u32, dst_raw).expect("valid downsample buffer")
}

/// Flood-fill from the 4 outer borders of an RGBA image through near-black pixels (`max(r,g,b) <= threshold`)
/// and set their alpha to 0, with a 1-pixel soft feather at the boundary.
/// Interior dark dust lanes / black holes remain completely opaque!
pub fn apply_border_black_transparency(img: &mut RgbaImage, threshold: u8) {
    let w = img.width() as usize;
    let h = img.height() as usize;
    if w == 0 || h == 0 {
        return;
    }

    let raw = img.as_raw();
    let is_dark = |idx: usize| -> bool {
        let p = idx * 4;
        raw[p] <= threshold && raw[p + 1] <= threshold && raw[p + 2] <= threshold
    };

    let mut visited = vec![false; w * h];
    let mut queue: VecDeque<usize> = VecDeque::new();

    // Seed flood-fill from all 4 image edges
    for x in 0..w {
        let top = x;
        if is_dark(top) && !visited[top] {
            visited[top] = true;
            queue.push_back(top);
        }
        let bot = (h - 1) * w + x;
        if is_dark(bot) && !visited[bot] {
            visited[bot] = true;
            queue.push_back(bot);
        }
    }
    for y in 0..h {
        let left = y * w;
        if is_dark(left) && !visited[left] {
            visited[left] = true;
            queue.push_back(left);
        }
        let right = y * w + (w - 1);
        if is_dark(right) && !visited[right] {
            visited[right] = true;
            queue.push_back(right);
        }
    }

    while let Some(idx) = queue.pop_front() {
        let x = idx % w;
        let y = idx / w;
        if x > 0 {
            let n = idx - 1;
            if !visited[n] && is_dark(n) {
                visited[n] = true;
                queue.push_back(n);
            }
        }
        if x + 1 < w {
            let n = idx + 1;
            if !visited[n] && is_dark(n) {
                visited[n] = true;
                queue.push_back(n);
            }
        }
        if y > 0 {
            let n = idx - w;
            if !visited[n] && is_dark(n) {
                visited[n] = true;
                queue.push_back(n);
            }
        }
        if y + 1 < h {
            let n = idx + w;
            if !visited[n] && is_dark(n) {
                visited[n] = true;
                queue.push_back(n);
            }
        }
    }

    let raw_mut = img.as_mut();
    for idx in 0..(w * h) {
        if visited[idx] {
            raw_mut[idx * 4 + 3] = 0;
        }
    }

    // Soft 1-pixel feather along the border for anti-aliased blending onto the background sky map
    for y in 1..(h - 1) {
        for x in 1..(w - 1) {
            let idx = y * w + x;
            if !visited[idx]
                && (visited[idx - 1] || visited[idx + 1] || visited[idx - w] || visited[idx + w])
            {
                let p = idx * 4;
                let max_c = raw_mut[p].max(raw_mut[p + 1]).max(raw_mut[p + 2]);
                if max_c < 24 {
                    raw_mut[p + 3] = ((max_c as f32 / 24.0) * 255.0) as u8;
                }
            }
        }
    }
}

fn load_or_fetch_roman_tile(
    client: &reqwest::blocking::Client,
    path: &Path,
    dzi_url: Option<&str>,
    mask_black: bool,
) -> RomanTileOutcome {
    let (bytes, from_disk) = if path.exists() {
        match fs::read(path) {
            Ok(b) => (b, true),
            Err(e) => return RomanTileOutcome::Error(format!("disk read: {}", e)),
        }
    } else if let Some(url) = dzi_url {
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
                return RomanTileOutcome::Error(reason);
            }
        };
        if !resp.status().is_success() {
            return RomanTileOutcome::Error(format!("HTTP {}", resp.status().as_u16()));
        }
        let b = match resp.bytes() {
            Ok(b) => b.to_vec(),
            Err(e) => {
                let reason = if e.is_timeout() {
                    "body read timed out".to_string()
                } else {
                    format!("body read: {}", e)
                };
                return RomanTileOutcome::Error(reason);
            }
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let tmp = path.with_extension("part");
        if fs::write(&tmp, &b).is_ok() {
            let _ = fs::rename(&tmp, path);
        }
        (b, false)
    } else {
        return RomanTileOutcome::Error("missing local pyramid tile".to_string());
    };

    let mut rgba = match image::load_from_memory(&bytes) {
        Ok(img) => img.to_rgba8(),
        Err(e) => {
            if from_disk && dzi_url.is_some() {
                let _ = fs::remove_file(path);
            }
            return RomanTileOutcome::Error(format!("decode: {}", e));
        }
    };
    if mask_black {
        // For streamed DZI tiles, only mask pure zero-black mosaic padding (<= 2) connected
        // to tile borders so dark infrared dust clouds (RGB 3..10) inside nebulae stay 100% opaque!
        let is_any_border_black = {
            let (w, h) = rgba.dimensions();
            let p0 = rgba.get_pixel(0, 0);
            let p1 = rgba.get_pixel(w.saturating_sub(1), 0);
            let p2 = rgba.get_pixel(0, h.saturating_sub(1));
            let p3 = rgba.get_pixel(w.saturating_sub(1), h.saturating_sub(1));
            [p0, p1, p2, p3]
                .iter()
                .any(|p| p[0] <= 2 && p[1] <= 2 && p[2] <= 2)
        };
        if is_any_border_black {
            apply_border_black_transparency(&mut rgba, 2);
        }
    }

    let size = [rgba.width() as usize, rgba.height() as usize];
    RomanTileOutcome::Loaded {
        image: egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()),
        from_disk,
    }
}

/// Build a WCS-projected GPU triangle mesh for a sub-rectangle `[u0, u1] x [v0, v1]`
/// of a Roman image (in normalized `[0, 1]` top-down coordinates).
pub fn build_wcs_tile_mesh(
    wcs: &TanWcs,
    view: &CameraView,
    texture_id: egui::TextureId,
    img_u0: f64,
    img_v0: f64,
    img_u1: f64,
    img_v1: f64,
    tex_u0: f32,
    tex_v0: f32,
    tex_u1: f32,
    tex_v1: f32,
    subdiv: usize,
    tint: egui::Color32,
) -> Option<egui::Mesh> {
    let sub = subdiv.max(1);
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
        let ty = iy as f64 / sub as f64;
        let iv = img_v0 + (img_v1 - img_v0) * ty;
        let tv = tex_v0 + (tex_v1 - tex_v0) * (ty as f32);
        for ix in 0..=sub {
            let tx = ix as f64 / sub as f64;
            let iu = img_u0 + (img_u1 - img_u0) * tx;
            let tu = tex_u0 + (tex_u1 - tex_u0) * (tx as f32);
            let sky_vec = wcs.uv_to_vec(iu, iv);
            let p = view.project_pos2(sky_vec);
            if let Some(pt) = p {
                any_valid = true;
                min_x = min_x.min(pt.x);
                min_y = min_y.min(pt.y);
                max_x = max_x.max(pt.x);
                max_y = max_y.max(pt.y);
            }
            positions.push(p);
            uvs.push(egui::pos2(tu, tv));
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
    // At deep zoom (e.g. fov = 0.0005°), a single 256px DZI tile legitimately spans 15,000+ screen pixels!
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
