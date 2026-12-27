# Handoff: load every star the camera could see, not only those visible from Earth

**Goal:** wherever the camera is, the map shows all stars Gaia knows well enough that are bright enough *from there*, and shows `?` where they are not downloaded yet.

**Status (2026-12-26):** built, on the branch `claude/deep-star-cache-bfacde`. Only step 7 is open, a proposal for the user. [CACHE_3D.md](CACHE_3D.md) explains the cache as it is now. This file keeps the measurements, the decisions and the results of the checks.

## The problem

*As it was before the change.* Boxes were chosen by brightness from the camera, but filled by queries with `G < 15.2`, a limit on brightness from Earth. Far from the Sun, stars that would be easy to see were never requested and not marked as missing either.

Millions of stars with `parallax_over_error > 5`, scaled up from a random 0.1% sample of Gaia DR3, so small numbers are rough. Each cell is *included before / available*:

| Distance (pc) | M < 4 | 4 to 5.5 | 5.5 to 7 | 7 to 8.5 | fainter |
|---|---:|---:|---:|---:|---:|
| 67–300 | 0.2 / 0.2 | 0.3 / 0.3 | 0.5 / 0.5 | 0 / 0.6 | 0 / 6.9 |
| 300–600 | 1.0 / 1.0 | 1.7 / 1.7 | 1.8 / 2.2 | 0 / 2.9 | 0 / 15.2 |
| 600–1,000 | 2.4 / 2.4 | 4.2 / 4.5 | 0.8 / 6.5 | 0 / 8.7 | 0 / 10.5 |
| 1,000–1,500 | 4.1 / 4.1 | 3.6 / 9.0 | 0 / 14.0 | 0 / 11.2 | 0 / 0.6 |
| 1,500–2,000 | 4.5 / 5.0 | 0.4 / 11.9 | 0 / 14.6 | 0 / 1.0 | 0 / 0 |
| 2,000–3,000 | 5.1 / 11.1 | 0 / 21.3 | 0 / 4.5 | 0 / 0 | 0 / 0 |
| 3,000–5,000 | 4.7 / 13.7 | 0 / 2.7 | 0 / 0 | 0 / 0 | 0 / 0 |

In total the map could load 38 of 193 million stars. All of them would take about 8 GB on disk at 41 bytes each.

## Decided with the user

- **Drop the `G < 15.2` limit entirely.** Do not replace it with a fainter one. A box is defined by its place and its absolute magnitude range.
- **Keep `G ≥ 8.2`** (brighter stars come from the base catalog) **and `parallax_over_error > 5`**, which becomes the only real edge of the data.
- **Add tiers for dwarfs**: 7 to 8.5, 8.5 to 10, and 10 and fainter without a lower end.
- **One box layout for all tiers and shells**, filled from scratch in a new directory (changed on 2026-12-26). Reusing the old cache is not a goal: an empty cache at first start is fine. Do not delete the old folder, though. Deleting it is the user's decision.
- **Ordinary boxes within 67 pc too** (changed on 2026-12-26), instead of a separate file: the same tiers, selection and `?` marks everywhere. Stars brighter than `G` 8.2 stay in `allsky_g82.bin`, and the Hipparcos stars missing from Gaia stay as they are.

## Proposed design

This was the starting point. "Design after measuring" below says what was built instead.

**Box size follows the tier, not the distance from the Sun.** The visible range of a tier is `10^((limit − brightest M + 5) / 5)` pc, with limit 11.7 at the default setting. Boxes of about half that range fit the view well. For the faintest tiers they would be too many and nearly empty, so those get larger ones. Estimated from the sample, assuming stars spread evenly in a sphere (in reality many boxes are far fuller, and many are empty):

| Tier | Absolute magnitude | Visible range (pc) | Box size to aim for (pc) | Stars per box, on average |
|---|---|---:|---:|---:|
| 4 | 4 to 5.5 | 350 | 175 | 2,400 |
| 5 | 5.5 to 7 | 170 | 90 | 900 |
| 6 | 7 to 8.5 | 90 | 80 | 900 |
| 7 and 8 | 8.5 and fainter | 40 | 40–50 | 500 |

**Subdivide in all three directions.** Today only the sky patch can be split, so finer boxes would become long needles. Let one subdivision level halve the shell's depth as well as the patch's width: 8 children per box, all with the shape of their parent. The key becomes `(tier, shell, level, part of the shell, ipix)`. Choose the level per tier and shell from the table above.

**Query size is independent of box size.** One query should fetch many neighbouring boxes and cut them locally, as columns do now. Ask for a smaller patch, a limited distance range and a tier range, instead of a 29° column.

