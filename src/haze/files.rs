//! Reads the haze files for the desktop app, from a folder or a web server. What a server has sent stays on disk.

use super::gpu::HazeHeader;
use crate::dr4_server::{save, NotThere, Server, CACHE_DIR};
use crate::dr4_source::Dr4Source;
use crate::dr4_store::Dr4Distances;
use crate::web::decode::{load_haze, HazeJob};
use anyhow::{ensure, Context, Result};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

const HEADER: &str = "haze.json";

/// Header file name for each distance filtering mode (`+ Spectrum` keeps `haze.json`).
pub fn header_name(distances: Dr4Distances) -> &'static str {
    match distances {
        Dr4Distances::Parallax => "haze-parallax.json",
        Dr4Distances::Spectrum => HEADER,
        Dr4Distances::All => "haze-all.json",
    }
}
const MAX_HEADER_BYTES: u64 = 1_000_000;
/// Bytes to download for nothing if that saves a request.
const MAX_GAP: u64 = 16_000;
/// Requests at the same time for one call of [`HazeFiles::read`].
const REQUESTS: usize = 4;
/// Pages to keep on disk, twice for each haze, see [`Cache`]. A page has about 6 KB.
const CACHE_BYTES: u64 = 500_000_000;
/// Of so many other star files, the downloaded haze stays.
const KEPT_OTHERS: usize = 2;

/// A compressed page in one of the files.
#[derive(Debug, Clone)]
pub struct PagePart {
    pub page: u32,
    pub file: String,
    pub range: Range<u64>,
    pub file_bytes: u64,
}

enum Place {
    Folder(PathBuf),
    Server(Server),
}

pub struct HazeFiles {
    place: Place,
    /// `None` for folders, and while another running app uses it.
    cache: Option<Cache>,
    downloaded: AtomicU64,
}

/// What there is before any page.
pub struct Opened {
    pub files: HazeFiles,
    pub header: HazeHeader,
    /// For `HazeGpu::set_index`.
    pub sizes: Vec<u8>,
}

impl HazeFiles {
    /// The haze next to the star files at `source`, which have this checksum. `None` if they have none. Files without
    /// a haze of all stars, as on the server until now, show the usual one with them.
    pub fn open(
        source: &Dr4Source,
        checksum: u64,
        distances: Dr4Distances,
        cache_dir: &Path,
        online: Arc<AtomicBool>,
    ) -> Result<Option<Opened>> {
        let open = |distances| {
            Self::open_with_limit(source, checksum, header_name(distances), cache_dir, online.clone(), CACHE_BYTES)
        };
        match open(distances)? {
            None if distances == Dr4Distances::All => open(Dr4Distances::Spectrum),
            opened => Ok(opened),
        }
    }

