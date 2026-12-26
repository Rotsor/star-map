# Handoff: load every star the camera could see, not only those visible from Earth

**Goal:** wherever the camera is, the map shows all stars Gaia knows well enough that are bright enough *from there*, and shows `?` where they are not downloaded yet.

**Read first:** [CACHE_3D.md](CACHE_3D.md) explains the cache as it is.

## The problem

Boxes are chosen by brightness from the camera, but filled by queries with `G < 15.2`, a limit on brightness from Earth. Far from the Sun, stars that would be easy to see are never requested and not marked as missing either.

Millions of stars with `parallax_over_error > 5`, scaled up from a random 0.1% sample of Gaia DR3, so small numbers are rough. Each cell is *included now / available*:

| Distance (pc) | M < 4 | 4 to 5.5 | 5.5 to 7 | 7 to 8.5 | fainter |
|---|---:|---:|---:|---:|---:|
| 67–300 | 0.2 / 0.2 | 0.3 / 0.3 | 0.5 / 0.5 | 0 / 0.6 | 0 / 6.9 |
| 300–600 | 1.0 / 1.0 | 1.7 / 1.7 | 1.8 / 2.2 | 0 / 2.9 | 0 / 15.2 |
| 600–1,000 | 2.4 / 2.4 | 4.2 / 4.5 | 0.8 / 6.5 | 0 / 8.7 | 0 / 10.5 |
| 1,000–1,500 | 4.1 / 4.1 | 3.6 / 9.0 | 0 / 14.0 | 0 / 11.2 | 0 / 0.6 |
| 1,500–2,000 | 4.5 / 5.0 | 0.4 / 11.9 | 0 / 14.6 | 0 / 1.0 | 0 / 0 |
| 2,000–3,000 | 5.1 / 11.1 | 0 / 21.3 | 0 / 4.5 | 0 / 0 | 0 / 0 |
| 3,000–5,000 | 4.7 / 13.7 | 0 / 2.7 | 0 / 0 | 0 / 0 | 0 / 0 |

In total the map can load 38 of 193 million stars. All of them would take about 8 GB on disk at 41 bytes each.

## Decided with the user

- **Drop the `G < 15.2` limit entirely.** Do not replace it with a fainter one. A box is defined by its place and its absolute magnitude range.
- **Keep `G ≥ 8.2`** (brighter stars come from the base catalog) **and `parallax_over_error > 5`**, which becomes the only real edge of the data.
- **Add tiers for dwarfs**: 7 to 8.5, 8.5 to 10, and 10 and fainter without a lower end.
- **Keep the stars that are already cached visible** until the complete box for their place has arrived.

## Proposed design

Everything in this section is a starting point. Change it if step 1 shows something better, and write down why.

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

### What stays valid

An old box is complete if even its faintest stars pass `G < 15.2` at its far edge. That holds for these shells:

| Tier | 0 | 1 | 2 | 3 | 4 | 5 |
|---|---|---|---|---|---|---|
| Complete shells | all | 0–11 | 0–10 | 0–8 | 0–6 | 0–4 |

Use these as they are. All other old boxes are placeholders: draw them until the new box for that place is loaded, and never draw a star twice.

## Steps

1. **Measure before designing.** Time live ESA queries for patches of order 2 to 6 with limited distance and tiers, once towards the Galactic centre, once in the plane away from it, once at a pole. Record seconds, rows and rows per second. ESA runs 4 queries at a time for anonymous users, 5 when signed in. From this, choose the query size so that a new view fills in reasonable time, and write the numbers into this file.
2. **Keys, geometry and index** for the new boxes: the bounding box, nearest distance and brightest possible magnitude must stay strict bounds. Port the existing property tests (`test_hpx_frustum_*`).
3. **Download**: planning, cutting, saving, and the row limit. A truncated result must never be saved as complete.
4. **Loading and drawing**: visible set, placeholders, `?` marks. The `?` marks sample `TIERED_MAX_G` in two places in `src/gaia3d.rs`; remove that there.
5. **Stars within 67 pc.** `local_65pc.bin` has an Earth-based limit too, `G < 12.5`, so nearby dwarfs are missing. Drop that limit. This is probably around 100,000 stars: count them first, then decide between one file and boxes.
6. **`Faintest Star` slider**: `NIGHT_MAG_LIMITS` is derived from `TIERED_MAX_G`. Give it a maximum of its own. Keep 14.7 unless measurements show that more is affordable.
7. **Say where the data ends.** Beyond about 3,000 pc, Gaia has few Sun-like stars with good distances. Propose to the user how to show that; do not build it without asking.
8. **Docs**: update `CACHE_3D.md` and the README.

## Checks

- **Complete:** for several boxes, compare with one direct query for the same place and magnitude range, star by star.
- **Nothing twice:** no `source_id` drawn twice in any view, also while placeholders are being replaced.
- **Nothing lost:** every star shown before is still shown, in the views of `--verify-gpu-stars`.
- **Honest `?`:** at a place 2,000 pc from the Sun with an empty cache, `?` appears, and disappears once loaded.
- **Speed:** compare `--bench-3d-window` before and after on the same machine load, alternating both programs. Add a stage about 2,000 pc from the Sun. Measure startup with 100,000 box files, because the index reads the directory.
- **Fill time:** extend `--bench-populate` with that distant view.
- `cargo test --release` and `--verify-gpu-stars` pass.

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
