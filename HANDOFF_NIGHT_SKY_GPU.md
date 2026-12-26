# Handoff: draw Realistic Night-Sky on the GPU

> **Status: done** (2026-12-26). The rest of this file is the original plan. The shaders are in [src/night_gpu.rs](src/night_gpu.rs), drawing the shared stars is in [src/star_vram.rs](src/star_vram.rs).
>
> - All 11 Night-Sky views of `--verify-gpu-stars` have the same star count as the CPU and differ by at most 4/255. At most 28 of 2.9 million pixels are off by more than 2/255.
> - The float image is `RGBA16F`. It passed the same comparison as `RGBA32F` with half the memory.
> - Below full resolution, the last shader tone-maps four pixels and then filters them, which needs no 8-bit texture in between.
> - If one mode fails on the GPU, only that mode falls back to the CPU.
> - Median frame times of `--bench-3d-window` at 2160×1350 px, GPU / CPU, on a computer busy with other programs: +3 EV 7 / 18 ms, +6 EV 9 / 40 ms, +6 EV to magnitude 13 11 / 113 ms.
> - Not measured: the near-4K view of the table below, and graphics cards other than an RTX 4070 Ti SUPER.

**Goal:** Night-Sky mode should look exactly as it does now, but project, add up and tone-map its stars on the GPU, as Data Viz mode already does for its sprites. The CPU version stays as the fallback and as the reference to test against.

**Baseline:** commit `f89e919` plus the changes of 2026-12-26 (GPU projection for Data Viz, new Night-Sky renderer). If `git log` does not show them yet, they are uncommitted in the working tree: do not discard them. 56/56 tests pass, without compiler warnings.

## Why

All of Night-Sky's star work is on the CPU; the GPU only shows the finished image. Time per frame from Earth towards the Galactic centre, on a Ryzen 5 5600X:

| View | Faintest star | Stars drawn | Near-4K view (3270×2040 px) | Window (1590×1275 px) |
|---|---|---:|---:|---:|
| +3 EV | Auto (8.8) | 27,000 | 10 ms | 6 ms |
| +6 EV | Auto (11.0) | 300,000 | 38 ms | 25 ms |
| +6 EV | 13.0 | 1,384,000 | 97 ms | 70 ms |
| +6 EV | 14.7 | 1,892,000 | 123 ms | 87 ms |

- Star counts are for the near-4K view. In the last two rows 215 and 582 chunks were not in the local cache, so complete data costs more.
- About 60% of the time goes into adding up and tone-mapping the image, the rest into projecting stars. Both have to move.
- For comparison, Data Viz draws 1.6 million stars from video memory in about 4 ms per frame.
- The haze of the Milky Way (`Faintest Star` slider well beyond Auto) is what makes this worth doing.

## What exists

- [src/night_sky.rs](src/night_sky.rs): the look. `exposed_flux` (exposure and limiting magnitude, first in the pipeline), `Optics` (dot, halo and spikes, the same for every star), `render` (CPU, in bands of 16 rows), `ToneMap`.
- [src/star_render.rs](src/star_render.rs): `render_night_sky` picks bricks, projects on the CPU, calls `night_sky::render` and shows the texture. `visible_bricks` returns each visible brick with the number of leading stars that can matter; bricks are sorted brightest first.
- [src/star_vram.rs](src/star_vram.rs): `StarVram` keeps bricks in video memory as 24 bytes per star (position, absolute magnitude, parallax error, color) and draws prefixes of them as `GL_POINTS`. Upload budget, eviction, error handling and the split camera position are solved there. **The stored data is enough for Night-Sky, so both modes can share it.**
- [src/star_verify.rs](src/star_verify.rs): `--verify-gpu-stars` compares screenshots of both paths.
- `Gaia3DState::cpu_projection_reason()` decides on the fallback (switched off, `--cpu-stars`, old OpenGL, jitter experiment, GPU failure).

## Plan

