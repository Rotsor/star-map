//! The packed Gaia DR4 files on a web server that knows nothing about stars: any one that can send parts of
//! files will do. It has either chunk files (see [`crate::dr4_chunks`]), or the four files of the older packer
//! and [`OCTREE_FILE`], which `--index-dr4` makes.
//!
//! [`Downloads`] fetches blocks on threads of its own and keeps them on disk, so stars are always read from
//! there, with or without a network. Files of different versions are kept apart by the checksum in their
//! manifest, and nothing is kept that does not match `index.bin`.

use crate::dr4_chunks::{OLD_SETS, ROOT_FILE, SETS};
use crate::dr4_packed::{
    own_index_path, read_chunk_index, Contents, Folder, Manifest, Packed, Part, ReadBlocks, OCTREE_FILE,
};
use crate::dr4_source::Dr4Map;
use crate::dr4_store::{Dr4Cube, Dr4Index};
use anyhow::{bail, ensure, Context, Result};
use reqwest::blocking::{Client, Response};
use reqwest::header::{ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_RANGE, RANGE};
use reqwest::StatusCode;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant, SystemTime};

/// They mostly wait for the server. Views need hundreds of requests.
const THREADS: usize = 32;
/// Only this many ask a server again after all of them have failed, until one gets an answer.
const PROBES: usize = 4;
/// Neighbouring blocks to ask for in one request, about 1.4 MB of `render.bin`. Chunks are a quarter as large.
const MAX_BLOCKS: usize = 16;
const MAX_CHUNKS: usize = 4 * MAX_BLOCKS;
/// Downloaded blocks to keep on disk, for all versions together. The ones not used for longest go first.
const MAX_CACHE_BYTES: u64 = 10_000_000_000;
/// Where the downloads of all versions are, in the folder for files of the 3D map. Each has a folder there, named
/// after its checksum.
pub const CACHE_DIR: &str = "dr4_server";
/// Wait this long after a failure, and twice as long after each further one.
const RETRY_AFTER: Duration = Duration::from_millis(if cfg!(test) { 5 } else { 1_000 });
const MAX_RETRY_AFTER: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 60_000 });
/// A server that ignores ranges sends files from their start. More than this is never read for nothing.
const MAX_SKIPPED_BYTES: u64 = 4_000_000;

/// The server answers, but has no star files at this address.
#[derive(Debug)]
pub struct NotThere(String);

impl std::fmt::Display for NotThere {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotThere {}

pub struct Server {
    /// Without a slash at the end.
    url: String,
    client: Client,
    /// False while downloads are paused. Looked at right before every request.
    allowed: Arc<AtomicBool>,
}

impl Server {
    pub fn new(url: &str, allowed: Arc<AtomicBool>) -> Result<Self> {
        let client = Client::builder()
            .no_gzip()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .build()?;
        Ok(Self { url: url.trim_end_matches('/').to_string(), client, allowed })
    }

    fn send(&self, file: &str, range: Option<&Range<u64>>) -> Result<Response> {
        ensure!(self.allowed.load(Ordering::SeqCst), "downloads are paused");
        let mut request = self.client.get(format!("{}/{file}", self.url));
        // Ranges are of the file as it is.
        request = request.header(ACCEPT_ENCODING, "identity");
        if let Some(r) = range {
            request = request.header(RANGE, format!("bytes={}-{}", r.start, r.end - 1));
        }
        let response = request.send().map_err(|e| anyhow::Error::from(e.without_url()).context(file.to_string()))?;
        let status = response.status();
        if status == StatusCode::NOT_FOUND {
            bail!(NotThere(format!("{file}: the server answers {status}")));
        }
        ensure!(status.is_success(), "{file}: the server answers {status}");
        let encoding = response.headers().get(CONTENT_ENCODING);
        ensure!(encoding.is_none_or(|e| e == "identity"), "{file}: the server changes the file");
        Ok(response)
    }

    /// A whole file of at most `limit` bytes.
    pub fn get(&self, file: &str, limit: u64) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.send(file, None)?.take(limit + 1).read_to_end(&mut out)?;
        ensure!(out.len() as u64 <= limit, "{file}: larger than expected");
        Ok(out)
    }

    /// Part of a file that has `size` bytes in total.
    pub fn get_range(&self, file: &str, range: Range<u64>, size: u64) -> Result<Vec<u8>> {
        let bytes = range.end - range.start;
        let mut out = Vec::with_capacity(bytes as usize);
        self.open_range(file, range, size)?.read_to_end(&mut out)?;
        ensure!(out.len() as u64 == bytes, "{file}: the answer is cut off");
        Ok(out)
    }

    /// The same to read it as it arrives. It can end too early.
    pub fn open_range(&self, file: &str, range: Range<u64>, size: u64) -> Result<impl Read> {
        let mut response = self.send(file, Some(&range))?;
        if response.status() == StatusCode::PARTIAL_CONTENT {
            let wanted = format!("bytes {}-{}/{size}", range.start, range.end - 1);
            let sent = response.headers().get(CONTENT_RANGE).and_then(|v| v.to_str().ok());
            ensure!(sent == Some(&wanted), "{file}: the server sends {sent:?} instead of {wanted:?}");
        } else {
            // Without support for ranges, this is the whole file.
            ensure!(
                response.status() == StatusCode::OK && range.start <= MAX_SKIPPED_BYTES,
                "{file}: the server cannot send parts of files (HTTP ranges)"
            );
            let sent = response.content_length();
            ensure!(sent.is_none_or(|n| n == size), "{file}: {sent:?} bytes instead of {size}");
            let skipped = std::io::copy(&mut response.by_ref().take(range.start), &mut std::io::sink())?;
            ensure!(skipped == range.start, "{file}: the answer is cut off");
        }
        Ok(response.take(range.end - range.start))
    }
}

/// Write a file so that it is never seen half written, also by another running app.
pub fn save(path: &Path, data: &[u8]) -> Result<()> {
    let part = path.with_extension(format!("{}.part", std::process::id()));
    let saved = std::fs::write(&part, data).and_then(|()| std::fs::rename(&part, path));
    if saved.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    saved.with_context(|| format!("cannot write {}", path.display()))
}