    fn open_with_limit(
        source: &Dr4Source,
        checksum: u64,
        header_file: &str,
        cache_dir: &Path,
        online: Arc<AtomicBool>,
        limit: u64,
    ) -> Result<Option<Opened>> {
        let parse = |json: &[u8]| {
            let header = serde_json::from_slice::<HazeHeader>(json).ok()?;
            (header.is_known() && header.checksum == format!("{checksum:016x}")).then_some(header)
        };
        let unpack = |header: &HazeHeader, index: &[u8]| {
            ensure!(index.len() as u64 == header.index().1.end, "the index of the haze has the wrong size");
            load_haze(&HazeJob::Index(header.num_pages()), index)
        };
        match source {
            Dr4Source::Sqlite(_) => Ok(None),
            Dr4Source::Folder(dir) => {
                let json = match std::fs::read(dir.join(header_file)) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                    json => json.with_context(|| header_file.to_string())?,
                };
                let Some(header) = parse(&json) else { return Ok(None) };
                let file = format!("{}.bin", header.index().0);
                let sizes = unpack(&header, &std::fs::read(dir.join(&file)).context(file)?)?;
                let files = Self { place: Place::Folder(dir.clone()), cache: None, downloaded: AtomicU64::new(0) };
                Ok(Some(Opened { files, header, sizes }))
            }
            Dr4Source::Server(url) => {
                let server = Server::new(url, online)?;
                let root = cache_dir.join(CACHE_DIR);
                // Each haze has its own folder, because opening one deletes others from it.
                let dir = root.join(format!("{checksum:016x}")).join(header_file.trim_end_matches(".json"));
                let header = match server.get(header_file, MAX_HEADER_BYTES) {
                    Ok(json) => {
                        let Some(header) = parse(&json) else { return Ok(None) };
                        std::fs::create_dir_all(&dir)?;
                        save(&dir.join(header_file), &json)?;
                        header
                    }
                    Err(e) if e.is::<NotThere>() => return Ok(None),
                    // Without a network, the one from last time is as good.
                    Err(e) => match std::fs::read(dir.join(header_file)).ok().and_then(|json| parse(&json)) {
                        Some(header) => header,
                        None => return Err(e),
                    },
                };
                let (name, range) = header.index();
                let kept = dir.join(format!("{}.index", header.id()));
                let known = std::fs::read(&kept).ok().and_then(|index| unpack(&header, &index).ok());
                let sizes = match known {
                    Some(sizes) => sizes,
                    None => {
                        let index = server.get(&format!("{name}.bin"), range.end)?;
                        let sizes = unpack(&header, &index)?;
                        save(&kept, &index)?;
                        sizes
                    }
                };
                // The app works without it, but has to download everything again each time.
                let cache = Cache::open(&dir, header.id(), limit).ok();
                if cache.is_some() {
                    delete_others(&root, &dir);
                }
                let files = Self { place: Place::Server(server), cache, downloaded: AtomicU64::new(0) };
                Ok(Some(Opened { files, header, sizes }))
            }
        }
    }

    /// Bytes from the server so far.
    pub fn downloaded(&self) -> u64 {
        self.downloaded.load(Ordering::Relaxed)
    }

    /// Compressed pages, one after the other.
    pub fn read(&self, parts: &[PagePart]) -> Result<Vec<u8>> {
        let mut pages: Vec<Option<Vec<u8>>> = match &self.cache {
            Some(cache) => cache.read(parts),
            None => vec![None; parts.len()],
        };
        let mut missing: Vec<usize> = (0..parts.len()).filter(|&i| pages[i].is_none()).collect();
        missing.sort_by(|&a, &b| {
            let key = |i: usize| (&parts[i].file, parts[i].range.start);
            key(a).cmp(&key(b))
        });
        let runs: Vec<&[usize]> = missing
            .chunk_by(|&a, &b| {
                let (a, b) = (&parts[a], &parts[b]);
                a.file == b.file && b.range.start - a.range.end.min(b.range.start) <= MAX_GAP
            })
            .collect();
        let next = AtomicUsize::new(0);
        // What has arrived, and the error that ended it.
        let work = || -> (Vec<(usize, Vec<u8>)>, Option<anyhow::Error>) {
            let mut found = Vec::new();
            while let Some(run) = runs.get(next.fetch_add(1, Ordering::Relaxed)) {
                let (first, last) = (&parts[run[0]], &parts[*run.last().unwrap()]);
                let range = first.range.start..last.range.end;
                let data = match self.read_range(&format!("{}.bin", first.file), range.clone(), first.file_bytes) {
                    Ok(data) => data,
                    Err(e) => return (found, Some(e)),
                };
                found.extend(run.iter().map(|&i| {
                    let at = &parts[i].range;
                    (i, data[(at.start - range.start) as usize..(at.end - range.start) as usize].to_vec())
                }));
            }
            (found, None)
        };
        // Disks are fast enough one after the other.
        let threads = if matches!(self.place, Place::Folder(_)) { 1 } else { REQUESTS.min(runs.len()) };
        let done: Vec<_> = if threads < 2 {
            vec![work()]
        } else {
            std::thread::scope(|scope| {
                let threads: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
                threads.into_iter().map(|t| t.join().expect("a download panicked")).collect()
            })
        };
        // What has arrived is kept, also if something else has failed.
        let (found, failed): (Vec<_>, Vec<_>) = done.into_iter().unzip();
        let found: Vec<(usize, Vec<u8>)> = found.into_iter().flatten().collect();
        if let Some(cache) = &self.cache {
            cache.add(found.iter().map(|(i, data)| (parts[*i].page, &data[..])));
        }
        if let Some(e) = failed.into_iter().flatten().next() {
            return Err(e);
        }
        for (i, data) in found {
            pages[i] = Some(data);
        }
        Ok(pages.into_iter().flatten().flatten().collect())
    }

    fn read_range(&self, file: &str, range: Range<u64>, file_bytes: u64) -> Result<Vec<u8>> {
        match &self.place {
            Place::Folder(dir) => {
                let read = || {
                    let mut opened = File::open(dir.join(file))?;
                    opened.seek(SeekFrom::Start(range.start))?;
                    let mut data = vec![0; (range.end - range.start) as usize];
                    opened.read_exact(&mut data)?;
                    std::io::Result::Ok(data)
                };
                read().with_context(|| file.to_string())
            }
            Place::Server(server) => {
                let data = server.get_range(file, range, file_bytes)?;
                self.downloaded.fetch_add(data.len() as u64, Ordering::Relaxed);
                Ok(data)
            }
        }
    }

    /// These cannot be unpacked. Returns whether it is worth reading them again.
    pub fn forget(&self, parts: &[PagePart]) -> bool {
        self.cache.as_ref().is_some_and(|cache| cache.forget(parts))
    }
}