**Remember large empty regions as one entry.** Without the limit, every tier formally reaches 12,500 pc, where there is nothing for faint tiers. These places must not cost thousands of queries, files or `?`.

**Use a new directory**, such as `hpx_deep/`. Older versions of the app must keep working with the same `data` folder.

## Measured (step 1, 2026-12-26)

Live ESA archive, anonymous, 3 queries at a time, `roman-star-map --probe-esa <file>`. Seconds are the total for one query, with the time ESA spent executing it in brackets. ESA's speed varies: the same kind of query can take twice as long a minute later.

**A distance slice** (1,500–2,500 pc, absolute magnitude 4 and fainter):

| Order (patch width) | Towards the centre | In the plane, away from it | Pole |
|---|---|---|---|
| 2 (15°) | aborted by ESA after 62 s | 15.6 s (7.3), 272,862 stars, 17,500/s | 7.7 s (2.6), 14,661 stars, 1,900/s |
| 3 (7°) | 15.7 s (11.7), 220,671 stars, 14,100/s | 4.2 s (2.0), 68,871 stars, 16,200/s | 4.4 s (1.4), 3,413 stars, 800/s |
| 4 (3.7°) | 6.1 s (3.9), 33,161 stars, 5,400/s | 4.4 s (2.0), 20,858 stars, 4,800/s | 4.0 s (2.0), 812 stars, 200/s |
| 5 (1.8°) | 4.1 s (1.9), 13,829 stars, 3,400/s | 3.7 s (1.9), 5,009 stars, 1,300/s | 4.2 s (2.6), 192 stars, 50/s |
| 6 (0.9°) | 4.7 s (1.6), 4,122 stars, 900/s | 4.6 s (1.4), 1,362 stars, 300/s | 5.6 s (2.6), 46 stars, 10/s |

**Everything in the patch** (67–12,500 pc, all magnitudes):

| Order | Towards the centre | In the plane, away from it | Pole |
|---|---|---|---|
| 2 | 49.6 s (20.7), 2,033,486 stars, 41,000/s | 25.8 s (10.8), 1,072,251 stars, 41,600/s | 17.1 s (12.4), 171,173 stars, 10,000/s |
| 3 | 23.3 s (12.4), 723,174 stars, 31,000/s | 15.1 s (5.9), 303,682 stars, 20,100/s | 5.7 s (2.5), 42,560 stars, 7,500/s |
| 4 | 9.9 s (3.2), 185,280 stars, 18,800/s | 8.2 s (3.8), 78,883 stars, 9,700/s | 9.3 s (6.3), 11,041 stars, 1,200/s |
| 5 | 9.8 s (6.7), 39,823 stars, 4,100/s | 7.0 s (2.9), 15,750 stars, 2,200/s | 15.1 s (3.2, slow download), 2,815 stars, 200/s |

At order 2, 300–588 pc and magnitude 5.5 and fainter: 21.3 s with 598,244 stars towards the centre, 5.8 s with 102,928 in the plane.

What follows from this:

- No query finishes in much less than 4 s, so patches smaller than order 3 waste most of their time. Only towards the centre is order 3 slow.
- Downloads bring 40,000–80,000 stars per second. Asking for whole shells instead of parts of them costs about a second, so queries are never limited to part of a shell.
- Asking for all distances at once costs three times as much as the shells around the camera.

**How far faint stars can reach.** The smallest parallax error among 28 million stars in 8 patches is 0.008 mas down to `G` 13.5, then 0.011 at 14, 0.016 at 15, 0.027 at 16, 0.040 at 17 and 0.063 at 18.5. With `parallax_over_error > 5`, that limits the distance of each tier. The faintest star found has `G` 21.3.

**Beyond 12.5 kpc** there are 16,226 more stars with `parallax_over_error > 5`, the farthest at 23.3 kpc. The old cache ends at 12.5 kpc.

**Within 67 pc** there are 133,290 stars with `G ≥ 8.2`. The old file has 21,582 of them.

## Design after measuring

