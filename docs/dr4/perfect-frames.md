# Perfect frames

They show whether the web version and the desktop app draw the right light. A perfect frame has the light of **every single star** of the chunk files in a view, 1.86 billion in all, each at its own place. The app only has dots and [haze](haze.md). Together, they have to be the same light.

This was made after a wrong blue blob as large as half of the screen got through all earlier tests. Those compared the haze with an older version of itself, without color, in a few places, and as one average for each view.

## How to run it

Compute the frames once, and again after the star files or the list of views change. That takes under two minutes and 130 MB for 12 views:

```powershell
dr4-store perfect-frames --chunks D:/dr4-cache/r2/gaia-dr4 --views prototypes/dr4-store/perfect-frames.json --hipparcos web/hipparcos.json --out D:/dr4-cache/perfect-frames-current
```

Then compare the page with them, after every change of the haze or the dots. It takes one to two minutes, and needs Chrome and Node 24:

```powershell
cargo xtask web
node tools/compare-frames.mjs target/web D:/dr4-cache/r2/gaia-dr4 D:/dr4-cache/perfect-frames-current
```

- `--set "nlim=4&haze=2"` tries other settings. `nlim` (`Faintest Star`, the same at every exposure) has to be a multiple of 0.5.
- `--views earth,pleiades` picks views.
- `--out <folder>` writes pictures: the haze of the page, the perfect one, and four times the difference.

For another version of the star files, first write its own list of added stars with `roman-star-map --export-hipparcos <folder> <file>`, and use that as `--hipparcos`.

To add a view, copy its link into [perfect-frames.json](../../prototypes/dr4-store/perfect-frames.json) and compute the frames again. A name that ends in `-nodust` belongs to a view without dust. Views that were wrong once should stay in the list.

### The desktop app

With the program of the desktop app instead of the page, the same script tests that. It takes half a minute and needs no Chrome:

```powershell
cargo build --release
node tools/compare-frames.mjs target/release/roman-star-map.exe D:/dr4-cache/r2/gaia-dr4 D:/dr4-cache/perfect-frames-current
```

It uses `--haze-light` of the app, which opens no window and goes to all views one after the other. So this also tests what is loaded and replaced on the way. The catalog of Hipparcos has to be in the data folder, where the app puts it when it starts (`--data` for another one).

The haze is added to the dots after that. `--verify-gpu-stars dr4` compares its pictures with those of the CPU, four of them with haze.

## How it compares

- **Split by brightness.** The frames keep the light of stars apart by how bright they appear, in steps of half a magnitude. All that is brighter than `Faintest Star` has to be in the dots, and the rest in the haze. So one file is enough for all settings, and light that is counted twice shows.
- **Spot by spot, in color.** Both are blurred, because the haze is smooth on purpose and single faint stars are not. Then they are turned into about what a screen shows, in levels of 0 to 255.
- **Coarse errors count more.** This is done for blurs by 8, 32 and 128 points, and the score counts the mean errors 1, 4 and 16 times. The grain of single stars shrinks about as fast as the blur grows. Wrong light does not, so it decides the score.
- **A view is bad** if the score is above 6, if a spot blurred by 32 points is off by more than 12 levels in red, green or blue (3 levels for 128 points), if the haze or the dots have 3% more or less light than they should, or if the view does not finish loading.

With `--set "fade=1"`, stars are partly in both, so it only tests the sum of dots and haze.

It does not test the tone curve, the spill of light and the glow of stars, which come after this. It turns the glow off.

## Results

2026-12-28, quality 4 and `Faintest Star` at 8, in 14 views:

| [How dots are left out of the haze](haze.md#how-stars-and-blobs-share-the-light) | Bad views | Worst score | Light of the haze |
|---|---:|---:|---:|
| Same share of light taken from all blobs of a chunk | 4 of the first 12 | not measured | 99.8 to 108.3% |
| Estimate for each blob | 1 | 6.9 | 98.7 to 100.2% |
| Blobs of exactly the other stars | 0 | 2.9 | 99.7 to 100.1% |

**With `Faintest Star` at 2, views without dust are always bad.** Stars just below that limit are bright, and the haze spreads their light on purpose.

## Perfect views to look at

The desktop app can save any view with the light of every star. `Perfect View` in the bar below the map does it for the current one, and the command line for all test views:

```powershell
roman-star-map --dr4-source D:/dr4-cache/r2/gaia-dr4 --perfect-view "<text of Copy View, or a link>" view.jpg
roman-star-map --dr4-source D:/dr4-cache/r2/gaia-dr4 --perfect-views prototypes/dr4-store/perfect-frames.json D:/dr4-cache/perfect-views --against D:/dr4-cache/perfect-frames-current
```

It takes 5 seconds for two views with 45 million stars each, and 1.5 minutes for seven with up to 400 million. The first time, the button offers to download all stars ([all_stars.rs](../../src/all_stars.rs)). These are the files that are needed to draw, 18.5 GB, without the 14.7 GB of IDs and parallax errors. The download can be paused, goes on after a restart, and checks every chunk. The command line uses these stars too if `--dr4-source` is no folder. The map reads its stars from there too, and only downloads their IDs and parallax errors. For views without dust, it still downloads all it shows, because it uses the other set for them.

For perfect views, the set with dust is enough: without dust, it gives the same stars, at places that differ by the rounding of their positions.

Each view becomes two files:

- **`.exr` has the light itself**, as linear 32-bit floats from before exposure and tone. It is added up in 64 bits. Each pixel has the sum of the light of the stars whose centers are in it, and 1 is a star of apparent magnitude 2.5. The file says so itself, together with the view and the checksum of the stars.
- **`.jpg` shows it like the map**, with exposure, glow, spill and tone. Do not compare the page with these: the tone curve makes grainy light darker than smooth light with the same sum.

`--against` checks that the pixels add up to the test frames, which another program made. They differ by less than 1 in 10 million of the brightest cell.