/// Delete the haze of star files that have not been used for longest.
fn delete_others(root: &Path, this: &Path) {
    let folders = std::fs::read_dir(root).into_iter().flatten().flatten();
    let folders = folders.flat_map(|d| ["haze", "haze-all", "haze-parallax"].map(|name| d.path().join(name)));
    let used = |dir: &PathBuf| std::fs::metadata(dir.join(LOCK)).and_then(|m| m.modified()).ok();
    let mut others: Vec<_> = folders.filter(|dir| dir != this).filter_map(|dir| Some((used(&dir)?, dir))).collect();
    others.sort();
    for (_, dir) in others.iter().rev().skip(KEPT_OTHERS) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Locked while an app uses the folder. Its time says when that was last.
const LOCK: &str = "in-use";
/// Page, bytes and place in the file of pages.
const ENTRY: usize = 16;

/// Downloaded pages, which are too small and too many for files of their own. There are two files. When the one in
/// use is full, the other one with the older pages is emptied and takes over.
struct Cache {
    stores: Mutex<[Store; 2]>,
    limit: u64,
    _lock: File,
}

struct Store {
    pages: File,
    /// An [`ENTRY`] for each page. Later ones replace earlier ones.
    list: File,
    places: HashMap<u32, (u64, u32)>,
    end: u64,
}

impl Store {
    fn open(dir: &Path, id: &str, number: usize) -> Result<Self> {
        let open = |kind: &str| {
            let path = dir.join(format!("{id}.{number}.{kind}"));
            File::options().read(true).write(true).create(true).truncate(false).open(path)
        };
        let (pages, mut list) = (open("pages")?, open("list")?);
        let mut entries = Vec::new();
        list.read_to_end(&mut entries)?;
        // The last one can be cut off.
        entries.truncate(entries.len() / ENTRY * ENTRY);
        let end = pages.metadata()?.len();
        let mut places = HashMap::new();
        for e in entries.chunks_exact(ENTRY) {
            let number = |i: usize| u32::from_le_bytes(e[i..i + 4].try_into().unwrap());
            let (page, bytes, at) = (number(0), number(4), u64::from_le_bytes(e[8..].try_into().unwrap()));
            if at.checked_add(bytes as u64).is_some_and(|e| e <= end) {
                places.insert(page, (at, bytes));
            }
        }
        list.set_len(entries.len() as u64)?;
        list.seek(SeekFrom::End(0))?;
        Ok(Self { pages, list, places, end })
    }

    fn read(&mut self, part: &PagePart) -> Option<Vec<u8>> {
        let &(at, bytes) = self.places.get(&part.page)?;
        if bytes as u64 != part.range.end - part.range.start {
            return None;
        }
        self.pages.seek(SeekFrom::Start(at)).ok()?;
        let mut data = vec![0; bytes as usize];
        self.pages.read_exact(&mut data).ok()?;
        Some(data)
    }

    fn add<'a>(&mut self, new: impl Iterator<Item = (u32, &'a [u8])>) -> std::io::Result<()> {
        let (mut data, mut entries, mut places) = (Vec::new(), Vec::new(), Vec::new());
        for (page, bytes) in new {
            let at = self.end + data.len() as u64;
            entries.extend(page.to_le_bytes());
            entries.extend((bytes.len() as u32).to_le_bytes());
            entries.extend(at.to_le_bytes());
            data.extend(bytes);
            places.push((page, (at, bytes.len() as u32)));
        }
        self.pages.seek(SeekFrom::Start(self.end))?;
        self.pages.write_all(&data)?;
        self.end += data.len() as u64;
        // Only now, so that no entry is ever without its page.
        self.list.write_all(&entries)?;
        self.places.extend(places);
        Ok(())
    }

    fn clear(&mut self) -> std::io::Result<()> {
        self.places.clear();
        self.end = 0;
        self.list.set_len(0)?;
        self.list.seek(SeekFrom::Start(0))?;
        self.pages.set_len(0)
    }
}