/// Downloaded blocks of one version, each in a file of its own.
struct Cache {
    /// Has a folder for each version.
    root: PathBuf,
    /// Where the blocks of this version are.
    dir: PathBuf,
    /// Which blocks are there, for each [`Part`].
    have: [Vec<AtomicBool>; 2],
    /// How many that are.
    count: [AtomicUsize; 2],
    /// The render files with all stars that were downloaded for perfect views. Nothing in them is downloaded again.
    all_stars: RwLock<Option<Folder>>,
    /// Whether there are such files.
    has_all_stars: AtomicBool,
    /// Total size of the blocks of all versions.
    bytes: Mutex<u64>,
    limit: u64,
}

impl Cache {
    fn open(root: &Path, contents: &Contents, limit: u64) -> Result<Self> {
        let dir = root.join(format!("{:016x}", contents.checksum)).join("blocks");
        std::fs::create_dir_all(&dir)?;
        let none = || contents.blocks.iter().map(|_| AtomicBool::new(false)).collect();
        let mut cache = Self {
                root: root.to_path_buf(),
                dir,
                have: [none(), none()],
                count: Default::default(),
                all_stars: RwLock::new(None),
                has_all_stars: AtomicBool::new(false),
                bytes: Mutex::new(0),
                limit,
            };
        let mut bytes = 0;
        for (path, size, _) in cache.files() {
            bytes += size;
            if let Some((part, i)) = cache.block_at(&path) {
                let wanted = contents.blocks.get(i).map(|b| b.range(part)).map(|r| r.end - r.start);
                cache.set(part, i, wanted == Some(size));
            }
        }
        cache.bytes = Mutex::new(bytes);
        Ok(cache)
    }

    fn path(&self, part: Part, block: usize) -> PathBuf {
        let letter = match part {
            Part::Render => 'r',
            Part::Detail => 'd',
        };
        self.dir.join(format!("{letter}{block}.zst"))
    }

    /// The inverse of [`Self::path`]. `None` for other files, and for blocks of other versions.
    fn block_at(&self, path: &Path) -> Option<(Part, usize)> {
        let name = path.file_name()?.to_str()?.strip_suffix(".zst")?;
        let part = if name.starts_with('r') { Part::Render } else { Part::Detail };
        let block = name.get(1..)?.parse().ok()?;
        (block < self.have[0].len() && self.path(part, block) == path).then_some((part, block))
    }

    /// Path, size and last use of the blocks of all versions.
    fn files(&self) -> Vec<(PathBuf, u64, SystemTime)> {
        let versions = std::fs::read_dir(&self.root).into_iter().flatten().flatten();
        let files = versions.flat_map(|v| std::fs::read_dir(v.path().join("blocks")).into_iter().flatten());
        files
            .flatten()
            .filter_map(|f| {
                let meta = f.metadata().ok()?;
                let is_block = f.path().extension().is_some_and(|e| e == "zst");
                (is_block && meta.is_file()).then_some((f.path(), meta.len(), meta.modified().ok()?))
            })
            .collect()
    }

    /// Read render blocks from the files for perfect views, if they are there and of this version.
    fn use_all_stars(&self, map_files: &Path, contents: &Contents) {
        let Some(dir) = crate::all_stars::complete_version(map_files, contents.checksum) else { return };
        // Without them, everything comes from the server as usual.
        let Ok(files) = Folder::of_known(&dir, contents, &[Part::Render]) else { return };
        *self.all_stars.write().unwrap() = Some(files);
        self.has_all_stars.store(true, Ordering::SeqCst);
    }

    /// Give up these files if one of the blocks in them is damaged.
    fn check_all_stars(&self, contents: &Contents, blocks: Range<usize>) {
        let is_good = |files: &Folder| {
            blocks.clone().all(|b| {
                let data = files.read(contents, Part::Render, b..b + 1);
                data.and_then(|data| contents.check_block(b, Part::Render, &data)).is_ok()
            })
        };
        let mut files = self.all_stars.write().unwrap();
        if files.as_ref().is_some_and(|f| !is_good(f)) {
            self.has_all_stars.store(false, Ordering::SeqCst);
            *files = None;
        }
    }

    /// Blocks with both parts.
    fn num_complete(&self) -> usize {
        let [render, detail] = [0, 1].map(|part| self.count[part].load(Ordering::Relaxed));
        if self.has_all_stars.load(Ordering::Relaxed) { detail } else { (render + detail) / 2 }
    }

    fn has(&self, part: Part, block: usize) -> bool {
        (part == Part::Render && self.has_all_stars.load(Ordering::Relaxed)) || self.has_own(part, block)
    }

    fn has_own(&self, part: Part, block: usize) -> bool {
        self.have[part as usize][block].load(Ordering::Relaxed)
    }

    fn set(&self, part: Part, block: usize, is_there: bool) {
        match (self.have[part as usize][block].swap(is_there, Ordering::Relaxed), is_there) {
            (false, true) => self.count[part as usize].fetch_add(1, Ordering::Relaxed),
            (true, false) => self.count[part as usize].fetch_sub(1, Ordering::Relaxed),
            _ => 0,
        };
    }

    fn has_all(&self, blocks: Range<usize>) -> bool {
        blocks.into_iter().all(|b| Part::BOTH.iter().all(|&p| self.has(p, b)))
    }

    fn save(&self, part: Part, block: usize, data: &[u8]) -> Result<()> {
        save(&self.path(part, block), data)?;
        self.set(part, block, true);
        let mut bytes = self.bytes.lock().unwrap();
        *bytes += data.len() as u64;
        if *bytes > self.limit {
            *bytes = self.make_room();
        }
        Ok(())
    }

    /// Delete the blocks not used for longest, and somewhat more than needed, so that this is rare. Returns
    /// the size of the others.
    fn make_room(&self) -> u64 {
        let mut files = self.files();
        files.sort_unstable_by_key(|(_, _, used)| *used);
        let mut bytes: u64 = files.iter().map(|(_, size, _)| size).sum();
        for (path, size, _) in files {
            if bytes <= self.limit / 10 * 9 {
                break;
            }
            if let Some((part, block)) = self.block_at(&path) {
                self.set(part, block, false);
            }
            if std::fs::remove_file(&path).is_ok() {
                bytes -= size;
            }
        }
        bytes
    }

    fn forget(&self, blocks: Range<usize>) {
        for block in blocks {
            for part in Part::BOTH {
                self.set(part, block, false);
                let _ = std::fs::remove_file(self.path(part, block));
            }
        }
    }
}

