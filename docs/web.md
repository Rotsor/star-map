# The web version

The 3D star map as a web page, at <https://starmapexplorer.com/>. It is this app compiled to WebAssembly. It shows Gaia DR4 only, and draws with WebGPU. There is no 2D map, no DR3 and no ESA login. The panels and their settings come from the same code as in the desktop app ([gaia3d_ui.rs](../src/gaia3d_ui.rs)).

## Build it

Once: `rustup target add wasm32-unknown-unknown`. Then:

```bash
# Start files, from the packed files that the web server has. Only needed again if those change
cargo run --release -- --export-web <folder with packed files> data/web
# The page, in target/web
cargo xtask web
```

`cargo xtask web --dev` compiles faster, for tests.

## Put it on a web server

The server needs:

- the contents of `target/web`,
- the packed DR4 files in `/gaia-dr4/` **on the same host**, with support for HTTP ranges,
- HTTPS. Browsers offer WebGPU and their cache only to encrypted pages, and to `localhost`.

It needs no other settings: the program is already compressed, and folder names change with their contents. Copy `index.html` last, so that nobody gets a page whose files are not there yet:

```bash
rsync -rt --exclude index.html target/web/ <server>:/var/www/starmap/
rsync -t target/web/index.html <server>:/var/www/starmap/
```

On starmapexplorer.com, `/var/www/starmap/gaia-dr4` is a link to the folder with the packed files. Old `program-*` and `stars-*` folders can go once nobody has the old page open.

**If the packed files are replaced**, export the start files again and put up a new page. Until then the page shows only the stars in its start files, with a message that the server has other star files. It compares the checksum in `manifest.json` before it keeps anything.

## How it works

1. **Start files.** The index of the packed files is 19 MB, too much to begin with. `cubes.bin` has what the page needs of it in 1.6 MB. `stars0.bin` (1.2 MB) has all stars up to G 8.6 as seen from the Sun, enough for the view from Earth that the page opens with. `stars1.bin` and `stars2.bin` go on to G 9.6 and 11.6, for longer exposures. `details.bin` is loaded when the page first needs star IDs or parallax errors.
2. **Blocks.** For other views, the page picks the same cubes as the desktop app and reads their blocks from `render.bin` as HTTP ranges. Web workers download and unpack them. The browser keeps them (up to 25,000 parts, about 2 GB), so a place seen before needs no download.
3. **Drawing.** Stars stay in video memory, 16 bytes each, up to 24 million. For each frame, one compute shader drops groups of 256 stars that are too faint or outside the view, and a second one looks at each star that is left. The processor never touches single stars. A still view is not drawn again.

A star can be in a start file and in a cube. The shader then hides the one in the cube. [A better format](dr4/compact-chunks.md) would make the start files unnecessary.

The shaders repeat calculations of the desktop app: [draw.wgsl](../src/web/draw.wgsl) those of [night_sky.rs](../src/night_sky.rs), and [stars.wgsl](../src/web/stars.wgsl) the brightness of stars. **Changes there have to be made in both places.**

## Measured (2026-12-27)

Chrome on an RTX 4070 Ti SUPER, from starmapexplorer.com with an empty cache:

| View | Until complete | Downloaded |
|---|---:|---:|
| First view: night sky at +2 EV | 1.6 s | 4.5 MB |
| Night sky at +6 EV, 330,000 stars | 0.6 s more | 20 MB |
| Night sky at +7 EV, 700,000 stars | 3.9 s more | 168 MB |
| Night sky at +8 EV, 1.5 million stars | 0.8 s more | 37 MB |
| Solar neighborhood, 390,000 stars | 1.7 s more | 64 MB |

The connection decides how long blocks take. For the solar neighborhood, 21 loads with an empty cache took 1.4 to 7.4 s, half of them under 3 s. From a server on the same computer it is always 1.2 s.

Flying at 1920 × 1080 without vsync:

| View | Stars drawn | Frames per second |
|---|---:|---:|
| Night sky at +6 EV | 363,000 | 478 |
| Solar neighborhood to magnitude 11 | 430,000 | 484 |
| Solar neighborhood to magnitude 13 | 2.7 million | 321 |

Pictures were compared with the desktop app's drawing on the processor, in eight views. In the night sky, at most 0.004% of pixels differ by more than 8 of 255 steps. In Data Viz it is up to 0.25%.

## Test it

Add `?stats` to the address. The page then writes its state as JSON to `window.starMapStats`: stars drawn and loaded, missing blocks, frames and errors.
