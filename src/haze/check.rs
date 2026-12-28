//! `--haze-light`: what the desktop app shows of a view, so that `tools/compare-frames.mjs` can compare it with a
//! perfect frame, as it does with the web version.

use crate::gaia3d::{CacheBackend3D, Gaia3DState};
use crate::gaia3d_ui::apply_view;
use crate::star_render::{dots_in_view, settle_haze};
use anyhow::{anyhow, ensure, Context, Result};
use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

/// Cells of the result, and points in each.
const CELLS: [usize; 2] = [360, 225];
const CELL: usize = 4;
const TIME_LIMIT: Duration = Duration::from_secs(60);

/// Go to these views, one after the other as a user would, and write a file for each: a line of JSON, then the light of
/// the dots and of the haze in cells, as three `f32` each, without the exposure.
pub fn write_light(data_root: &Path, views: &[(&str, &Path)]) -> Result<()> {
    let ctx = egui::Context::default();
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, (CELLS.map(|n| (n * CELL) as f32)).into());
    let mut state = Gaia3DState::new(data_root, None);
    // For a folder, this only leaves out the catalogs that are not on disk.
    state.set_offline_mode(!matches!(state.dr4.source, crate::dr4_source::Dr4Source::Server(_)));
    state.set_cache_backend(CacheBackend3D::Dr4);
    state.enable_haze(&ctx);
    state.ensure_default_loaded();
    for (view, out) in views {
        write_view(&ctx, &mut state, rect, view, out).with_context(|| view.to_string())?;
    }
    Ok(())
}

fn write_view(ctx: &egui::Context, state: &mut Gaia3DState, rect: egui::Rect, view: &str, out: &Path) -> Result<()> {
    ensure!(apply_view(state, view).0, "this is no view");
    let start = Instant::now();
    let mut calm = 0;
    while calm < 10 && start.elapsed() < TIME_LIMIT {
        let now = ctx.input(|i| i.time) + start.elapsed().as_secs_f64();
        state.poll_background(now);
        state.update_visible_cell_streaming(rect, now);
        if let Some(e) = state.dr4.problem() {
            return Err(anyhow!(e));
        }
        let is_done = state.dr4.open.is_some()
            && state.dr4.opening.is_none()
            && !state.bricks.has_old()
            && state.dr4.wants_no_dust() == state.dr4.is_without_dust()
            && state.disk_loads_pending == 0
            && state.active_unloaded_count() == 0
            // The bright stars of DR3 come from ESA, which can take minutes, and are not shown.
            && state.loading_keys.iter().all(|key| key == "allsky");
        calm = if is_done { calm + 1 } else { 0 };
        std::thread::sleep(Duration::from_millis(2));
    }
    ensure!(calm >= 10, "the stars take too long to load");
    ensure!(state.datasets.contains_key("hipparcos"), "the catalog of Hipparcos is not in the data folder");
    let stars_after = start.elapsed();
    let view = state.camera.build_view(rect);
    let (haze, is_complete) = settle_haze(ctx, &view, state);
    let haze = haze.with_context(|| {
        let why = state.no_haze_because().or(state.haze_error().map(str::to_string));
        format!("there is no haze: {}", why.unwrap_or_default())
    })?;
    let haze_after = start.elapsed() - stars_after;

    let unexposed = 2f32.powf(-state.settings.exposure_ev);
    let at = |x: usize, y: usize| y * CELLS[0] + x;
    let mut light = [vec![[0f32; 3]; CELLS[0] * CELLS[1]], vec![[0f32; 3]; CELLS[0] * CELLS[1]]];
    let dots = dots_in_view(ctx, &view, state);
    for (star, pos) in &dots {
        let [x, y] = [pos.x, pos.y].map(|v| (v / CELL as f32) as usize);
        if x < CELLS[0] && y < CELLS[1] {
            let to = &mut light[0][at(x, y)];
            (0..3).for_each(|c| to[c] += star.flux * star.rgb[c] * unexposed);
        }
    }
    let cells = haze.cells().context("the graphics card has failed")?;
    let cell = haze.cell_px as usize;
    // Cells of the haze are larger or smaller than these.
    let part = cell.min(CELL);
    let scale = (part * part) as f32 * haze.exposure * unexposed;
    for y in 0..CELLS[1] * CELL / part {
        for x in 0..CELLS[0] * CELL / part {
            let from = cells[(y * part / cell + 2) * haze.size[0] as usize + x * part / cell + 2];
            let to = &mut light[1][at(x * part / CELL, y * part / CELL)];
            (0..3).for_each(|c| to[c] += from[c] * scale);
        }
    }
    let stats = state.haze_stats();
    let report = serde_json::json!({
        "complete": is_complete,
        "device": state.haze_device(),
        "loaded": state.bricks.star_count(CacheBackend3D::Dr4),
        "drawn": dots.len(),
        "mb": stats.map_or(0.0, |s| s.downloaded as f64 / 1e6),
        "fits": stats.and_then(|s| s.fits),
        "seconds": [stars_after.as_secs_f64(), haze_after.as_secs_f64()],
        "haze_mb": stats.map(|s| s.bytes.map(|b| b as f64 / 1e6)),
    });
    let mut file = std::fs::File::create(out).with_context(|| out.display().to_string())?;
    writeln!(file, "{report}")?;
    for part in &light {
        file.write_all(bytemuck::cast_slice(part))?;
    }
    println!("{report}");
    // The time goes on for the next view.
    let time = ctx.input(|i| i.time) + start.elapsed().as_secs_f64() + 1.0;
    ctx.input_mut(|i| i.time = time);
    Ok(())
}