- **Shells**: a ball around the Sun out to 20 pc, which is one box per tier, then 20 to 35 pc and 35 to 67 pc. From there on the edges are those of the old cache, because their boxes are about as deep as they are wide. One more shell reaches from 12.5 to 25 kpc.
- **The key is `(tier, shell, order, ipix, part)`.** The subdivision level follows from the order: `2^(order − 1)` parts per shell.
- **Boxes adapt to the number of stars.** The proposal fixed the box size per tier. Instead, a query's result is halved in all three directions only while a box has more than 16,000 stars and is larger than the size to aim for. (With 4,000, which I tried first, there were 55% more files and frames took up to 20% longer.) Sparse and empty regions stay one file, dense ones get small boxes, and no separate list of empty regions is needed.
- **Size to aim for**, in pc for tiers 0 to 8: 2,800, 1,400, 690, 350, 175, 90, 80, 50, 50. `?` marks and requests use it wherever nothing is downloaded.
- **Query size depends on tier and shell**, since a box cannot be larger than its download patch:
  - Up to 67 pc: one query for the whole sky and all tiers.
  - Patches of 29° (order 1): tiers 0 to 2 at all distances, tier 3 up to 1,667 pc, tier 4 up to 833 pc, tier 5 up to 588 pc, and the dwarf tiers up to 220 pc.
  - Patches of 15° (order 2): dwarf tiers from 220 to 588 pc.
  - Patches of 7° (order 3): everything else.
  - ESA aborts queries after about a minute. The patches at the Galactic centre that come close to that are fetched in smaller pieces from the start: 28, 40 and 41 at order 1 and 112 at order 2. Any other query that is aborted is repeated as four smaller ones.
- **What this means for tiers 0 to 3**: they reach the size to aim for far from the Sun. Near the Sun their boxes stay smaller, because shells and patches narrow towards it. Tier 3 beyond 1,667 pc gets boxes of about 265 pc instead of 350 pc.
- **Tiers end where Gaia cannot have good distances**, from the errors above with a safety factor of 2. Beyond that there are no queries, files or `?`.
- **`local_65pc.bin`** is not loaded for the new boxes. The older Cartesian backends have no stars of their own within 67 pc, so they should keep loading it.

## Steps

1. **Measure before designing.** Time live ESA queries for patches of order 2 to 6 with limited distance and tiers, once towards the Galactic centre, once in the plane away from it, once at a pole. Record seconds, rows and rows per second. ESA runs 4 queries at a time for anonymous users, 5 when signed in. From this, choose the query size so that a new view fills in reasonable time, and write the numbers into this file.
2. **Keys, geometry and index** for the new boxes: the bounding box, nearest distance and brightest possible magnitude must stay strict bounds. Port the existing property tests (`test_hpx_frustum_*`).
3. **Download**: planning, cutting, saving, and the row limit. A truncated result must never be saved as complete.
4. **Loading and drawing**: visible set, `?` marks. The `?` marks sample `TIERED_MAX_G` in two places in `src/gaia3d.rs`; remove that there.
5. **Stars within 67 pc.** Cut them into ordinary boxes from one query for the whole sky (133,290 stars). The bounds of the round box must be strict too, also with the camera inside it. No star may be drawn both from a box and from a base catalog.
6. **`Faintest Star` slider**: `NIGHT_MAG_LIMITS` is derived from `TIERED_MAX_G`. Give it a maximum of its own. Keep 14.7 unless measurements show that more is affordable.
7. **Say where the data ends.** Beyond about 3,000 pc, Gaia has few Sun-like stars with good distances. Propose to the user how to show that; do not build it without asking.
8. **Docs**: update `CACHE_3D.md` and the README.

## Checks

- **Complete:** for several boxes, compare with one direct query for the same place and magnitude range, star by star.
- **Nothing twice:** no `source_id` drawn twice in any view.
- **Nothing lost:** once downloaded, a view shows at least every star the old version showed there, in the views of `--verify-gpu-stars`.
- **Honest `?`:** at a place 2,000 pc from the Sun with an empty cache, `?` appears, and disappears once loaded.
- **Speed:** compare `--bench-3d-window` before and after on the same machine load, alternating both programs. Add a stage about 2,000 pc from the Sun. Measure startup with 100,000 box files, because the index reads the directory.
- **Fill time:** extend `--bench-populate` with that distant view.
- `cargo test --release` and `--verify-gpu-stars` pass.

## Results of the checks (2026-12-26)

"Old" is the version before this work with the user's cache, "new" is this one with a cache downloaded from scratch. All views are 1440 × 900.

| Check | Result |
|---|---|
| Complete (`--verify-boxes`) | Passed. 155,902 stars at five places are the same in the boxes and in direct queries, bit for bit. 94,329 of them have `G ≥ 15.2`. |
| Nothing twice | Passed in all 23 views of `--verify-gpu-stars`. |
| Nothing lost | Passed. No star that the old version drew is missing in any of the 23 views. Up to 85,338 are new. |
| Honest `?` | Passed. 2,000 pc away with an empty cache, 870 boxes are marked. Once downloaded, none are. |
| Speed (`--bench-3d-window`) | **Slower.** See below. |
| Startup | 80 to 97 ms with 100,000 files. |
| Fill time (`--bench-populate`) | 2,000 pc away: first stars after 6 s, complete after 75 s. Around the Sun: 68% after 90 s, where the old version had 87%. M7: 75 s instead of 32 s. |
| Memory | At most 1,951 MB for all views together, 1,712 MB before. |
| Tests | 74 passed. |
| Older layouts | `--verify-hpx-tiered-local`: 36.7 million stars, no difference. |

