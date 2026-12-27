# Proposal: chunks that need no special cases

**Status (2026-12-27): built, with changes.** [chunks.md](chunks.md) describes the result and what is different. This page stays as it was proposed. Its numbers come from a simulation with all 1.86 billion stars of the packed files.

## Why the web version needed extra files

It could not use the packed files as they are, for three reasons:

| Extra | Why |
|---|---|
| `stars0.bin` to `stars2.bin`, copies of the stars that are bright as seen from Earth | The night sky at +2 EV shows 15,000 stars, but they are spread over 1,548 blocks: 121 MB of `render.bin`, and 107 MB more of `detail.bin` in the desktop app |
| `cubes.bin`, a smaller index | `index.bin` and `octree.bin` are 19 MB, before the first star |
| A cache of its own in the browser | Browsers and proxies keep whole files well, but not parts of a 20 GB file |

The copies cause most of the special code: shaders hide stars that are there twice, the page weighs start files against cubes, and every new version of the packed files needs a new export.

## What is wrong with the format

The desktop app has the same problem, but it is easier to miss with a disk cache.

1. **Stars in a cell are sorted by brightness.** A cell with 200,000 stars is 25 blocks, and each of them has stars from everywhere in the cell. Near the Sun, cells are up to 2,560 pc wide, so a view that reaches 500 pc still loads all of it.
2. **The Sun is on a corner of eight cells** in every tier, so views from there touch the most cells possible.
3. **Rough guesses are mixed in.** The M7 view loads 16.5 million stars, of which 5.7 million have the chosen kind of distance.

## The proposal

1. **Compact chunks.** One tree for each tier and each kind of distance. A cube is cut in half until a part has at most 4,096 stars. Such a part is a chunk, and the only unit there is: it is stored, downloaded, kept, loaded and drawn as a whole.
2. **Move the grid**, so that the Sun is a third of the way across. Then it is not on a border at any level.
3. **One address per chunk**, with the version in it: `/gaia-dr4/<version>/render/<chunk>`. Its content never changes, so browsers, proxies and the desktop app can all keep it by its address. `detail` chunks are only loaded when IDs or parallax errors are needed.
4. **An index in pages.** A small first page says which other pages cover which cubes. A client reads only those that its view touches.

`render` data that a view needs, for `+ Spectrum` at 1440 × 900:

| View | Stars visible | Today | Today, web version | Proposed | Chunks |
|---|---:|---:|---:|---:|---:|
| From Earth, +2 EV (first view) | 15,000 | 121 MB | 1.2 MB | **5.7 MB** | 189 |
| From Earth, +3 EV | 34,000 | 123 MB | 3.2 MB | **8 MB** | 266 |
| From Earth, +6 EV | 375,000 | 149 MB | 21 MB | **30 MB** | 1,019 |
| From Earth, +8 EV | 1.7 million | 217 MB | about 200 MB | **85 MB** | 2,836 |
| Solar neighborhood | 377,000 | 62 MB | 62 MB | **31 MB** | 1,065 |
| M7 close-up | 315,000 | 166 MB | 166 MB | **29 MB** | 997 |
| 2,000 pc away | 197,000 | 51 MB | 51 MB | **25 MB** | 896 |
| Overview from 3,000 pc | 114,000 | 37 MB | 37 MB | **21 MB** | 756 |
| Neighborhood to magnitude 13.5 | 3.5 million | 214 MB | 214 MB | **133 MB** | 4,558 |

The desktop app loads `detail.bin` on top of "Today", 70 to 90% more.

Moving the grid matters most for the first view: without it, chunks of 8,192 stars need 12.9 MB instead of 8.1 MB. Chunks of 4,096 stars need 10 to 30% less data than those of 8,192, for 1.4 to 1.8 times as many requests.

## Does one address per chunk work?

Yes. 720 blocks (61 MB) from the real server, in Chrome, average of four runs:

| | First time | Again |
|---|---:|---:|
| Range requests for 16 blocks, with a cache of our own (today) | 2.7 s | 0.35 s |
| One address per block, kept by the browser | 3.1 s | 0.6 s |

## What could go

- the start files, `--export-web`, and everything about them in the page and its shaders
- the cache and the version check in `web/worker.js`
- `octree.bin` and `--index-dr4`, because the chunks are the leaves of the octree
- the translation between cubes and blocks, in both versions of the app

## What it costs

- **The first view gets larger**, 5.7 MB instead of 1.2 MB, plus pages of the index. The brightest chunks can come first, so the picture fills in gradually. If that is too slow, the start files could stay as an optimization, but nothing would depend on them.
- **About 1.3 million small files** (673,000 chunks, `render` and `detail`) instead of two large ones. Rounding up to disk blocks takes about 3 GB. They are best uploaded as an archive.
- **All files have to be packed and uploaded again**, about 35 GB. The server's volume has 18 GB free, so both sets only fit if it gets larger. Otherwise the old files have to go first, and older versions of the app stop loading.

## Not known yet

- The simulation assumes 10.8 bytes per star, as today. Smaller chunks compress a little worse, positions in smaller cubes a little better.
- The size of the index pages is an estimate: at the 7 bytes per entry of `cubes.bin`, the whole index is 4.7 MB.
- How much Firefox, Safari and phones keep for one site.

## Steps

1. `dr4-store` writes chunks and the index next to today's files. `--check-dr4 --against` compares both star by star.
2. Both versions of the app read them with the same code. The desktop app keeps chunks on disk by their address.
3. The server gets the new files, and the clients move. Then the special cases go.
