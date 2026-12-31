//! Keys, mouse and fingers of the pilot. Keys count by their places, so that they are the same in all layouts.

use egui::{pos2, vec2, Align2, Color32, FontId, Key, Pos2, Rect, Stroke, TouchId, TouchPhase, Vec2};
use std::collections::HashSet;

/// What the pilot wants in this frame.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Input {
    /// From -1 to 1: the nose up, the right wing down, the nose to the right.
    pub pitch: f32,
    pub roll: f32,
    pub yaw: f32,
    /// Change of the throttle: -1, 0 or 1.
    pub throttle: f32,
    pub fire: bool,
    pub boost: bool,
    /// Go close to the star, as long as it is held.
    pub skim: bool,
    /// These were pressed just now.
    pub missile: bool,
    pub next_target: bool,
    /// Let the station land the ship.
    pub dock: bool,
    pub chart: bool,
}

const TOUCH_STICK: f32 = 58.0;
const BUTTON: f32 = 30.0;
const BUTTONS: [&str; 7] = ["FIRE", "BOOST", "STAR", "DOCK", "CHART", "+", "-"];

#[derive(Default)]
pub struct Pilot {
    held: HashSet<Key>,
    /// The mouse holds the stick. Arrow keys take it back.
    pub mouse_steers: bool,
    /// Where the stick is, right and up, for the instruments.
    pub stick: Vec2,
    pub is_touch: bool,
    fingers: Vec<(TouchId, Pos2, Option<usize>)>,
    /// The mouse button went down on the sky.
    fires: bool,
}

/// Middle of each button, and of the stick, on touch screens.
fn places(sky: Rect) -> ([Pos2; 7], Pos2) {
    let (r, b) = (sky.right(), sky.bottom());
    let buttons = [
        pos2(r - 50.0, b - 50.0), pos2(r - 122.0, b - 42.0), pos2(r - 46.0, b - 124.0), pos2(r - 112.0, b - 110.0),
        pos2(r - 40.0, sky.top() + 40.0), pos2(sky.left() + 38.0, b - 232.0), pos2(sky.left() + 38.0, b - 164.0),
    ];
    (buttons, pos2(sky.left() + 84.0, b - 78.0))
}

impl Pilot {
    /// Forget what is held down, for example while a menu is open.
    pub fn release(&mut self) {
        self.held.clear();
        self.fingers.clear();
        self.fires = false;
        self.stick = Vec2::ZERO;
    }

