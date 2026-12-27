//! In-memory store and background loader for the spatial star chunks ("bricks") of the 3D map.
//!
//! Each brick keeps its stars sorted by absolute magnitude next to a tight bounding box. For any
//! camera the renderer can then skip whole bricks outside the view and, inside a visible brick, stop
//! at the first star that is too faint to be seen from there. Frame time follows what is on screen
//! instead of everything loaded since the app started.
//!
//! Files are read, parsed and sorted on worker threads, so loading never blocks a frame, and the
//! least recently seen bricks are dropped once the store exceeds its budget (they reload from disk).

use crate::star_render::Jitter;
use crate::gaia3d::{
    load_stars_cache, save_stars_cache, CacheBackend3D, CellKey, Gaia3DSettings, Star3D,
};
use crate::dr4_source::OpenDr4;
use crate::dr4_store::{Dr4Cube, Dr4Distances, NUM_DR4_TIERS};
use crate::gaia_boxes::BoxKey;
use crate::gaia_hpx_tiered::filter_stars_for_tiered_cell;
use crate::gaia_tiered::TieredCellKey;
use crate::wcs::Vec3;
use crossbeam_channel::{unbounded, Receiver, Sender};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

pub type Aabb = ((f64, f64), (f64, f64), (f64, f64));

/// Star budget of the store: about 0.6 GB at 48 bytes per star.
pub const MAX_STARS_IN_RAM: usize = 12_000_000;
/// Bricks seen this recently are never evicted, so a view larger than the budget cannot thrash.
const KEEP_FRAMES: u64 = 240;
const LOADER_THREADS: usize = 4;
/// More DR4 stars than this at one place are divided into several bricks.
const MAX_STARS_PER_BRICK: usize = 8_000;
const MAG_STEP: usize = 64;

