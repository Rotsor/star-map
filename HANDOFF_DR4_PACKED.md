# Handoff: read Gaia DR4 from the packed files

Written 2026-12-27. State of the code: `main` at `9f428ae`, plus the new default below.

**Done on 2026-12-27**, on the branch `claude/dr4-packed-files-1c7fa8`. [CACHE_3D.md](CACHE_3D.md) describes the result. This file keeps the format, the reasons and the results of the checks at the end. Later that day, DR4 became the default, read from a server, and `DirectHpx` was renamed to `Dr3`. Still open: whether to remove the SQLite reader, and the two ways to save downloads below.

## The task

The user's words: "the plan is to wait for DR4 packed files, and switch to those, with option to read them from files, or from a HTTP server, with a configured URL; there's no HTTP server for now".

So the `Gaia DR4` layout of the 3D map, which reads a SQLite store today, should read the packed files instead:

- from a local folder, or
- from a web server whose URL is configured. **No server exists yet.** Test against a small one that you run locally.

**The wait is over:** the files were finished on 2026-12-27 at 01:21, and `verify.log` says "packed files match the store".

From earlier in the work: DR3 (`CacheBackend3D::DirectHpx`) stays the default and stays side by side "until we know that cache is good". The long-term goal is all DR4 stars, without a limit on magnitude, hosted on a server.

**Decided by the user on 2026-12-27:** `+ Spectrum` is the default choice of distances, because "showing stars with estimated distances is probably better than not showing them". `Parallax` and `+ Guesses` stay as choices in the panel. This is a commit on branch `claude/deep-star-cache-bfacde` after `9f428ae`; check whether it is in `main` yet.

## What is there