    pub fn read(&mut self, ctx: &egui::Context, sky: Rect, inverted: bool) -> Input {
        let mut input = Input::default();
        ctx.input(|i| {
            if !i.focused {
                self.release();
                return;
            }
            let mut touched = false;
            for e in &i.events {
                match e {
                    egui::Event::Key { key, physical_key, pressed, repeat, modifiers } => {
                        let key = physical_key.unwrap_or(*key);
                        if !pressed {
                            self.held.remove(&key);
                            continue;
                        }
                        if crate::controls::has_command(modifiers) {
                            continue;
                        }
                        self.held.insert(key);
                        if *repeat {
                            continue;
                        }
                        match key {
                            Key::M => input.missile = true,
                            Key::T => input.next_target = true,
                            Key::C => input.dock = true,
                            Key::J | Key::Tab => input.chart = true,
                            Key::V => self.mouse_steers = !self.mouse_steers,
                            Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight => self.mouse_steers = false,
                            _ => {}
                        }
                    }
                    egui::Event::Touch { id, phase, pos, .. } => {
                        touched = true;
                        self.is_touch = true;
                        self.mouse_steers = false;
                        self.finger(sky, *id, *phase, *pos, &mut input);
                    }
                    egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, .. } if !touched && !i.any_touches() => {
                        self.fires = *pressed && sky.contains(*pos);
                        if self.fires {
                            (self.mouse_steers, self.is_touch) = (true, false);
                        }
                    }
                    _ => {}
                }
            }
            if touched || i.any_touches() {
                self.fires = false;
            }
            if !i.any_touches() {
                self.fingers.clear();
            }
            let axis = |plus: &[Key], minus: &[Key]| {
                let any = |keys: &[Key]| keys.iter().any(|k| self.held.contains(k)) as i32 as f32;
                any(plus) - any(minus)
            };
            let up = if inverted { -1.0 } else { 1.0 };
            input.pitch = axis(&[Key::ArrowUp], &[Key::ArrowDown]) * up;
            input.yaw = axis(&[Key::E], &[Key::Q]);
            input.roll = axis(&[Key::ArrowRight, Key::D], &[Key::ArrowLeft, Key::A]);
            input.throttle = axis(&[Key::W], &[Key::S]);
            input.fire = self.held.contains(&Key::Space) || self.fires;
            input.boost = i.modifiers.shift;
            input.skim = self.held.contains(&Key::F);
            self.stick = vec2(input.roll, input.pitch);
            if self.mouse_steers && !self.is_touch {
                if let Some(p) = i.pointer.latest_pos() {
                    let pushed = (p - sky.center()) / (0.42 * sky.height().min(sky.width()));
                    let pushed = pushed / pushed.length().max(1.0);
                    // Nothing happens near the middle, and it is finer there.
                    let far = ((pushed.length() - 0.06) / 0.94).max(0.0);
                    let push = pushed.normalized() * far.powf(1.4);
                    self.stick = vec2(push.x, -push.y);
                    // The nose follows the mouse, and the ship leans into the turn.
                    input.pitch = -push.y;
                    input.yaw = (input.yaw + push.x).clamp(-1.0, 1.0);
                    input.roll = (input.roll + 0.5 * push.x).clamp(-1.0, 1.0);
                }
            }
            for (_, at, button) in &self.fingers {
                match button {
                    Some(0) => input.fire = true,
                    Some(1) => input.boost = true,
                    Some(2) => input.skim = true,
                    Some(5) => input.throttle = 1.0,
                    Some(6) => input.throttle = -1.0,
                    Some(_) => {}
                    None => {
                        let push = (*at - places(sky).1) / TOUCH_STICK;
                        let push = push / push.length().max(1.0);
                        self.stick = vec2(push.x, -push.y);
                        input.pitch = -push.y;
                        input.yaw = push.x;
                        input.roll = 0.5 * push.x;
                    }
                }
            }
        });
        input
    }

    fn finger(&mut self, sky: Rect, id: TouchId, phase: TouchPhase, pos: Pos2, input: &mut Input) {
        match phase {
            TouchPhase::Start => {
                self.fingers.retain(|f| f.0 != id);
                let (buttons, stick) = places(sky);
                let button = buttons.iter().position(|b| b.distance(pos) < BUTTON + 6.0);
                match button {
                    Some(3) => input.dock = true,
                    Some(4) => input.chart = true,
                    _ => {}
                }
                if button.is_some() || stick.distance(pos) < 1.6 * TOUCH_STICK {
                    self.fingers.push((id, pos, button));
                }
            }
            TouchPhase::Move => {
                if let Some(f) = self.fingers.iter_mut().find(|f| f.0 == id) {
                    f.1 = pos;
                }
            }
            TouchPhase::End | TouchPhase::Cancel => self.fingers.retain(|f| f.0 != id),
        }
    }

    /// The stick and the buttons for fingers.
    pub fn draw(&self, painter: &egui::Painter, sky: Rect) {
        if !self.is_touch {
            return;
        }
        let green = |a| Color32::from_rgba_unmultiplied(125, 255, 170, a);
        let (buttons, stick) = places(sky);
        let line = Stroke::new(1.0_f32, green(110));
        painter.circle(stick, TOUCH_STICK, green(12), line);
        painter.circle(stick + vec2(self.stick.x, -self.stick.y) * TOUCH_STICK, 18.0, green(50), line);
        for (i, (at, name)) in buttons.iter().zip(BUTTONS).enumerate() {
            let is_held = self.fingers.iter().any(|f| f.2 == Some(i));
            painter.circle(*at, BUTTON, green(if is_held { 70 } else { 14 }), line);
            painter.text(*at, Align2::CENTER_CENTER, name, FontId::monospace(11.0), green(200));
        }
    }
}

/// Notices when somebody types the secret word, in any layout, or knocks on the title.
#[derive(Default)]
pub struct Listener {
    typed: usize,
    last: f64,
    knocks: u32,
    knocked: f64,
}

const WORD: [Key; 5] = [Key::T, Key::U, Key::R, Key::B, Key::O];
const PAUSE_S: f64 = 1.5;

impl Listener {
    pub fn listen(&mut self, ctx: &egui::Context, now: f64) -> bool {
        if ctx.wants_keyboard_input() {
            return false;
        }
        ctx.input(|i| i.events.iter().any(|e| match e {
            egui::Event::Key { key, physical_key, pressed: true, repeat: false, modifiers } if !crate::controls::has_command(modifiers) => {
                self.key(&[Some(*key), *physical_key], now)
            }
            _ => false,
        }))
    }

    /// The label or the place of the key can be right.
    fn key(&mut self, names: &[Option<Key>], now: f64) -> bool {
        if now - self.last > PAUSE_S {
            self.typed = 0;
        }
        self.last = now;
        let is = |k: Key| names.contains(&Some(k));
        self.typed = if is(WORD[self.typed]) { self.typed + 1 } else { is(WORD[0]) as usize };
        let is_done = self.typed == WORD.len();
        if is_done {
            self.typed = 0;
        }
        is_done
    }

    /// Five quick clicks on the title, for those without a keyboard.
    pub fn knock(&mut self, now: f64) -> bool {
        self.knocks = if now - self.knocked > PAUSE_S { 1 } else { self.knocks + 1 };
        self.knocked = now;
        let is_done = self.knocks >= 5;
        if is_done {
            self.knocks = 0;
        }
        is_done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_the_word_works_in_all_layouts_but_not_slowly() {
        let word = |pause: f64, start: &[Key]| {
            let mut l = Listener::default();
            let mut now = 0.0;
            start.iter().chain(&WORD).map(|&k| { now += pause; l.key(&[None, Some(k)], now) }).last().unwrap()
        };
        assert!(word(0.2, &[]));
        assert!(word(0.2, &[Key::T]) && word(0.2, &[Key::T, Key::U, Key::X]));
        assert!(!word(2.0, &[]));
        let mut l = Listener::default();
        assert!((0..5).map(|i| l.knock(i as f64 * 0.3)).eq([false, false, false, false, true]));
    }
}