pub fn sort_brightest_first(stars: &mut [Star3D]) {
    stars.sort_unstable_by(|a, b| {
        a.abs_mag.total_cmp(&b.abs_mag).then(a.catalog_id.cmp(&b.catalog_id))
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BrickKey {
    Box(BoxKey),
    Cube(TieredCellKey),
    Legacy(CellKey),
    Dr4(Dr4Cube),
}

impl BrickKey {
    pub fn backend(self) -> CacheBackend3D {
        match self {
            BrickKey::Box(_) => CacheBackend3D::DirectHpx,
            BrickKey::Cube(_) => CacheBackend3D::TieredMg,
            BrickKey::Legacy(_) => CacheBackend3D::Legacy40pc,
            BrickKey::Dr4(_) => CacheBackend3D::Dr4Store,
        }
    }

    fn tier(self) -> Option<u8> {
        match self {
            BrickKey::Box(k) => Some(k.tier),
            BrickKey::Cube(k) => Some(k.tier),
            BrickKey::Legacy(_) => None,
            BrickKey::Dr4(k) => Some(k.tier()),
        }
    }
}

/// Stars of one spatial chunk, brightest (intrinsically) first, with their exact bounding box.
pub struct StarBrick {
    /// Never used by another brick, even after this one is gone.
    pub id: u64,
    pub stars: Vec<Star3D>,
    pub aabb: Aabb,
    /// Some of its stars stay visible longer in Data Viz mode, see [`Star3D::fades_late`].
    pub fades_late: bool,
    /// Absolute magnitude of the first star, and of the first one in each [`MAG_STEP`] stars.
    brightest: f32,
    mags: Vec<f32>,
    /// Farthest displacement of a star by the jitter experiment at scale 1, and the seed it is for.
    jitter_reach: Mutex<Option<(u64, f32)>>,
}

impl StarBrick {
    pub fn new(mut stars: Vec<Star3D>) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        sort_brightest_first(&mut stars);
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for s in &stars {
            for (axis, v) in [s.x, s.y, s.z].into_iter().enumerate() {
                lo[axis] = lo[axis].min(v as f64);
                hi[axis] = hi[axis].max(v as f64);
            }
        }
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let fades_late = stars.iter().any(Star3D::fades_late);
        let mags: Vec<f32> = stars.iter().step_by(MAG_STEP).map(|s| s.abs_mag).collect();
        let brightest = mags.first().copied().unwrap_or(f32::INFINITY);
        Self { id, stars, aabb: ((lo[0], hi[0]), (lo[1], hi[1]), (lo[2], hi[2])), fades_late, brightest, mags, jitter_reach: Mutex::default() }
    }

    /// How far the jitter experiment moves stars out of [`Self::aabb`] at scale 1, in pc.
    pub fn jitter_reach(&self, seed: u64) -> f32 {
        let mut known = self.jitter_reach.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, reach)) = known.filter(|(s, _)| *s == seed) {
            return reach;
        }
        let farthest = self.stars.iter().fold(0.0_f32, |farthest, star| {
            let (x, y, z) = Jitter::unit_offset(star, seed);
            farthest.max(x * x + y * y + z * z)
        });
        // Rounded up a bit.
        let reach = farthest.sqrt() * 1.001;
        *known = Some((seed, reach));
        reach
    }

    /// Divide stars into bricks of at most `max_stars` stars that are close together. In a small brick,
    /// fewer faint stars need a look because the camera could be next to them.
    fn divide(mut stars: Vec<Star3D>, max_stars: usize, out: &mut Vec<StarBrick>) {
        if stars.len() <= max_stars {
            out.push(StarBrick::new(stars));
            return;
        }
        let axes: [fn(&Star3D) -> f32; 3] = [|s| s.x, |s| s.y, |s| s.z];
        let extent = |f: &fn(&Star3D) -> f32| {
            let range = stars.iter().map(f).fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(v), b.max(v)));
            range.1 - range.0
        };
        let longest = axes.into_iter().max_by(|a, b| extent(a).total_cmp(&extent(b))).unwrap();
        let middle = stars.len() / 2;
        stars.select_nth_unstable_by(middle, |a, b| longest(a).total_cmp(&longest(b)));
        let rest = stars.split_off(middle);
        Self::divide(stars, max_stars, out);
        Self::divide(rest, max_stars, out);
    }

    /// False if the user's distance or focus cutoff excludes every star of this brick.
    pub fn may_pass_cutoff(&self, settings: &Gaia3DSettings, pivot: Vec3) -> bool {
        let ((x0, x1), (y0, y1), (z0, z1)) = self.aabb;
        // Distances are stored independently of positions, in single precision.
        const SLACK: f64 = 1e-3;
        let nearest = |p: Vec3| {
            Vec3::new(p.x.clamp(x0, x1), p.y.clamp(y0, y1), p.z.clamp(z0, z1)).sub(p).norm()
        };
        if settings.use_dist_cutoff {
            let far = |lo: f64, hi: f64| lo.abs().max(hi.abs());
            let farthest = Vec3::new(far(x0, x1), far(y0, y1), far(z0, z1)).norm();
            if nearest(Vec3::new(0.0, 0.0, 0.0)) * (1.0 - SLACK) > settings.max_dist_pc as f64
                || farthest * (1.0 + SLACK) < settings.min_dist_pc as f64
            {
                return false;
            }
        }
        !settings.use_focus_cutoff
            || nearest(pivot) * (1.0 - SLACK) <= settings.focus_radius_pc as f64
    }

    /// Number of leading stars that has all stars with `abs_mag < limit`, and fewer than [`MAG_STEP`]
    /// others. This runs for every loaded brick in every frame, and a search through the stars themselves
    /// would wait for main memory at nearly each step.
    #[inline]
    pub fn count_brighter_than(&self, limit: f32) -> usize {
        if self.brightest >= limit {
            return 0;
        }
        (self.mags.partition_point(|&m| m < limit) * MAG_STEP).min(self.stars.len())
    }
}