impl Cache {
    fn open(dir: &Path, id: &str, limit: u64) -> Result<Self> {
        let lock = File::options().write(true).create(true).truncate(false).open(dir.join(LOCK))?;
        // After a change of settings, the last downloads of this app can still hold it for a moment.
        let mut tries = 0;
        while let Err(e) = lock.try_lock() {
            tries += 1;
            ensure!(tries < 10, "another app uses the downloaded haze: {e}");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        lock.set_modified(SystemTime::now())?;
        for old in std::fs::read_dir(dir)?.flatten() {
            let name = old.file_name();
            let name = name.to_string_lossy();
            let is_page_file = [".pages", ".list", ".index"].iter().any(|kind| name.ends_with(kind));
            if is_page_file && !name.starts_with(&format!("{id}.")) {
                let _ = std::fs::remove_file(old.path());
            }
        }
        let stores = [Store::open(dir, id, 0)?, Store::open(dir, id, 1)?];
        Ok(Self { stores: Mutex::new(stores), limit, _lock: lock })
    }

    fn read(&self, parts: &[PagePart]) -> Vec<Option<Vec<u8>>> {
        let mut stores = self.stores.lock().unwrap();
        parts.iter().map(|part| stores.iter_mut().find_map(|store| store.read(part))).collect()
    }

    /// A full disk is no reason to stop, so this cannot fail.
    fn add<'a>(&self, pages: impl Iterator<Item = (u32, &'a [u8])>) {
        let mut pages = pages.peekable();
        if pages.peek().is_none() {
            return;
        }
        let mut stores = self.stores.lock().unwrap();
        let [first, second] = &mut *stores;
        let (now, other) = if first.end < self.limit { (first, second) } else { (second, first) };
        let _ = now.add(pages);
        if now.end >= self.limit {
            let _ = other.clear();
        }
    }

    fn forget(&self, parts: &[PagePart]) -> bool {
        let mut stores = self.stores.lock().unwrap();
        let mut any = false;
        for part in parts {
            for store in stores.iter_mut() {
                any |= store.places.remove(&part.page).is_some();
            }
        }
        any
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dr4_server::test_server::{Behavior, TestServer};
    use crate::haze_tree::FORMAT;

    const CHECKSUM: u64 = 0xabc;
    const PAGES: usize = 40;

    struct Setup {
        root: PathBuf,
        parts: Vec<PagePart>,
        /// What each page has.
        pages: Vec<Vec<u8>>,
    }

    impl Drop for Setup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    impl Setup {
        /// Two files with pages, whose content does not matter here.
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("haze_files_{name}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let dir = root.join("files");
            std::fs::create_dir_all(dir.join("haze-x")).unwrap();
            let pages: Vec<Vec<u8>> = (0..PAGES).map(|i| vec![i as u8; 3_000 + 100 * i]).collect();
            let mut parts = Vec::new();
            for (number, of_file) in pages.chunks(PAGES / 2).enumerate() {
                let file = format!("haze-x/{number:04}");
                let data = of_file.concat();
                std::fs::write(dir.join(format!("{file}.bin")), &data).unwrap();
                let mut at = 0;
                for page in of_file {
                    let range = at..at + page.len() as u64;
                    at = range.end;
                    parts.push(PagePart { page: parts.len() as u32, file: file.clone(), range, file_bytes: data.len() as u64 });
                }
            }
            let sizes: Vec<[u8; 4]> = pages.iter().map(|p| (p.len() as u32).to_le_bytes()).collect();
            let columns: Vec<u8> = (0..4).flat_map(|b| sizes.iter().map(move |s| s[b])).collect();
            let index = zstd::bulk::compress(&columns, 3).unwrap();
            std::fs::write(dir.join("haze-x/index.bin"), &index).unwrap();
            let header = serde_json::json!({
                "format": FORMAT, "checksum": format!("{CHECKSUM:016x}"), "id": "x", "files": [0, PAGES / 2],
                "layers": [0, 1, PAGES], "below_chunks": 1, "tops": [0], "index": index.len(),
            });
            std::fs::write(dir.join(HEADER), header.to_string()).unwrap();
            Self { root, parts, pages }
        }

        fn folder(&self) -> PathBuf {
            self.root.join("files")
        }

        fn open(&self, url: &str, online: bool, limit: u64) -> Result<Option<Opened>> {
            let online = Arc::new(AtomicBool::new(online));
            let source = Dr4Source::Server(url.to_string());
            HazeFiles::open_with_limit(&source, CHECKSUM, HEADER, &self.root.join("cache"), online, limit)
        }

        /// Some pages in another order, and what they should be.
        fn some(&self, pages: &[usize]) -> (Vec<PagePart>, Vec<u8>) {
            let parts = pages.iter().map(|&i| self.parts[i].clone()).collect();
            (parts, pages.iter().flat_map(|&i| self.pages[i].clone()).collect())
        }
    }

    #[test]
    fn test_folder_and_server_give_the_same_pages() {
        let setup = Setup::new("same");
        let server = TestServer::start(&setup.folder(), Behavior::default());
        let folder = Dr4Source::Folder(setup.folder());
        let folder = HazeFiles::open(&folder, CHECKSUM, Dr4Distances::Spectrum, &setup.root, Arc::default()).unwrap().unwrap();
        let online = setup.open(&server.url, true, CACHE_BYTES).unwrap().unwrap();
        assert_eq!(folder.sizes, online.sizes);
        assert_eq!(folder.header.num_pages(), PAGES);
        let (parts, wanted) = setup.some(&[30, 2, 1, 39, 12, 3]);
        assert_eq!(folder.files.read(&parts).unwrap(), wanted);
        let before = server.requests();
        assert_eq!(online.files.read(&parts).unwrap(), wanted);
        // 1 to 3 are together, and those further apart are not.
        assert_eq!(server.requests() - before, 4);
        assert_eq!(online.files.read(&parts).unwrap(), wanted);
        assert_eq!(server.requests() - before, 4, "the same pages were downloaded again");
    }

    #[test]
    fn test_all_stars_use_the_usual_haze_if_they_have_none() {
        let setup = Setup::new("fallback");
        let open = |distances| {
            HazeFiles::open(&Dr4Source::Folder(setup.folder()), CHECKSUM, distances, &setup.root, Arc::default()).unwrap()
        };
        assert!(open(Dr4Distances::All).is_some());
        assert!(open(Dr4Distances::Parallax).is_none());
    }

    #[test]
    fn test_other_stars_and_missing_files_have_no_haze() {
        let setup = Setup::new("missing");
        let open = |dir: PathBuf, checksum| {
            HazeFiles::open(&Dr4Source::Folder(dir), checksum, Dr4Distances::Spectrum, &setup.root, Arc::default()).unwrap()
        };
        assert!(open(setup.folder(), CHECKSUM).is_some());
        assert!(open(setup.folder(), CHECKSUM + 1).is_none());
        assert!(open(setup.root.clone(), CHECKSUM).is_none());
        let server = TestServer::start(&setup.root, Behavior::default());
        assert!(setup.open(&server.url, true, CACHE_BYTES).unwrap().is_none());
    }

    #[test]
    fn test_downloaded_pages_work_without_a_network() {
        let setup = Setup::new("offline");
        let server = TestServer::start(&setup.folder(), Behavior::default());
        assert!(setup.open(&server.url, false, CACHE_BYTES).is_err(), "nothing is known yet");
        let (parts, wanted) = setup.some(&[5, 6, 25]);
        let opened = setup.open(&server.url, true, CACHE_BYTES).unwrap().unwrap();
        assert_eq!(opened.files.read(&parts).unwrap(), wanted);
        // Another app can run at the same time, but does not touch what the first one keeps.
        let second = setup.open(&server.url, true, CACHE_BYTES).unwrap().unwrap();
        assert!(second.files.cache.is_none());
        assert_eq!(second.files.read(&parts).unwrap(), wanted);
        drop((opened, second));
        let requests = server.requests();
        let opened = setup.open(&server.url, false, CACHE_BYTES).unwrap().unwrap();
        assert_eq!(opened.files.read(&parts).unwrap(), wanted);
        assert!(opened.files.read(&setup.some(&[7]).0).is_err());
        assert_eq!(server.requests(), requests);
    }

    #[test]
    fn test_older_pages_make_room() {
        let setup = Setup::new("room");
        let server = TestServer::start(&setup.folder(), Behavior::default());
        let limit = 20_000;
        for round in 0..3 {
            // Each time, it starts with the files of the last one.
            let opened = setup.open(&server.url, true, limit).unwrap().unwrap();
            for page in 0..PAGES {
                let (parts, wanted) = setup.some(&[page]);
                assert_eq!(opened.files.read(&parts).unwrap(), wanted, "{page} in round {round}");
                let before = server.requests();
                assert_eq!(opened.files.read(&parts).unwrap(), wanted, "{page} in round {round}");
                assert_eq!(server.requests(), before, "a new page was not kept");
                let stores = opened.files.cache.as_ref().unwrap().stores.lock().unwrap();
                assert!(stores.iter().map(|s| s.end).sum::<u64>() < 2 * limit + 14_000);
            }
        }
    }

    #[test]
    fn test_cut_off_and_damaged_pages_are_downloaded_again() {
        let setup = Setup::new("damaged");
        let server = TestServer::start(&setup.folder(), Behavior::default());
        let all: Vec<usize> = (0..PAGES).collect();
        let (parts, wanted) = setup.some(&all);
        let opened = setup.open(&server.url, true, CACHE_BYTES).unwrap().unwrap();
        assert_eq!(opened.files.read(&parts).unwrap(), wanted);
        drop(opened);
        // As if the computer had lost power.
        let dir = setup.root.join("cache").join(CACHE_DIR).join(format!("{CHECKSUM:016x}")).join("haze");
        for (file, bytes) in [("x.0.pages", 100_000), ("x.0.list", 38 * ENTRY as u64 + 5)] {
            File::options().write(true).open(dir.join(file)).unwrap().set_len(bytes).unwrap();
        }
        let opened = setup.open(&server.url, true, CACHE_BYTES).unwrap().unwrap();
        let before = server.requests();
        assert_eq!(opened.files.read(&parts).unwrap(), wanted);
        assert!(server.requests() > before);
        // Whoever unpacks them says that something is wrong.
        let (some, wanted) = setup.some(&[3]);
        assert!(opened.files.forget(&some));
        let before = server.requests();
        assert_eq!(opened.files.read(&some).unwrap(), wanted);
        assert_eq!(server.requests(), before + 1);
        assert!(opened.files.forget(&some) && !opened.files.forget(&some));
    }

    #[test]
    fn test_what_arrives_is_kept_when_other_requests_fail() {
        let setup = Setup::new("failing");
        let server = TestServer::start(&setup.folder(), Behavior::default());
        let opened = setup.open(&server.url, true, CACHE_BYTES).unwrap().unwrap();
        server.set_behavior(Behavior { fail_every: 3, ..Default::default() });
        let far_apart: Vec<usize> = (0..PAGES).step_by(8).collect();
        let (parts, wanted) = setup.some(&far_apart);
        let tries = (0..40).position(|_| opened.files.read(&parts).is_ok_and(|data| data == wanted));
        assert!(tries.is_some_and(|n| n > 0), "{tries:?}");
    }
}
