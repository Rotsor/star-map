//! An even time between frames on Windows.
//!
//! With the vsync of Vulkan, a driver of NVIDIA handed out the images in bursts: 2, 3, 9, and then 52 ms (measured on
//! 2026-12-30). That is 60 frames per second on average, but looks like 20. DirectX 12 is even, but needs 13 s to
//! compile the shaders of the haze. So the window has no vsync, and waits for the desktop to show a frame instead.

use std::time::{Duration, Instant};

/// Whether the window should leave vsync to the graphics driver.
pub const DRIVER_WAITS: bool = !cfg!(windows);

/// Frames after a pause of this length need not wait: they are the first ones after an input.
const PAUSE: Duration = Duration::from_millis(40);
/// Without a desktop to wait for, such as in some remote sessions.
const USUAL: Duration = Duration::from_micros(16_667);

#[cfg(windows)]
fn wait_for_desktop() -> bool {
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmFlush() -> i32;
    }
    // SAFETY: it has no arguments, and only waits.
    unsafe { DwmFlush() >= 0 }
}

/// Wait until the screen is ready for another frame. `last` is when the frame before began.
pub fn wait(last: Option<Instant>) {
    let Some(since) = last.map(|t| t.elapsed()).filter(|t| !DRIVER_WAITS && *t < PAUSE) else { return };
    #[cfg(windows)]
    if wait_for_desktop() {
        return;
    }
    std::thread::sleep(USUAL.saturating_sub(since));
}