struct Slot {
    /// Kept apart from the others, because nearly all slots have just one brick, and one more pointer to
    /// follow for each of thousands of slots takes noticeable time in every frame.
    first: Arc<StarBrick>,
    others: Vec<Arc<StarBrick>>,
    last_seen: u64,
}

impl Slot {
    fn bricks(&self) -> impl Iterator<Item = &Arc<StarBrick>> {
        std::iter::once(&self.first).chain(&self.others)
    }

    fn num_stars(&self) -> usize {
        self.bricks().map(|b| b.stars.len()).sum()
    }
}

#[derive(Default)]
pub struct BrickStore {
    // Ordered, so stars are always drawn in the same order.
    slots: BTreeMap<BrickKey, Slot>,
    empty: BTreeSet<BrickKey>,
    stars_total: usize,
    frame: u64,
}

impl BrickStore {
    pub fn begin_frame(&mut self) {
        self.frame += 1;
    }

    /// Loaded, or known to hold no stars at all.
    #[inline]
    pub fn is_settled(&self, key: &BrickKey) -> bool {
        self.slots.contains_key(key) || self.empty.contains(key)
    }

    /// Like [`Self::is_settled`], and protects the brick from eviction for now.
    #[inline]
    pub fn touch(&mut self, key: &BrickKey) -> bool {
        match self.slots.get_mut(key) {
            Some(slot) => {
                slot.last_seen = self.frame;
                true
            }
            None => self.empty.contains(key),
        }
    }

    /// `bricks` together hold all stars of `key`.
    pub fn insert(&mut self, key: BrickKey, bricks: Vec<StarBrick>) {
        self.remove(&key);
        let mut bricks = bricks.into_iter().filter(|b| !b.stars.is_empty()).map(Arc::new);
        if let Some(first) = bricks.next() {
            let slot = Slot { first, others: bricks.collect(), last_seen: self.frame };
            self.stars_total += slot.num_stars();
            self.slots.insert(key, slot);
        } else {
            self.empty.insert(key);
        }
    }

    fn remove(&mut self, key: &BrickKey) {
        self.empty.remove(key);
        if let Some(slot) = self.slots.remove(key) {
            self.stars_total -= slot.num_stars();
        }
    }

    /// Drop the smaller boxes that a box contains.
    pub fn remove_boxes_within(&mut self, key: BoxKey) {
        let first = BrickKey::Box(BoxKey { order: key.order + 1, ipix: 0, part: 0, ..key });
        let last = BrickKey::Box(BoxKey { order: u8::MAX, ..key });
        let inside = |k: &&BrickKey| matches!(k, BrickKey::Box(b) if b.is_within(key));
        let slots = self.slots.range(first..=last).map(|(k, _)| k);
        let stale: Vec<BrickKey> =
            slots.chain(self.empty.range(first..=last)).filter(inside).copied().collect();
        for k in &stale {
            self.remove(k);
        }
    }

    pub fn clear(&mut self) {
        self.slots.clear();
        self.empty.clear();
        self.stars_total = 0;
    }

    /// Bricks of `backend` with the number of leading stars `visible_prefix` asks for, leaving out
    /// those where that is zero. The returned bricks count as seen this frame.
    pub fn visible_bricks(
        &mut self,
        backend: CacheBackend3D,
        visible_prefix: impl Fn(&StarBrick) -> usize,
    ) -> Vec<(Arc<StarBrick>, usize)> {
        let frame = self.frame;
        let mut out = Vec::new();
        for (_, slot) in self.slots.iter_mut().filter(|(k, _)| k.backend() == backend) {
            let found = out.len();
            for brick in slot.bricks() {
                let n = visible_prefix(brick);
                if n > 0 {
                    out.push((brick.clone(), n));
                }
            }
            if out.len() > found {
                slot.last_seen = frame;
            }
        }
        out
    }

