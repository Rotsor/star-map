//! The 3D map as a web page. It shows Gaia DR4 from the chunk files on a web server, like the desktop app
//! does by default. See `docs/web.md`.
//!
//! - `web/index.html` is the page, and `cargo xtask web` builds it.
//! - [`hipparcos`] has the few stars that Gaia lacks.
//! - [`decode`] turns chunks of [`crate::dr4_chunks`] into stars for the graphics card, in web workers
//!   (`web/worker.js`) that [`loader`] gives work to.
//! - [`state`] decides what to load for the current view, and [`view`] what to draw of it.
//! - [`gpu`] has the stars in video memory and draws them with WebGPU. Its shaders do most of the work.
//! - [`haze`] has the haze of the Milky Way, [`pieces`] says which parts of it to keep in video memory, and [`timers`] measures how long it takes.
//! - [`interface`] draws labels and menus to an image, so that light can spill over them.
//! - [`keys`] makes hotkeys work in all keyboard layouts.
//! - [`app`] is the window with its panels. Most of that is shared with the desktop app.
//!
//! The desktop app contains only the parts that its tests can check, and the export of Hipparcos stars.

#[cfg(any(test, target_arch = "wasm32"))]
mod decode;
pub mod hipparcos;
#[cfg(any(test, target_arch = "wasm32"))]
mod keys;
#[cfg(any(test, target_arch = "wasm32"))]
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod pieces;

#[cfg(target_arch = "wasm32")]
mod app;
#[cfg(target_arch = "wasm32")]
mod gpu;
#[cfg(target_arch = "wasm32")]
mod haze;
#[cfg(target_arch = "wasm32")]
mod interface;
#[cfg(target_arch = "wasm32")]
mod loader;
#[cfg(target_arch = "wasm32")]
mod state;
#[cfg(target_arch = "wasm32")]
mod timers;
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
