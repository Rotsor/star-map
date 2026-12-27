//! Hotkeys for all keyboard layouts.
//!
//! A key has a label, which depends on the layout, and a place. Browsers report both. Where the label is a
//! Latin letter, hotkeys go by it: on a French keyboard, `M` is the key that says so. Cyrillic, Greek and
//! other layouts have no such letters, and there the place counts: `М` or `Ь`, the key where `M` is on an
//! American keyboard. The desktop version of eframe does this itself, but the web version drops such keys.
//!
//! It also never says where a key is, which `controls.rs` needs for the keys to fly with.

use egui::{Event, Key, Modifiers};

/// A key that was pressed or released.
#[derive(Debug, Clone, PartialEq)]
pub struct Stroke {
    /// By the layout of the keyboard, if egui has a name for it.
    label: Option<Key>,
    /// By its place on the keyboard.
    place: Option<Key>,
    pressed: bool,
    modifiers: Modifiers,
}

impl Stroke {
    /// From `key` and `code` of a `KeyboardEvent`.
    pub fn new(key: &str, code: &str, pressed: bool, modifiers: Modifiers) -> Self {
        // These have a prefix in browsers, but not in egui.
        let name = ["Key", "Digit", "Numpad"].iter().find_map(|p| code.strip_prefix(p)).unwrap_or(code);
        Self { label: Key::from_name(key), place: Key::from_name(name), pressed, modifiers }
    }
}

/// Complete what eframe has collected since the last frame.
pub fn complete(events: &mut Vec<Event>, strokes: impl IntoIterator<Item = Stroke>, is_focused: bool) {
    for Stroke { label, place, pressed, modifiers } in strokes {
        let Some(place) = place else { continue };
        if label.is_some() {
            let same = events.iter_mut().find_map(|e| match e {
                Event::Key { key, physical_key: physical_key @ None, pressed: p, .. }
                    if Some(*key) == label && *p == pressed => Some(physical_key),
                _ => None,
            });
            if let Some(physical_key) = same {
                *physical_key = Some(place);
            }
        } else if is_focused || !pressed {
            let physical_key = Some(place);
            events.push(Event::Key { key: place, physical_key, pressed, repeat: false, modifiers });
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub use listener::Keys;

#[cfg(target_arch = "wasm32")]
mod listener {
    use super::Stroke;
    use std::cell::RefCell;
    use std::rc::Rc;
    use wasm_bindgen::prelude::*;
    use web_sys::KeyboardEvent;

    /// All keys since the last frame.
    #[derive(Default)]
    pub struct Keys(Rc<RefCell<Vec<Stroke>>>);

    impl Keys {
        pub fn listen(ctx: &egui::Context) -> Self {
            let keys = Self::default();
            let Some(window) = web_sys::window() else { return keys };
            for (name, pressed) in [("keydown", true), ("keyup", false)] {
                let (list, ctx) = (keys.0.clone(), ctx.clone());
                let listener = Closure::<dyn FnMut(KeyboardEvent)>::new(move |e: KeyboardEvent| {
                    // Part of a character that is not finished yet.
                    if e.is_composing() || e.key_code() == 229 {
                        return;
                    }
                    let modifiers = egui::Modifiers {
                        alt: e.alt_key(),
                        ctrl: e.ctrl_key(),
                        shift: e.shift_key(),
                        mac_cmd: e.meta_key(),
                        command: e.ctrl_key() || e.meta_key(),
                    };
                    list.borrow_mut().push(Stroke::new(&e.key(), &e.code(), pressed, modifiers));
                    ctx.request_repaint();
                });
                // Before eframe, which may keep the event from others.
                let function = listener.as_ref().unchecked_ref();
                let _ = window.add_event_listener_with_callback_and_bool(name, function, true);
                // It lives as long as the page.
                listener.forget();
            }
            keys
        }

        /// Call this with all input before egui gets it.
        pub fn complete(&self, input: &mut egui::RawInput) {
            super::complete(&mut input.events, self.0.borrow_mut().drain(..), input.focused);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(strokes: &[(&str, &str)], is_focused: bool) -> Vec<(Key, Option<Key>)> {
        // Like eframe does it.
        let event = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let mut events: Vec<Event> =
            strokes.iter().filter_map(|(key, _)| Key::from_name(key)).map(event).collect();
        let strokes = strokes.iter().map(|(key, code)| Stroke::new(key, code, true, Modifiers::NONE));
        complete(&mut events, strokes, is_focused);
        let key = |e: Event| match e {
            Event::Key { key, physical_key, .. } => (key, physical_key),
            _ => unreachable!(),
        };
        events.into_iter().map(key).collect()
    }

    #[test]
    fn test_hotkeys_work_in_all_layouts() {
        let same = |key| (key, Some(key));
        // Russian: the places of G, W and X, also with Shift or Caps Lock, and digits.
        assert_eq!(seen(&[("п", "KeyG"), ("Ц", "KeyW"), ("ч", "KeyX")], true), [Key::G, Key::W, Key::X].map(same));
        assert_eq!(seen(&[("0", "Digit0"), ("0", "Numpad0")], true), [same(Key::Num0); 2]);
        // American
        assert_eq!(seen(&[("g", "KeyG"), ("Tab", "Tab")], true), [Key::G, Key::Tab].map(same));
        // French: letters go by their labels, but one can still tell where they are. Digits need Shift there.
        assert_eq!(seen(&[("z", "KeyW")], true), [(Key::Z, Some(Key::W))]);
        assert_eq!(seen(&[("à", "Digit0")], true), [same(Key::Num0)]);
        // Keys that are no hotkeys, and those for other parts of the page.
        assert_eq!(seen(&[("Shift", "ShiftLeft"), ("Dead", "")], true), []);
        assert_eq!(seen(&[("п", "KeyG")], false), []);
    }
}