Median time per frame in ms, two runs each, alternating:

| Stage | Old | New |
|---|---:|---:|
| solar neighborhood | 4.6, 4.3 | 4.9, 4.5 |
| 2000 pc away | 1.1, 0.9 | 1.5, 1.6 |
| 3000 pc overview | 5.0, 4.2 | 5.8, 5.8 |
| deep neighborhood (to mag 13) | 7.1, 7.3 | 8.9, 8.5 |
| faintest limit (to mag 13.5) | 4.7, 5.0 | 8.8, 9.8 |
| night sky +6 EV | 4.1, 5.0 | 4.5, 4.7 |
| +6 EV to mag 13 | 5.3, 6.5 | 6.6, 6.8 |

The likely reason is the number of boxes: each one is looked up, tested against the view and drawn on its own. Fewer draw calls would be the next thing to try if this matters.

What the checks turned up, and what changed because of it:

- Stars from boxes faded out 0.6 mag earlier than those of `local_65pc.bin` had. In the default view, 1,404 faint stars near the Sun were missing. Boxes within 67 pc now fade like the base catalogs.
- Boxes just outside the picture were not loaded, although sprites of their stars can reach into it.
- ESA aborted queries at the Galactic centre, and repeating them unchanged cost minutes.

## Easy to get wrong

- `NUM_TIERS` and `TIER_SPECS` are shared with the `TieredMg` backend and the `--verify-hpx-*` commands. These should keep working with their old limit. Do not delete old backends without asking.
- The SQL compares `parallax * POWER(10, 0.2 * G)` with constants instead of using logarithms, because those fail on negative parallaxes. Cutting locally must use the same 64-bit test, or stars at the edges get lost.
- Boxes are found by `source_id`, which holds the star's position at an earlier epoch. Fast-moving stars can lie slightly outside their patch.
- Parallax errors at `G` 18 are near 0.1 mas, about 100 pc at 1,000 pc distance. Small boxes do not make positions better.
- Many more stars per place can exceed the budget of 12 million in RAM. Visible boxes are never dropped, so check memory in the densest views.
- Queries for places the camera only flies past waste ESA's time. Keep the wait until the camera rests.

## Working rules

- The user's cache is `C:/F-rescue/Work/star-map/data`. Pass it with `--data` for read-only checks, with networking off (`offline=1` in `--view`). For anything that writes, use a scratch folder.
- The user's app may be running from the main checkout's `target/release`. Never kill it.
- Do not delete or convert the old cache.
- Commit to the session's own branch. Push only when the user says so.

## Gaia DR4 next to DR3 (2026-12-27)

The user asked for drawing from the new DR4 store as well, with DR3 kept until DR4 has proven itself. It is the layout `dr4`, described in [CACHE_3D.md](CACHE_3D.md). Checked with the complete store (2,813 files, 2.0 billion sources):

- `--check-dr4`: index made in 43 s, 9 MB. 2,000 random leaves with 26 million stars match it.
- `--verify-gpu-stars dr4`: all 23 views ok. The same check for DR3 still passes.
- Speed with everything loaded: Data Viz views as fast as DR3 or faster, night sky about the same. Loading a view the first time is slower than for DR3, about 1 to 3 s (up to 10 s near M7 with `+ Guesses`).

- The variant `stars-dust.db` (14 bytes per star), which `dr4-store` was filling at that time, is read too: 826 files of it passed `--check-dr4`. The dust values are not used.

Not done: the packed files (`render.bin`, `index.bin`) that `dr4-store` can make are not read. Nothing compares the DR4 stars with ESA inside the app. Parts that are not imported get no `?`, only the percentage in the panel.

## Reports from the user, fixed (2026-12-27)

- **Freeze of several seconds after trying DR4 and going back to HPX:** making the DR4 index took all threads that drawing needs too. It now has its own. `--bench-3d-switch`: longest frame after going back 5,614 ms before, 20 to 30 ms now.
- **Very low frame rate with the jitter experiment:** it drew all loaded stars, on the CPU. Now the GPU does it, and only for stars that can be visible. Data Viz views take a few ms. The night sky takes about 18 to 37 ms, because the glow of bright stars is still found on the CPU. The user said that this is enough.
- Finding the visible stars of each brick was the largest part of drawing a frame. A list of every 64th magnitude makes DR3 views about twice as fast as before the DR4 work.
- The copied view text now has the jitter (`jitter=scale:seed`), which was missing when the user reported the problem.
- `×` marks where Gaia's data ends, see [CACHE_3D.md](CACHE_3D.md).
