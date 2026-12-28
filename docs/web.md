# The web version

The 3D star map as a web page, at <https://starmapexplorer.com/>. It is this app compiled to WebAssembly. It shows Gaia DR4 only, and draws with WebGPU. There is no 2D map, no DR3 and no ESA login. The panels and their settings come from the same code as in the desktop app ([gaia3d_ui.rs](../src/gaia3d_ui.rs)).

## Build it

Once: `rustup target add wasm32-unknown-unknown`. Then:

```bash
# The page, in target/web
cargo xtask web
```

`cargo xtask web --dev` compiles faster, for tests.

[web/hipparcos.json](../web/hipparcos.json) has the 67 bright stars that Gaia lacks. If the DR4 files get other stars, make it again: `cargo run --release -- --export-hipparcos <folder with DR4 files> web/hipparcos.json`.

## Put it on a web server

The server needs:

- the contents of `target/web`,
- the [files of DR4](dr4/chunks.md) in the folder `gaia-dr4` next to `index.html`, with support for HTTP ranges. `dr4-store chunks` makes all of them in this arrangement: the stars and their [haze](dr4/haze.md), and in `without-dust` the same for views without dust. The page works without the haze and without `without-dust`,
- HTTPS. Browsers offer WebGPU and their cache only to encrypted pages, and to `localhost`.

It needs no other settings: the program is already compressed, and folder names change with their contents. Copy `index.html` last, so that nobody gets a page whose files are not there yet:

```bash
rsync -rt --exclude index.html target/web/ <server>:/var/www/starmap/
rsync -t target/web/index.html <server>:/var/www/starmap/
```

On starmapexplorer.com, `/var/www/starmap/gaia-dr4` is a link to `/mnt/HC_Volume_108019634/gaia-dr4`, which has links to both sets of files on the same volume. The haze files lie next to the stars there, and `gaia-dr4` has links to `haze.json` and the folder `haze-<id>` too. For other haze files, first add their folder and a link to it, then replace `haze.json`. `haze.bin` in both folders is from an older version and not used. The page before the haze is kept in `/root/starmap-before-haze`. A copy of the page for tests is in `/var/www/starmap/test-haze`. The page before the chunk files and its link are kept in `/root/starmap-before-chunks`. Old `program-*` folders can go once nobody has the old page open.

**This version of the page cannot read the older packed files**, which starmapexplorer.com still has (2026-12-27). Put the chunk files there first. New chunk files need no new page, because the page reads their checksum from `manifest.json` and keeps nothing across versions.

## How it works

1. **Index.** The page reads `root.bin` (0.3 MB), which lists the pages of the index, and then only those pages that the view touches: 48 of 3,197 for the night sky from Earth at +2 EV.
2. **Chunks.** It picks the same chunks as the desktop app, with the same code, and reads them from `render.bin` as HTTP ranges, the brightest first. Web workers download and unpack them. A job of a worker goes on with chunks from other places in the file until it has 24, because waiting for one request after the other takes longer than the downloads. The browser keeps them, so a place seen before needs no download. `detail.bin` is only read when star IDs or parallax errors are needed.
3. **Drawing.** Stars stay in video memory, 16 bytes each, up to 24 million. For each frame, one compute shader drops groups of 256 stars that are too faint or outside the view, and a second one looks at each star that is left. The processor never touches single stars. A still view is not drawn again.

**Hotkeys** go by the label of a key where it is a Latin letter, and else by its place, so they work with a Cyrillic layout too ([keys.rs](../src/web/keys.rs)). The keys to fly with always go by their places. In the desktop app, egui does the first part itself.

The shaders repeat calculations of the desktop app: [draw.wgsl](../src/web/draw.wgsl) those of [night_sky.rs](../src/night_sky.rs), and [stars.wgsl](../src/web/stars.wgsl) the brightness of stars. **Changes there have to be made in both places.** [tone.md](tone.md) has the rules for tone mapping and spill.

## Measured (2026-12-27)

Chunk files on starmapexplorer.com with an empty cache, one view after the other, measured once in the browser of the Claude app at 1440 × 900. The numbers for the older page with start files are from Chrome:

| View | Older page | Chunk files (`seen`) |
|---|---:|---:|
| First view: night sky at +2 EV | 1.6 s, 4.5 MB | about 2 s, 5.2 MB |
| Night sky at +6 EV | 0.6 s, 20 MB more | 1.9 s, 19 MB more |
| Night sky at +8 EV | 4.7 s, 205 MB more | 2.9 s, 35 MB more |
| Solar neighborhood | 1.7 s, 64 MB more | 1.5 s, 15 MB more |
| The same without dust | | 5.5 s, 78 MB more |
| Back to the view with dust | | 0.1 s, nothing |
| Night sky at +6 EV without dust | | 7.4 s, 99 MB more |

At +8 EV without dust, more stars are visible than the 24 million that fit in video memory. The faintest ones are missing then, and the panel says so.

The following was measured with start files and packed files. Drawing works the same way now, but it was not measured again.

Chrome on an RTX 4070 Ti SUPER, flying at 1920 × 1080 without vsync:

| View | Stars drawn | Frames per second |
|---|---:|---:|
| Night sky at +6 EV | 363,000 | 478 |
| Solar neighborhood to magnitude 11 | 430,000 | 484 |
| Solar neighborhood to magnitude 13 | 2.7 million | 321 |

Pictures were compared with the desktop app's drawing on the processor, in eight views. In the night sky, at most 0.004% of pixels differ by more than 8 of 255 steps. In Data Viz it is up to 0.25%.

## Test it

Add `?stats` to the address. The page then writes its state as JSON to `window.starMapStats`: stars drawn and loaded, missing chunks, frames and errors.