impl ReadBlocks for Arc<Cache> {
    fn read(&self, contents: &Contents, part: Part, blocks: Range<usize>) -> Result<Vec<u8>> {
        /// Noting the time of each use would write to the disk all the time.
        const NOTE_USE_AFTER: Duration = Duration::from_secs(3600);
        if part == Part::Render {
            if let Some(files) = &*self.all_stars.read().unwrap() {
                return files.read(contents, part, blocks);
            }
        }
        let mut out = Vec::new();
        for i in blocks {
            let path = self.path(part, i);
            let before = out.len();
            let mut file = File::open(&path).context("a downloaded block is missing")?;
            file.read_to_end(&mut out)?;
            let range = contents.blocks[i].range(part);
            ensure!((out.len() - before) as u64 == range.end - range.start, "a block is damaged");
            let used = file.metadata().and_then(|m| m.modified()).ok();
            if used.and_then(|t| t.elapsed().ok()).is_some_and(|age| age > NOTE_USE_AFTER) {
                let _ = File::options().write(true).open(&path).and_then(|f| f.set_modified(SystemTime::now()));
            }
        }
        Ok(out)
    }
}

type Run = Range<usize>;

#[derive(Default)]
struct Queue {
    /// Neighbouring blocks to download together, most important first.
    wanted: Vec<Run>,
    active: Vec<Run>,
    /// Blocks that failed, until when to leave them alone, and how often they failed.
    failed: HashMap<usize, (Instant, u32)>,
    failures_in_a_row: u32,
    /// How often a downloaded block could not be read again. Never starts over, so that a broken disk does
    /// not lead to endless downloads.
    unreadable: u32,
    /// When all requests fail, all of them wait.
    paused_until: Option<Instant>,
    error: Option<String>,
    shutdown: bool,
}

fn retry_after(failures: u32) -> Duration {
    RETRY_AFTER.saturating_mul(1 << failures.saturating_sub(1).min(16)).min(MAX_RETRY_AFTER)
}

impl Queue {
    /// Join `blocks`, most important first, to runs of neighbours. Leaves out those being downloaded.
    fn plan(&mut self, blocks: impl IntoIterator<Item = usize>, most: usize) {
        let is_active = |b: &usize| self.active.iter().any(|run| run.contains(b));
        let order: Vec<usize> = blocks.into_iter().filter(|b| !is_active(b)).collect();
        let mut left: HashSet<usize> = order.iter().copied().collect();
        // A block that keeps failing must not hold up its neighbours.
        let alone = |b: usize| self.failed.get(&b).is_some_and(|(_, times)| *times > 1);
        self.wanted.clear();
        for first in order {
            if !left.remove(&first) {
                continue;
            }
            let mut end = first + 1;
            while !alone(first) && end - first < most && !alone(end) && left.remove(&end) {
                end += 1;
            }
            self.wanted.push(first..end);
        }
    }

    /// Take the next run to download, or say how long there is nothing to do.
    fn next(&mut self) -> Result<Run, Option<Duration>> {
        let now = Instant::now();
        if let Some(wait) = self.paused_until.and_then(|t| t.checked_duration_since(now)) {
            return Err(Some(wait));
        }
        if self.paused_until.is_some() && self.active.len() >= PROBES {
            return Err(None);
        }
        let wait = |run: &Run| {
            let until = run.clone().filter_map(|b| self.failed.get(&b)).map(|(until, _)| *until).max();
            until.and_then(|t| t.checked_duration_since(now)).unwrap_or_default()
        };
        match self.wanted.iter().position(|run| wait(run).is_zero()) {
            Some(i) => {
                let run = self.wanted.remove(i);
                self.active.push(run.clone());
                Ok(run)
            }
            None => Err(self.wanted.iter().map(wait).min()),
        }
    }

    fn finish(&mut self, run: &Run, result: Result<()>) {
        self.active.retain(|r| r != run);
        match result {
            Ok(()) => {
                run.clone().for_each(|b| {
                    self.failed.remove(&b);
                });
                (self.failures_in_a_row, self.paused_until, self.error) = (0, None, None);
            }
            Err(e) => {
                let now = Instant::now();
                for b in run.clone() {
                    let (until, times) = self.failed.entry(b).or_insert((now, 0));
                    *times += 1;
                    *until = now + retry_after(*times);
                }
                self.failures_in_a_row += 1;
                if let Some(more) = self.failures_in_a_row.checked_sub(THREADS as u32) {
                    self.paused_until = Some(now + retry_after(1 + more / PROBES as u32));
                }
                self.error = Some(format!("{e:#}"));
            }
        }
    }
}

struct Shared {
    server: Server,
    contents: Arc<Contents>,
    cache: Arc<Cache>,
    queue: Mutex<Queue>,
    wake: Condvar,
    /// The server is known to still have the version that `contents` is from.
    same_version: AtomicBool,
    has_other_version: AtomicBool,
    /// Something happened since the last [`Downloads::take_changed`].
    changed: AtomicBool,
    repaint: Option<egui::Context>,
}

impl Shared {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn note_change(&self) {
        self.changed.store(true, Ordering::SeqCst);
        if let Some(ctx) = &self.repaint {
            ctx.request_repaint();
        }
    }

    fn run_worker(&self) {
        loop {
            let run = {
                let mut queue = self.queue();
                loop {
                    if queue.shutdown {
                        return;
                    }
                    let allowed = self.server.allowed.load(Ordering::SeqCst);
                    let next = if allowed { queue.next() } else { Err(None) };
                    // Wake up now and then in any case, as `allowed` changes without a notice.
                    let wait = match next {
                        Ok(run) => break run,
                        Err(wait) => wait.unwrap_or(MAX_RETRY_AFTER).min(Duration::from_millis(500)),
                    };
                    queue = self.wake.wait_timeout(queue, wait).unwrap_or_else(|e| e.into_inner()).0;
                }
            };
            self.note_change();
            let result = self.fetch(run.clone());
            if result.is_err() {
                self.same_version.store(false, Ordering::SeqCst);
            }
            self.queue().finish(&run, result);
            // Others may have waited for the server to work again.
            self.wake.notify_all();
            self.note_change();
        }
    }

