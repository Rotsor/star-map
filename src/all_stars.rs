//! Downloads the files with every star of Gaia DR4, which perfect views need. The map itself only loads what it shows.
//!
//! Only the files that are needed to draw are downloaded, not those with IDs and parallax errors. What is there
//! stays when a download stops, and the next one goes on from there. `manifest.json` comes last, so a folder that
//! has it is complete. The map then reads its stars from there as well, see [`crate::dr4_server`].

use crate::dr4_chunks::{ROOT_FILE, SETS};
use crate::dr4_packed::{read_chunk_index, Contents, Manifest, Part};
use crate::dr4_server::{save, NotThere, Server, MAX_MANIFEST_BYTES, MAX_ROOT_BYTES};
use crate::dr4_source::Dr4Source;
use anyhow::{ensure, Context, Result};
use eframe::egui;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// In the app's own folder, with the folder that the user chose for the stars.
const SETTING_FILE: &str = "all_stars.txt";
const DEFAULT_FOLDER: &str = "all-stars";
/// For the text before a download starts. After that, the server says it.
const ABOUT_GB: f64 = 18.5;
/// Files that are downloaded at the same time.
const THREADS: usize = 8;
/// Bytes to write at once.
const PIECE: usize = if cfg!(test) { 10_000 } else { 1 << 20 };
/// How often to try without getting anything before giving up. The first wait is this long, and each further one twice as long.
const TRIES: u32 = 6;
const RETRY_AFTER: Duration = Duration::from_millis(if cfg!(test) { 1 } else { 1_000 });
/// How much of a file is checked at once.
const CHECKED_BYTES: u64 = 8_000_000;

/// Where all stars are, or will be.
pub fn folder(data_root: &Path) -> PathBuf {
    folder_of(&data_root.join("gaia3d"))
}

/// The same for the folder with files of the 3D map.
fn folder_of(own: &Path) -> PathBuf {
    let chosen = std::fs::read_to_string(own.join(SETTING_FILE)).unwrap_or_default();
    if chosen.trim().is_empty() { own.join(DEFAULT_FOLDER) } else { chosen.trim().into() }
}

fn is_complete(folder: &Path) -> bool {
    SETS.iter().any(|set| folder.join(set).join("manifest.json").is_file())
}

/// The folder with every star of this version, if there is a complete one. It can lack IDs and parallax errors.
pub fn complete_version(map_files: &Path, checksum: u64) -> Option<PathBuf> {
    let folder = folder_of(map_files);
    let has = |dir: &PathBuf| {
        let manifest = std::fs::read(dir.join("manifest.json")).ok().and_then(|m| Manifest::read(&m).ok());
        manifest.is_some_and(|m| m.checksum == checksum)
    };
    SETS.iter().map(|set| folder.join(set)).find(has)
}

/// Where a perfect view can read every star: the folder that the map reads, or else the downloaded one. `None` if
/// neither is there.
pub fn source(map: &Dr4Source, data_root: &Path) -> Option<Dr4Source> {
    if let Dr4Source::Folder(_) = map {
        return Some(map.clone());
    }
    let folder = folder(data_root);
    is_complete(&folder).then_some(Dr4Source::Folder(folder))
}

/// Bytes of star files in a folder, also of those that are not complete.
fn bytes_in(folder: &Path) -> u64 {
    let files = |dir: PathBuf| std::fs::read_dir(dir).into_iter().flatten().flatten();
    let stars = files(folder.join(SETS[0])).flat_map(|f| files(f.path()));
    let stars = stars.filter(|f| f.file_name().to_string_lossy().starts_with(Part::Render.name()));
    stars.filter_map(|f| Some(f.metadata().ok()?.len())).sum()
}

fn part_of(file: &Path) -> PathBuf {
    file.with_extension("bin.part")
}

#[derive(Default)]
struct Progress {
    /// Bytes on disk, also from earlier downloads.
    done: AtomicU64,
    /// 0 until the server has said it.
    total: AtomicU64,
    /// Bytes that came over the network this time.
    received: AtomicU64,
}

