# Phase 3 Handoff Plan: Direct Straight-to-HEALPix 3D Rendering

> **Target Workspace:** `c:\F-rescue\Work\star-map` (GitHub: `https://github.com/Rotsor/star-map`, branch `main`)  
> **Baseline Commit:** `23d3d7a` (`27/27` unit tests passing, `0` warnings in debug & release)

> **Status, 2026-12-26:** Phase 3 is implemented, and fetching and drawing were reworked on top of it. Where the sections below describe `HpxBandJob`, per-shell queries or synchronous loading, this replaces them:
>
> - **Fetching** ([src/gaia_hpx_columns.rs](src/gaia_hpx_columns.rs), [src/esa_tap.rs](src/esa_tap.rs)): the archive scans a pixel's whole `source_id` range whatever the parallax filter is, so one query per order-1 pixel (48 for the full sky) now fetches all shells and tiers the view needs. Shells `0..=5` always come complete; shells `6..=13` only with the tiers in view. The two Galactic-centre pixels (28 and 41) take 25-50 s as one query, so they are fetched as 4 parallel quarters. Results are binary FITS. Jobs are created first and started when an execution slot frees up; stalled requests are sent again.
> - **Loading** ([src/star_bricks.rs](src/star_bricks.rs)): 4 background threads read chunks into bricks sorted by absolute magnitude. Bricks out of view are evicted, least recently used first, above 12 million stars.
> - **Drawing** ([src/star_render.rs](src/star_render.rs), [src/star_gpu.rs](src/star_gpu.rs)): bricks are culled in parallel and drawn as GPU instances, with egui meshes as the fallback.
> - **Checks:** `--verify-hpx-columns`, `--bench-3d`, `--bench-3d-window`, `--bench-populate` (see `--help`).
> - **Default backend:** `DirectHpx` since 2026-12-26, confirmed by the user as section 3 asks. Since 2026-12-27 it is called `Dr3`, Gaia DR4 is the default, and `TieredMg`, `Legacy40pc` and their files in `src/` are gone.

---

## 1. Where We Are Today (Verified Baseline)

We have completed **Phase 1** (Scale-Invariant `M_G` Tiered Cartesian Octree) and **Phase 2** (Curved-Coordinate Tiered HEALPix L1 Cache + Bit-Exact Cartesian Reconstruction):

- **Option-A Scale-Invariant `M_G` Tiers (`2×` cube halving / `+1.5 mag` inverse-square step)** in [src/gaia_tiered.rs](src/gaia_tiered.rs):
  | Tier | Cartesian Size `L` | `M_G` Band | SQL `parallax * POWER(10, 0.2 * G)` | Valid Sun-Dist Ring |
  |-----:|-------------------:|------------|-------------------------------------|---------------------|
  | `T0` | `640 pc` | `(-∞, -0.5)` | `< 79.432823` | `549.54 .. 12,500 pc` |
  | `T1` | `320 pc` | `[-0.5, 1.0)` | `[79.432823, 158.489319)` | `275.42 .. 12,500 pc` |
  | `T2` | `160 pc` | `[1.0, 2.5)` | `[158.489319, 316.227766)` | `138.04 .. 6,918.31 pc` |
  | `T3` | `80 pc` | `[2.5, 4.0)` | `[316.227766, 630.957344)` | `69.18 .. 3,467.37 pc` |
  | `T4` | `40 pc` | `[4.0, 5.5)` | `[630.957344, 1258.925412)` | `66.67 .. 1,737.80 pc` |
  | `T5` | `20 pc` | `[5.5, 7.0)` | `[1258.925412, 2511.886432)` | `66.67 .. 870.96 pc` |