    /// Download the blocks of a run that are not on disk yet. Good ones are kept, also if others fail.
    fn fetch(&self, run: Run) -> Result<()> {
        if !self.same_version.load(Ordering::SeqCst) {
            let manifest = Manifest::read(&self.server.get("manifest.json", MAX_MANIFEST_BYTES)?)?;
            if manifest.checksum != self.contents.checksum {
                self.has_other_version.store(true, Ordering::SeqCst);
                bail!("the server has other files now");
            }
            self.same_version.store(true, Ordering::SeqCst);
        }
        for part in Part::BOTH {
            let mut missing = run.clone().filter(|&b| !self.cache.has(part, b));
            let Some(first) = missing.next() else {
                continue;
            };
            let blocks = first..missing.last().unwrap_or(first) + 1;
            let range = self.contents.range(part, blocks.clone());
            let start = range.start;
            let mut data = Vec::new();
            for piece in self.contents.files[part as usize].pieces(range) {
                data.extend(self.server.get_range(piece.path, piece.range, piece.size)?);
            }
            let mut result = Ok(());
            for i in blocks {
                let block = &self.contents.blocks[i];
                let range = block.range(part);
                let data = &data[(range.start - start) as usize..(range.end - start) as usize];
                let checked = self.contents.check_block(i, part, data);
                let saved = checked.and_then(|()| self.cache.save(part, i, data));
                result = result.and(saved.with_context(|| part.name()));
            }
            result?;
        }
        Ok(())
    }
}

/// Downloads the blocks of a server that are wanted, and stops when dropped.
pub struct Downloads {
    shared: Arc<Shared>,
}

impl Drop for Downloads {
    fn drop(&mut self) {
        let mut queue = self.shared.queue();
        queue.shutdown = true;
        queue.wanted.clear();
        drop(queue);
        self.shared.wake.notify_all();
    }
}

impl Downloads {
    pub fn has(&self, cube: Dr4Cube) -> bool {
        self.shared.cache.has_all(self.shared.contents.blocks_of(cube))
    }

    /// Download what these cubes need and nothing else, most important first. Says for each cube whether
    /// some of it is being downloaded right now.
    pub fn set_wanted(&self, cubes: &[Dr4Cube]) -> Vec<bool> {
        let Shared { cache, contents, .. } = &*self.shared;
        let missing = |cube: &Dr4Cube| contents.blocks_of(*cube).filter(|&b| !cache.has_all(b..b + 1));
        let mut queue = self.shared.queue();
        let most = if cubes.iter().any(|c| c.chunk_number().is_some()) { MAX_CHUNKS } else { MAX_BLOCKS };
        queue.plan(cubes.iter().flat_map(missing), most);
        let active: HashSet<usize> = queue.active.iter().flat_map(|run| run.clone()).collect();
        drop(queue);
        self.shared.wake.notify_all();
        cubes.iter().map(|cube| missing(cube).any(|b| active.contains(&b))).collect()
    }

    /// Look again for the files with all stars, which may have arrived. `map_files` is as for [`open_server`].
    pub fn use_all_stars(&self, map_files: &Path) {
        self.shared.cache.use_all_stars(map_files, &self.shared.contents);
        self.shared.note_change();
    }

    /// Whether blocks arrived, failed, or are being downloaded since the last call.
    pub fn take_changed(&self) -> bool {
        self.shared.changed.swap(false, Ordering::SeqCst)
    }

    /// The server has another version now, so everything has to be opened again.
    pub fn has_other_version(&self) -> bool {
        self.shared.has_other_version.load(Ordering::SeqCst)
    }

    /// Requests that are running, and that wait.
    pub fn counts(&self) -> (usize, usize) {
        let queue = self.shared.queue();
        (queue.active.len(), queue.wanted.len())
    }

    /// Why the last request failed, until one succeeds.
    pub fn error(&self) -> Option<String> {
        self.shared.queue().error.clone()
    }

    /// Delete the downloaded blocks of a cube, because they cannot be read, and get them again later.
    pub fn forget(&self, cube: Dr4Cube) {
        let blocks = self.shared.contents.blocks_of(cube);
        self.shared.cache.check_all_stars(&self.shared.contents, blocks.clone());
        self.shared.cache.forget(blocks.clone());
        let mut queue = self.shared.queue();
        queue.unreadable += 1;
        let (until, times) = (Instant::now() + retry_after(queue.unreadable), queue.unreadable);
        queue.failed.extend(blocks.map(|b| (b, (until, times))));
        drop(queue);
        self.shared.note_change();
    }

    /// Number of blocks on disk.
    pub fn num_downloaded(&self) -> usize {
        self.shared.cache.num_complete()
    }

    /// For checks: download what a cube needs, on this thread.
    pub fn fetch_now(&self, cube: Dr4Cube) -> Result<()> {
        let blocks = self.shared.contents.blocks_of(cube);
        blocks.clone().step_by(MAX_BLOCKS).try_for_each(|b| {
            self.shared.fetch(b..(b + MAX_BLOCKS).min(blocks.end))
        })
    }
}

pub const MAX_MANIFEST_BYTES: u64 = 100_000;
const MAX_OCTREE_BYTES: u64 = 200_000_000;
pub const MAX_ROOT_BYTES: u64 = 20_000_000;

/// The list of blocks, and the index that `--index-dr4` made.
fn open_octree(
    server: &Server,
    manifest: &Manifest,
    dir: &Path,
    cache_dir: &Path,
) -> Result<(Contents, Dr4Map)> {
    let file = dir.join("index.bin");
    let contents = match std::fs::read(&file).map_err(Into::into).and_then(|b| Contents::read(manifest, &b)) {
        Ok(contents) => contents,
        Err(_) => {
            let index = server.get("index.bin", manifest.index_bytes())?;
            let contents = Contents::read(manifest, &index)?;
            save(&file, &index)?;
            contents
        }
    };
    let file = dir.join(OCTREE_FILE);
    let known = [&file, &own_index_path(cache_dir, manifest.checksum)]
        .into_iter()
        .find_map(|file| Dr4Index::read(file, manifest.version()));
    let index = match known {
        Some(index) => index,
        None => {
            let bytes = server
                .get(OCTREE_FILE, MAX_OCTREE_BYTES)
                .with_context(|| format!("--index-dr4 makes the {OCTREE_FILE} that the server needs"))?;
            let index = Dr4Index::from_bytes(&bytes)?;
            ensure!(index.version == manifest.version(), "{OCTREE_FILE} is for other files");
            save(&file, &bytes)?;
            index
        }
    };
    Ok((contents, Dr4Map::Octree(index)))
}

