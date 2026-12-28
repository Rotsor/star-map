//! The haze of the Milky Way: the light of all stars that are too faint for a dot, as trees of soft blobs. See
//! `docs/dr4/haze.md`.
//!
//! - [`gpu`] chooses and draws the blobs with compute shaders (WebGPU), and [`pieces`] says which parts of the trees
//!   to keep in video memory.
//! - [`stars`] has what these shaders need of single stars.
//! - Both web and desktop run on `wgpu`. On desktop, `desktop` shares the window's `wgpu::Device` (or creates a
//!   headless one for CLI tools like `--haze-light`), and `files` gets the pages. The result is one small image.

#[cfg(not(target_arch = "wasm32"))]
pub mod check;
#[cfg(not(target_arch = "wasm32"))]
pub mod desktop;
#[cfg(not(target_arch = "wasm32"))]
pub mod files;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub mod gpu;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub mod pieces;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub mod stars;