- **Curved HEALPix L1 Cache (`data/gaia3d/hpx_tiered/`)** in [src/gaia_hpx_tiered.rs](src/gaia_hpx_tiered.rs):
  - 14 contiguous parallax shells (`SHELL_PLX_EDGES` in [src/gaia_hpx.rs](src/gaia_hpx.rs): `[15.0, 10.0, 6.67, 4.54, 3.385, 2.40, 1.70, 1.20, 0.85, 0.60, 0.42, 0.30, 0.20, 0.13, 0.08]` mas = `66.67 .. 12,500 pc`).
  - **Zero spatial duplication**, **0% cone waste**, and **zero magnitude padding** (`G ∈ [8.20, 15.20)` constant across all tiers!).
  - **Single-pass multi-tier band fetching (`HpxBandJob`)**:
    - Shells `0..=5` (`67–588 pc`): `HpxBand::AllTiers` — **1 ESA query** fills `T0..T5` together (`s0..=s1`: `o0`, `s2..=s3`: `o1`, `s4..=s5`: `o2`), split locally in 64-bit precision (`parse_gaia_csv_by_tier`).
    - Shells `6..=13` (`588–12,500 pc`): `HpxBand::BrightT0T1` (`o0` for `s6..=s9`, `o1` for `s10..=s13`) vs `HpxBand::DeepT2T5` (`o2` for `s6..=s7`, `o3` for `s8..=s13`).
  - **Bit-exact proof completed** (`roman-star-map --verify-hpx-tiered-local`):
    - **51,331 / 51,331 Cartesian cubes** and **2,485,670 / 2,485,670 real Gaia DR3 stars** verified **100.000% bit-perfect** (`0` missing, `0` extra, `0` single-bit diffs) in `6.39 s`.

- **Unconditional ESA `TAP/async` + Optional Auth + Query Logging** in [src/gaia3d.rs](src/gaia3d.rs) & [src/app.rs](src/app.rs):
  - All tiered HEALPix queries run unconditionally on ESA `TAP/async` (`run_esa_tap_async_with_label`), bypassing ESA's 150-job sync `503` queue, with `DELETE <job_url>` cleanup.
  - Optional ESA Gaia Archive login (`🔑 ESA Login` in 3D Catalogs panel, or `ESA_GAIA_USER` + `ESA_GAIA_PASS` env vars, or gitignored `data/gaia3d/esa_credentials.json`) attaches `JSESSIONID` and bumps concurrency `4 → 5`.
  - Every `TAP/async` call appends per-phase timings (`submit`, `queued`, `exec`, `dl`, `polls`, `rows`, `bytes`, `status`, `auth`, `sql`) to `data/gaia3d/tap_query.log`.

- **Live A/B Cache Switcher** in [src/gaia3d.rs](src/gaia3d.rs) & [src/app.rs](src/app.rs):
  - `CacheBackend3D::{TieredMg, Legacy40pc}` flips instantaneously in the 3D Catalogs panel (`Copy View` supports `cache=tiered|legacy`).

---

## 2. Step 0 Before Writing Phase 3 Code: Inspect `data/gaia3d/tap_query.log`

The user ran the app specifically to collect real query timings. **First action in the next session:**
1. Read `data/gaia3d/tap_query.log` and summarize `queued` vs `exec` vs `dl` times grouped by `(band, shell, order)`.
2. Check if any `(band, shell)` order is slower than expected (e.g., if `order = 0` or `order = 1` is taking 20–40 s in `exec` while `order = 2` takes 3–5 s, or if ESA `queued` time dominates!).
3. Adjust `default_order_for_tier_shell` if warranted (and re-run `--verify-hpx-tiered-local` to re-confirm 100% bit-exactness in 6 s).

---

## 3. Phase 3 Implementation Plan: Direct Straight-to-HEALPix Rendering

### Goal
Add **`CacheBackend3D::DirectHpx`** (selectable alongside `Tiered M_G (Cart)` and `Legacy 40pc` for live A/B visual + traffic comparison!) that **culls, prioritizes, streams, renders, and visualizes missing data directly from curved 3D HEALPix bricks (`HpxTieredKey`)** — completely eliminating intermediate `data/gaia3d/tiered_cells/*.bin` materialization and eliminating the `covering_hpx_tiered_chunks_for_cell` boundary over-fetch!