    pub fn bricks(&self, backend: CacheBackend3D) -> impl Iterator<Item = &Arc<StarBrick>> {
        self.slots.iter().filter(move |(k, _)| k.backend() == backend).flat_map(|(_, s)| s.bricks())
    }

    pub fn star_count(&self, backend: CacheBackend3D) -> usize {
        self.bricks(backend).map(|b| b.stars.len()).sum()
    }

    pub fn brick_count(&self, backend: CacheBackend3D) -> usize {
        self.slots.keys().filter(|k| k.backend() == backend).count()
    }

    pub fn bricks_per_tier(&self, backend: CacheBackend3D) -> [usize; NUM_DR4_TIERS as usize] {
        let mut out = [0; NUM_DR4_TIERS as usize];
        for k in self.slots.keys().filter(|k| k.backend() == backend) {
            if let Some(t) = k.tier() {
                out[t as usize] += 1;
            }
        }
        out
    }

    /// Evict the least recently seen bricks until at most `max_stars` remain.
    pub fn evict_beyond(&mut self, max_stars: usize) -> usize {
        if self.stars_total <= max_stars {
            return 0;
        }
        let mut old: Vec<(u64, BrickKey)> = self
            .slots
            .iter()
            .filter(|(_, s)| s.last_seen + KEEP_FRAMES < self.frame)
            .map(|(k, s)| (s.last_seen, *k))
            .collect();
        old.sort_unstable();
        let mut evicted = 0;
        for (_, key) in old {
            if self.stars_total <= max_stars {
                break;
            }
            self.remove(&key);
            evicted += 1;
        }
        evicted
    }
}

// =========================================================================
// BACKGROUND LOADER
// =========================================================================

#[derive(Debug, Clone)]
pub enum BrickSource {
    /// Read one cache file.
    File(PathBuf),
    /// Assemble a Cartesian cube from HEALPix chunk files and save it as `cube_path`.
    CubeFromChunks { chunk_paths: Vec<PathBuf>, cube_path: PathBuf },
    /// Read a cube of the DR4 stars.
    Dr4 { dr4: Arc<OpenDr4>, distances: Dr4Distances },
}

#[derive(Debug, Clone)]
pub struct LoadRequest {
    pub key: BrickKey,
    pub source: BrickSource,
}

pub struct LoadedBrick {
    pub key: BrickKey,
    pub bricks: Result<Vec<StarBrick>, LoadError>,
}

#[derive(Debug, PartialEq)]
pub enum LoadError {
    /// This cache file could not be read.
    File(PathBuf),
    /// Why DR4 stars could not be read.
    Dr4(String),
}

/// What the base catalogs already draw, so that bricks never draw it twice.
#[derive(Default)]
pub struct BaseStars {
    pub gaia_ids: HashSet<u64>,
    /// Set when the base catalogs hold every star brighter than this `G` magnitude.
    pub has_all_brighter_than: Option<f32>,
}

impl BaseStars {
    fn contain(&self, s: &Star3D) -> bool {
        self.has_all_brighter_than.is_some_and(|g| s.g_mag < g)
            || (s.catalog_id != 0 && self.gaia_ids.contains(&s.catalog_id))
    }
}

#[derive(Default)]
struct Queue {
    /// Most important request last.
    pending: Vec<LoadRequest>,
    active: HashSet<BrickKey>,
    base: Arc<BaseStars>,
    /// Bumped by `reset`, so loads that started before it are discarded.
    generation: u64,
    shutdown: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
}

pub struct BrickLoader {
    shared: Arc<Shared>,
    tx: Sender<(u64, LoadedBrick)>,
    rx: Receiver<(u64, LoadedBrick)>,
    repaint: Option<egui::Context>,
    started: bool,
}

impl BrickLoader {
    pub fn new(repaint: Option<egui::Context>) -> Self {
        let (tx, rx) = unbounded();
        let shared = Shared { queue: Mutex::new(Queue::default()), wake: Condvar::new() };
        Self { shared: Arc::new(shared), tx, rx, repaint, started: false }
    }

