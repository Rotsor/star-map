//! How the long lists of bytes of the chunk files are cut into files. `prototypes/dr4-store` writes them, and
//! both versions of the app read them. See `docs/dr4/chunks.md`.
//!
//! Everything counts bytes from the start of a list, as if it was a single file, and only this module knows the
//! files. They are in a folder that is named after their contents, so caches never mix two versions.

use anyhow::{ensure, Result};
use std::ops::Range;

/// Most bytes of a file. Cloudflare keeps no files with more than 512 MB near the visitors.
#[allow(dead_code)] // Only for the builder.
pub const MAX_FILE: u64 = 256 << 20;

/// The folder with everything but `manifest.json`, for its checksum.
pub fn folder(checksum: u64) -> String {
    format!("stars-{checksum:016x}/")
}

/// Name of one of the files that a list is cut into.
pub fn file_name(list: &str, number: usize) -> String {
    format!("{list}-{number:03}.bin")
}

/// A list of bytes in one or more files. Pages are never divided.
#[derive(Debug, Clone, PartialEq)]
pub struct StarFiles {
    /// Of each file: its path from `manifest.json`, and where it ends in the list.
    files: Vec<(String, u64)>,
}

/// Some bytes of one file.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece<'a> {
    pub number: usize,
    pub path: &'a str,
    pub range: Range<u64>,
    /// Bytes of the whole file.
    pub size: u64,
}

impl StarFiles {
    pub fn single(path: String, bytes: u64) -> Self {
        Self { files: vec![(path, bytes)] }
    }

    /// `firsts` has the first page of each file, and `pages` the bytes of every page.
    pub fn cut(folder: &str, list: &str, firsts: &[u32], pages: impl Iterator<Item = u64>) -> Result<Self> {
        let mut files: Vec<(String, u64)> = Vec::with_capacity(firsts.len());
        let (mut count, mut end) = (0, 0);
        for (page, bytes) in pages.enumerate() {
            if firsts.get(files.len()).is_some_and(|&first| first as usize == page) {
                files.push((format!("{folder}{}", file_name(list, files.len())), end));
            }
            count += 1;
            end += bytes;
            if let Some(file) = files.last_mut() {
                file.1 = end;
            }
        }
        let is_whole = files.len() == firsts.len() && (count == 0 || firsts.first() == Some(&0));
        ensure!(is_whole, "manifest.json has a wrong list of {list} files");
        Ok(Self { files })
    }

    fn start(&self, number: usize) -> u64 {
        number.checked_sub(1).map_or(0, |before| self.files[before].1)
    }

    /// Bytes of the list.
    #[cfg(test)]
    pub fn bytes(&self) -> u64 {
        self.start(self.files.len())
    }

    /// Path and bytes of each file.
    pub fn iter(&self) -> impl Iterator<Item = (&str, u64)> {
        self.files.iter().enumerate().map(|(i, (path, end))| (path.as_str(), end - self.start(i)))
    }

    /// Where these bytes of the list are. Those of a page are always in one piece.
    pub fn pieces(&self, range: Range<u64>) -> impl Iterator<Item = Piece<'_>> {
        let first = self.files.partition_point(|&(_, end)| end <= range.start);
        self.files.iter().enumerate().skip(first).map_while(move |(number, (path, end))| {
            let start = self.start(number);
            let part = range.start.max(start)..range.end.min(*end);
            (part.start < part.end).then(|| Piece {
                number,
                path,
                range: part.start - start..part.end - start,
                size: end - start,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_all_bytes_are_in_one_of_the_files() {
        let pages = [5u64, 1, 7, 7, 2, 9];
        let files = StarFiles::cut("stars-1/", "render", &[0, 2, 5], pages.into_iter()).unwrap();
        let wanted = [("stars-1/render-000.bin", 6), ("stars-1/render-001.bin", 16), ("stars-1/render-002.bin", 9)];
        assert!(files.iter().eq(wanted));
        assert_eq!(files.bytes(), 31);
        let contents: Vec<Vec<u64>> = vec![(0..6).collect(), (6..22).collect(), (22..31).collect()];
        for start in 0..31 {
            for end in start..=31 {
                let found: Vec<u64> = files
                    .pieces(start..end)
                    .flat_map(|p| {
                        assert_eq!((p.path, p.size), wanted[p.number]);
                        contents[p.number][p.range.start as usize..p.range.end as usize].to_vec()
                    })
                    .collect();
                assert!(found.into_iter().eq(start..end), "{start}..{end}");
            }
        }
        let mut start = 0;
        for bytes in pages {
            assert_eq!(files.pieces(start..start + bytes).count(), 1, "a page is divided");
            start += bytes;
        }
    }

    #[test]
    fn test_wrong_lists_are_noticed() {
        let cut = |firsts: &[u32]| StarFiles::cut("", "render", firsts, [5u64, 1, 7].into_iter());
        for firsts in [&[][..], &[1], &[0, 3], &[0, 2, 1], &[0, 0]] {
            assert!(cut(firsts).is_err(), "{firsts:?}");
        }
        assert_eq!(cut(&[0]).unwrap().iter().collect::<Vec<_>>(), [("render-000.bin", 13)]);
        let single = StarFiles::single("render.bin".into(), 13);
        assert_eq!(single.pieces(2..9).next().unwrap().range, 2..9);
    }
}