1. **Float image.** Create a framebuffer with a float color texture, the size and origin that `render_night_sky` computes today (whole physical pixels; `night_resolution` scales it). Clear it to 0 and blend with `ONE, ONE`. Start with `RGBA32F` (about 107 MB near 4K). `RGBA16F` needs half of that and rounds each addition to about 1/2048 of the pixel's value, which is probably fine: try it once the comparison in step 6 works. Check framebuffer completeness, and fall back to the CPU if it fails.
2. **Dots.** A second program in `StarVram`, using the same uploaded pages. The vertex shader does the cutoffs and projection of the existing one, then `exposed_flux` with the *distance* to the camera (not the depth), the color as `unit_luminance_color`, and the point size from `dot_reach`. The fragment shader takes the pixel's share of the light from the table in `Optics::dot`, uploaded as a small texture and looked up by the star's subpixel position. Use `gl_FragCoord` and a `flat` star position rather than `gl_PointCoord`, to hit the same pixels as the CPU.
3. **Halos and spikes.** Only stars brighter than `Optics::glow_mag` have them, a small part of all stars. Collect those on the CPU as today, including the ones outside the view (`max_glow_points`), and draw them as instanced quads: one per halo, one thin rotated quad per spike line. Do not use points for these: they reach 600 points from the star, beyond point size limits, and points may disappear when their center leaves the view.
4. **Tone mapping.** A full-screen pass over the float texture that does what `ToneMap::map` does and writes sRGB values directly (egui disables `FRAMEBUFFER_SRGB`). Sample with nearest at full resolution and linear below. The CPU path filters *after* tone mapping, so below full resolution either accept a small difference or tone-map into an 8-bit texture first.
5. **Wiring.** The image must stay the first shape of the 3D view, below all overlays. Take star counts from `StarCounter` and the star under the pointer from a small CPU search like `pick_sprite`; `render_night_sky` gets both from its CPU projection today. Show the `Star projection: GPU / CPU` switch in the Night-Sky controls too; it is only in the Data Viz branch of `src/app.rs` now.
6. **Checks.** Add Night-Sky views to `--verify-gpu-stars`: 0, +3 and +6 EV, `Faintest Star` 13, all three glow shapes, 50% resolution, a bright star just outside the view, a distance slice, and a camera far from the Sun. Differences should be rounding only, so aim for 2/255, not the 8/255 of the sprites. Then compare `--bench-3d-window` before and after; its last stage is Night-Sky, and a stage with `night_mag_limit: Some(13.0)` is worth adding.

## Easy to get wrong

- Inside an egui paint callback, drawing goes to egui's own framebuffer with its viewport and scissor. Save and restore all three around the offscreen pass, and turn the scissor test off for it. `intermediate_fbo()` of egui_glow 0.31 is always `None`.
- Light is per square *point*: multiply by `px_per_point²`, or brightness changes with the resolution setting.
- Brightness must not depend on what else was loaded before. Stars fade out between 0.5 magnitudes above and below the limit; nothing beyond may be drawn.
- `f32` positions are too coarse far from the Sun. Keep the `u_eye_hi` / `u_eye_lo` subtraction.
- Uploads are limited to 1 million stars per frame. Request repaints while `uploads_pending()`, as Data Viz does.
- With `Faintest Star` at 14.7 the visible bricks can exceed the 12 million star budget in memory. Visible bricks are never evicted, so watch video memory (24 bytes per star).

## Working rules

- The app may be running from `target/release`. Never kill it; if it blocks a build, rename the `.exe` first.
- Test scripts that only read should pass `offline=1` in `--view`, so that they do not download into the user's cache.
- Do not build a copy of the source with a shared `CARGO_TARGET_DIR` without touching its files first: Cargo can take the other copy's program for up to date.

## Not part of this

- Stars without a reliable distance (parallax error above 20%) or fainter than magnitude 15.2 are not in the data, so the haze is dimmer than the real Milky Way, most of all towards the bulge.
