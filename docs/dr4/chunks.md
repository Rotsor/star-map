# Chunk files: Gaia DR4 in small, compact pieces

**Status (2026-12-27):** built from all of DR4 and checked. Both versions of the app read them. The public page and the desktop app get them from [Cloudflare R2](../web.md#cloudflare-r2), with a second set for views [without dust](#without-dust).

These files replace the [packed files](offline-population.md). A view needs 1.7 to 23 times less data from them, and the web version needs no files of its own any more. The idea is from [compact-chunks.md](compact-chunks.md). [What is different](#what-is-different-from-the-proposal) is listed below.

## The idea

A *chunk* is up to 2,048 stars that

- are close together,
- have similar absolute magnitudes (one-magnitude bands), and
- have the same kind of distance (parallax, spectrum or guess).

It is stored, downloaded, kept and drawn as a whole. Whether a view needs it depends on two things: its box, and its brightest star. The index knows that star in two ways: [as it looks, and without dust](#without-dust).

## Why is sorting by brightness not enough?

"Which stars are bright enough for me to see?" is really a question about brightness *and* place: a star's apparent magnitude is its absolute magnitude plus `5 log10(distance) - 5`. A file has one fixed order for all cameras, so it can only be sorted by the absolute magnitude. That does not say how far away the stars are.

`render` data in MB per view, for `+ Spectrum` with chunks of 2,048 stars. This is a simulation with every 16th star:

| View | Packed files | Same, skipping faint blocks | Only by brightness | Only by place | 1.5 mag bands, then place | **1 mag bands, then place** |
|---|---:|---:|---:|---:|---:|---:|
| From Earth, +2 EV (first view) | 120 | 115 | 10,789 | 19 | 3.8 | **4.1** |
| From Earth, +6 EV | 143 | 138 | 10,791 | 311 | 20 | **20** |
| From Earth, +8 EV | 200 | 188 | 10,791 | 723 | 60 | **54** |
| Solar neighborhood | 83 | 71 | 10,788 | 534 | 34 | **31** |
| M7 close-up | 198 | 177 | 10,789 | 481 | 34 | **32** |
| From 2,000 pc | 61 | 51 | 9,320 | 531 | 26 | **22** |
| Neighborhood to magnitude 13.5 | 305 | 276 | 10,790 | 1,199 | 184 | **162** |

- **Only by brightness**, 2,048 neighbours in the file are spread over the whole Galaxy. Every chunk may have a star next to the camera, so nearly all of them are needed.
- **Only by place**, every chunk has faint stars that cannot be seen, and usually one bright star that can. So whole chunks are loaded for one star.
- **The packed files do both, but too coarsely.** Their tiers sort by brightness and their cells by place. Inside a cell only brightness counts, and near the Sun cells are up to 2,560 pc wide. Skipping the faint blocks of a cell, which the app never did, saves only about 7%: the bright ones are still spread over the whole cell.

So brightness matters as much as place. That is why it comes first here, and in finer steps than before. How fine is a trade-off: 1 and 1.5 mag are equally good over 24 random views (233 and 236 MB in total), 1 mag is about 10% better in nine typical ones, and with 0.5 mag it gets worse again. Letting every cut choose between brightness and place is no better (245 MB).

## Without dust

The app can take away the dust in front of the stars (`Remove dust`, key `X`): a star's magnitude becomes `G - ag`, and its color `BP - RP - ebpminrp`, both from Gaia's own estimates. Stars without an estimate stay as they are.

This changes which stars are bright enough. Of the stars with a parallax or a distance from their spectrum, 36% are dimmed by more than 1 mag, and 7% by more than 3 mag. In the view from Earth at +6 EV, 2 million stars are visible instead of 313,000. So an index of the magnitudes as they look would miss most of them, or have to load nearly everything.

The bands can go by any of three magnitudes, which decides what each way to look at the stars costs. All variants can be read both ways and show the same stars. `render.bin` data in MB, measured with `--measure-dr4` on the real files, `+ Spectrum`:

| View | Usual: `seen` | Usual: `middle` | Without dust: `middle` | Without dust: `free` |
|---|---:|---:|---:|---:|
| From Earth, +2 EV (first view) | **5.3** | 6.8 | **24** | 29 |
| From Earth, +6 EV | **24** | 30 | 168 | **95** |
| From Earth, +8 EV | **56** | 73 | 384 | **181** |
| Solar neighborhood | **27** | 36 | 202 | **108** |
| M7 close-up | **27** | 34 | 200 | **105** |
| From 2,000 pc | **23** | 35 | 286 | **163** |
| Overview from 3,000 pc | **18** | 26 | 179 | **144** |
| Neighborhood to magnitude 13 | **92** | 121 | 609 | **281** |

- `seen`: bands as the stars look. Without dust, a simulation needs about 10 times as much as in the usual view.
- `free`: bands without dust. The usual views need about twice as much as with `seen`.
- `middle`: one set of files for both. The usual views need 1.3 to 1.5 times as much as with `seen`, and larger views without dust 1.2 to 2.2 times as much as with `free`.

**So there are two sets of files**, `seen` and `free`. That saves the most traffic, for 33 GB more on the server. Each has a folder:

```
gaia-dr4/dust/     manifest.json, and the folder stars-<checksum>   (seen)
                   haze.json, and the folder haze-<id>
gaia-dr4/nodust/   the same                                         (free)
```

- The app opens the second set when dust is first removed, and the first one again when it comes back. The web page keeps both open, and their stars in video memory, so going back takes no time. The desktop app has one open at a time.
- The stars that are shown stay until the others are there, but no longer than 3 s after the other index is open.
- Without the second folder, or if its files have another number of stars, the first set is used for both, which takes longer. If the server does not answer, the stars stay as they are, and the app tries again.
- The same chunk number means other stars in the two sets, so the key of a chunk says which one it is from.

## What a view needs

Measured with `--measure-dr4` on the real files (`seen`) at 1440 × 900, `+ Spectrum`, `render.bin` + `detail.bin` in MB:

| View | Packed files | Chunks | Chunks loaded | Requests if neighbours are merged, before → now |
|---|---:|---:|---:|---:|
| First view, night sky at +2 EV | 120 + 107 | **5.3 + 3.9** | 214 | 80 → 118 |
| Night sky at +8 EV | 200 + 165 | **56 + 39** | 2,350 | 142 → 657 |
| Solar neighborhood | 63 + 48 | **27 + 19** | 1,133 | 93 → 404 |
| M7 close-up | 165 + 139 | **27 + 19** | 1,106 | |
| 2,000 pc away | 51 + 36 | **23 + 16** | 933 | |
| Overview from 3,000 pc | 38 + 27 | **18 + 12** | 715 | |
| Neighborhood to magnitude 13 | 166 + 121 | **92 + 64** | 3,833 | |
| Faintest limit | 219 + 158 | **125 + 87** | 5,233 | |

**The price is more requests**, four to five times as many in large views. So the page asks for up to a few hundred parts at the same time, and the desktop app for 32. With fewer, both spent most of the time waiting for answers: the solar neighborhood took the desktop app 7.3 s with 8 requests at once, and 2 to 4 s with 32. Now and then a view still takes 7 to 9 s, which is not explained yet.

## The files

| File | Size | |
|---|---:|---|
| `stars-<checksum>/render-000.bin` and so on | 18.5 GB | what is needed to draw, 10.0 bytes per star |
| `stars-<checksum>/detail-000.bin` and so on | 14.7 GB | Gaia ID, parallax error and `G`, 7.9 bytes per star |
| `stars-<checksum>/index.bin` | 13.1 MB | 3,197 pages with 907,976 chunks |
| `stars-<checksum>/root.bin` | 310 KB | the list of pages, and the brightest stars |
| `manifest.json` | 2 KB | format, sizes, which pages are in which file, and a checksum that names this version |
| `haze.json`, `haze-<id>/` | 2.5 GB | the light of all stars as soft blobs, see [haze.md](haze.md). Both versions of the app read them, and work without them |

A server only has to support HTTP ranges. It needs all these files in one folder, and nothing has to be prepared for it (`--index-dr4` is for packed files only).

**Cut for a CDN.** The render and the detail files are two long lists of bytes, cut into files of at most 256 MiB (`dr4-chunks-3`). Cloudflare keeps no files of more than 512 MB close to the visitors, and smaller files would only be more of them. A page of the index is never divided, so a chunk is always in one file. `manifest.json` has the first page of each file, `"files": {"render": [0, …], "detail": [0, …]}`, and the other numbers count through all files as if they were one. [star_files.rs](../../src/star_files.rs) is the only code that knows better. The builder and both versions of the app share it.

**Bright stars.** `root.bin` ends with the places and magnitudes of the stars brighter than G = 6.8 from Earth, in the order of the pages. The app shows about 4,400 of them [from a list of its own](../../science/DISTANCES.md#bright-stars), at the best known distance. It finds them in `root.bin` by direction and brightness. That gives the exact places in the files, by which it marks the stars as replaced when a chunk is loaded. Those are never drawn as dots. Some older files also have the numbers of these stars in `manifest.json` as `"bright"`, which nothing needs any more.

The folder is named after the checksum, so its files never change, and any cache may keep them forever. Only `manifest.json` and `haze.json` are replaced. New files can lie next to old ones until nobody has the old page open.

**Older files.** `dr4-chunks-2` had the same data in `render.bin` and `detail.bin`, next to `manifest.json`, with the first set in `gaia-dr4` itself and the second one in `gaia-dr4/without-dust`. Both versions of the app still read these: they look for the new folders first.

All numbers are little-endian. *By columns* means: the first bytes of all entries, then all second bytes, and so on.

**`root.bin`** is a u32 with the unpacked size and one zstd frame: `DR4ROOT2`, u32 number of pages, u32 number of bright stars, the pages by columns, the bright stars (4 × f32: position, `G`) by columns. A page has 47 bytes:

| Byte | Type | |
|---:|---|---|
| 0 | u8 | kind of distance × 16 + band. Kind 0 is parallax, 1 spectrum, 2 guess. Bands go by the absolute magnitude as it looks, without dust, or by the middle of both, see [Without dust](#without-dust). Band 0 has those up to -0.5, each further one is 1 mag wide, band 13 has the rest. |
| 1 | 6 × f32 | box: low corner, high corner |
| 25 | u16 | number of chunks, at most 512 |
| 27 | u16 | brightest absolute magnitude, as `(M + 20) * 1000` |
| 29 | u16 | the same without dust |
| 31 | u32 | stars |
| 35 | 3 × u32 | bytes in the index, the render and the detail files |

Pages follow each other in the files without gaps, so there are no offsets. The same goes for the chunks of a page.

**A page of `index.bin`** is one zstd frame with 22 bytes per chunk, by columns:

| Byte | Type | |
|---:|---|---|
| 0 | 6 × u16 | box, as 65,535ths of the page's box, rounded outwards |
| 12 | 2 × u16 | brightest absolute magnitude: as it looks, and without dust |
| 16 | u16 | stars |
| 18 | 2 × u16 | bytes in the render and the detail files |

**A chunk of the render files** is one zstd frame. It begins with 3 × f64, the corner that positions count from, and an i8, the power of two of their step. Then 15 bytes per star follow, by columns, the brightest star first:

| Byte | |
|---:|---|
| 0–8 | 3 × 24-bit position, in steps from the corner |
| 9–10 | absolute magnitude, as the step from the star before |
| 11 | color |
| 12 | quality and kind of distance |
| 13, 14 | dust: `ebpminrp`, `ag` ([codes](offline-population.md#dust)) |

A step is at most 0.05″ as seen from the Sun.

**A chunk of the detail files** is one zstd frame with 12 bytes per star, by columns and in the same order: u64 Gaia ID, u16 parallax error, u16 `G`.

## How they are made

```bash
cd prototypes/dr4-store
cargo run --release -- chunks        --cache <gaia-columns> --corrections <corrections> --out <new folder> --all yes
cargo run --release -- verify-chunks --out <new folder> [--against <packed files>]
```

`science corrections` makes the folder with the corrections, see [science](../../science/README.md). This makes everything that a server needs: both sets of files with their haze, in the arrangement [above](#without-dust). [web.md](../web.md#cloudflare-r2) says how to upload them. They need 71 GB, and up to 80 GB more while they are made, because both are made at the same time. `--bands seen`, `free` or `middle` makes only one set.

For each kind and band, space is cut in half until a part has at most 2,048 stars. The cut goes across the longest side of the part's box, at the star in the middle, so nearly all chunks are full and there is no grid. All of DR4 took 19 minutes from the cached columns, without downloads, for both sets with their haze.

**Checked on the full files:**

- 2,000,033,276 rows were read, exactly the size of ESA's table (before the corrections, which leave out a few), and 1,856,279,490 stars were written, as many as in `packed-2`.
- `verify-chunks --against packed-2`: all stars are there with the same ID, brightness, color, dust and errors. 452,572 of them were compared one by one. Their positions differ by at most 0.016 pc, and by at most 3″ as seen from the Sun, because the packed files are coarser close to the Sun.
- `--check-dr4`: 2,000 random chunks match the index, with and without dust. This was done for both sets.

## What is different from the proposal

| Proposal | Built | Why |
|---|---|---|
| 11 tiers of 1.5 mag | 14 bands of about 1 mag | about 10% less data in typical views, no worse in random ones |
| at most 4,096 stars per chunk | 2,048 | a third less for the first view, and 10 to 30% less for the others |
| cubes cut in half | cut at the middle star, with tight boxes | chunks are full, and boxes have no empty space |
| move the grid, so that the Sun is not on a corner | not needed | there is no grid |
| one address per chunk, 1.3 million files | byte ranges in a few large files, as before | it was slower in the proposal's own test (3.1 instead of 2.7 s, and 0.6 instead of 0.35 s for the second time). With smaller chunks it would be 1.8 million files, and neighbours could not share a request. |

So the web version keeps its own cache in `web/worker.js`. Everything else that the proposal wanted to remove there is gone: the start files, `--export-web`, and the code that hid stars that were there twice.

## Still open

- Older versions of the desktop app cannot read chunk files, so the packed files are still at their old address. They can go when nobody uses these versions any more.
- After that: remove packed files, `octree.bin` and `--index-dr4` from the desktop app. Until then it reads both formats.
- The desktop app always loads the detail files. It could wait until an ID or a parallax error is needed, as the web version does.