### Step 3.1 — Exact 3D Geometry & Physics Bounds for a Curved `HpxTieredKey` Frustum ([src/gaia_hpx_tiered.rs](src/gaia_hpx_tiered.rs))

Add a geometry struct `HpxFrustum3D` for any `HpxTieredKey { tier, shell, order, ipix }`:

1. **Effective radial bounds `(d_near, d_far)`**:
   - Let `(p_lo, p_hi) = shell_plx_bounds(shell)`.
   - `d_near = (1000.0 / p_hi).max(spec.min_sun_dist_pc)`
   - `d_far  = (1000.0 / p_lo).min(spec.max_sun_dist_pc)`
   - If `d_far <= d_near + 0.1`, this `(tier, shell)` is empty (`None` — skip immediately!).

2. **Exact 3D Vertices & Conservative AABB (for `View3D::aabb_in_frustum`)**:
   - Use `crate::hips::healpix_cell_dxdy_to_icrs(order, ipix, dx, dy)` (already tested in [src/hips.rs](src/hips.rs)!) at the 4 corners `(0,0), (1,0), (1,1), (0,1)`, 4 edge midpoints `(0.5,0), (1,0.5), (0.5,1), (0,0.5)`, and center `(0.5,0.5)`.
   - Convert each ICRS unit vector to Galactic via `crate::wcs::icrs_to_galactic`.
   - Note: for `order = 0` (`~58.6°` wide), the spherical cap bulges outward past the chord between corners, so include a 3×3 sample grid `(dx, dy) ∈ {0, 0.5, 1}²` scaled by `d_near` and `d_far` (plus a tiny spherical-sagitta radial pad `1.0 / cos(half_subcell_angle)` on the outer cap, ~`1.04` at `o0`, `1.01` at `o1`) when computing the conservative Galactic AABB `((x0, x1), (y0, y1), (z0, z1))`.

3. **Conservative Closest Camera Distance `min_dist_to_point(eye)` & `brightest_possible_app_mag_from(eye)`**:
   - **Must be a strict lower bound** (never miss a visible star, AND exact `>= 8.2` from Earth `eye = (0, 0, 0)`!).
   - Clean, exact spherical-frustum distance lower bound:
     - Let `r_eye = eye.norm()`, `r_clamped = r_eye.clamp(d_near, d_far)`.
     - Check whether `eye`'s direction falls inside `(order, ipix)`:
       - Convert `galactic_to_icrs(eye.normalize())` → `(ra_rad, dec_rad)` → `cdshealpix::nested::get(order).hash(ra_rad, dec_rad) == ipix`.
       - **If inside the angular diamond**: `d_cam_near = (r_eye - r_clamped).abs()` (exact!).
       - **If outside the angular diamond**: compute the exact angular radius `theta_max` of the diamond around its center unit vector `u_c` (max angle from `u_c` to the 4 corners + 4 edge midpoints, plus small margin `0.02 rad` for `o0`), then `delta_theta = (angle(u_eye, u_c) - theta_max).max(0.0)`.
       - By the Law of Cosines, for ANY point `(r, u)` in the spherical cone `[d_near, d_far] × {angle(u, u_c) <= theta_max}`:
         - Shortest distance from `eye` to the ray at angle `delta_theta` is `r_proj = (r_eye * cos(delta_theta)).clamp(d_near, d_far)` →
           `d_cam_near = sqrt(r_eye² + r_proj² - 2 * r_eye * r_proj * cos(delta_theta))`!
       - Also enforce reverse triangle inequality: `d_cam_near = d_cam_near.max(d_near - r_eye).max(0.05)`.
     - Compute `brightest_possible_app_mag_from(eye)` with the **exact same 2-constraint formula** as `TieredCellKey`:
       - `m_from_tier = spec.mg_lo.map_or(-∞, |lo| lo + 5*log10(d_cam_near) - 5)`
       - `max_d_sun = d_far.min(d_cam_near + r_eye).max(d_cam_near)`
       - `m_from_g82 = 8.2 + 5 * log10(d_cam_near / max_d_sun)`
       - Return `m_from_tier.max(m_from_g82)`!
   - **Required Unit Test (matching `gaia_tiered.rs` rigor!)**:
     - Verify `brightest_possible_app_mag_from(earth) >= 8.1999` across ALL `(tier, shell, order, ipix)`!
     - Sample a `5×5×5` grid of `(dx, dy, r)` points inside curved bricks across all 6 tiers & orders `0..=3` from multiple camera positions, asserting `bound <= true_app_mag + 1e-6` for every single interior point!