    /// Replace the queue with `wanted` (most important first). Requests a moving camera no longer
    /// needs are forgotten, loads already running continue.
    pub fn set_wanted(&mut self, mut wanted: Vec<LoadRequest>) {
        if wanted.is_empty() && !self.started {
            return;
        }
        if !self.started {
            self.started = true;
            for _ in 0..LOADER_THREADS {
                let (shared, tx) = (self.shared.clone(), self.tx.clone());
                let repaint = self.repaint.clone();
                std::thread::spawn(move || run_worker(&shared, &tx, repaint.as_ref()));
            }
        }
        wanted.reverse();
        let mut q = self.shared.queue.lock().unwrap();
        wanted.retain(|r| !q.active.contains(&r.key));
        q.pending = wanted;
        drop(q);
        self.shared.wake.notify_all();
    }

    /// Forget everything in progress and leave out a new set of base-catalog stars from now on.
    pub fn reset(&mut self, base: BaseStars) {
        let mut q = self.shared.queue.lock().unwrap();
        q.pending.clear();
        q.active.clear();
        q.base = Arc::new(base);
        q.generation += 1;
    }

    pub fn finished(&mut self) -> Vec<LoadedBrick> {
        let done: Vec<(u64, LoadedBrick)> = self.rx.try_iter().collect();
        if done.is_empty() {
            return Vec::new();
        }
        let mut q = self.shared.queue.lock().unwrap();
        let generation = q.generation;
        done.into_iter()
            .filter(|(g, _)| *g == generation)
            .map(|(_, loaded)| {
                q.active.remove(&loaded.key);
                loaded
            })
            .collect()
    }
}

impl Drop for BrickLoader {
    fn drop(&mut self) {
        if let Ok(mut q) = self.shared.queue.lock() {
            q.shutdown = true;
        }
        self.shared.wake.notify_all();
    }
}

fn run_worker(shared: &Shared, tx: &Sender<(u64, LoadedBrick)>, repaint: Option<&egui::Context>) {
    loop {
        let (req, base, generation) = {
            let mut q = shared.queue.lock().unwrap();
            loop {
                if q.shutdown {
                    return;
                }
                if let Some(req) = q.pending.pop() {
                    q.active.insert(req.key);
                    break (req, q.base.clone(), q.generation);
                }
                q = shared.wake.wait(q).unwrap();
            }
        };
        let bricks = load(&req).map(|mut stars| {
            stars.retain(|s| !base.contain(s));
            // The files of the other layouts are small enough, but a single cell of DR4 can
            // have more than 100,000 stars.
            let max_stars = if let BrickKey::Dr4(_) = req.key { MAX_STARS_PER_BRICK } else { usize::MAX };
            let mut bricks = Vec::new();
            StarBrick::divide(stars, max_stars, &mut bricks);
            bricks
        });
        if tx.send((generation, LoadedBrick { key: req.key, bricks })).is_err() {
            return;
        }
        if let Some(ctx) = repaint {
            ctx.request_repaint();
        }
    }
}

/// Read or assemble the stars of one request.
fn load(req: &LoadRequest) -> Result<Vec<Star3D>, LoadError> {
    match (&req.source, req.key) {
        (BrickSource::CubeFromChunks { chunk_paths, cube_path }, BrickKey::Cube(cell)) => {
            let mut stars = Vec::new();
            for path in chunk_paths {
                // Neighbouring cubes share chunks, so keep only this cube's stars of each one.
                let chunk = chunk_cached(path).map_err(LoadError::File)?;
                stars.extend(filter_stars_for_tiered_cell(cell, chunk.iter().copied()));
            }
            let stars = filter_stars_for_tiered_cell(cell, stars);
            // Without the file, the cube is simply assembled again next time.
            let _ = save_stars_cache(cube_path, &stars);
            Ok(stars)
        }
        (BrickSource::Dr4 { dr4, distances }, BrickKey::Dr4(cube)) => {
            dr4.reader.load(cube, *distances).map_err(|e| LoadError::Dr4(format!("{e:#}")))
        }
        (BrickSource::Dr4 { .. }, _) => Ok(Vec::new()),
        (BrickSource::CubeFromChunks { cube_path: path, .. } | BrickSource::File(path), _) => {
            load_stars_cache(path).map_err(|_| LoadError::File(path.clone()))
        }
    }
}

