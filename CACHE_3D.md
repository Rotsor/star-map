# The 3D star cache

How Gaia stars are stored for the 3D map: what a box is, which stars it holds, and how the app picks boxes for a view. This describes the default backend, `CacheBackend3D::DirectHpx`, as of 2026-12-26. [HANDOFF_DEEP_CACHE.md](HANDOFF_DEEP_CACHE.md) plans changes to it.

## Box key

Each box is one file, `data/gaia3d/hpx_tiered/t{tier}_s{shell}_o{order}_p{ipix}.bin`. The name is the key, `HpxTieredKey` in [src/gaia_hpx_tiered.rs](src/gaia_hpx_tiered.rs).

| Part | Meaning | Values |
|---|---|---|
| `tier` | Range of absolute magnitude | 0–5 |
| `shell` | Range of distance from the Sun | 0–13 |
| `order` | Size of the sky patch: each step halves its width | 1 or 2 for current downloads |
| `ipix` | Which patch of that size (HEALPix, nested, ICRS) | 0 to 12·4^`order` − 1 |

A box is therefore a piece of a spherical shell around the Sun, holding one brightness class. Example: `t4_s08_o2_p113` holds stars of absolute magnitude 4 to 5.5, at 1,176 to 1,667 pc, in one patch of sky about 15° wide.

## Which stars a box holds

Star values come straight from Gaia DR3: distance is 1000 / parallax (mas), and absolute magnitude is `G + 5·log10(parallax) − 10`. Dust is not corrected for.

| Tier | Absolute magnitude | Can hold stars at |
|---|---|---|
| 0 | brighter than −0.5 | 550–12,500 pc |
| 1 | −0.5 to 1 | 275–12,500 pc |
| 2 | 1 to 2.5 | 138–6,918 pc |
| 3 | 2.5 to 4 | 69–3,467 pc |
| 4 | 4 to 5.5 | 67–1,738 pc |
| 5 | 5.5 to 7 | 67–871 pc |

Three more filters apply to every box:

- **`parallax_over_error > 5`**: the distance is known to better than 20%.
- **`G ≥ 8.2`**: brighter stars are in the base catalog `allsky_g82.bin`, which is always loaded. This gives the near end of the ranges above.
- **`G < 15.2`**: a limit on brightness *as seen from Earth*. It gives the far end of the ranges, and it is why distant regions lack faint stars. A box can only be complete where even its faintest stars pass this limit.

Stars closer than 67 pc are not in boxes. They are in `local_65pc.bin`, which has an Earth-based limit of its own, `G < 12.5`.

## Shape of the boxes

Boxes are kept roughly as deep as they are wide by making shells thicker with distance. A patch of fixed angular size gets wider in proportion to distance. The shell edges grow by a similar factor each step, about 1.3 to 1.6, so the shape stays nearly the same everywhere.

| Shell | Distance (pc) | Depth (pc) | Width at order 1 / 2 (pc) | Order used |
|---|---|---:|---:|---|
| 0 | 67–100 | 33 | 43 / 21 | 1 |
| 3 | 220–295 | 75 | 132 / 66 | 1 |
| 5 | 417–588 | 172 | 257 / 129 | 1 |
| 6 | 588–833 | 245 | 364 / 182 | 1 for tiers 0–1, else 2 |
| 8 | 1,176–1,667 | 490 | 727 / 364 | 1 for tiers 0–1, else 2 |
| 10 | 2,381–3,333 | 952 | 1,462 / 731 | 1 for tiers 0–1, else 2 |
| 13 | 7,692–12,500 | 4,808 | 5,166 / 2,583 | 1 |

At order 1, depth is 0.57 to 0.93 of the width. At order 2, it is 1.3 to 1.7 of the width for the shells that use it. Other shell edges are in `SHELL_PLX_EDGES` in [src/gaia_hpx.rs](src/gaia_hpx.rs).

**The size is not constant.** Boxes grow with distance from the *Sun*, although the distance at which a star can be seen depends only on its absolute magnitude. Tier 5 stars are visible up to about 170 pc from the camera at the default limit, but tier 5 boxes grow from 33 pc deep near the Sun to 245 pc deep at 700 pc. The older Cartesian backend (`TieredMg`) has cubes of constant size per tier, 640 pc for tier 0 down to 20 pc for tier 5.

## Which boxes a view needs

`rank_visible_direct_hpx_bricks` in [src/gaia3d.rs](src/gaia3d.rs) goes through all tiers and shells, starting from the 12 patches of order 0 and descending. It keeps a box if:

1. its bounding box touches the view, and it passes the user's distance and focus cutoffs, and
2. the brightest star it *could* hold, at the box's nearest point to the camera, is brighter than the limit (`Mag Limit` + 0.7 in Data Viz mode).

Rule 2 is what makes this a hierarchy: luminous tiers are loaded from far away, faint ones only near the camera. Boxes that are kept but not on disk are shown as `?` and queued for download. Stars that the filters above exclude are never shown as missing.

## Download

`source_id` starts with the HEALPix pixel, so one patch of sky is one contiguous range of Gaia's primary key. ESA has to scan all sources in it whatever the other filters are, which takes 2–3 s or more, plus about 15 ms per 1,000 stars returned.

One query therefore fetches a *column*: an order 1 patch (29° wide) with all shells and tiers the view needs. If it needs any of shells 0–5, it gets all of them completely. [src/gaia_hpx_columns.rs](src/gaia_hpx_columns.rs) cuts the result into boxes. 48 columns cover the sky. Boxes without stars are saved as empty files, so they are known to be empty.

If a query reaches 2 million rows, nothing is saved from it. `.split` markers are written, and the 4 smaller patches are fetched instead. Boxes of different orders can exist side by side, and `HpxChunkIndex` finds whichever covers a place.

## On disk and in memory

- **File:** the magic bytes `G3D3`, a 32-bit star count, then 41 bytes per star: ID, position, distance, parallax error, absolute and apparent magnitude, color, layer. Positions are Galactic Cartesian parsecs with the Sun at 0.
- **RAM:** a box becomes a `StarBrick` with stars sorted by absolute magnitude, so drawing can stop at the first star too faint to be seen. Above 12 million stars, the boxes not seen for longest are dropped.
- **Video memory:** 24 bytes per star, uploaded once ([src/star_vram.rs](src/star_vram.rs)).

On 2026-12-26 the cache of the main checkout had 6,274 box files with 1.5 GB. Boxes with stars usually hold hundreds to tens of thousands of them. The largest one checked has 205,000.
