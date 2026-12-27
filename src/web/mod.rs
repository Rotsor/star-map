//! The 3D map as a web page. It shows Gaia DR4 from the packed files on a web server, like the desktop app
//! does by default. See `docs/web.md`.
//!
//! - `web/index.html` is the page, and `cargo xtask web` builds it.
//! - [`start_files`] are small files that the page needs first. `--export-web` of the desktop app makes them.
//! - [`decode`] turns blocks of the packed files into stars for the graphics card, in web workers
//!   (`web/worker.js`) that [`loader`] gives work to.
//! - [`state`] decides what to load for the current view, and [`view`] what to draw of it.
//! - [`gpu`] has the stars in video memory and draws them with WebGPU. Its shaders do most of the work.
//! - [`app`] is the window with its panels. Most of that is shared with the desktop app.
//!
//! The desktop app contains only the export and the parts that its tests can check.

#[cfg(any(test, target_arch = "wasm32"))]
mod decode;
mod start_files;

#[cfg(not(target_arch = "wasm32"))]
pub mod export;

#[cfg(test)]
fn decompress(data: &[u8], bytes: usize) -> anyhow::Result<Vec<u8>> {
    Ok(zstd::bulk::decompress(data, bytes)?)
}

#[cfg(target_arch = "wasm32")]
mod app;
#[cfg(target_arch = "wasm32")]
mod gpu;
#[cfg(target_arch = "wasm32")]
mod loader;
#[cfg(target_arch = "wasm32")]
mod state;
#[cfg(target_arch = "wasm32")]
mod view;
#[cfg(target_arch = "wasm32")]
mod worker;

#[cfg(target_arch = "wasm32")]
pub use {
    app::main,
    state::Gaia3DState,
    view::{draw_realistic_error_bars, render_night_sky, render_star_sprites, StarHit},
    worker::decompress,
};