`C:/F-rescue/Work/star-map/data/dr4/` (read only, it belongs to another session's work):

| File | Size | |
|---|---:|---|
| `packed/render.bin` | 20.0 GB | what is needed to draw, 231,275 blocks |
| `packed/detail.bin` | 14.5 GB | Gaia ID, parallax error, `G`; the same blocks |
| `packed/index.bin` | 9.3 MB | 40 bytes per block |
| `packed/manifest.json` | 1 KB | number of stars, checksum, description of the records |
| `stars-dust.db` | 71.5 GB | the SQLite store that the packed files were presumably made from (its records have the same 14 bytes) |
| `stars.db` | 56.9 GB | an older store without dust, which the app reads by default today |

The program that writes them is `prototypes/dr4-store` in the worktree `C:/F-rescue/Work/star-map/.claude/worktrees/gaia-dr4-online-73962b`. `src/pack.rs` there is the reference for the format: `encode`, `decode`, `verify`. **It is not committed anywhere**, so do not delete or change that worktree. If the format has to change, that is a matter for that session or the user.

## The format

Read from `pack.rs`; the statements about the index were checked on the real file.

**`index.bin`**, little-endian, one entry per block, without a header:

| Offset | Type | |
|---:|---|---|
| 0 | u64 | key of the first cell in the block |
| 8 | u64 | offset in `render.bin` |
| 16 | u64 | offset in `detail.bin` |
| 24 | u32 | compressed bytes in `render.bin` |
| 28 | u32 | compressed bytes in `detail.bin` |
| 32 | u32 | stars |
| 36 | u32 | brightest absolute magnitude, as stored: `(M + 20) * 1000` |

Blocks are sorted by cell and follow each other without gaps in both files, so neighbouring blocks can be read with one request. 97.6% of them have the full 8,192 stars. A block can hold many cells, and a cell can go on for many blocks.

**A render block** is one zstd frame. Decompressed: u32 number of runs, then for each run a u64 cell key and a u32 number of stars, then the 14-byte records of all stars, *shuffled*: all first bytes, then all second bytes, and so on.

| Byte | |
|---:|---|
| 0–7 | position in the cell, 3 × 21 bits |
| 8–9 | absolute magnitude, **as the step from the star before it in the same run**; each run starts from 0 |
| 10 | colour, `(bp_rp + 1) * 36`, 0 = unknown |
| 11 | kind of distance `<< 6`, plus `min(parallax_over_error * 2, 63)` |
| 12, 13 | reddening and dimming by dust, 255 = no estimate (scales in `manifest.json`) |

A run starts anew in each block, also in the middle of a cell. Stars are sorted by magnitude within a cell.

**A detail block** is one zstd frame with shuffled 12-byte records in the same order: u64 Gaia ID, u16 parallax error in 0.1 µas (65535 = unknown), u16 `G` in mmag.

Cell keys, cube sizes and the decoding of a record are the same as in the SQLite store and already implemented in `src/dr4_store.rs` (`Dr4Cube`, `position`, `star`).

## How the app reads DR4 today

- `src/dr4_store.rs`: `Dr4Index` is an octree per tier. Its leaves are the largest cubes with at most 16,000 stars. Each node knows the number of stars and the brightest one **for each of the three choices of distances** (`Dr4Distances`). It is made by one scan of the whole store and saved as `data/gaia3d/dr4_index.bin`. `Dr4Index::visible` finds the cubes to load, `load_cube` reads one.
- `src/gaia3d.rs`: `Dr4State`, `open_dr4` (index in the background), `refresh_dr4` (what to load for a view), `dr4_store_path` (`--dr4-store <file>`).
- `src/star_bricks.rs`: `BrickSource::Dr4`, loaded by 4 threads; cells with more than 8,000 stars are divided in memory.
- `src/app.rs`: `dr4_card`, the panel with the three choices.

Drawing only needs loaded stars, so it should not have to change. [CACHE_3D.md](CACHE_3D.md) describes the whole mode.

## What needs a decision, and what I would do

**1. `index.bin` is not enough to choose what to load.** This is the main point.

- The brightest star of a block is over *all* kinds of distances, and there is no count by kind. But only 54% of the stars (1,011 million of 1,856 million) belong to the default choice, `+ Spectrum`, and 14% to `Parallax`. A block whose brightest star is a guess looks worth loading when it is not.
- The first cell of a block and that of the next one do not give a useful box in the bright tiers. The smallest cube around a block has a median edge of 20,480 pc in tier 0 and 10,240 pc in tier 1. From tier 5 on it is 320 pc or less.

I would keep `Dr4Index` and make it from the packed files: one scan over the blocks instead of the SQL queries, with `Content` and `grow` unchanged. A cube's blocks then follow from a binary search in `index.bin`. Note that the first star of a cube is often in the block *before* the first one whose key is inside the cube.

For a server, that scan would mean downloading 20 GB. So the finished index (9.4 MB) has to be a file next to the others, for example written by a new command `--index-dr4 <folder>`. It also holds the stars brighter than `G` 6.8, which are needed to leave out Hipparcos stars that DR4 has.

Tie the index to the packed files by the checksum in `manifest.json`. Today it is tied to the number of files, the last file and the number of sources, which the packed files do not have. The panel's "N% of Gaia DR4 imported" uses these numbers too.

**2. How much a view has to download.** Measure this before building the server part. Blocks mix all kinds of distances. With `+ Spectrum`, about half of the stars read on average are shown, so packing again should not be necessary. A cube with few stars of the chosen kinds is loaded whole, up to 128,000 stars or about 16 blocks: about 1.4 MB of render data, plus the detail data, to show at most 16,000 stars. That limit (`MAX_STARS_TO_READ`) may be too high for a network. If it is still too slow, the files could be sorted or split by kind of distance. Tell the user before anyone packs again.

**3. Load `detail.bin` only when needed.** It is 42% of the bytes. Drawing does not need it. These do:

- the line for the star under the pointer (ID, parallax error, `G`),
- error bars, the limit on the parallax error, and the jitter experiment, which uses the ID and the error of every star,
- sorting stars of equal magnitude by ID (`StarBrick::new`), so the order changes slightly without it.

`G` also follows from the absolute magnitude and the distance. The parallax error follows roughly from byte 11, but only up to `parallax_over_error` = 31.5. A simple first version can load both files; do not show approximate values as if they were exact.

**4. Files or server.** I would hide both behind one small interface: "read these byte ranges of this file". Suggested setting: `--dr4-source <folder or http(s) URL>`, and a text field in the DR4 card that is saved in `data/gaia3d/`. The default is `data/dr4/packed`. The app has no general settings file.

For the server:

- `reqwest` is already used, with its `gzip` feature. Ranges must be of the raw file, so send `Accept-Encoding: identity`.
- Insist on status 206 and the right `Content-Range`. A server that ignores ranges answers 200 and starts to send 20 GB.
- Join neighbouring blocks into one request. Use more parallel requests than the 4 loader threads, since they mostly wait.
- Keep downloaded blocks on disk, in a folder named after the checksum, and with a limit on its size. Files of different versions must never be mixed. The packer's docs suggest a new name for each version.
- Follow the app's offline mode (`Pause All`), retry with a delay, and mark cubes that are not loaded with `?`, as DR3 does. Today the DR4 mode never shows `?`, because everything is on disk. A local folder should not need it.
- Python's `http.server` does **not** support ranges. Write a small test server in Rust, inside the tests, that can also fail, be slow, and ignore ranges.

**5. SQLite.** "Switch to those" means that the packed files replace it. Keep the SQLite reader until the comparison below passes, then ask the user before removing it together with `rusqlite`. New dependency: `zstd` (the packer uses it too).

## How to know that it is right

1. **Same stars:** for at least 2,000 random leaves, the stars from the packed files equal those that `load_cube` reads from `stars-dust.db`, for all three choices. `--check-dr4` is a start.
2. The new index has the same counts as today's: 257,385,506 / 1,011,452,386 / 1,856,279,490 stars.
3. `--verify-gpu-stars dr4` and `--verify-gpu-stars` pass (26 views each), and all tests (84 now).
4. Speed: `--bench-3d-window dr4 --preload`, alternating with the program before the change. Loading from SQLite takes 1 to 3 s for a new view. Packed files should not be slower.
5. `--bench-3d-switch` without an index: no frame much longer than 0.2 s.
6. From a test server: the same stars as from the folder, also after failed requests, and nothing is requested in offline mode.

## Rules that still apply

- `C:/F-rescue/Work/star-map/data` is the user's real data. Use it read-only, with networking off. Write to a scratch folder with `--data <scratch>`; for the DR4 mode copy `allsky_g82.bin` and `hipparcos_bright.bin` from `data/gaia3d` there.
- Do not delete or change anything in `data/dr4`, nor other sessions' worktrees. Large files that are no longer needed are the user's to delete.
- The user's app may be running from the build folder of any worktree, which locks the program file. Never stop it. Build with another `CARGO_TARGET_DIR` instead.
- Use a thread pool of its own for long scans. Drawing uses the shared one, and waits for it: that was a freeze of 5.6 s.
- The machine is often busy. Compare speeds only by alternating programs.
- Do not remove older layouts without asking.
- Commit to your own branch. Merge or push only when the user says so.
- If something does not work out, tell the user, instead of keeping the old way silently.

## Smaller things that are open

- The dust values are not used. They could show stars without dust.
- Finding the glow of bright stars with the jitter experiment on takes 18 to 37 ms in the night sky. The user said that this is enough.
- 7.5% of the DR4 stars have no distance and are not in the files.
- 46% of the stars in the files have only a rough guess as their distance (`+ Guesses`).
- A public server needs attribution to ESA. The store's docs say that Gaia data is under CC BY-NC 3.0 IGO.

## Results of the checks (2026-12-27)

| Check | Result |
|---|---|
| Same stars as `stars-dust.db` | Passed. 2,400 random cubes, 55.9 million stars over the three choices of distances, bit for bit. The whole index is the same too, with the numbers of stars above. |
| Same stars from a server | Passed, with the real files over HTTP and the same 2,400 cubes. |
| Failures, no ranges, pausing, new versions, full cache | Tests in `src/dr4_server.rs` and `src/gaia3d.rs`, with a small server that misbehaves. |
| Tests | 100 passed, 1 ignored. |
| `--verify-gpu-stars`, and with `dr4` | Passed, 26 views each. |
| `--bench-3d-switch` without an index | Longest frame 64 ms. |
| Making the index | 5 to 6 s, 58 s from SQLite. |

Time to load the views of `--bench-3d-window dr4 --preload` in ms, two runs each, alternating. "Before" reads `stars.db`. Median frame times are about the same.

| Stage | Before | Packed |
|---|---:|---:|
| solar neighborhood | 2695, 1305 | 646, 550 |
| M7 close-up | 4344, 2546 | 1102, 843 |
| Lagoon | 2534, 2070 | 1007, 868 |
| 3000 pc overview | 2947, 2676 | 420, 364 |
| faintest limit | 4008, 4461 | 1878, 1718 |
| +6 EV to mag 13 | 1974, 2736 | 1148, 1074 |

From a server limited to 100 Mbit/s and 30 ms per request, starting with an empty cache: the view around the Sun took 8.9 s, then M7 18.7 s and 2,000 pc away 3.8 s. The first stars came after 0.3 s.

**Ways to save downloads**, neither of them built:

1. Load `detail.bin` after `render.bin`, or only when needed. That is 43% less before all stars are visible, and needs no new packing.
2. Keep stars with rough guesses apart from the others when packing. With `+ Spectrum`, that would save roughly 40 to 65% for M7, M6 and the night sky, and 15 to 30% in the other views, estimated from the numbers of stars. This needs packing again.

Skipping the faint blocks of large cells would save only 2 to 15%.

`manifest.json` does not say how large the cells are, so the app assumes 2,560 and 80 pc. If files are ever packed with others, that has to be added.