/// The index of chunk files. All of it, so that places seen before can be shown without a network.
fn open_chunk_index(server: &Server, manifest: &Manifest, dir: &Path) -> Result<(Contents, Dr4Map)> {
    let files = [dir.join(ROOT_FILE), dir.join("index.bin")];
    let known = || read_chunk_index(manifest, &std::fs::read(&files[0])?, &std::fs::read(&files[1])?);
    let index = match known() {
        Ok(index) => index,
        Err(_) => {
            let root = server.get(&manifest.path(ROOT_FILE), MAX_ROOT_BYTES)?;
            let pages = server.get(&manifest.path("index.bin"), manifest.index_bytes())?;
            let index = read_chunk_index(manifest, &root, &pages)?;
            save(&files[0], &root)?;
            save(&files[1], &pages)?;
            index
        }
    };
    Ok((Contents::of_chunks(manifest, &index), Dr4Map::Chunks(index)))
}

/// Open the packed files on a server. Their lists are kept on disk, so what was downloaded before can be
/// seen without a network.
pub fn open_server(
    url: &str,
    cache_dir: &Path,
    allowed: Arc<AtomicBool>,
    repaint: Option<egui::Context>,
) -> Result<(Packed, Dr4Map, Downloads)> {
    open_with_limit(url, cache_dir, allowed, repaint, MAX_CACHE_BYTES)
}

fn open_with_limit(
    url: &str,
    cache_dir: &Path,
    allowed: Arc<AtomicBool>,
    repaint: Option<egui::Context>,
    limit: u64,
) -> Result<(Packed, Dr4Map, Downloads)> {
    let server = Server::new(url, allowed)?;
    let root = cache_dir.join(CACHE_DIR);
    std::fs::create_dir_all(&root)?;
    // The last manifest that this server sent.
    let hash = server.url.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    let known_manifest = root.join(format!("{hash:016x}.json"));
    let sent = server.get("manifest.json", MAX_MANIFEST_BYTES);
    let same_version = sent.is_ok();
    let manifest = match sent {
        Ok(manifest) => {
            // Some servers send a page instead of saying that there is no such file.
            Manifest::read(&manifest).map_err(|e| NotThere(format!("{e:#}")))?;
            save(&known_manifest, &manifest)?;
            manifest
        }
        // The files can be in another folder, or the app can do without them.
        Err(e) if e.is::<NotThere>() && [SETS[0], SETS[1], OLD_SETS[1]].iter().any(|s| server.url.ends_with(&format!("/{s}"))) => {
            return Err(e)
        }
        // Fine for now: this is looked at again before the first block is downloaded.
        Err(e) => std::fs::read(&known_manifest).map_err(|_| e)?,
    };
    let manifest = Manifest::read(&manifest)?;
    let dir = root.join(format!("{:016x}", manifest.checksum));
    std::fs::create_dir_all(&dir)?;

    let (contents, index) = if manifest.has_chunks() {
        open_chunk_index(&server, &manifest, &dir)?
    } else {
        open_octree(&server, &manifest, &dir, cache_dir)?
    };
    let contents = Arc::new(contents);
    let cache = Arc::new(Cache::open(&root, &contents, limit)?);
    cache.use_all_stars(cache_dir, &contents);
    let shared = Arc::new(Shared {
        server,
        contents: contents.clone(),
        cache: cache.clone(),
        queue: Mutex::default(),
        wake: Condvar::new(),
        same_version: AtomicBool::new(same_version),
        has_other_version: AtomicBool::new(false),
        changed: AtomicBool::new(false),
        repaint,
    });
    for _ in 0..THREADS {
        let shared = shared.clone();
        std::thread::spawn(move || shared.run_worker());
    }
    Ok((Packed::new(contents, Box::new(cache)), index, Downloads { shared }))
}

/// A small web server for one folder that can misbehave.
#[cfg(test)]
pub mod test_server {
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[derive(Debug, Clone, Default)]
    pub struct Behavior {
        /// Every n-th request fails, each time in another way. 0 for never.
        pub fail_every: usize,
        pub delay: Duration,
        /// Always send whole files.
        pub ignore_ranges: bool,
        /// Say that files are this large, and send zeros after their end.
        pub pretended_size: Option<u64>,
    }

    pub struct TestServer {
        pub url: String,
        shared: Arc<Shared>,
    }

    struct Shared {
        dir: PathBuf,
        behavior: Mutex<Behavior>,
        requests: AtomicUsize,
        bytes_sent: AtomicU64,
    }