/// Small shared cache of decoded chunk files: one chunk typically feeds dozens of cubes in a row.
fn chunk_cached(path: &Path) -> Result<Arc<Vec<Star3D>>, PathBuf> {
    const MAX_CHUNKS: usize = 48;
    type Cache = Mutex<(u64, HashMap<PathBuf, (u64, Arc<Vec<Star3D>>)>)>;
    static CACHE: std::sync::OnceLock<Cache> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    {
        let mut guard = cache.lock().unwrap();
        guard.0 += 1;
        let now = guard.0;
        if let Some((used, stars)) = guard.1.get_mut(path) {
            *used = now;
            return Ok(stars.clone());
        }
    }
    let stars = Arc::new(load_stars_cache(path).map_err(|_| path.to_path_buf())?);
    let mut guard = cache.lock().unwrap();
    let now = guard.0;
    if guard.1.len() >= MAX_CHUNKS {
        let oldest = guard.1.iter().min_by_key(|(_, (used, _))| *used).map(|(p, _)| p.clone());
        if let Some(p) = oldest {
            guard.1.remove(&p);
        }
    }
    guard.1.insert(path.to_path_buf(), (now, stars.clone()));
    Ok(stars)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gaia3d::LAYER_CELL;
    use std::time::{Duration, Instant};

    #[test]
    fn test_dividing_keeps_all_stars_in_small_separate_bricks() {
        let mut all = stars(1_000, 1);
        for (i, s) in all.iter_mut().enumerate() {
            (s.x, s.y, s.z) = ((i * 37 % 1000) as f32, (i * 11 % 100) as f32, 5.0);
        }
        let mut bricks = Vec::new();
        StarBrick::divide(all, 100, &mut bricks);
        assert!(bricks.iter().all(|b| (50..=100).contains(&b.stars.len())));
        let mut ids: Vec<u64> =
            bricks.iter().flat_map(|b| b.stars.iter().map(|s| s.catalog_id)).collect();
        ids.sort_unstable();
        assert!(ids.into_iter().eq(1..=1_000));
        assert!(bricks.iter().all(|b| b.aabb.0 .1 - b.aabb.0 .0 < 130.0), "bricks are compact");
        // Stars at one place can be divided too.
        let mut bricks = Vec::new();
        StarBrick::divide(vec![stars(1, 1)[0]; 1_000], 100, &mut bricks);
        assert_eq!(bricks.len(), 16);
    }

    fn stars(n: usize, first_id: u64) -> Vec<Star3D> {
        (0..n)
            .map(|i| {
                let g = 14.0 - (i % 50) as f32 * 0.1;
                let id = first_id + i as u64;
                Star3D::from_icrs(id, i as f64 % 360.0, 10.0, 300.0, 0.02, g, 0.8, LAYER_CELL)
            })
            .collect()
    }

    fn hpx(order: u8, ipix: u64) -> BrickKey {
        BrickKey::Box(BoxKey { tier: 3, shell: 4, order, ipix, part: 0 })
    }

    #[test]
    fn test_brick_is_sorted_and_box_encloses_every_star() {
        let b = StarBrick::new(stars(300, 1));
        assert!(b.stars.windows(2).all(|w| w[0].abs_mag <= w[1].abs_mag));
        let ((x0, x1), (y0, y1), (z0, z1)) = b.aabb;
        for s in &b.stars {
            let (x, y, z) = (s.x as f64, s.y as f64, s.z as f64);
            assert!(x >= x0 && x <= x1 && y >= y0 && y <= y1 && z >= z0 && z <= z1);
        }
        let limit = b.stars[120].abs_mag;
        let n = b.count_brighter_than(limit);
        let brighter = b.stars.iter().filter(|s| s.abs_mag < limit).count();
        assert!((brighter..brighter + MAG_STEP).contains(&n), "{n} for {brighter}");
        assert_eq!(b.count_brighter_than(b.stars[0].abs_mag), 0);
        assert_eq!(b.count_brighter_than(f32::INFINITY), b.stars.len());
        assert!(b.stars[n..].iter().all(|s| s.abs_mag >= limit));
    }

    #[test]
    fn test_eviction_drops_unseen_bricks_first_and_never_visible_ones() {
        let mut store = BrickStore::default();
        for i in 0..5 {
            store.insert(hpx(2, i), vec![StarBrick::new(stars(100, i * 1000))]);
        }
        store.insert(hpx(2, 9), vec![StarBrick::new(Vec::new())]);
        assert!(store.is_settled(&hpx(2, 9)), "empty bricks must not be requested again");
        assert_eq!(store.evict_beyond(200), 0, "recently seen bricks stay, even over budget");
        for _ in 0..=KEEP_FRAMES {
            store.begin_frame();
        }
        let keep = store.slots[&hpx(2, 1)].first.stars[0].catalog_id;
        let seen = store.visible_bricks(CacheBackend3D::DirectHpx, |b| {
            b.stars.iter().filter(|s| s.catalog_id == keep).count()
        });
        assert_eq!(seen.len(), 1);
        store.begin_frame();
        assert_eq!(store.evict_beyond(200), 3);
        assert!(store.is_settled(&hpx(2, 1)));
        assert_eq!(store.star_count(CacheBackend3D::DirectHpx), 200);
    }

    #[test]
    fn test_coarser_chunk_replaces_finer_bricks_of_the_same_pixel() {
        let mut store = BrickStore::default();
        store.insert(hpx(2, 36), vec![StarBrick::new(stars(10, 1))]);
        store.insert(hpx(2, 37), vec![StarBrick::new(Vec::new())]);
        store.insert(hpx(2, 40), vec![StarBrick::new(stars(10, 100))]);
        store.remove_boxes_within(BoxKey { tier: 3, shell: 4, order: 1, ipix: 9, part: 0 });
        assert!(!store.is_settled(&hpx(2, 36)) && !store.is_settled(&hpx(2, 37)));
        assert!(store.is_settled(&hpx(2, 40)));
        assert_eq!(store.stars_total, 10);
    }

    #[test]
    fn test_loader_reads_files_excludes_base_stars_and_reports_errors() {
        let dir = std::env::temp_dir().join(format!("star_bricks_test_{}", std::process::id()));
        let good = dir.join("good.bin");
        save_stars_cache(&good, &stars(50, 1)).unwrap();
        let mut loader = BrickLoader::new(None);
        loader.reset(BaseStars {
            gaia_ids: HashSet::from([1, 2]),
            has_all_brighter_than: None,
        });
        loader.set_wanted(vec![
            LoadRequest { key: hpx(2, 0), source: BrickSource::File(good) },
            LoadRequest { key: hpx(2, 1), source: BrickSource::File(dir.join("missing.bin")) },
        ]);
        let mut done = Vec::new();
        let start = Instant::now();
        while done.len() < 2 && start.elapsed() < Duration::from_secs(10) {
            done.extend(loader.finished());
            std::thread::sleep(Duration::from_millis(2));
        }
        std::fs::remove_dir_all(&dir).unwrap();
        done.sort_by_key(|d| d.key);
        assert_eq!(done.len(), 2);
        assert_eq!(done[0].bricks.as_ref().unwrap()[0].stars.len(), 48);
        assert_eq!(done[1].bricks.as_ref().err(), Some(&LoadError::File(dir.join("missing.bin"))));
    }
}
