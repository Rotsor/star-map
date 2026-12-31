# Proposal: the haze of the Milky Way

**Status (2026-12-28):** built in the web version and in the desktop app, with a `Haze Quality` slider, see [What is built](#what-is-built). It works with and without dust. It needs `haze.json` and the folder that it names next to each of the two sets of chunk files. The public page has the haze since 2026-12-28. [How the desktop app draws it](#in-the-desktop-app).

[Does it work everywhere?](#does-it-work-everywhere) and [Does it stay calm while flying?](#does-it-stay-calm-while-flying) are about an earlier simulation, which had smaller trees.

It builds on the [chunk files](chunks.md).

## The problem

The Milky Way is easier to see in the real sky than on the map. The night sky opens at +2 EV and draws stars to about magnitude 8. The eye also sees the light of all fainter stars, as a haze. The map leaves that light out:

| Stars included, as seen from Earth | Share of the starlight, brightest part of the band | Share, over 40° from the band |
|---|---:|---:|
| to magnitude 8 (opening view) | 12% | about 50% |
| to magnitude 14.7 (end of the `Faintest Star` slider) | 60% | about 95% |

So the band should be about 7 times as bright as the sky far from it, but the map shows about 1.8 times. Drawing more stars is no way out: the opening view to magnitude 14.7 needs 21 million stars, and 40% of the light in the brightest part would still be missing.

**Goal:** a haze that looks right from everywhere and stays calm while flying. The view from Earth gets no special treatment.

## The idea

**Every star's light is shown exactly once: as a dot if the star is bright enough from the camera, otherwise as part of a soft blob in space.**

A chunk is up to 2,048 stars that are close together and similarly bright. For each view, the app already divides the chunks in two groups:

- **Needed chunks** may have a star above the limit. Their stars are loaded and drawn one by one. Their blobs only keep the light that is not in dots.
- **All other chunks** only have fainter stars, and are not loaded today. They get drawn as blobs, from a new file with the sums of their light. The blobs form [a tree](#a-tree-of-blobs), so each view gets large ones where that is enough and small ones where it matters.

A needed chunk that is not loaded yet is also drawn as blobs. So when flying fast, places fill with haze first and with stars a moment later, instead of being dark.

Nothing has to be matched by hand, because dots and haze use the same units of light.

![Three places, each as it is now, with the simulated haze, and with every star drawn](haze-simulation.jpg)

*+2 EV, with the tree at the suggested tolerance, simulated without halos and without the Hipparcos stars. The right column draws every star with a parallax or spectrum distance, which the app cannot do.*

## A tree of blobs

No single size of blob works. Large ones are blurry up close, and small ones are far too many from a distance. So blobs form a tree, and every frame picks its own mix of sizes.

- **There is one tree per magnitude band**, 14 in total. In a common tree, one bright star would stop a large region from being drawn as one blob.
- **Every node is a blob:** the total light, its center and its size, summed from the two halves below it. So choosing another level never changes the total light.
- **Chunks are nodes in the middle.** Above them, chunks are joined up to the whole Galaxy. Below them, they are cut until a part has about 4 stars.
- **Every node knows the brightest star below it**, and the box around it.

**What a frame draws:** going down from the top, a node is drawn as one blob if

1. no chunk in it is needed, so that no star has to be a dot, and
2. its blur does not matter: *its light as seen from the camera, times the square of its size on screen,* is below a tolerance.

Otherwise its two halves are looked at. So detail goes where there is much light in a large blob, wherever the camera is. The tolerance is the one setting for speed against sharpness: the `Haze Quality` slider.

**The finest blobs have about 4 stars.** Down to single stars, the file would need 2 billion nodes instead of 500 million. Close to the camera, even the smallest blobs can be blurry. They stay that way: stars that should be sharp are dots, and `Faintest Star` says which ones are ([why](#no-single-stars)).

## Does it work everywhere?

Compared with an earlier version of this proposal, which only had two levels: whole chunks and 1.1 million parts. The error is the difference from the true sum of the same stars in cells of about 1° (root mean square, relative to the average haze), at the limit of magnitude 8:

| Camera | Error, two levels | Error, **tree** | Blobs drawn, two levels | Blobs drawn, **tree** |
|---|---:|---:|---:|---:|
| Earth | 10% | **12%** | 591,000 | **236,000** |
| 360 pc away | 6% | **6%** | 468,000 | **223,000** |
| 1,000 pc towards the center | 7% | **6%** | 417,000 | **227,000** |
| 1,400 pc away in the disk | 6% | **6%** | 411,000 | **181,000** |
| 2,100 pc away in the disk | 5% | **4%** | 265,000 | **192,000** |
| 1,000 pc above the Sun | 5% | **4%** | 526,000 | **185,000** |
| 4,200 pc away, above the disk | 5% | **5%** | 915,000 | **104,000** |
| 10,000 pc away | 6% | **9%** | 801,000 | **49,000** |

The tolerance trades one for the other, with the same file:

| Tolerance | Error, all eight places | Blobs drawn | Pixels added per frame |
|---|---:|---:|---:|
| 0.001 | 3 to 8% | 207,000 to 801,000 | 6 to 26 million |
| 0.01 | 4 to 10% | 77,000 to 362,000 | 4 to 20 million |
| **0.03** (table above) | 4 to 12% | 49,000 to 236,000 | 2.5 to 12.5 million |
| 0.1 | 5 to 15% | 30,000 to 143,000 | 1.6 to 7.6 million |
| Two levels, for comparison | 4 to 10% | 265,000 to 915,000 | 17 to 30 million |

- **Large blobs are still the expensive ones**, because each covers many pixels. So they are drawn into smaller images, see [Drawing](#drawing). The pixel counts of the tree include that, those of the two levels do not. Without it, the tree would save 40 to 50% of the pixels in the two farthest views, and almost nothing in the others.
- Gaia knows distances less well than directions. From outside, that stretches everything into faint streaks that point at the Sun. The haze shows them just as the stars themselves do.

## Does it stay calm while flying?

Two short flights of five pictures each, at the limit of magnitude 8: through the disk in steps of 10 pc, and away from Earth in steps of 21 pc.

| Change of the error from one picture to the next | Disk | Leaving Earth |
|---|---:|---:|
| One blob per chunk | 13% | 17% |
| Two levels | 5% | 6% |
| **Tree** | **3.5%** | **5.5%** |
| Tree, worst single cell | 19% | 51% |

This includes the changes between levels of the tree. They are small because a blob and its halves have the same light and the same center. If they still show, size and center can slide from one level to the next, as in [Kerbl et al.](#what-others-have-done).

The other change is between blobs and stars. With two levels, if **all** chunks within half a magnitude of it switched at once, the picture would change by about 1%, and by 14% in the worst cell. In a real frame it is only a few of them.

So the plan is to start **without** any blending. Blending between blobs and stars over half a magnitude would load 15 to 55% more chunks. What does need a short fade, about 0.3 s, is a chunk that arrives late from the server, because its bright stars then appear as dots.

This was measured with still pictures. Only the app can show how it feels.

## What is built

![The opening view without haze and with three qualities](haze-test.jpg)

*Parts of screenshots of the web version, from Earth at +2 EV.*

**The slider** goes from 0 (off) to 5, and starts at 2. Each step allows blobs of half the size. Measured in a window of 1440 × 900 points on an RTX 4070 Ti SUPER:

| Quality | Blobs per frame | Graphics card, per frame | Download for the opening view | Video memory for the haze | Error, 32-point cells (2°) | Error, 8-point cells (0.5°) |
|---:|---:|---:|---:|---:|---:|---:|
| 1 | 127,000 | 0.5 ms | 34 MB | 134 MB | 10.2% | 20% |
| **2** | 257,000 | 0.7 ms | 49 MB | 268 MB | 7.0% | 17% |
| 3 | 505,000 | 1.4 ms | 72 MB | 540 MB | 4.5% | 14% |
| 4 | 962,000 | 2.4 ms | 111 MB | 540 MB | 2.6% | 11% |
| 5 | 1,810,000 | 4.1 ms | 163 MB | 1,070 MB | 1.6% | 8% |

- **Times** are from flying with `W`, 1,000 pc towards the center. They are similar from Earth and lower from far away. The haze was drawn 12 times per frame for this, because the card otherwise saves power. At its lowest clocks, or with a game running, times can be several times as long. They were measured before [blurry chunks were split](#blurry-chunks). With and without that, in turns while a game was running, there was no clear difference: 6.5 and 6.5 ms, then 6.4 and 8.2 ms at quality 4.
- **No weak graphics card and no phone was tested.**
- **Downloads** include what lower qualities need, and the stars. Of those, 5 MB are for dots. They come first, and the haze only starts when they are there. A second visit downloads nothing but a few KB.
- **Errors** are the difference from the true sum of all stars that are not dots (root mean square, relative to the average haze), from Earth.

**The light is right:** 99.7 to 99.9% of the true sum in all views below.

| Error in 32-point cells | +2 EV, quality 2 | +2 EV, quality 5 | +8 EV, quality 2 |
|---|---:|---:|---:|
| Earth | 7.0% | 1.6% | 8.2% |
| 1,000 pc towards the center | 3.3% | 0.8% | 3.7% |
| 4,200 pc away, above the disk | 2.0% | 0.6% | 1.8% |
| 2,100 pc away in the disk | 1.8% | 0.6% | 1.9% |

### How stars and blobs share the light

**The light of a dot must not be in a blob too.** There were four versions:

1. All blobs of a chunk were dimmed alike, by the share of its light that was in dots. The sum was right, but some of it was in the wrong place, next to bright stars.
2. The rest of each star was drawn by itself, as a soft spot. That is exact, but with many dots it took longer than drawing the same stars as dots would.
3. **Then each blob had its own share, by its distance**, and in chunks with stars of very different brightness, small blobs showed where the dots were. That was still an estimate. A star could become a dot while its light stayed in the haze.
4. **Now chunks with dots get blobs of their own**, made of exactly the stars that are not dots ([chunk_haze.wgsl](../../src/haze/chunk_haze.wgsl)). All stars of such a chunk are in video memory anyway. A web worker puts them in an order in which each half, quarter and so on of them is compact. For every frame, the graphics card adds up the light, center, size and color of 256 small groups of up to 8 stars, and joins them to a tree like the one in the files. So nothing is subtracted, and nothing is estimated.

The last step needs no new files, and no haze pages below chunks with dots. Measured at 1440 × 900 without dust at quality 4, on the graphics card of the developer:

| | Estimate | Exact |
|---|---:|---:|
| Light of the haze in 14 views, `Faintest Star` at 8 | 98.7 to 100.2% | 99.7 to 100.1% |
| Worst [score](perfect-frames.md#how-it-compares) of these views | 6.9 | 2.9 |
| Time for a frame, 2.3 million stars loaded | 4.7 ms | 4.7 ms |
| Time for a frame, 12.4 million stars loaded | 6.0 ms | 6.0 ms |
| Download for these two | 150 and 135 MB | 144 and 118 MB |

It costs 16 KB of video memory for each chunk with dots, and 4 bytes for each star.

**A star is either a dot or haze.** With `Fade at limit`, stars within half a magnitude of the limit are partly both, so that they appear slowly while flying. Both parts together are the light of one star.

### No single stars

The haze used to load the stars of chunks close to the camera whose smallest blobs would be blurry, and to add them one by one. So there were blurry spots of single stars, even with `Faintest Star` at `None`. For the graphics card, such a star takes longer than a dot, and it looks worse.

Now it does not load any stars. Chunks without dots are blobs from the files, and chunks with dots are blobs of up to 8 stars, which are smooth too. Only the stars of [the list of bright stars](../../science/DISTANCES.md#bright-stars) are still added one by one, because no blob has them at their right place.

At +2 EV, quality 2 and dots to magnitude 11, compared with the old haze at quality 5:

| Error in 32-point cells | Before | Now |
|---|---:|---:|
| Earth | 3.3% | 3.3% |
| 1,000 pc towards the center | 3.3% | 3.4% |
| 4,200 pc away, above the disk | 1.7% | 2.5% |
| 2,100 pc away in the disk | 1.8% | 2.2% |

The sum of the light stays within 1.1% in all of them. The view of the Pleiades with `Faintest Star` at 4 loads 0.13 million stars instead of 2 million, and 78 MB instead of 97 MB. Its haze has 0.4% more light than with single stars.

**`Faintest Star` goes down to 2, and to `None` below that.** Then no star is a dot, and all light is in the haze.

[Perfect frames](perfect-frames.md) test all of this against every single star.

### When a view needs more than fits

At most 1 GB of blobs used to be in video memory. At quality 5 without dust and in a large window, some views needed a third more than that, and more nodes than a frame can look at. Which ones were left out changed from frame to frame, so blobs flickered, and pages were loaded and replaced without an end.

Now the tolerance is raised until everything needs less than 97% of the room: [pieces](#only-the-needed-pieces) (512 MB, which are as many as 1.3 GB of pages had), nodes to look at, and blobs to draw. It only goes down again when all is loaded and less than 75% are needed, in steps that add less than what is left, so it does not go back and forth (`next_coarser` in [decode.rs](../../src/web/decode.rs)). The panel shows the video memory in use, and which quality fits if it is less than the chosen one. In the view where this was found, 2,560 pixels wide, that is 4.0 instead of 5. It is complete after 8 seconds, instead of never.

### Stripes

For a camera that looks along an axis of the Galaxy, the haze had faint vertical stripes that are not in the true sum. The two halves of a blob lie on the two sides of a plane. Drawn as bell curves as wide as their stars are spread, they leave a gap there. All planes are parallel to the axes, so from such a place the gaps lie behind each other and add up.

Blobs are now drawn with 1.5 times the variance, which fills most of the gaps at no cost. Measured against the true sum, 5,300 pc from the Sun and looking back at it along the x axis:

| | Quality 2, before | now | Quality 5, before | now |
|---|---:|---:|---:|---:|
| Stripes: columns differ by | 1.9% | 1.2% | 1.1% | 0.7% |
| Error in 32-point cells | 2.7% | 2.1% | 0.7% | 0.7% |
| Error in 8-point cells | 7.8% | 6.4% | 3.9% | 3.5% |

Without stripes, columns still differ by about 1.0% and 0.6%, because the haze is blurrier than the stars. In most other places, the error got smaller too. **From Earth it got larger**, from 6.0% to 7.0% at quality 2, because dust lanes have sharp edges as seen from there. 1.75 times the variance was hardly better against stripes, and 2 or 3 times made the haze less accurate.

### Flying smoothly

A flight of ten seconds from that place at quality 5 loads 200 MB and used to have some frames with 25 to 35 ms of work on the processor. At most 16 ms leave time for 60 frames per second. Now the worst ones have 16 to 21 ms, and 95% have less than 16 ms:

- **At most about 6 MB of stars and haze** are moved to the graphics card per frame, instead of 24.
- **Finding a place for something new** took a look at all 32,768 of them, for every page. Now a hand goes around like that of a clock, and takes the next place that was not used since it came by.
- **Stars that the view does not need are replaced** once there are 8 million, instead of making the buffer larger. Copying it to one of twice the size stopped everything for up to 0.3 s.

### Without dust

`Remove dust` shows other chunk files, those in `nodust`, and they have their own haze. It has the light and color that each star would have without dust. The haze changes at the same moment as the stars. Up to quality 3.5, both stay in video memory, so changing back takes no time.

More light gets to the camera without dust, so more places need small blobs, and this haze gets half as much video memory again. Compared with the true sum of all stars without dust, at +2 EV:

| | Light | Error, 32-point cells | Error, 8-point cells |
|---|---:|---:|---:|
| Earth, quality 2 | 99.7% | 5.9% | 20% |
| Earth, quality 4 | 99.7% | 2.1% | 11% |
| 1,000 pc towards the center, quality 2 | 99.7% | 2.4% | 6% |
| 4,200 pc away, above the disk, quality 2 | 99.9% | 1.2% | 5% |
| 2,100 pc away in the disk, quality 2 | 99.9% | 1.4% | 6% |

If the server lacks the files in `nodust`, there is no haze without dust.

**Dots and haze still add up** with the tone mapping that dots go through. The same view with no dots, 8,757 dots and 246,896 dots has the same light to within 0.5%.

### What is left out

Guesses. With settings that hide stars, there is no haze. The slider is then disabled and says why.

**To repeat it:** put `haze.json` and its folder next to the chunk files. With `?stats`, `window.starMapStats` has the times, and `?haze-repeats=12` draws the haze 12 times per frame.

## The files

`haze.json` and the folder `haze-<id>` lie next to the other files and belong to one set of them, by checksum. The 33 GB sets do not have to be built or uploaded again. There is a haze for the usual files, and one in `nodust`. **`dr4-store chunks` makes both** right after the stars, so that they are uploaded together, and `verify-chunks` checks them too. For chunk files that are already there, `dr4-store haze --chunks <folder>` makes only the haze, from the render files, in one to two minutes. It checks that no light is lost and that every part can be reached.

It has **2.5 GB** in 594 files, for 500 million nodes, 5 bytes each:

| Part | Pages | Size |
|---|---:|---:|
| Above the chunks | 963 | 13 MB |
| Levels 1 to 3 below | 6,695 | 28 MB |
| Levels 4 to 6 below | 53,545 | 244 MB |
| Levels 7 to 9 below | 427,817 | 2,193 MB |

- **Halves are stored relative to the whole:** which share of the light one has, how far apart they are, and how the size and color divide. That is 9 bytes for two nodes before compression. Nodes above the chunks are stored in full, with the box and the brightest star.
- **A page has 1,024 nodes**, about 5 KB. Pages with 8,192 nodes were tried first: views used only 6 to 14% of each.
- **Only what a view needs is loaded.** While the graphics card goes down the trees, it lists what it misses. Pages with the most light in blobs that are too large come first. While something is missing, the blob above it is drawn, which is blurrier but not darker.
- **One request loads several pages** if they are close together in the file, with gaps of up to 16 KB. Otherwise the opening view would need more than 1,800 requests at quality 2.
- **The browser keeps up to about 300 MB of haze** and 1 GB of stars, apart from each other, so neither pushes out the other. They are in a database (IndexedDB). The browser's cache for requests took 2.5 ms to write each page in Firefox, so the haze took about ten seconds on a first visit. Now Firefox shows stars after 1.6 s and the haze after 4.2 s, from a server on the same computer.

### Only the needed pieces

A view looks at only about 12% of the blobs in the pages that it loads. So video memory does not have whole pages, but pieces of them: the next three levels below one blob, which are up to seven pairs of halves and take 448 bytes.

- **Each piece has a place of its own**, and the only blob that leads to it points there. So there is no table to look up, and a frame takes as long as before. The few pages above chunks stay whole (32 MB).
- **The graphics card marks the places that a frame uses.** When there is no free place, a new piece gets one that was not used for a while ([pieces.rs](../../src/haze/pieces.rs)).
- **There is more room only when a view needs it.** Before, it depended on the quality alone.
- **Downloads are the same as before.** The compressed pages stay in normal memory, up to about 80 MB, because the next frames often need more pieces of them.

Measured at 1440 × 900 with `Faintest Star` at 8. The first number is what is set aside, and the one in brackets what the view needs of it:

| View | Whole pages | Pieces |
|---|---:|---:|
| From Earth, quality 2 | 268 MB | 82 MB (70) |
| From Earth, quality 4 | 537 MB | 226 MB (175) |
| Among many stars without dust, quality 2 | 268 MB | 124 MB (108) |
| Among many stars without dust, quality 4 | 537 MB | 359 MB (302) |
| The same, quality 5 at 2560 × 1440 | 1.1 GB, fits quality 4.0 | 0.6 GB, fits quality 4.2 |

The picture is the same: all 14 [perfect frames](perfect-frames.md) have the same scores. The opening view is complete as soon as before. Among many stars at quality 4, the last pieces take one to two seconds longer, 11 instead of 9.5 s, and flying takes the processor up to 10 instead of 8 ms for 95% of the frames.

### For a CDN

The plan is Cloudflare with its storage R2. It [does not keep files](https://developers.cloudflare.com/cache/concepts/default-cache-behavior/) of more than 512 MB, and when it does not have a file yet, it [gets all of it](https://developers.cloudflare.com/cache/reference/range-requests/), even if the page asks for a small part. So the pages are in files of at most 4 MB:

- **`haze-<id>/0000.bin`, `0001.bin` and so on.** `<id>` is a checksum of all pages. So the contents of a file never change, and any cache may keep it forever: `Cache-Control: public, max-age=31536000, immutable`.
- **The few pages above chunks share the first files** (13 MB). All visitors need some of them. Each layer below chunks starts a new file, and in a layer, neighbors in space are neighbors in the files.
- **`haze-<id>/index.bin`** (0.5 MB) has the sizes of all pages.
- **`haze.json`** says in which file each page is. It is the only file that is replaced, so caches have to ask for it each time. Cloudflare does not keep JSON files by default, but [a rule can change that](../web.md#cloudflare-r2).

[web.md](../web.md#cloudflare-r2) has the settings.

**Smaller pages would not help much.** A view looks at about 12% of the pairs in the pages it loads. With half as many pairs per page, the opening view needs 33 instead of 39 MB for the haze, but 46% more requests, and takes as long. Smaller gaps between pages in a request save 5 MB for 45% more requests.

## Drawing

Only in the realistic night sky. Data Viz stays as it is.

1. **Choose.** A compute shader goes down all trees at the same time, level by level. Whether the stars of a chunk are in memory makes no difference for the haze, so the picture does not depend on where the user has been before.
2. **Add up blobs** in light images with 1/8 of the resolution (1/4 from quality 2, 1/2 from quality 4), and then half as much each time. Each blob goes into the one where it is 1 to 2 pixels wide (standard deviation), so large blobs cost no more than small ones. The images are then enlarged smoothly and added up. Each blob is a soft ellipse with the light `L / (d² + size²)`, so flying through one does not flash. Half floats have few digits, so eight copies of the images share the blobs and are added up at the end.
3. **Take the light of dots away** from the blobs of their chunks. Stars of the list are taken away in the same way where the files have them. At their right place they have no blobs, so their light is added to the finest of these images one by one: `(1 - fade) * flux` of each star, spread over the four pixels around it.
4. **Combine.** The last shader adds the smoothly enlarged haze to the light of the dots, before it compresses the sum to screen colors.

The two renderers have to agree: `src/web/*.wgsl` on the graphics card, in the web version and the desktop app, and `src/night_sky.rs` on the CPU as the reference.

### In the desktop app

The desktop app draws with Vulkan, DirectX 12 or Metal, and the [haze](../../src/haze/desktop.rs) uses the graphics device of the window. It runs the same Rust code and the same shaders as the web version. That makes one small image (364 × 229 pixels at quality 2 for a window of 1440 × 900 points). It stays in video memory, where the shaders for the dots add it to them. Only for the renderer on the CPU, it comes back to main memory. Until 2026-12-28, the app drew with OpenGL, and the haze had a device of its own.

- **The light is the same.** In all 14 [perfect frames](perfect-frames.md#the-desktop-app), the numbers are those of the web version.
- **The shaders need the stars of chunks with dots**, so those are in video memory twice, with 20 bytes for each star the second time.
- **The image is only made again when something has changed.** While the camera rests, the haze costs nothing.
- **What a server has sent stays on disk**, up to 1 GB for each set of star files and in files of 500 MB ([files.rs](../../src/haze/files.rs)). So places seen before have their haze without a network too.
- **Loading has a limit of about 3 ms per frame.** While the camera turns quickly, the haze gets sharp a bit later instead of making it stutter.

Time from frame to frame while the camera turns by 170° per second, at 1440 × 900 without vsync, on the graphics card of the developer (median, and 95% of the frames):

| View | Without haze | Quality 2 | Quality 4 |
|---|---:|---:|---:|
| +3 EV | 2.1 / 2.6 ms | 8.2 / 12.0 ms | 15.0 / 18.1 ms |
| +6 EV | 3.7 / 4.3 ms | 8.6 / 10.5 ms | 16.2 / 19.1 ms |
| +6 EV, dots to magnitude 13 | 4.7 / 10.5 ms | 8.5 / 13.0 ms | 19.3 / 26.5 ms |

`--bench-3d-window dr4 --preload --haze 2` measures this.

**Settings that hide stars:** the distance range and the focus sphere apply to blobs by their center. With a stricter `Max parallax error`, the haze is off, because blobs do not know the errors of their stars. DR3 and the old packed files have no haze.

## Risks

| Risk | What we know | What to do |
|---|---|---|
| **Too slow on weak graphics cards** | 0.7 ms per frame at quality 2 on a fast one. No weak one was tested. | Test on a laptop and a phone. Quality 1 draws half as many blobs. |
| **Too little video memory** | About 80 to 120 MB at quality 2, at most 0.6 GB. What happens when the graphics card has less was not tested. | Start with quality 1 on phones. |
| **Slow connections** | 49 MB for the opening view at quality 2, 44 MB more than without haze. It gets sharper while it loads. Only measured on the same computer. | Start with quality 1, for 34 MB. |
| **The desktop app was only tested with one graphics card** | It uses Vulkan there. DirectX 12 (`WGPU_BACKEND=dx12`) gives the same light, but needs 12 s for the shaders the first time. Metal is not tested. Without a driver for any of them, the map works without haze, and the slider says why. | Test on a laptop and on a Mac. |
| **Shorter exposures** | Below +2 EV, the camera gets closer to chunks before they turn into stars, so blobs look larger. Not tested. | Test at 0 EV and -3 EV. |

## What will still be missing

- Starlight scattered by dust, and glowing gas. Neither is in Gaia's star list.
- Stars without a distance, and guesses unless they are switched on: 5% of the light in the brightest part of the band as seen from Earth, 1% elsewhere.
- Stars too faint or crowded for Gaia. From far away, that is a real gap: the far side of the Galaxy stays dark.
- Dust as seen from the camera. Stars are as dim as they look **from Earth**, so dark lanes stay where Earth sees them. `Remove dust` works for the haze too, as well as it does for stars.

## Other ways

| | Why not |
|---|---|
| Load more stars | Tens of millions, and still not all the light |
| A photo or map of the sky from Earth | Sharper from Earth, but wrong as soon as the camera moves, and with a visible change on the way |
| Voxels: a grid of light in space | See [What others have done](#what-others-have-done) |
| Brighten faint stars | Makes the stars wrong, and the band still has only the stars to magnitude 8 |

## What others have done

The method is not new, only the combination: *splatting* (drawing soft blobs) with a tree and a level of detail for each view.

| Work | What it does | What we take from it |
|---|---|---|
| [Hierarchical Splatting](https://graphics.stanford.edu/papers/splat), Laur and Hanrahan 1991 | Draws a volume from a pyramid of averages. Goes down until the error of a node is below a threshold, and draws a splat of its size. | The basic method |
| [Lightcuts](https://www.graphics.cornell.edu/~bjw/lightcuts.pdf), Walter et al. 2005 | A binary tree of lights. Many faint lights are replaced by one where the error is too small to see. | Judging by light, not only by size |
| [Billion point cosmology](https://arxiv.org/abs/0811.2055), Szalay et al. 2008 | An octree with at most 16,000 points per node. Far nodes show a random selection of their points. 10 frames per second with a terabyte of data. | Loading the tree in pieces |
| [Exploring the Millennium Run](https://www.cs.cit.tum.de/fileadmin/w00cfj/cg/Research/Publications/2009/Exploring_the_Millennium_Run/Vis09Millennium.pdf), Fraedrich et al. 2009 | 10 billion particles, drawn as splats that add up. An octree merges those that fall into one pixel. | **The closest to our problem**, and a warning, see below |
| [Hierarchical 3D Gaussians](https://arxiv.org/abs/2406.12080), Kerbl et al. 2024 | A binary tree of soft blobs. A blob replaces its children when it looks small enough. | Choosing all nodes in parallel, and sliding between levels |
| [Gaia Sky](https://vcg.iwr.uni-heidelberg.de/static/publications/Sagrista2019gaiaSky.pdf), Sagristà et al. 2019 | An octree by place and magnitude for the stars of Gaia. It draws nodes that look large enough. | The same data, but its [documentation](https://gaia.ari.uni-heidelberg.de/gaiasky/docs/3.7.0/LOD-catalogs.html) describes only which stars are drawn, not a haze of the others |

**Speed:** Fraedrich et al. measured about 220 million splats per second on a graphics card from 2008, so the number of our blobs should not be a problem. But they also saw more than 2,000 splats on top of each other in dense places, and expected that to become the limit. Drawing large blobs into smaller images is meant to avoid that.

**Why not voxels?** [GigaVoxels](https://hal.archives-ouvertes.fr/inria-00345899) (Crassin et al. 2009) and its relatives keep a sparse octree of small 3D images and follow a ray through it for each pixel. The tree and the loading are much like ours, but:

- Its strength is skipping what is hidden or empty. Starlight hides nothing, so every ray would have to go through the whole Galaxy.
- A star can be anywhere in a voxel, so the grid shows unless it is very fine. A blob sits where its light is.
- Stars become dots one chunk at a time. Blobs of the same chunks can be left out exactly, but light in a voxel cannot be separated.

Voxels would be the better choice if the map ever gets **dust that dims what is behind it from any camera**, because that depends on the order along the ray.

## Steps

1. **File:** `dr4-store chunks` and `haze`. **Done.**
2. **Web version:** choose and draw the blobs. **Done**, open on a weak graphics card.
3. **The rest of the needed chunks**, loading by view, and the slider. **Done.**
4. **Desktop app:** graphics card and CPU, compared by `--verify-gpu-stars`. **Done.**
5. **Without dust:** a second set of haze files, and the app changes between the two. **Done.**

**Since then**, the [star files](chunks.md#the-files) are cut, too.

It is done when:

- the haze matches the sum of all stars as well as above, in all eight places,
- recorded flights through the disk, out of the Galaxy and into a cluster show no jumps,
- changing `Faintest Star` changes which stars are dots, but not the total light,
- a view looks the same no matter where the user has been before, and
- the opening view shows its stars as fast as before.

## To decide

**How bright should the haze be by default?** With the right brightness (1×), the brighter parts of the opening view reach about 22 of 255, against 7 today. That is correct next to the stars, but still dark on a monitor in a lit room. At 4×, they would reach about 44. The web version shows 1×.