struct Download {
    progress: Arc<Progress>,
    /// False to stop.
    allowed: Arc<AtomicBool>,
    start: Instant,
    result: crossbeam_channel::Receiver<Result<()>>,
}

impl Download {
    fn start(urls: Vec<String>, folder: PathBuf, ctx: egui::Context) -> Self {
        let (progress, allowed) = (Arc::new(Progress::default()), Arc::new(AtomicBool::new(true)));
        let (tx, result) = crossbeam_channel::bounded(1);
        let (its_progress, its_allowed) = (progress.clone(), allowed.clone());
        std::thread::spawn(move || {
            let _ = tx.send(download(&urls, &folder, &its_progress, &its_allowed));
            ctx.request_repaint();
        });
        Self { progress, allowed, start: Instant::now(), result }
    }

    fn share(&self) -> f64 {
        self.progress.done.load(SeqCst) as f64 / self.progress.total.load(SeqCst).max(1) as f64
    }

    fn text(&self) -> String {
        use crate::i18n::{t, tf1, tf4};
        let [done, total, received] =
            [&self.progress.done, &self.progress.total, &self.progress.received].map(|n| n.load(SeqCst) as f64 / 1e9);
        if total == 0.0 {
            return t("Reading the list of stars...").to_string();
        }
        let speed = received / self.start.elapsed().as_secs_f64();
        let left = if speed > 1e-6 { tf1(", {0} left", duration((total - done) / speed)) } else { String::new() };
        tf4(
            "{0} of {1} GB, {2} MB/s{3}",
            format!("{done:.1}"),
            format!("{total:.1}"),
            format!("{:.0}", 1e3 * speed),
            left,
        )
    }
}

fn duration(seconds: f64) -> String {
    let minutes = (seconds / 60.0).ceil() as u64;
    if minutes < 60 {
        crate::i18n::tf1("{0} min", minutes)
    } else {
        crate::i18n::tf2("{0} h {1} min", minutes / 60, minutes % 60)
    }
}

/// Download all stars to `folder` from the first of these addresses that has them.
fn download(urls: &[String], folder: &Path, progress: &Progress, allowed: &Arc<AtomicBool>) -> Result<()> {
    let mut found = None;
    for url in urls {
        let server = Server::new(url, allowed.clone())?;
        match retry(allowed, || server.get("manifest.json", MAX_MANIFEST_BYTES)) {
            Ok(manifest) => {
                found = Some((server, manifest));
                break;
            }
            Err(e) if e.is::<NotThere>() => {}
            Err(e) => return Err(e),
        }
    }
    let (server, manifest_file) = found.context("the server has no files with all stars")?;
    let manifest = Manifest::read(&manifest_file)?;
    ensure!(manifest.has_chunks(), "the server has the older packed files, but perfect views need chunk files");

    let dir = folder.join(SETS[0]);
    let path = |file: &str| dir.join(file);
    std::fs::create_dir_all(path(&manifest.path(ROOT_FILE)).parent().unwrap())
        .with_context(|| format!("cannot make the folder {}", dir.display()))?;
    let lock_path = path("download.lock");
    let lock = File::create(&lock_path).with_context(|| format!("cannot write to {}", dir.display()))?;
    lock.try_lock().context("another app downloads to this folder already")?;

    let [root_name, index_name] = [ROOT_FILE, "index.bin"].map(|f| manifest.path(f));
    let root = retry(allowed, || server.get(&root_name, MAX_ROOT_BYTES))?;
    let index_file = retry(allowed, || server.get(&index_name, manifest.index_bytes()))?;
    let index = read_chunk_index(&manifest, &root, &index_file)?;
    let contents = Contents::of_chunks(&manifest, &index);
    save(&path(&root_name), &root)?;
    save(&path(&index_name), &index_file)?;

    // Each file, its size, and where it starts in the list of all of them.
    let mut start = 0;
    let files = contents.files[Part::Render as usize].iter().map(|(name, size)| {
        start += size;
        (name, size, start - size)
    });
    let files: Vec<(&str, u64, u64)> = files.collect();
    let length = |path: &Path| std::fs::metadata(path).map_or(0, |m| m.len());
    let is_there = |&(name, size, _): &(&str, u64, u64)| length(&path(name)) == size;
    let there = |f: &(&str, u64, u64)| if is_there(f) { f.1 } else { length(&part_of(&path(f.0))).min(f.1) };
    progress.done.store(files.iter().map(there).sum(), SeqCst);
    progress.total.store(files.iter().map(|f| f.1).sum(), SeqCst);

    let left: Vec<&(&str, u64, u64)> = files.iter().filter(|f| !is_there(f)).collect();
    let next = AtomicUsize::new(0);
    let run = || -> Result<()> {
        while let Some(&&(name, size, start)) = left.get(next.fetch_add(1, SeqCst)) {
            let work = || -> Result<()> {
                // What an earlier download left can be damaged, for example after a power failure.
                for is_last_try in [false, false, true] {
                    fetch(&server, name, size, &path(name), progress, allowed)?;
                    match check(&part_of(&path(name)), &contents, start) {
                        Ok(()) => return Ok(std::fs::rename(part_of(&path(name)), path(name))?),
                        Err(e) if is_last_try => return Err(e.context(format!("{name} is damaged"))),
                        Err(_) => {
                            std::fs::remove_file(part_of(&path(name)))?;
                            progress.done.fetch_sub(size, SeqCst);
                        }
                    }
                }
                Ok(())
            };
            // The others stop after their current file or piece, and what they have stays.
            work().inspect_err(|_| next.store(left.len(), SeqCst))?;
        }
        Ok(())
    };
    std::thread::scope(|s| {
        let threads: Vec<_> = (0..THREADS.min(left.len())).map(|_| s.spawn(run)).collect();
        let results: Vec<_> = threads.into_iter().map(|t| t.join().expect("a download thread has crashed")).collect();
        results.into_iter().collect::<Result<()>>()
    })?;
    save(&path("manifest.json"), &manifest_file)?;
    drop(lock);
    let _ = std::fs::remove_file(lock_path);
    Ok(())
}

