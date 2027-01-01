# The web version

The 3D star map as a web page, at <https://starmapexplorer.com/>. It is this app compiled to WebAssembly. It shows Gaia DR4 only, and draws with WebGPU. There is no DR3 and no ESA login. Its [2D sky](sky-2d.md) is another one than that of the desktop app. The panels and their settings come from the same code as in the desktop app ([gaia3d_ui.rs](../src/gaia3d_ui.rs)).

## Build it

Once: `rustup target add wasm32-unknown-unknown`. Then:

```bash
# The page, in target/web
cargo xtask web
```

`cargo xtask web --dev` compiles faster, for tests.

The page and the desktop app contain the same [list of bright stars](../science/README.md).

[star-names.md](star-names.md) does the same for `web/star-names.bin` and `web/star-numbers.bin`, the names of stars.

## Put it on a web server

The server needs:

- the contents of `target/web`,
- the [files of DR4](dr4/chunks.md) in the folder `gaia-dr4` next to `index.html`, with support for HTTP ranges. `dr4-store chunks` makes all of them in this arrangement: in `dust` the stars and their [haze](dr4/haze.md), and in `nodust` the same for views without dust. The page works without the haze and without `nodust`. On starmapexplorer.com only, the page gets them from [Cloudflare R2](#cloudflare-r2) instead,
- HTTPS. Browsers offer WebGPU and their cache only to encrypted pages, and to `localhost`.

The program is already compressed, and folder names change with their contents. So browsers can keep everything in `program-*` and `names-*` forever, and only have to ask about the page itself. Without these headers, they may show an old page for hours after an update. In Caddy, as on starmapexplorer.com since 2026-12-30:

```
@page path */ *.html
header @page Cache-Control no-cache

# Only files that exist, so that nobody keeps an error.
@versioned {
	path_regexp /(program|names)-[0-9a-f]{16}/[^/]+$
	file
}
header @versioned Cache-Control "public, max-age=31536000, immutable"
```

Copy `index.html` last, so that nobody gets a page whose files are not there yet:

```bash
rsync -rt --exclude index.html target/web/ <server>:/var/www/starmap/
rsync -t target/web/index.html <server>:/var/www/starmap/
```

The star files on the server itself are only read by older versions of the page and of the desktop app. `/var/www/starmap/gaia-dr4` is a link to `/mnt/HC_Volume_108019634/gaia-dr4`, which has links to both sets of files on the same volume. The haze files lie next to the stars there, and `gaia-dr4` has links to `haze.json` and the folder `haze-<id>` too. For other haze files, first add their folder and a link to it, then replace `haze.json`. `haze.bin` in both folders is from an older version and not used. The page before the haze is kept in `/root/starmap-before-haze`, and `index.html` from before the exact blobs in `/root/index-before-blob-fix.html`. A copy of the page for tests is in `/var/www/starmap/test-haze`. The page before the chunk files and its link are kept in `/root/starmap-before-chunks`. Old `program-*` folders can go once nobody has the old page open.

These are older files with other names (`dr4-chunks-2`), which the page can read as well. [chunks.md](dr4/chunks.md#the-files) has the difference. The server has no room for the new ones next to them. **The page cannot read the even older packed files.** New star files need no new page, because the page looks at `manifest.json` each time.

### Cloudflare R2

Since 2026-12-28, the live page and the desktop app read the stars from R2, Cloudflare's storage, at `https://stars.starmapexplorer.com/gaia-dr4/`. The page with the old address is kept in `/root/starmap-before-r2`. `dr4-store chunks` makes a folder that can be uploaded as it is, here as `gaia-dr4`. First everything but the two kinds of small files that name the others, then these:

```powershell
rclone copy <folder> r2:star-map/gaia-dr4 --exclude "*.json" --transfers 4 --s3-chunk-size 32M --header-upload "Cache-Control: public, max-age=31536000, immutable" --progress
rclone copy <folder> r2:star-map/gaia-dr4 --include "*.json" --header-upload "Cache-Control: no-cache"
```

**Versions with other distances** lie in `gaia-dr4/releases/<name>`, each with its own `dust` and `nodust`. [catalog.json](../web/catalog.json) lists them, and is next to `dust` on the server. `with-members` is the default since 2026-12-31. The page has that name in it (`DEFAULT` in [dr4_catalog.rs](../src/dr4_catalog.rs) and `version` in [index.html](../web/index.html)), so that it need not wait for the list, and the desktop app takes `default` from the list. `current` stays in the main folder, where older apps look for stars, and where the page looks if a server has no other version. Both apps show the list under *Star Data & Downloads*, and `cat=<name>` in a link chooses one. [DISTANCES.md](../science/DISTANCES.md) explains the differences. To add one, upload its folder as above, give it a name in [dr4_catalog.rs](../src/dr4_catalog.rs), and upload the list last:

```powershell
rclone copy web r2:star-map/gaia-dr4 --include "/catalog.json" --header-upload "Cache-Control: no-cache"
```

`before-corrections` has the files that were in the main folder until 2026-12-31. They have no `haze-all.json`, so unreliable stars get the usual haze there.

The names of stars are in a folder of their own, `names-<checksum>` in `target/web`. It only changes when [the names](star-names.md) do. Upload it before a page that needs it:

```powershell
rclone copy target/web r2:star-map/gaia-dr4 --include "/names-*/*.bin" --header-upload "Cache-Control: public, max-age=31536000, immutable" --progress
```

Without it, the page takes its own copy.

The images of the Roman telescope for the 2D sky are in `photos`, see [sky-2d.md](sky-2d.md#the-images-of-roman).

1. **An address of its own** for the bucket (Settings → Custom Domains). The address `r2.dev` is for tests only and has no cache.
2. **A cache rule** for this address (Caching → Cache Rules) and all files that end in `.bin`: eligible for cache, and [Origin Range Requests](https://developers.cloudflare.com/cache/reference/range-requests/) on. Without the latter, the first visitor of a place waits until Cloudflare has all 256 MB of a file.

   **The `.json` files must not be cached**, so the rule is only for `*.bin`. Until 2026-12-31 it was for all files, and Cloudflare still gave out the `.json` files of 2026-12-28 after an update, although the new ones say `no-cache`. After an update, their `cf-cache-status` should be `DYNAMIC`. If it is `HIT`, correct the rule and purge their addresses (Caching → Configuration → Custom Purge). The page also asks for them with `?t=` and a number that changes every five minutes, but the desktop app does not.
3. **Permission for the page** to read from another address (Settings → CORS Policy):

   ```json
   [{"AllowedOrigins": ["*"], "AllowedMethods": ["GET", "HEAD"], "AllowedHeaders": ["Range"], "MaxAgeSeconds": 86400}]
   ```

   Any page may read them, because they are public anyway. Cloudflare keeps a separate copy for each `Origin`, with the permission it had when it was stored. So after a change of this policy, purge its cache (Caching → Configuration), or pages that were refused before can still be refused.

4. **The address in the code:** `STARS` in [index.html](../web/index.html) for the page, which uses R2 only on starmapexplorer.com, and `DEFAULT_SERVER` in [dr4_source.rs](../src/dr4_source.rs) for the desktop app.

**Loading times** stayed about the same where Cloudflare has copies near the visitor. Medians of three runs each on 2026-12-28, in Chrome at 1440 × 900 with an empty browser cache:

| View | First stars, R2 / server | Complete, R2 / server |
|---|---:|---:|
| First view | 1.9 / 2.1 s | 5.4 / 5.7 s |
| Pleiades at +6.5 EV | 2.1 / 2.1 s | 5.9 / 6.1 s |
| New place at +5 EV | 1.8 / 2.2 s | 4.9 / 5.7 s |
| New place at +5 EV without dust | 2.1 / 2.2 s | 7.6 / 7.9 s |

Cloudflare had copies of almost all of these pieces near the visitor already. One of 64 KB that it has takes 15 ms, one that it first has to get from R2 168 ms, and one from the server 42 ms. With no copies at all, the first stars came about as fast as from the server, but complete views took 0.7 to 1.0 s longer (6.2 to 7.7 s instead of 5.4 to 6.6 s, means of two runs each).

The desktop app filled an empty cache about equally fast from both: 1.0 to 4.3 s for each of the three views of `--bench-populate`.

## How it works

1. **Index.** The page reads `root.bin` (0.3 MB), which lists the pages of the index, and then only those pages that the view touches: 48 of 3,197 for the night sky from Earth at +2 EV.
2. **Chunks.** It picks the same chunks as the desktop app, with the same code, and reads them from the render files as HTTP ranges, the brightest first. Web workers download and unpack them. A job of a worker goes on with chunks from other places in the file until it has 24, because waiting for one request after the other takes longer than the downloads. The browser keeps them, so a place seen before needs no download. The detail files are only read when star IDs or parallax errors are needed.
3. **Drawing.** Stars stay in video memory, 20 bytes each, up to 24 million. For each frame, one compute shader drops groups of 256 stars that are too faint or outside the view, and a second one looks at each star that is left. The processor never touches single stars. A still view is not drawn again.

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

## The tour

`▶ Film Tour` at the bottom, or `#tour` in the address, plays a flight of three minutes through the map. `#tour=60` starts it after 60 seconds, and `#tour=orion` at a chapter. Any movement of the camera pauses it. The settings from before come back at the end, except those that were changed meanwhile. The code is [tour.rs](../src/web/tour.rs).

The same flight as a video in 4K comes from `node tools/film/film-4k.mjs`, which needs Chrome, FFmpeg, `target/web` and the star files. It opens the page with `?film`, where a script decides about each frame. [scenes.mjs](../tools/film/scenes.mjs) has the flight a second time, and a test compares a few moments, so **change both**. [bench.py](../tools/compression-bench/bench.py) measures how much of the stars YouTube's compression leaves.

## Languages

The page takes the first of these that it knows: `?lang=ru` in the address, the last choice, the languages of the browser. The texts are in [src/i18n](../src/i18n), with English as the key. Names of stars and places are in [names.tsv](star-names.md#other-languages). The fonts have only the Chinese characters that the texts use. A test finds missing ones.

## Test it

Add `?stats` to the address. The page then writes its state as JSON to `window.starMapStats`: stars drawn and loaded, missing chunks, frames and errors.
