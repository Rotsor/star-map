//! When the browser was ready for new pictures, to tell slow frames from pauses in which nothing had to be drawn.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use wasm_bindgen::prelude::*;

/// Listens to every frame of the browser, whether or not the map draws in it.
///
/// This wakes the browser no more often than eframe 0.31 does, which asks for every frame itself. If a later version
/// sleeps while nothing changes, this has to change too, or it would keep the page awake just for the FPS meter.
pub struct Ticks {
    /// Times of the last two, the latest one first, in seconds as in egui's `InputState::time`.
    last: Rc<Cell<[f64; 2]>>,
}

impl Ticks {
    /// Call this before eframe asks for its first frame. The browser keeps the order, so each tick is then noted
    /// before the map draws.
    pub fn listen() -> Self {
        let last = Rc::new(Cell::new([f64::NEG_INFINITY; 2]));
        let noted = last.clone();
        let listener = Rc::new(RefCell::new(None::<Closure<dyn FnMut(f64)>>));
        let again = listener.clone();
        // It refers to itself, and so lives as long as the page.
        *listener.borrow_mut() = Some(Closure::new(move |ms: f64| {
            noted.set([ms / 1000.0, noted.get()[0]]);
            request(&again);
        }));
        request(&listener);
        Self { last }
    }

    /// Whether the map has let a frame of the browser pass since this time, because it had nothing to draw. One tick
    /// after it is that of the current frame. When the map is slow, the browser's frames are late as well.
    pub fn was_idle_since(&self, time: f64) -> bool {
        self.last.get()[1] > time
    }
}

fn request(listener: &RefCell<Option<Closure<dyn FnMut(f64)>>>) {
    if let (Some(window), Some(f)) = (web_sys::window(), &*listener.borrow()) {
        let _ = window.request_animation_frame(f.as_ref().unchecked_ref());
    }
}