/// Try again after errors that can pass, unless the download was stopped.
fn retry<T>(allowed: &AtomicBool, mut work: impl FnMut() -> Result<T>) -> Result<T> {
    let mut tries = 0;
    loop {
        ensure!(allowed.load(SeqCst), "stopped");
        let error = match work() {
            Err(e) if !e.is::<NotThere>() => e,
            result => return result,
        };
        tries += 1;
        if tries == TRIES {
            return Err(error);
        }
        let until = Instant::now() + RETRY_AFTER * (1 << (tries - 1));
        while Instant::now() < until && allowed.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(100).min(RETRY_AFTER));
        }
    }
}

/// Download what is missing of a file, in one request if all goes well: many small ones took Cloudflare 17 times as long.
fn fetch(server: &Server, name: &str, size: u64, path: &Path, progress: &Progress, allowed: &AtomicBool) -> Result<()> {
    let part = part_of(path);
    let cannot = || format!("cannot write {}", part.display());
    let mut file = File::options().create(true).append(true).open(&part).with_context(cannot)?;
    let mut have = file.metadata()?.len();
    if have > size {
        file.set_len(size).with_context(cannot)?;
        have = size;
    }
    let mut piece = vec![0; PIECE];
    let mut disk_error = None;
    while have < size && disk_error.is_none() {
        // What arrived before an error counts, so it is only one if nothing did.
        retry(allowed, || {
            let before = have;
            let mut receive = || -> Result<()> {
                let mut answer = server.open_range(name, have..size, size)?;
                while have < size {
                    ensure!(allowed.load(SeqCst), "stopped");
                    let bytes = answer.read(&mut piece)?;
                    ensure!(bytes > 0, "{name}: the answer is cut off");
                    if let Err(e) = file.write_all(&piece[..bytes]) {
                        disk_error = Some(e);
                        return Ok(());
                    }
                    have += bytes as u64;
                    progress.done.fetch_add(bytes as u64, SeqCst);
                    progress.received.fetch_add(bytes as u64, SeqCst);
                }
                Ok(())
            };
            receive().or_else(|e| if have > before { Ok(()) } else { Err(e) })
        })?;
    }
    if let Some(e) = disk_error {
        return Err(e).with_context(cannot);
    }
    file.sync_all().with_context(cannot)
}