### Step 3.2 — Top-Down Hierarchical Frustum Enumeration (Zero Brute Force!)

In `Gaia3DState::update_direct_hpx_streaming(rect, now)`:
- Loop `tier in 0..NUM_TIERS`, `shell in 0..NUM_SHELLS`:
  - Skip immediately if `[d_near, d_far]` is empty or outside `use_dist_cutoff` `[min_d, max_d]`.
  - Compute `phys_r = spec.mg_lo.map_or(CELL_MAX_CENTER_DIST_PC, |lo| 10^((vis_lim - lo + 5)/5))`.
  - Skip entire `(tier, shell)` if `(r_eye - r_eye.clamp(d_near, d_far)).abs() > phys_r`!
  - Let `target_order = default_order_for_tier_shell(tier, shell)`.
  - **Recursive traversal starting at `order = 0` (`ipix in 0..12`)**:
    - Test `view.aabb_in_frustum(node_aabb)` and `node.brightest_possible_app_mag_from(eye) < vis_lim` (and `use_focus_cutoff` distance to `pivot`).
    - If `cur_order < target_order` OR `self.known_hpx_splits.contains(&node_key)`:
      - Recurse into the 4 children `(cur_order + 1, ipix*4 + 0..4)`!
    - Else emit leaf `HpxTieredKey { tier, shell, order: cur_order, ipix }`!
- Notice:
  - Handles `.split` subdivided bricks automatically!
  - Visits only ~20–80 visible bricks total across the entire Milky Way in **`< 0.15 ms/frame`**!
  - **Zero intermediate Cartesian `.bin` files created or read!**
  - Datasets loaded straight into `self.datasets` under key `format!("hpx_{}_{}_{}_{}", tier, shell, order, ipix)` (`rebuild_flat_stars()` selects prefix `"hpx_"` when `cache_backend == CacheBackend3D::DirectHpx`, `"tcell_"` for `TieredMg`, `"cell_"` for `Legacy40pc`).
  - Uncached bricks enqueue `HpxBandJob::for_chunk(hk)` through the exact same unconditional `TAP/async` worker pool (`4` anon / `5` authenticated slots)!

### Step 3.3 — Curved 3D Missing-Data Visualization (All 5 Modes!)

Extend `UnloadedBox` (or add `UnloadedVolume::Cartesian(UnloadedBox) | UnloadedVolume::CurvedHpx(HpxTieredKey, bool)`) in [src/gaia3d.rs](src/gaia3d.rs):
- **`Off`**: Draw nothing.
- **`TranslucentCubes` (Curved Spherical Frustums)**:
  - Render the 4 radial edges `(d_near → d_far)` and the 2 curved spherical diamond caps (subdividing each diamond edge into `4` segments via `healpix_cell_dxdy_to_icrs` for `order <= 1`, `2` segments for `order >= 2`, clipped via `view.project_segment`!).
  - Draw translucent tinted faces (with interior-wall flip if `eye` is inside the frustum!) and guarantee `in_flight` blue frustums are never dropped by `MAX_CUBES`.