    impl TestServer {
        pub fn start(dir: &Path, behavior: Behavior) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let shared = Arc::new(Shared {
                dir: dir.to_path_buf(),
                behavior: Mutex::new(behavior),
                requests: AtomicUsize::new(0),
                bytes_sent: AtomicU64::new(0),
            });
            let for_thread = shared.clone();
            // It runs until the tests are over.
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let shared = for_thread.clone();
                    std::thread::spawn(move || {
                        let _ = shared.answer(stream);
                    });
                }
            });
            Self { url, shared }
        }

        pub fn set_behavior(&self, behavior: Behavior) {
            *self.shared.behavior.lock().unwrap() = behavior;
        }

        pub fn requests(&self) -> usize {
            self.shared.requests.load(Ordering::SeqCst)
        }

        pub fn bytes_sent(&self) -> u64 {
            self.shared.bytes_sent.load(Ordering::SeqCst)
        }
    }

    impl Shared {
        fn answer(&self, mut stream: TcpStream) -> std::io::Result<()> {
            let mut lines = BufReader::new(stream.try_clone()?).lines();
            let first = lines.next().unwrap_or(Ok(String::new()))?;
            let mut range = None;
            for line in lines {
                let line = line?.to_ascii_lowercase();
                if line.is_empty() {
                    break;
                }
                if let Some((from, to)) = line.strip_prefix("range: bytes=").and_then(|r| r.split_once('-')) {
                    range = Some((from.parse::<usize>().unwrap(), to.parse::<usize>().unwrap() + 1));
                }
            }
            let behavior = self.behavior.lock().unwrap().clone();
            let number = self.requests.fetch_add(1, Ordering::SeqCst) + 1;
            std::thread::sleep(behavior.delay);
            let fails = behavior.fail_every > 0 && number % behavior.fail_every == 0;
            let failure = if fails { number / behavior.fail_every % 5 } else { usize::MAX };
            let name = first.split(' ').nth(1).unwrap_or("/").trim_start_matches('/');
            let Ok(mut data) = std::fs::read(self.dir.join(name)) else {
                return write!(stream, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            };
            let size = data.len();
            let mut status = "200 OK".to_string();
            if let Some((from, to)) = range.filter(|_| !behavior.ignore_ranges) {
                data = data[from..to].to_vec();
                let from = if failure == 3 { from + 1 } else { from };
                status = format!("206 Partial Content\r\nContent-Range: bytes {}-{}/{}", from, to - 1, size);
            }
            let length = behavior.pretended_size.unwrap_or(data.len() as u64);
            match failure {
                0 => {
                    return write!(stream, "HTTP/1.1 500 Oops\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
                1 => return Ok(()),
                2 => data.truncate(data.len() / 2),
                4 => data.fill(7),
                _ => {}
            }
            write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n")?;
            let zeros = std::iter::repeat_n(&[0u8; 4096][..], (length as usize - data.len().min(length as usize)) / 4096);
            let zeros = zeros.take(if behavior.pretended_size.is_some() { usize::MAX } else { 0 });
            for part in data.chunks(4096).chain(zeros) {
                stream.write_all(part)?;
                self.bytes_sent.fetch_add(part.len() as u64, Ordering::SeqCst);
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_server::{Behavior, TestServer};
    use super::*;
    use anyhow::anyhow;
    use crate::dr4_packed::{open_folder, write_octree, write_test_chunks, write_test_files};
    use crate::dr4_store::Dr4Distances;
    use std::sync::atomic::AtomicU64;

    struct Setup {
        dir: PathBuf,
        folder: Packed,
        cubes: Vec<Dr4Cube>,
        online: Arc<AtomicBool>,
    }

    fn set_up(name: &str) -> Setup {
        set_up_as(name, false)
    }

    /// Files for a server in the folder `files`.
    fn set_up_as(name: &str, chunks: bool) -> Setup {
        let dir = std::env::temp_dir().join(format!("dr4_server_{}_{}", name, std::process::id()));
        // An earlier run may have left files, and process IDs are used again.
        let _ = std::fs::remove_dir_all(&dir);
        let files = dir.join("files");
        if chunks {
            write_test_chunks(&files);
        } else {
            write_test_files(&files);
            write_octree(&files, &dir.join("made")).unwrap();
        }
        let (folder, index) = open_folder(&files, &dir.join("made"), &AtomicU64::new(0)).unwrap();
        let mut cubes = index.random_cubes(10_000);
        cubes.sort();
        cubes.dedup();
        Setup { dir, folder, cubes, online: Arc::new(AtomicBool::new(true)) }
    }

    type Opened = (Packed, Dr4Map, Downloads);

    impl Setup {
        fn files(&self) -> PathBuf {
            self.dir.join("files")
        }

        fn open(&self, server: &TestServer) -> Result<Opened> {
            open_server(&server.url, &self.dir.join("cache"), self.online.clone(), None)
        }

        /// Fails if a cube does not have the same stars as in the folder.
        fn compare(&self, packed: &Packed) {
            for (i, &cube) in self.cubes.iter().enumerate() {
                for d in Dr4Distances::CHOICES {
                    // Stars are chosen after reading, in the same way for both. A few cubes are enough for that.
                    if d == Dr4Distances::All || i % 10 == 0 {
                        let (a, b) = (packed.load(cube, d).unwrap(), self.folder.load(cube, d).unwrap());
                        assert!(a == b, "{cube:?}");
                    }
                }
            }
        }

        fn download_all(&self, downloads: &Downloads) {
            let start = Instant::now();
            loop {
                downloads.take_changed();
                let left: Vec<Dr4Cube> =
                    self.cubes.iter().copied().filter(|&c| !downloads.has(c)).collect();
                downloads.set_wanted(&left);
                if left.is_empty() {
                    return;
                }
                while !downloads.take_changed() {
                    assert!(start.elapsed() < Duration::from_secs(50), "{:?}", downloads.error());
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }

    impl Drop for Setup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn test_server_gives_the_same_stars_as_the_folder() {
        let s = set_up("same");
        let server = TestServer::start(&s.files(), Behavior::default());
        let (packed, index, downloads) = s.open(&server).unwrap();
        assert!(index == open_folder(&s.files(), &s.dir, &AtomicU64::new(0)).unwrap().1);
        assert_eq!(server.requests(), 3, "only the lists");
        assert!(packed.load(s.cubes[0], Dr4Distances::All).is_err(), "reading never downloads");
        s.download_all(&downloads);
        s.compare(&packed);
        assert_eq!(downloads.num_downloaded(), packed.contents.blocks.len());
        let blocks = packed.contents.blocks.len();
        assert!(server.requests() < 3 + blocks, "{} requests for {blocks} blocks", server.requests());
        let files = ["render.bin", "detail.bin", "index.bin", "manifest.json", OCTREE_FILE];
        let sizes = files.map(|f| std::fs::metadata(s.files().join(f)).unwrap().len());
        assert_eq!(server.bytes_sent(), sizes.iter().sum::<u64>(), "nothing is downloaded twice");
        // The next time, only the manifest is needed.
        let before = server.requests();
        drop(downloads);
        let (packed, _, downloads) = s.open(&server).unwrap();
        assert!(s.cubes.iter().all(|&c| downloads.has(c)));
        s.compare(&packed);
        assert_eq!(server.requests(), before + 1);
    }

    #[test]
    fn test_chunks_from_a_server_are_the_same_as_in_the_folder() {
        let s = set_up_as("chunks", true);
        assert!(s.cubes.len() > 600);
        let server = TestServer::start(&s.files(), Behavior::default());
        // Without failures, neighbours are downloaded together. A chunk that keeps failing is downloaded alone, so
        // their number of requests differs from time to time.
        let (packed, _, downloads) = open_server(&server.url, &s.dir.join("other"), s.online.clone(), None).unwrap();
        s.download_all(&downloads);
        s.compare(&packed);
        let (requests, chunks) = (server.requests(), s.cubes.len());
        assert!(requests < chunks / 10, "{requests} requests for {chunks} chunks");
        drop(downloads);
        let (packed, _, downloads) = s.open(&server).unwrap();
        server.set_behavior(Behavior { fail_every: 5, ..Default::default() });
        s.download_all(&downloads);
        s.compare(&packed);
        // Without a network, all of it is still there.
        s.online.store(false, Ordering::SeqCst);
        drop(downloads);
        let before = server.requests();
        let (packed, _, downloads) = s.open(&server).unwrap();
        assert!(s.cubes.iter().all(|&c| downloads.has(c)));
        s.compare(&packed);
        assert_eq!(server.requests(), before);
        // Files that are not what they should be are noticed when they are opened. Single wrong numbers in the
        // index are not always.
        for (file, at) in [("root.bin", 40), ("index.bin", 2), ("manifest.json", 60)] {
            let folder = if file == "manifest.json" { String::new() } else { crate::star_files::folder(0xcd) };
            let path = s.files().join(folder + file);
            let good = std::fs::read(&path).unwrap();
            let mut bad = good.clone();
            bad[at] ^= 0x55;
            std::fs::write(&path, bad).unwrap();
            assert!(open_folder(&s.files(), &s.dir, &AtomicU64::new(0)).is_err(), "{file}");
            std::fs::write(&path, good).unwrap();
        }
    }

    #[test]
    fn test_slow_and_failing_server_gives_the_same_stars() {
        let s = set_up("failing");
        let server = TestServer::start(&s.files(), Behavior::default());
        let (packed, _, downloads) = s.open(&server).unwrap();
        server.set_behavior(Behavior { fail_every: 3, delay: Duration::from_millis(3), ..Default::default() });
        s.download_all(&downloads);
        s.compare(&packed);
        assert!(server.requests() > 20);
    }

    #[test]
    fn test_every_kind_of_failure_is_noticed_and_reported() {
        let s = set_up("kinds");
        let server = TestServer::start(&s.files(), Behavior::default());
        let (_, _, downloads) = s.open(&server).unwrap();
        let shared = downloads.shared.clone();
        server.set_behavior(Behavior { fail_every: 1, ..Default::default() });
        let mut errors: Vec<String> = Vec::new();
        for _ in 0..5 {
            shared.same_version.store(true, Ordering::SeqCst);
            errors.push(format!("{:#}", shared.fetch(0..2).unwrap_err()));
            assert!(!shared.cache.has(Part::Render, 0) && !shared.cache.has(Part::Render, 1));
        }
        let count = |text: &str| errors.iter().filter(|e| e.contains(text)).count();
        assert_eq!((count("500"), count("instead of \"bytes 0-")), (1, 1), "{errors:?}");
        // When all fail, the workers do not ask again and again.
        let before = server.requests();
        for _ in 0..300 {
            downloads.set_wanted(&s.cubes);
            std::thread::sleep(Duration::from_millis(1));
        }
        let requests = server.requests() - before;
        assert!(requests < 150, "{requests} requests");
        // But they do not give up, and say why. On a busy computer, this takes a while.
        let start = Instant::now();
        while server.requests() - before < 6 || downloads.error().is_none() {
            assert!(start.elapsed() < Duration::from_secs(10), "only {requests} requests");
            downloads.set_wanted(&s.cubes);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(downloads.error().is_some());
        // When the server is back, everything arrives, and the error is gone.
        server.set_behavior(Behavior::default());
        s.download_all(&downloads);
        assert_eq!(downloads.error(), None);
    }

    #[test]
    fn test_server_that_ignores_ranges_works_for_small_files_only() {
        let s = set_up("no_ranges");
        let whole = Behavior { ignore_ranges: true, ..Default::default() };
        let server = TestServer::start(&s.files(), whole.clone());
        let (packed, _, downloads) = s.open(&server).unwrap();
        s.download_all(&downloads);
        s.compare(&packed);

        // The start of a large file is used, but nothing is read for the sake of a far away part.
        let size = 20_000_000_000;
        server.set_behavior(Behavior { pretended_size: Some(size), ..whole });
        let start = downloads.shared.server.get_range("render.bin", 100..300, size).unwrap();
        assert_eq!(start, std::fs::read(s.files().join("render.bin")).unwrap()[100..300]);
        let before = server.bytes_sent();
        let far = 10_000_000_000..10_000_100_000;
        let error = downloads.shared.server.get_range("render.bin", far, size).unwrap_err();
        assert!(error.to_string().contains("cannot send parts of files"), "{error}");
        std::thread::sleep(Duration::from_millis(100));
        let sent = server.bytes_sent() - before;
        assert!(sent < 20_000_000, "the server could send {sent} bytes");
    }

    #[test]
    fn test_nothing_is_requested_while_paused() {
        let s = set_up("paused");
        let server = TestServer::start(&s.files(), Behavior::default());
        s.online.store(false, Ordering::SeqCst);
        let error = s.open(&server).err().unwrap();
        assert!(error.to_string().contains("paused"), "{error}");
        assert_eq!(server.requests(), 0);

        s.online.store(true, Ordering::SeqCst);
        let (_, _, downloads) = s.open(&server).unwrap();
        let some = &s.cubes[..s.cubes.len() / 2];
        some.iter().for_each(|&c| downloads.fetch_now(c).unwrap());
        drop(downloads);
        let before = server.requests();
        s.online.store(false, Ordering::SeqCst);
        // What was downloaded can still be opened and read.
        let (packed, _, downloads) = s.open(&server).unwrap();
        for &cube in some {
            assert!(downloads.has(cube));
            packed.load(cube, Dr4Distances::All).unwrap();
        }
        assert!(downloads.set_wanted(&s.cubes).iter().all(|in_flight| !in_flight));
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(server.requests(), before);
        // Going on needs no other call.
        s.online.store(true, Ordering::SeqCst);
        s.download_all(&downloads);
        s.compare(&packed);
    }

    #[test]
    fn test_new_files_on_the_server_are_noticed_and_never_mixed() {
        let s = set_up("version");
        let server = TestServer::start(&s.files(), Behavior::default());
        let (old, _, downloads) = s.open(&server).unwrap();
        downloads.fetch_now(s.cubes[0]).unwrap();
        let manifest = s.files().join("manifest.json");
        let text = std::fs::read_to_string(&manifest).unwrap().replace("00ab", "00cd");
        std::fs::write(&manifest, text).unwrap();
        // The files have the same sizes as before, but not what the old index says.
        let path = s.files().join("render.bin");
        let good = std::fs::read(&path).unwrap();
        std::fs::write(&path, vec![0; good.len()]).unwrap();
        let start = Instant::now();
        while !downloads.has_other_version() {
            downloads.set_wanted(&s.cubes);
            assert!(start.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(1));
        }
        old.load(s.cubes[0], Dr4Distances::All).unwrap();
        // The list of cubes on the server is still that of the old version.
        let error = format!("{:#}", s.open(&server).err().unwrap());
        assert!(error.contains("for other files"), "{error}");
        std::fs::remove_file(s.files().join(OCTREE_FILE)).unwrap();
        let error = format!("{:#}", s.open(&server).err().unwrap());
        assert!(error.contains("--index-dr4") && error.contains("404"), "{error}");
        std::fs::write(&path, good).unwrap();
        write_octree(&s.files(), &s.dir.join("made again")).unwrap();
        let (new, _, new_downloads) = s.open(&server).unwrap();
        assert!(!new_downloads.has(s.cubes[0]), "blocks of the old version are not used");
        s.download_all(&new_downloads);
        s.compare(&new);
    }

    #[test]
    fn test_damaged_download_is_replaced() {
        let s = set_up("replaced");
        let server = TestServer::start(&s.files(), Behavior::default());
        let (packed, _, downloads) = s.open(&server).unwrap();
        s.download_all(&downloads);
        let cube = s.cubes[s.cubes.len() / 2];
        let path = downloads.shared.cache.path(Part::Render, packed.contents.blocks_of(cube).start);
        let mut data = std::fs::read(&path).unwrap();
        data.fill(1);
        std::fs::write(&path, data).unwrap();
        assert!(packed.load(cube, Dr4Distances::All).is_err());
        downloads.forget(cube);
        assert!(!downloads.has(cube) && downloads.take_changed());
        s.download_all(&downloads);
        s.compare(&packed);
    }

    #[test]
    fn test_blocks_not_used_for_longest_are_deleted_beyond_the_limit() {
        let s = set_up("limit");
        let server = TestServer::start(&s.files(), Behavior::default());
        let blocks = s.folder.contents.blocks.len();
        let all = s.folder.contents.files.iter().map(|f| f.bytes()).sum::<u64>();
        let open = |limit| {
            open_with_limit(&server.url, &s.dir.join("cache"), s.online.clone(), None, limit).unwrap().2
        };
        // Files of another version count too, and are older.
        let other = s.dir.join("cache/dr4_server/0123/blocks");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("r0.zst"), vec![0; all as usize / 10]).unwrap();
        let old = SystemTime::now() - Duration::from_secs(1_000);
        File::options().write(true).open(other.join("r0.zst")).unwrap().set_modified(old).unwrap();
        let limit = all / 2;
        let downloads = open(limit);
        for b in 0..blocks {
            downloads.shared.fetch(b..b + 1).unwrap();
            let size: u64 = downloads.shared.cache.files().iter().map(|(_, size, _)| size).sum();
            assert!(size <= limit && size == *downloads.shared.cache.bytes.lock().unwrap());
        }
        assert!(!other.join("r0.zst").exists());
        let cache = &downloads.shared.cache;
        assert!(cache.has_all(blocks - 1..blocks) && !cache.has_all(0..1));
        let had = downloads.num_downloaded();
        assert!((blocks / 4..blocks / 2 + 5).contains(&had), "{had} of {blocks}");
        // What the app believes to have is what is there.
        assert_eq!(open(limit).num_downloaded(), had);
    }

    #[test]
    fn test_neighbouring_blocks_are_downloaded_together() {
        let mut queue = Queue::default();
        queue.active.push(50..52);
        let blocks = [7, 100, 8, 9, 50, 51, 52, 6, 8].into_iter().chain(200..240);
        queue.plan(blocks.clone(), MAX_BLOCKS);
        assert_eq!(queue.wanted, [7..10, 100..101, 52..53, 6..7, 200..216, 216..232, 232..240]);
        // A block that fails again and again is tried alone, and later than the others.
        for _ in 0..2 {
            queue.finish(&(8..9), Err(anyhow!("no")));
        }
        queue.plan(blocks, MAX_BLOCKS);
        assert_eq!(queue.wanted[..4], [7..8, 100..101, 8..9, 9..10]);
        let order: Vec<Run> = std::iter::from_fn(|| queue.next().ok()).collect();
        assert!(order[..4] == [7..8, 100..101, 9..10, 52..53] && order.last() != Some(&(8..9)));
    }

    #[test]
    fn test_stars_for_perfect_views_are_not_downloaded_again() {
        let s = set_up_as("all_stars", true);
        let server = TestServer::start(&s.files(), Behavior::default());
        let bytes = |part: Part| s.folder.contents.files[part as usize].iter().map(|(_, bytes)| bytes).sum::<u64>();
        let (packed, _, downloads) = s.open(&server).unwrap();
        // Everything that perfect views need arrives while the map is open.
        let all = s.dir.join("cache/all-stars").join(SETS[0]);
        for (name, _) in s.folder.contents.files[Part::Render as usize].iter() {
            std::fs::create_dir_all(all.join(name).parent().unwrap()).unwrap();
            std::fs::copy(s.files().join(name), all.join(name)).unwrap();
        }
        downloads.use_all_stars(&s.dir.join("cache"));
        assert!(!downloads.has(s.cubes[0]), "it is not complete without a manifest");
        std::fs::copy(s.files().join("manifest.json"), all.join("manifest.json")).unwrap();
        downloads.use_all_stars(&s.dir.join("cache"));
        let before = server.bytes_sent();
        s.download_all(&downloads);
        assert_eq!(server.bytes_sent() - before, bytes(Part::Detail), "only what is not there");
        s.compare(&packed);
        assert_eq!(downloads.num_downloaded(), packed.contents.blocks.len());

        // They are found when the map is opened too, and a damaged one is replaced by the server's.
        drop((packed, downloads));
        let (name, size) = s.folder.contents.files[Part::Render as usize].iter().next().unwrap();
        std::fs::write(all.join(name), vec![7; size as usize]).unwrap();
        let (packed, _, downloads) = s.open(&server).unwrap();
        assert!(s.cubes.iter().all(|&c| downloads.has(c)));
        let damaged = s.cubes.iter().copied().find(|&c| packed.load(c, Dr4Distances::All).is_err()).unwrap();
        downloads.forget(damaged);
        assert!(!downloads.has(damaged));
        s.download_all(&downloads);
        s.compare(&packed);
    }
}