/// Unpack every chunk of a file, which starts at `start` in the list of all of them.
fn check(path: &Path, contents: &Contents, start: u64) -> Result<()> {
    let mut file = File::open(path)?;
    let end = start + file.metadata()?.len();
    let range = |block: usize| contents.blocks[block].range(Part::Render);
    let mut next = contents.blocks.partition_point(|b| b.range(Part::Render).start < start);
    file.seek(SeekFrom::Start(0))?;
    while next < contents.blocks.len() && range(next).start < end {
        let first = next;
        while next < contents.blocks.len() && range(next).end <= end.min(range(first).start + CHECKED_BYTES) {
            next += 1;
        }
        ensure!(next > first, "a chunk is cut off");
        let from = range(first).start;
        let mut data = vec![0; (range(next - 1).end - from) as usize];
        file.read_exact(&mut data)?;
        for block in first..next {
            let r = range(block);
            contents.check_block(block, Part::Render, &data[(r.start - from) as usize..(r.end - from) as usize])?;
        }
    }
    Ok(())
}

/// The window that offers the download and shows how far it is.
#[derive(Default)]
pub struct AllStars {
    is_open: bool,
    /// What is typed as the folder.
    folder: String,
    /// Bytes in that folder, looked at when it changes.
    there: u64,
    download: Option<Download>,
    error: Option<String>,
}

impl AllStars {
    pub fn open(&mut self, data_root: &Path) {
        self.is_open = true;
        if self.download.is_none() {
            let folder = folder(data_root);
            self.folder = std::path::absolute(&folder).unwrap_or(folder).display().to_string();
            self.there = bytes_in(Path::new(&self.folder));
        }
    }

    /// How much is there, from 0 to 1, while something is downloaded.
    pub fn share(&self) -> Option<f64> {
        self.download.as_ref().map(Download::share)
    }

    /// Remember the folder, and go on with what is there.
    fn start(&mut self, data_root: &Path, map: &Dr4Source, ctx: &egui::Context) -> Result<()> {
        let typed = self.folder.trim().trim_matches('"');
        ensure!(!typed.is_empty(), "choose a folder first");
        let folder = std::path::absolute(typed)?;
        let own = data_root.join("gaia3d");
        std::fs::create_dir_all(&own)?;
        std::fs::write(own.join(SETTING_FILE), folder.display().to_string())?;
        if !is_complete(&folder) {
            self.download = Some(Download::start(map.server_urls(), folder, ctx.clone()));
        }
        Ok(())
    }

