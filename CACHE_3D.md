# The 3D star cache

How Gaia stars are stored for the 3D map: what a box is, which stars it holds, and how the app picks boxes for a view. The map has two sources: Gaia DR4, the default, which [its own section](#gaia-dr4) describes, and Gaia DR3 (`CacheBackend3D::Dr3`, `cache=dr3` in `--view`), which the sections before that are about. [HANDOFF_DEEP_CACHE.md](HANDOFF_DEEP_CACHE.md) has the measurements and the reasons behind this layout.

**The rule:** wherever the camera is, the map shows every Gaia star that is bright enough *from there* and has a known distance (`parallax_over_error > 5`). Where such stars are not downloaded yet, it shows `?`. Brightness from Earth plays no part.

## Box key

Each box is one file, `data/gaia3d/hpx_deep/t{tier}_s{shell}_o{order}_p{ipix}_r{part}.bin`. The name is the key, `BoxKey` in [src/gaia_boxes.rs](src/gaia_boxes.rs).

| Part | Meaning | Values |
|---|---|---|
| `tier` | Range of absolute magnitude | 0–8 |
| `shell` | Range of distance from the Sun | 0–17 |
| `order` | Size of the box: each step halves its width | 0 to 8 |
| `ipix` | Which patch of sky of that size (HEALPix, nested, ICRS) | 0 to 12·4^`order` − 1 |
| `part` | Which part of the shell's depth, from the Sun outwards | 0 to 2^(`order` − 1) − 1 |

A box is therefore a piece of a spherical shell around the Sun, holding one brightness class. Example: `t5_s13_o5_p5000_r3` holds stars of absolute magnitude 5.5 to 7 in a patch of sky about 1.8° wide, between 2,560 and 2,619 pc.

Shell 0 is different: it is a ball of 20 pc around the Sun, with one box per tier.

## Which stars a box holds

Star values come straight from Gaia DR3: distance is 1000 / parallax (mas), and absolute magnitude is `G + 5·log10(parallax) − 10`. Dust is not corrected for.

| Tier | Absolute magnitude | Can hold stars at | Size to aim for |
|---|---|---|---:|
| 0 | brighter than −0.5 | 550–25,000 pc | 2,800 pc |
| 1 | −0.5 to 1 | 275–12,400 pc | 1,400 pc |
| 2 | 1 to 2.5 | 138–12,400 pc | 690 pc |
| 3 | 2.5 to 4 | 69–10,000 pc | 350 pc |
| 4 | 4 to 5.5 | 35–6,400 pc | 175 pc |
| 5 | 5.5 to 7 | 17–6,400 pc | 90 pc |
| 6 | 7 to 8.5 | 9–6,400 pc | 80 pc |
| 7 | 8.5 to 10 | 4–4,400 pc | 50 pc |
| 8 | 10 and fainter | 0–2,200 pc | 50 pc |

Two more filters apply to every box:

- **`parallax_over_error > 5`**: the distance is known to better than 20%. This is the only real edge of the data. It also gives the far end of the ranges above: beyond it, Gaia's errors are too large for any star of that tier. The ranges have a safety factor of 2.
- **`G ≥ 8.2`**: brighter stars are in the base catalog `allsky_g82.bin`, which is always loaded. This gives the near end of the ranges.

`hipparcos_bright.bin` adds bright stars that Gaia does not have.

## Size and shape of the boxes

**The size follows the tier.** It is about half the distance from which the tier's stars can be seen, so faint stars, which are only visible nearby, come in small boxes. The faintest tiers get somewhat larger ones, which would otherwise be nearly empty.

Boxes are about as deep as they are wide. Shells get thicker with distance just as patches of a fixed angle get wider, and each `order` halves both.

Two things limit the size:

- **Near the Sun** all boxes are smaller, because shells and patches narrow towards it.
- **A box is never larger than the patch it is downloaded in.** This matters for tier 3 beyond 1,667 pc, whose boxes are 265 pc wide there instead of 350.

**Boxes are only split where there are many stars.** A box is cut into 8 while it has more than 16,000 stars and is larger than the size to aim for. So sparse and empty regions stay one file, and boxes of different sizes lie side by side. `BoxIndex` finds whichever covers a place. Boxes without stars are saved as empty files, so they are known to be empty.

The distances between shells are in `SHELL_EDGES` in [src/gaia_boxes.rs](src/gaia_boxes.rs): 20, 35, 67, 100, 150, 220, 295, 417, 588, 833, 1,176, 1,667, 2,381, 3,333, 5,000, 7,692, 12,500 and 25,000 pc.

## Which boxes a view needs

`rank_visible_boxes` in [src/gaia3d.rs](src/gaia3d.rs) goes through all tiers and shells, starting from the largest boxes and descending. It keeps a box if:

1. its bounding box touches the view, and it passes the user's distance and focus cutoffs, and
2. the brightest star it *could* hold, at the box's nearest point to the camera, is brighter than the limit (`Mag Limit` + 0.7 in Data Viz mode).

The view includes a margin of 28 pixels, because sprites of stars just outside the picture reach into it. Within 67 pc, the limit is 0.6 mag fainter in Data Viz mode, because stars there fade out later, like those of the base catalogs.

Rule 2 is what makes this a hierarchy: luminous tiers are loaded from far away, faint ones only near the camera. Boxes that are kept but not on disk are shown as `?` and queued for download.

## Download

[src/gaia_box_jobs.rs](src/gaia_box_jobs.rs) plans the queries and cuts the results into boxes.

`source_id` starts with the HEALPix pixel, so one patch of sky is one contiguous range of Gaia's primary key. ESA has to scan all sources in it whatever the other filters are. No query takes much less than 4 s, so one query fetches many boxes, with patches as wide as the camera is likely to need:

| Patch | Used for |
|---|---|
| Whole sky | everything within 67 pc, in a single query |
| 29° (order 1) | tiers 0–2 at all distances, tier 3 to 1,667 pc, tier 4 to 833 pc, tier 5 to 588 pc, tiers 6–8 to 220 pc |
| 15° (order 2) | tiers 6–8 from 220 to 588 pc |
| 7° (order 3) | everything else |

From 67 to 588 pc a patch gets tiers 0–5 at all distances at once, and from 67 to 220 pc also tiers 6–8 if any of them is needed. Farther out, only the shells and tiers that the view shows are fetched.

Two things can make a query fail:

- **Too many stars** (2 million rows). Nothing is saved, and the four smaller patches are fetched instead.
- **Too slow.** ESA aborts queries after about a minute. The four smaller patches are fetched then too. The patches at the Galactic centre are always fetched in smaller pieces.

## On disk and in memory

- **File:** the magic bytes `G3D3`, a 32-bit star count, then 41 bytes per star: ID, position, distance, parallax error, absolute and apparent magnitude, color, layer. Positions are Galactic Cartesian parsecs with the Sun at 0.
- **RAM:** a box becomes a `StarBrick` with stars sorted by absolute magnitude, so drawing can stop at the first star too faint to be seen. Above 12 million stars, the boxes not seen for longest are dropped. Boxes in view are never dropped, so the densest views need more: a view of the whole sky down to `G` 14.7 has 20 million stars in RAM.
- **Video memory:** 20 bytes per star, uploaded once ([src/desktop_gpu.rs](src/desktop_gpu.rs), [src/haze/stars.rs](src/haze/stars.rs)). They are packed like in the web version.

## Gaia DR4

`CacheBackend3D::Dr4` (`DR4` in the panel, `cache=dr4` in `--view`) is the default since 2026-12-27. It shares no data with DR3.

**Where the stars come from** is one setting: a folder, or the address of a web server (`http://` or `https://`). It is the field `From` in the panel, which is saved in `data/gaia3d/dr4_source.txt`, or `--dr4-source <folder or URL>` for one run. Without a setting, it is `https://stars.starmapexplorer.com/gaia-dr4` (`DEFAULT_SERVER` in [src/dr4_source.rs](src/dr4_source.rs)), which has the chunk files that the web version uses. Versions of the app before the chunk files read packed files from `https://204-168-132-196.sslip.io/gaia-dr4`. A path that ends in `.db` is read as the SQLite store that the packed files were first made from.

There are two formats, and the app sees from `manifest.json` which one it has:

- **[Chunk files](docs/dr4/chunks.md)**, the current ones. A view needs 1.7 to 23 times less data from them, and their index is complete after 0.1 s.
- **Packed files**, the older ones, which are still on the server (2026-12-27). The next three paragraphs are about them.

**The packed files** come from the separate program `dr4-store`. Each star is in one *cell*: a tier of absolute magnitude (11 tiers, 1.5 mag each) and a cube of that tier's size (2,560 pc for the brightest, 80 pc from tier 5 on). Keys are the tier followed by the Morton code of the cube, so any cube of an octree is one range of keys. Stars are in blocks of 8,192, in the order of cells and then of brightness.

| File | Size | Holds |
|---|---:|---|
| `render.bin` | 20.0 GB | position, absolute magnitude, color, kind of distance and dust, 14 bytes per star before compression. The dust is not used from these files. |
| `detail.bin` | 14.5 GB | Gaia ID, parallax error and `G`, 12 bytes per star before compression |
| `index.bin` | 9.3 MB | where each of the 231,275 blocks is, and its first cell |
| `manifest.json` | 1 KB | number of stars, and a checksum that names this version |
| `octree.bin` | 9.4 MB | only needed on a server, see below |

**The octree.** Most of the millions of cells hold only a few stars, too few to check and draw one by one. So the app reads all of `render.bin` once, which takes about 5 s, and makes an octree per tier. Its leaves are the largest cubes with at most 16,000 stars. It knows the number of stars and the brightest one in each cube, for each choice of distances. A leaf is loaded and drawn like a DR3 box. Where only few stars of the chosen kinds are inside, a larger cube is loaded instead, and a single cell with more than 8,000 stars is divided in memory. The octree is kept as `data/gaia3d/dr4_octree_<checksum>.bin`, and an `octree.bin` next to the files is used if it is there.

**On a server.** Any web server that supports HTTP ranges will do. It needs all five files in one folder. For packed files, `--index-dr4 <folder>` writes `octree.bin`, because clients cannot read 20 GB to make it. A new version of the files should get a new address.

- The app asks for up to 16 neighbouring blocks (64 chunks) at a time, with 32 requests in parallel, and marks cubes that are not there yet with `?`.
- Blocks and chunks are checked against `index.bin` and kept in `data/gaia3d/dr4_server/<checksum>/`. Files of different versions are never mixed. Beyond 10 GB, the blocks not used for longest are deleted.
- Failed requests are repeated after 1 s, then after twice as long each time, up to a minute. The panel shows the reason. If the server has other files than before, the app opens them.
- `Pause All`, or turning off `Live 3D Stream`, stops all requests. What was downloaded before is still shown.
- A server that ignores ranges sends whole files. The app reports that, instead of downloading them.

**How much a view needs.** `--measure-dr4` lists it for the views of the benchmark. With `+ Spectrum` and packed files (the numbers for chunk files are in [chunks.md](docs/dr4/chunks.md#what-a-view-needs)):

| View | `render.bin` | `detail.bin` | Stars in these blocks | of the chosen kinds |
|---|---:|---:|---:|---:|
| Around the Sun, default settings | 63 MB | 47 MB | 5.7 million | 4.5 million |
| M7 close-up | 166 MB | 140 MB | 16.5 million | 5.7 million |
| 2,000 pc away | 53 MB | 37 MB | 4.6 million | 3.4 million |
| Overview from 3,000 pc | 38 MB | 27 MB | 3.3 million | 2.5 million |
| Around the Sun to magnitude 13.5 | 218 MB | 157 MB | 19.2 million | 16.0 million |
| Night sky at +3 EV | 123 MB | 108 MB | 12.7 million | 4.8 million |

Views towards the Galactic centre read many rough guesses that are not shown. `detail.bin` is not needed to draw, but the app always loads both.

Code: [src/dr4_chunks.rs](src/dr4_chunks.rs) for chunk files, [src/dr4_packed.rs](src/dr4_packed.rs) for packed files, [src/dr4_server.rs](src/dr4_server.rs) for downloads, [src/dr4_source.rs](src/dr4_source.rs) for the setting, and [src/dr4_store.rs](src/dr4_store.rs) for cells, the octree and the SQLite store.

**Which stars.** The files have all stars for which any distance can be given, and marks where it comes from. The panel offers three choices:

| Choice | Adds stars whose distance comes from |
|---|---|
| `Parallax` | a parallax with `parallax_over_error ≥ 5`, the same rule as for DR3. Newer files leave out those that ESA marks as unreliable. |
| `+ Spectrum` (default) | Gaia's own estimate from spectrum and brightness, `distance_gspphot` |
| `+ Guesses` | an uncertain or unreliable parallax. These are stand-ins, not good enough for science. Millions of distant stars wrongly appear close to the Sun. |

The chunk files and `packed-2` have 244 million, 999 million and 1,856 million stars for these choices. The older ones in `packed` have 257 million, 1,011 million and 1,856 million, and 3.6 million of their stars with a good parallax are wrongly placed within 100 pc of the Sun: see [docs/dr4](docs/dr4/offline-population.md#false-stars-near-the-sun). `Parallax` is the fair comparison with DR3. `+ Guesses` adds less than 1% to the stars drawn in the views of the benchmark, but the view of M7 loads almost three times as many stars. Stars without a good parallax get no error bar, the line for a star says where its distance comes from, and any limit on the parallax error hides them.

**Dust.** `Remove dust` (`X`) shows stars with the brightness and color they would have without the dust in front of them. It needs chunk files, because only their index knows which stars become bright enough. A folder or server can have a second set of files in `nodust` (`without-dust` for older files), which needs about half as much data for this. See [Without dust](docs/dr4/chunks.md#without-dust). Bright stars that Gaia lacks have no estimate and stay as they are.

**Differences from the DR3 mode:** the stars brighter than `G` 8.2 come from DR4 as well, so `allsky_g82.bin` is not drawn. About 2,900 bright stars come from [a list](science/DISTANCES.md#bright-stars) with better distances, which is part of the app. In a SQLite store that is still being filled, parts of the sky that are not imported yet are empty, without `?`, and the panel says how much is imported.

`--check-dr4` compares 2,400 random cubes with the octree, or 2,000 random chunks with the index. With `--against <folder, URL or .db file>` it also compares them star by star with another source. For a store that nothing writes to, `file:<path>?immutable=1` keeps SQLite from creating temporary files next to it. `--verify-gpu-stars dr4` and `--bench-3d-window dr4` work like for DR3, and `--bench-populate dr4` measures how fast a server fills an empty cache.

## Where Gaia's data ends

A `?` stands for data that is not downloaded yet. A faint `×` stands for stars that could be visible from the camera and are not in the map because Gaia cannot measure their distance, so there is nothing to download. The code is in [src/data_end.rs](src/data_end.rs), and `× where Gaia's data ends` in the panel turns it off (`end=0` in `--view`).

A place gets a mark if a star there can look brighter from the camera than the magnitude limit, and yet be too faint as seen from the Sun. The limit there follows from the median parallax error by `G`, measured in the DR3 boxes and in DR4: a parallax has to be known to better than 20%. At 2,000 pc that is about `G` 17.5 for DR3 and 18.3 for DR4. `+ Spectrum` reaches `G` 19.9 anywhere, and `+ Guesses` 20.7. The strength of a mark follows from a rough estimate of how many stars are missing, using the density of stars near the Sun and a simple disk for the Milky Way. Dust and clusters are not considered, so the marks are a hint and not a measurement.

## Retired layouts

Two older caches of DR3 were removed on 2026-12-27, together with their `--verify-hpx-*` commands: cubes of 40 pc (`Legacy 40pc`) and an octree of cubes by brightness (`Tiered Cart`). Both left out stars fainter than `G` 15.2. Views copied from them (`cache=legacy`, `cache=tiered`) open with DR3. The app no longer reads their files in `data/gaia3d/`, and it does not delete them: `cells/`, `tiered_cells/`, `hpx/`, `hpx_tiered/`, `local_65pc.bin` and `cone_*.bin`.
