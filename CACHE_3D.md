# The 3D star cache

How Gaia stars are stored for the 3D map: what a box is, which stars it holds, and how the app picks boxes for a view. This describes the default backend, `CacheBackend3D::DirectHpx`, as of 2026-12-26. [HANDOFF_DEEP_CACHE.md](HANDOFF_DEEP_CACHE.md) has the measurements and the reasons behind this layout.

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
- **Video memory:** 24 bytes per star, uploaded once ([src/star_vram.rs](src/star_vram.rs)).

## Gaia DR4, side by side

`CacheBackend3D::Dr4Store` (`Gaia DR4` in the panel, `cache=dr4` in `--view`) draws a local store of Gaia DR4 instead, to compare it with DR3. DR3 stays the default until DR4 has proven itself. The two share no data, and this mode downloads nothing.

**The store** is `data/dr4/stars.db`, a SQLite database that the separate program `dr4-store` fills from ESA's bulk files. The app only reads it, also while it is being filled. Each star is in one *cell*: a tier of absolute magnitude (11 tiers, 1.5 mag each) and a cube of that tier's size (2,560 pc for the brightest, 80 pc from tier 5 on). Keys are the tier followed by the Morton code of the cube, so any cube of an octree is one range of keys. A star takes 12 bytes to draw and 12 more for its ID, parallax error and `G`. A newer variant of the store has 14 bytes to draw, with two about dust. The app reads both, but does not use the dust yet. It cannot read the packed files that `dr4-store` can make for a server.

**The index.** Most of the millions of cells hold only a few stars, too few to check and draw one by one. So the app reads the whole store once and writes `data/gaia3d/dr4_index.bin`: an octree per tier, whose leaves are the largest cubes with at most 16,000 stars, each with its brightest star. A leaf is loaded and drawn like a DR3 box. Where only few stars of the chosen kinds are inside, a larger cube is loaded instead, and a single cell with more than 8,000 stars is divided in memory. The index is made again when files were added to the store, which takes about 45 s for the complete store. Code: [src/dr4_store.rs](src/dr4_store.rs).

**Which stars.** The store has all stars for which any distance can be given, and marks where it comes from. The panel offers three choices:

| Choice | Adds stars whose distance comes from |
|---|---|
| `Parallax` | a parallax with `parallax_over_error ≥ 5`, the same rule as for DR3 |
| `+ Spectrum` (default) | Gaia's own estimate from spectrum and brightness, `distance_gspphot` |
| `+ Guesses` | an uncertain parallax. These are stand-ins, not good enough for science. |

The complete store has 257 million, 1,011 million and 1,856 million stars for these choices. `Parallax` is the fair comparison with DR3. `+ Guesses` adds less than 1% to the stars drawn in the views of the benchmark, but the view of M7 took 10 s to load instead of 2.4 s. Stars without a good parallax get no error bar, the line for a star says where its distance comes from, and any limit on the parallax error hides them.

**Differences from the DR3 mode:** the stars brighter than `G` 8.2 come from the store as well, so `allsky_g82.bin` is not drawn. Hipparcos stars are added where DR4 has none. Parts of the sky that are not imported yet are empty, without `?`. The panel says how much is imported.

`--check-dr4` makes the index and compares 2,000 random leaves with it. `--verify-gpu-stars dr4` and `--bench-3d-window dr4` work like for DR3. `--dr4-store <file>` uses a store in another place.

## Where Gaia's data ends

A `?` stands for data that is not downloaded yet. A faint `×` stands for stars that could be visible from the camera and are not in the map because Gaia cannot measure their distance, so there is nothing to download. The code is in [src/data_end.rs](src/data_end.rs), and `× where Gaia's data ends` in the panel turns it off (`end=0` in `--view`).

A place gets a mark if a star there can look brighter from the camera than the magnitude limit, and yet be too faint as seen from the Sun. The limit there follows from the median parallax error by `G`, measured in the DR3 boxes and the DR4 store: a parallax has to be known to better than 20%. At 2,000 pc that is about `G` 17.5 for DR3 and 18.3 for DR4. `+ Spectrum` reaches `G` 19.9 anywhere, and `+ Guesses` 20.7. The strength of a mark follows from a rough estimate of how many stars are missing, using the density of stars near the Sun and a simple disk for the Milky Way. Dust and clusters are not considered, so the marks are a hint and not a measurement. The older layouts get no marks, because they leave out faint stars themselves.

## Older layouts

The backends `TieredMg` and `Legacy40pc`, and the `--verify-hpx-*` commands, use `hpx_tiered/` and other folders with the old limit `G < 15.2`. Within 67 pc they use `local_65pc.bin` (`G < 12.5`). Their `?` marks stop at the same limits, so far from the Sun they do not say what is missing. The default backend reads none of these files, and it does not delete them.