- **`VisiblePartsQuestionMarks` / `WholeCubeQuestionMarks`**:
  - Pure uniform Poisson sampling inside the curved brick:
    - `(dx, dy) ∈ [0, 1)²` → `u = icrs_to_galactic(healpix_cell_dxdy_to_icrs(order, ipix, dx, dy))`
    - Volume-uniform radius `d = (d_near³ + u_r * (d_far³ - d_near³))^(1/3)` → `p = u * d`!
    - Sample `M_G` inside `[m_lo_eff, m_hi_eff)` exactly like `TieredMg`!
- **`FogOfWar`**:
  - Same volume-uniform `(dx, dy, d)` puff sampling, puff radius scaled to the brick's local width `~0.5 * (d_far - d_near).min(d * angular_width)`.

### Step 3.4 — Verification & A/B Comparison

1. **Automated Equivalence Test**:
   - Using our local `data/gaia3d/hpx_tiered/` + `data/gaia3d/tiered_cells/` (or synthetic stars), verify that for the exact same camera pose & `m_lim`, once visible bricks/cubes are loaded, the set of stars inside the camera frustum with `app_mag <= m_lim` rendered by `DirectHpx` is **100% identical** to `TieredMg` (Cartesian)!
2. **Traffic & UX Comparison**:
   - Wire `CacheBackend3D::DirectHpx` as the 3rd pill in the 3D Catalogs panel (`[Direct HPX] [Tiered Cart] [Legacy 40pc]`, `cache=hpx|tiered|legacy` in `Copy View`).
   - Compare live:
     - Number of queued/fetched `HpxBandJob`s for the same viewport (Direct HPX needs **zero** neighbor-cube over-fetching because a Cartesian cube straddling a HEALPix seam used to pull 2–4 extra HEALPix chunks just to complete one cube!).
     - Instant disk load speed (zero Cartesian materialization & zero `tiered_cells/` duplicate storage on disk!).
   - Once the user confirms `DirectHpx` matches or beats `TieredMg` visually and in traffic, make `DirectHpx` the default (and optionally retire `TieredMg` / `Legacy40pc` later if requested).

---

## 4. Critical Project Constraints & Gotchas (Do Not Violate!)

1. **Never kill a running `roman-star-map.exe`**: Always rotate `target\release\roman-star-map.exe` to `roman-star-map.old_<timestamp>.exe` before `cargo build --release`.
2. **Windows PowerShell 5.1**: Do NOT use `&&` or `||`; use `; if ($LASTEXITCODE -eq 0) { ... }`.
3. **Zero Compiler Warnings**: Both `cargo test` and `cargo build --release` must produce `0` warnings.
4. **ESA SQL Pitfalls Already Solved**:
   - **Always pass `("MAXREC", N)`** in POST form (anonymous default silently truncates at 50,000!).
   - **Never use `LOG10(parallax)` in ESA `WHERE`** (causes HTTP `500` when Postgres evaluates negative-parallax rows first); always use `parallax * POWER(10, 0.2 * phot_g_mean_mag)`.
   - **Always use ESA `TAP/async` unconditionally** (with `DELETE <job_url>` cleanup and `JSESSIONID` cookie support); never fall back to `TAP/sync`.
   - **Do not mix GAVO `gaia.dr3lite` and ESA `gaiadr3.gaia_source`** in bit-exact diffs (`dr3lite` truncates `parallax` to `float4`).
5. **Existing Reusable Utilities Already in the Codebase**:
   - `crate::hips::healpix_cell_dxdy_to_icrs(order, ipix, dx, dy)` in [src/hips.rs](src/hips.rs) — exact continuous `(dx, dy) ∈ [0, 1]²` mapping inside any HEALPix NESTED cell!
   - `View3D::aabb_in_frustum` and `View3D::project_segment` in [src/gaia3d.rs](src/gaia3d.rs).
   - `compare_star_sets_bit_exact` in [src/gaia_hpx.rs](src/gaia_hpx.rs).
   - `data/gaia3d/tap_query.log` — live per-phase ESA timing log.