    /// Returns a message once all stars are there.
    pub fn show(&mut self, ctx: &egui::Context, data_root: &Path, map: &Dr4Source, is_offline: bool) -> Option<String> {
        let mut message = None;
        if let Some(download) = &self.download {
            if is_offline {
                download.allowed.store(false, SeqCst);
            }
            if let Ok(result) = download.result.try_recv() {
                let was_stopped = !download.allowed.load(SeqCst);
                self.download = None;
                self.there = bytes_in(Path::new(&self.folder));
                match result {
                    Ok(()) => {
                        self.is_open = false;
                        message = Some(crate::i18n::t("All stars are here. Perfect View works now.").to_string());
                    }
                    Err(_) if was_stopped => {}
                    Err(e) => (self.error, self.is_open) = (Some(format!("{e:#}")), true),
                }
            }
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        use crate::i18n::{t, tf1};
        let mut is_open = self.is_open;
        egui::Window::new(t("All stars for perfect views"))
            .id(egui::Id::new("all_stars_perfect_views_window"))
            .open(&mut is_open)
            .collapsible(false)
            .resizable(false)
            .default_width(430.0)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.screen_rect().center())
            .show(ctx, |ui| {
                if let Some(download) = &self.download {
                    ui.add(egui::ProgressBar::new(download.share() as f32).show_percentage());
                    let is_stopping = !download.allowed.load(SeqCst);
                    ui.label(if is_stopping { t("Stopping...").to_string() } else { download.text() });
                    ui.label(t("The map can be used meanwhile."));
                    if ui.add_enabled(!is_stopping, egui::Button::new(t("Pause"))).clicked() {
                        download.allowed.store(false, SeqCst);
                    }
                    return;
                }
                ui.label(tf1(
                    "A perfect view adds up the light of all 1.9 billion stars, and the map only loads those that it shows. All of them are a download of about {0} GB, which is needed once. It can be paused, and goes on where it was, also after a restart.",
                    ABOUT_GB,
                ));
                ui.add_space(4.0);
                ui.label(t("Folder, on a disk with enough space:"));
                if ui.add(egui::TextEdit::singleline(&mut self.folder).desired_width(f32::INFINITY)).changed() {
                    self.there = bytes_in(Path::new(self.folder.trim().trim_matches('"')));
                }
                if self.there > 0 {
                    ui.label(tf1("{0} GB are there already.", format!("{:.1}", self.there as f64 / 1e9)));
                }
                if let Some(error) = &self.error {
                    ui.colored_label(egui::Color32::from_rgb(255, 145, 125), format!("⚠ {error}"));
                }
                ui.add_space(4.0);
                let text = if self.there > 0 { t("Continue") } else { t("Download") };
                let button = ui.add_enabled(!is_offline, egui::Button::new(text));
                if button.on_disabled_hover_text(t("The app is offline. Resume Net in the bar below first.")).clicked() {
                    self.error = self.start(data_root, map, ctx).err().map(|e| format!("{e:#}"));
                    if self.error.is_none() && self.download.is_none() {
                        self.is_open = false;
                        message = Some(t("All stars are in this folder already. Perfect View works now.").to_string());
                    }
                }
            });
        self.is_open &= is_open;
        message
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dr4_server::test_server::{Behavior, TestServer};

    struct Setup {
        dir: PathBuf,
        server: TestServer,
        urls: Vec<String>,
    }

    fn set_up(name: &str, behavior: Behavior) -> Setup {
        let dir = std::env::temp_dir().join(format!("all_stars_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        crate::dr4_packed::write_both_test_chunks(&dir.join("files"), SETS);
        let server = TestServer::start(&dir.join("files"), behavior);
        let urls = Dr4Source::Server(server.url.clone()).server_urls();
        Setup { dir, server, urls }
    }

    impl Setup {
        fn folder(&self) -> PathBuf {
            self.dir.join("all")
        }

        fn download(&self) -> (Result<()>, Progress) {
            let progress = Progress::default();
            let result = download(&self.urls, &self.folder(), &progress, &Arc::new(AtomicBool::new(true)));
            (result, progress)
        }

        /// The render files and their contents, by name.
        fn stars(&self, folder: &Path) -> Vec<(String, Vec<u8>)> {
            let sets = std::fs::read_dir(folder.join(SETS[0])).unwrap().flatten().filter(|f| f.path().is_dir());
            let files = sets.flat_map(|f| std::fs::read_dir(f.path()).unwrap().flatten());
            let files = files.map(|f| (f.file_name().into_string().unwrap(), f.path()));
            let mut files: Vec<_> = files.filter(|(name, _)| name.starts_with("render")).collect();
            files.sort();
            files.into_iter().map(|(name, path)| (name, std::fs::read(path).unwrap())).collect()
        }

        fn check_all(&self) {
            assert!(self.stars(&self.folder()) == self.stars(&self.dir.join("files")));
            let (_, _, index) = crate::dr4_packed::Folder::open_to_draw(&self.folder().join(SETS[0])).unwrap();
            assert!(index.is_some());
        }
    }

    impl Drop for Setup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn test_all_stars_arrive_even_if_requests_fail() {
        let s = set_up("fails", Behavior { fail_every: 7, ..Default::default() });
        let (result, progress) = s.download();
        result.unwrap();
        s.check_all();
        let total: u64 = s.stars(&s.folder()).iter().map(|(_, data)| data.len() as u64).sum();
        assert!(total > 3 * PIECE as u64, "only {total} bytes");
        assert_eq!([&progress.done, &progress.total].map(|n| n.load(SeqCst)), [total; 2]);
        // Nothing but what is needed to draw.
        let names: Vec<_> = std::fs::read_dir(s.folder().join(SETS[0])).unwrap().flatten().collect();
        assert_eq!(names.len(), 2, "{names:?}");
        let stars = names.iter().find(|n| n.path().is_dir()).unwrap().path();
        assert!(std::fs::read_dir(stars).unwrap().flatten().all(|f| !f.file_name().to_string_lossy().starts_with("detail")));
    }

    #[test]
    fn test_a_download_goes_on_where_it_was() {
        let s = set_up("resume", Behavior::default());
        s.download().0.unwrap();
        let files = s.stars(&s.folder());
        let stars = s.folder().join(SETS[0]);
        let dir = std::fs::read_dir(&stars).unwrap().flatten().find(|f| f.path().is_dir()).unwrap().path();
        // As if it had stopped in the middle of the first file.
        let (name, data) = &files[0];
        std::fs::remove_file(stars.join("manifest.json")).unwrap();
        std::fs::remove_file(dir.join(name)).unwrap();
        assert!(!is_complete(&s.folder()));
        let half = data.len() / 2;
        std::fs::write(part_of(&dir.join(name)), &data[..half]).unwrap();
        assert_eq!(bytes_in(&s.folder()), files.iter().map(|(_, d)| d.len() as u64).sum::<u64>() - (data.len() - half) as u64);
        let (result, progress) = s.download();
        result.unwrap();
        s.check_all();
        assert_eq!(progress.received.load(SeqCst), (data.len() - half) as u64);

        // What is damaged comes again.
        std::fs::remove_file(stars.join("manifest.json")).unwrap();
        std::fs::remove_file(dir.join(name)).unwrap();
        std::fs::write(part_of(&dir.join(name)), vec![7; half]).unwrap();
        let (result, progress) = s.download();
        result.unwrap();
        s.check_all();
        let total: u64 = files.iter().map(|(_, d)| d.len() as u64).sum();
        assert_eq!([&progress.done, &progress.total].map(|n| n.load(SeqCst)), [total; 2]);
        assert!(is_complete(&s.folder()));
    }

    #[test]
    fn test_a_download_can_be_stopped_or_fail() {
        let s = set_up("stop", Behavior { delay: Duration::from_millis(20), ..Default::default() });
        let download = Download::start(s.urls.clone(), s.folder(), egui::Context::default());
        download.allowed.store(false, SeqCst);
        assert!(download.result.recv_timeout(Duration::from_secs(20)).unwrap().is_err());
        assert!(!is_complete(&s.folder()));
        s.server.set_behavior(Behavior { fail_every: 1, ..Default::default() });
        assert!(s.download().0.is_err());
        assert!(!is_complete(&s.folder()));
        let nothing = vec![format!("{}/nothing", s.server.url)];
        let error = super::download(&nothing, &s.folder(), &Progress::default(), &Arc::new(AtomicBool::new(true)));
        assert!(error.unwrap_err().to_string().contains("no files with all stars"));
    }

    #[test]
    fn test_perfect_views_find_the_downloaded_stars() {
        let s = set_up("source", Behavior::default());
        let (server, root) = (Dr4Source::default(), s.dir.join("data"));
        assert_eq!(source(&server, &root), None);
        // The folder that the map reads comes first.
        let own = Dr4Source::Folder("somewhere".into());
        assert_eq!(source(&own, &root), Some(own));
        std::fs::create_dir_all(root.join("gaia3d")).unwrap();
        std::fs::write(root.join("gaia3d").join(SETTING_FILE), format!("{}\n", s.folder().display())).unwrap();
        assert_eq!(source(&server, &root), None);
        s.download().0.unwrap();
        assert_eq!(source(&server, &root), Some(Dr4Source::Folder(s.folder())));
    }
}
