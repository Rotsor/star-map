//! How the user moves through the 3D map, with a mouse, a keyboard or a touch screen, and the list of all
//! controls. The desktop app and the web version share it.

use crate::gaia3d::Gaia3DState;
use std::collections::HashSet;
use egui::{pos2, vec2, Color32, Key, PointerButton, Pos2, Rect, Stroke, TouchId, TouchPhase, Vec2};

/// Flying speed with the keyboard, in distances between the camera and the pivot per second.
const SPEED: f64 = 0.85;
/// The least flying speed, in parsecs per second.
const MIN_SPEED: f64 = 3.0;
/// How many times faster it is with Shift, or with a stick pushed to its end.
const FAST: f64 = 10.0;
const TURN_PER_POINT: f64 = 0.0065;

/// Size of the stick on touch screens, in points. The lever next to it is as high.
const STICK: f32 = 116.0;
const LEVER: f32 = 48.0;

type Rows = &'static [(&'static str, &'static str)];

const MOUSE: Rows = &[
    ("Drag", "Turn around the pivot, the point in the middle. In the view from Earth: look around"),
    ("Right-drag, Shift + drag", "Move the pivot sideways, up or down. The middle button works too"),
    ("Scroll", "Get closer to the pivot or farther away"),
    ("Click a star", "Pin it, so that its data stays. Click empty sky to unpin it"),
    ("Click a landmark's name", "Fly there"),
];
const TOUCH: Rows = &[
    ("One finger", "Turn around the pivot, the point in the middle. In the view from Earth: look around"),
    ("Two fingers", "Move the pivot sideways, up or down. Pinch to get closer or farther away"),
    ("Circle on the left", "Fly: push it up to go where you look, down to go back, or sideways. Farther is faster. Turn with another finger at the same time"),
    ("Bar on the right", "Fly up or down"),
    ("Tap a star", "Pin it, so that its data stays. Tap empty sky to unpin it"),
    ("Tap a landmark's name", "Fly there"),
];
const FLY: Rows = &[
    ("W  S", "Fly to where you look, or back"),
    ("A  D", "Fly left or right"),
    ("E  Q", "Fly up or down"),
    ("Other layouts", "The keys to fly with are at the same places on all keyboards, whatever their labels say"),
    ("Shift + these", "Ten times faster. The speed also grows with the distance to the pivot"),
];
const KEYS: Rows = &[
    ("0", "Overview from outside"),
    ("I", "Show only the stars around the middle of the view, or all again"),
    ("N", "Switch between Night Sky and Data Viz"),
    ("X", "Take away the dust in front of the stars, or bring it back"),
    ("K", "Constellations"),
    ("L", "Landmarks"),
    ("G", "Galactic grid"),
    ("P", "Error bars of distances: at the pointer, for all stars, or off"),
    ("J", "Jitter experiment"),
    ("C", "Copy the name of the star at the pointer, or of the pinned one"),
    ("Shift + C", if WEB { "Copy a link to this view" } else { "Copy this view" }),
    ("Esc", "Close this list, or unpin the star"),
    ("Tab", "Show or hide the panel"),
    ("/", "Search for a star or a landmark by name"),
    ("V", if WEB { "Switch between 3D and the 2D sky with photos" } else { "Switch to the 2D sky map" }),
    (if WEB { "?  or  H" } else { "?  or  H  or  F1" }, "Show or hide this list"),
];
const WEB: bool = cfg!(target_arch = "wasm32");

#[derive(Default)]
pub struct Controls {
    /// Whether the list of all controls is open.
    pub show_list: bool,
    /// Whether the user has a touch screen, going by the last input. It shows the stick and the lever.
    pub is_touch: bool,
    /// Whether there is nowhere to fly, as in the 2D sky. Then touch screens have no stick and no lever.
    pub is_flat: bool,
    /// Keys that are held down, by their places on the keyboard.
    held: HashSet<Key>,
    /// Those on the map.
    fingers: Vec<Finger>,
}

struct Finger {
    id: TouchId,
    at: Pos2,
    does: Does,
}

#[derive(Clone, Copy, PartialEq)]
enum Does {
    /// Turn, or move and zoom together with a second one.
    Look,
    /// Hold the stick.
    Fly,
    /// Hold the lever.
    Climb,
}

/// What the fingers that do not hold the stick or the lever did since the last frame.
#[derive(Debug, PartialEq)]
struct Gesture {
    turn: Vec2,
    pan: Vec2,
    zoom: f32,
}

/// Places of the stick and the lever, above the hint at the bottom of the map.
fn places(map: Rect) -> (Rect, Rect) {
    let top = map.bottom() - 40.0 - STICK;
    (
        Rect::from_min_size(pos2(map.left() + 14.0, top), Vec2::splat(STICK)),
        Rect::from_min_size(pos2(map.right() - 14.0 - LEVER, top), vec2(LEVER, STICK)),
    )
}

/// How fast to fly with a stick or lever that is pushed this far, from 0 to 1. Fine near the middle.
fn speed_of(push: f32) -> f64 {
    FAST * (push.min(1.0) as f64).powi(3)
}

impl Controls {
    /// Whether the stick or the lever is here.
    pub fn covers(&self, map: Rect, pos: Pos2) -> bool {
        self.is_touch && self.role(map, pos) != Does::Look
    }

    fn role(&self, map: Rect, pos: Pos2) -> Does {
        if self.is_flat {
            return Does::Look;
        }
        let (stick, lever) = places(map);
        if stick.expand(8.0).contains(pos) {
            Does::Fly
        } else if lever.expand(8.0).contains(pos) {
            Does::Climb
        } else {
            Does::Look
        }
    }

    /// Take in what the fingers did. `is_free` tells where nothing is on top of the map.
    fn follow(
        &mut self,
        map: Rect,
        touches: &[(TouchId, TouchPhase, Pos2)],
        is_free: impl Fn(Pos2) -> bool,
    ) -> Gesture {
        let mut gesture = Gesture { turn: Vec2::ZERO, pan: Vec2::ZERO, zoom: 1.0 };
        for &(id, phase, pos) in touches {
            match phase {
                TouchPhase::Start => {
                    self.fingers.retain(|f| f.id != id);
                    if is_free(pos) {
                        // On the first touch, the stick is not there yet.
                        let does = if self.is_touch { self.role(map, pos) } else { Does::Look };
                        self.fingers.push(Finger { id, at: pos, does });
                    }
                    self.is_touch = true;
                }
                TouchPhase::Move => {
                    let before = self.looking();
                    let Some(finger) = self.fingers.iter_mut().find(|f| f.id == id) else { continue };
                    let moved = pos - finger.at;
                    finger.at = pos;
                    if finger.does != Does::Look {
                        continue;
                    }
                    let (count, middle, spread) = self.looking();
                    if count == 1 {
                        gesture.turn += moved;
                    } else {
                        gesture.pan += middle - before.1;
                        if before.2 > 8.0 && spread > 8.0 {
                            gesture.zoom *= spread / before.2;
                        }
                    }
                }
                TouchPhase::End | TouchPhase::Cancel => self.fingers.retain(|f| f.id != id),
            }
        }
        gesture
    }

    /// Number of the fingers that turn or zoom, the middle between them, and their mean distance from it.
    fn looking(&self) -> (usize, Pos2, f32) {
        let at = || self.fingers.iter().filter(|f| f.does == Does::Look).map(|f| f.at);
        let count = at().count();
        let share = 1.0 / count.max(1) as f32;
        let middle = at().fold(Vec2::ZERO, |sum, p| sum + p.to_vec2() * share).to_pos2();
        (count, middle, at().map(|p| p.distance(middle) * share).sum())
    }

    /// How far the stick is pushed to the right and up, and the lever up, from -1 to 1.
    fn pushed(&self, map: Rect) -> (Vec2, f32) {
        let (stick, lever) = places(map);
        let from = |does, place: Rect| {
            let finger = self.fingers.iter().find(|f| f.does == does);
            finger.map_or(Vec2::ZERO, |f| (f.at - place.center()) / (STICK / 2.0 - 12.0))
        };
        let (fly, climb) = (from(Does::Fly, stick), from(Does::Climb, lever));
        (vec2(fly.x, -fly.y) / fly.length().max(1.0), (-climb.y).clamp(-1.0, 1.0))
    }

    /// The upper edge of the stick and the lever, if they are on the screen.
    #[cfg(target_arch = "wasm32")]
    pub fn sticks_top(&self, map: Rect) -> Option<f32> {
        (self.is_touch && !self.is_flat).then(|| places(map).0.top())
    }

    /// Draw the stick and the lever on touch screens.
    pub fn draw_sticks(&self, painter: &egui::Painter, map: Rect) {
        if !self.is_touch || self.is_flat {
            return;
        }
        let (stick, lever) = places(map);
        let (fly, climb) = self.pushed(map);
        let color = |alpha| Color32::from_rgba_unmultiplied(160, 195, 240, alpha);
        let (fill, line) = (Color32::from_rgba_unmultiplied(20, 30, 50, 90), Stroke::new(1.0_f32, color(90)));
        painter.circle(stick.center(), STICK / 2.0, fill, line);
        painter.rect(lever, LEVER / 2.0, fill, line, egui::StrokeKind::Inside);
        let arrow = |tip: Pos2, direction: Vec2| {
            let (back, side) = (tip - direction * 7.0, direction.rot90() * 6.0);
            painter.add(egui::Shape::convex_polygon(vec![tip, back + side, back - side], color(130), Stroke::NONE));
        };
        for direction in [Vec2::UP, Vec2::DOWN, Vec2::LEFT, Vec2::RIGHT] {
            arrow(stick.center() + direction * (STICK / 2.0 - 6.0), direction);
        }
        for direction in [Vec2::UP, Vec2::DOWN] {
            arrow(lever.center() + direction * (STICK / 2.0 - 6.0), direction);
        }
        let reach = STICK / 2.0 - 12.0;
        for (middle, push) in [(stick.center(), vec2(fly.x, -fly.y)), (lever.center(), vec2(0.0, -climb))] {
            let is_held = push != Vec2::ZERO;
            painter.circle(middle + push * reach, 17.0, color(if is_held { 120 } else { 50 }), line);
        }
    }
}

/// Let the mouse, the keyboard and fingers move the camera. Returns where to look for a star to describe.
pub fn steer(ui: &egui::Ui, gaia3d: &mut Gaia3DState, response: &egui::Response) -> Option<Pos2> {
    let (ctx, map) = (ui.ctx(), response.rect);
    let (touches, uses_mouse, any_touches) = ctx.input(|i| {
        let touches: Vec<_> = i.events.iter().filter_map(|e| match e {
            egui::Event::Touch { id, phase, pos, .. } => Some((*id, *phase, *pos)),
            _ => None,
        }).collect();
        let uses_mouse = i.events.iter().any(|e| {
            matches!(e, egui::Event::PointerMoved(_) | egui::Event::MouseWheel { .. })
        });
        (touches, uses_mouse, i.any_touches())
    });
    let controls = &mut gaia3d.controls;
    let gesture = controls.follow(map, &touches, |pos| {
        map.contains(pos) && ctx.layer_id_at(pos).is_none_or(|layer| layer == ui.layer_id())
    });
    if !any_touches {
        controls.fingers.clear();
        if uses_mouse && touches.is_empty() {
            controls.is_touch = false;
        }
    }
    // To egui, the first finger is also the pointer. All of that is ignored here.
    let is_touching = any_touches || !touches.is_empty();

    let (mut turn, mut pan, mut zoom) = (gesture.turn, gesture.pan, gesture.zoom as f64);
    let (shift, scroll, pinch) =
        ctx.input(|i| (i.modifiers.shift, i.smooth_scroll_delta.y, i.zoom_delta()));
    if !is_touching {
        let moves_pivot = response.dragged_by(PointerButton::Secondary)
            || response.dragged_by(PointerButton::Middle)
            || (response.dragged_by(PointerButton::Primary) && shift);
        if moves_pivot {
            pan = response.drag_delta();
        } else if response.dragged_by(PointerButton::Primary) {
            turn = response.drag_delta();
        }
        if response.hovered() {
            // Smooth and exponential
            zoom = (scroll as f64 * 0.0022).exp() * pinch as f64;
        }
    }

    // To the right, up and forward.
    let (stick, lever) = gaia3d.controls.pushed(map);
    let along = stick.normalized() * speed_of(stick.length()) as f32;
    let mut fly = [along.x as f64, lever.signum() as f64 * speed_of(lever.abs()), along.y as f64];
    ctx.input(|i| gaia3d.controls.follow_keys(i));
    if !ctx.wants_keyboard_input() {
        let held = &gaia3d.controls.held;
        ctx.input(|i| {
            if has_command(&i.modifiers) {
                return;
            }
            let boost = if i.modifiers.shift { FAST } else { 1.0 };
            for (speed, plus, minus) in [(0, Key::D, Key::A), (1, Key::E, Key::Q), (2, Key::W, Key::S)] {
                let push = held.contains(&plus) as i32 - held.contains(&minus) as i32;
                fly[speed] += push as f64 * boost;
            }
        });
    }

    #[cfg(target_arch = "wasm32")]
    if gaia3d.sky.is_shown() {
        let at = match &gaia3d.controls.fingers[..] {
            [] => response.hover_pos(),
            fingers => Some((fingers.iter().fold(Vec2::ZERO, |sum, f| sum + f.at.to_vec2()) / fingers.len() as f32).to_pos2()),
        };
        let dt = ctx.input(|i| i.stable_dt).clamp(0.001, 0.05);
        // The keys to fly with move the sky, and zoom with the ones for up and down.
        let keys = vec2(-fly[0] as f32, fly[2] as f32) * map.height() * 0.5 * dt;
        zoom *= (fly[1] * dt as f64).exp();
        if (turn + pan + keys != Vec2::ZERO || (zoom - 1.0).abs() > 1e-5) && !gaia3d.sky.is_flying() {
            // Around the pointer, or around the middle with keys.
            let to = at.filter(|_| fly == [0.0; 3]).unwrap_or(map.center());
            gaia3d.sky.drag(&mut gaia3d.camera, map, to - turn - pan - keys, to, zoom);
        }
        if fly != [0.0; 3] {
            ctx.request_repaint();
        }
        return match &gaia3d.controls.fingers[..] {
            [one] => Some(one.at),
            _ if is_touching => None,
            _ => response.hover_pos(),
        };
    }

    let camera = &mut gaia3d.camera;
    let is_flying = fly != [0.0; 3];
    if turn != Vec2::ZERO || pan != Vec2::ZERO || (zoom - 1.0).abs() > 1e-5 || is_flying {
        gaia3d.animation = None;
        camera.yaw -= turn.x as f64 * TURN_PER_POINT;
        camera.pitch += turn.y as f64 * TURN_PER_POINT;
        camera.distance /= zoom;
        camera.clamp();
        let (_, right, up, forward) = camera.basis();
        let per_point = (camera.distance * 0.0018).max(0.01);
        let fps_cap = gaia3d.settings.fps_cap();
        let dt = if fps_cap > 0.0 {
            // Frames that are far apart on purpose still fly at the usual speed.
            ctx.input(|i| i.unstable_dt).clamp(0.001, (2.0 / fps_cap).clamp(0.05, 0.35)) as f64
        } else {
            ctx.input(|i| i.stable_dt).clamp(0.001, 0.05) as f64
        };
        let step = (camera.distance * SPEED).max(MIN_SPEED) * dt;
        camera.target = camera
            .target
            .add(right.scale(fly[0] * step - pan.x as f64 * per_point))
            .add(up.scale(fly[1] * step + pan.y as f64 * per_point))
            .add(forward.scale(fly[2] * step));
    }
    if is_flying {
        let fps_cap = gaia3d.settings.fps_cap();
        if WEB && fps_cap > 0.0 {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(1.0 / fps_cap as f64));
        } else {
            ctx.request_repaint();
        }
    }

    match &gaia3d.controls.fingers[..] {
        [one] if one.does == Does::Look => Some(one.at),
        _ if is_touching => None,
        _ => response.hover_pos(),
    }
}

/// Whether a key is meant for the browser or the system, like Ctrl + L, and is no hotkey.
pub fn has_command(modifiers: &egui::Modifiers) -> bool {
    modifiers.ctrl || modifiers.command || modifiers.alt
}

impl Controls {
    /// The keys to fly with are where W, A, S, D, E and Q are on an American keyboard, whatever their labels
    /// say. So they are always next to each other.
    fn follow_keys(&mut self, input: &egui::InputState) {
        for event in &input.events {
            let egui::Event::Key { key, physical_key, pressed, .. } = event else { continue };
            let place = physical_key.unwrap_or(*key);
            if *pressed {
                self.held.insert(place);
            } else {
                self.held.remove(&place);
            }
        }
        // Nobody says so if a key is released in another window, or in the 2D map.
        if !input.focused || input.keys_down.is_empty() {
            self.held.clear();
        }
    }
}

/// The list of all controls, if it is open.
pub fn list_window(ctx: &egui::Context, controls: &mut Controls) {
    use crate::i18n::t;
    let screen = ctx.screen_rect().size();
    let mut sections = vec![("MOUSE", MOUSE), ("KEYBOARD: FLYING", FLY), ("KEYBOARD: OTHER", KEYS)];
    sections.insert(if controls.is_touch { 0 } else { 3 }, ("TOUCH SCREEN", TOUCH));
    egui::Window::new(t("Controls"))
        .id(egui::Id::new("controls_list_window"))
        .open(&mut controls.show_list)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .default_height(screen.y)
        .show(ctx, |ui| {
            let width = (screen.x - 40.0).min(520.0);
            ui.set_width(width);
            egui::ScrollArea::vertical().max_height(screen.y - 110.0).show(ui, |ui| {
                for (title, rows) in sections {
                    ui.add_space(6.0);
                    let title = egui::RichText::new(t(title)).strong().size(11.0);
                    ui.label(title.color(Color32::from_rgb(90, 215, 255)));
                    for (input, what) in rows {
                        ui.horizontal_top(|ui| {
                            let input = egui::RichText::new(t(*input)).color(Color32::from_rgb(255, 224, 130));
                            ui.allocate_ui(vec2(width * 0.33, 0.0), |ui| {
                                ui.set_width(width * 0.33);
                                ui.add(egui::Label::new(input).wrap());
                            });
                            let what = egui::RichText::new(t(*what)).color(Color32::from_rgb(205, 215, 230));
                            ui.add(egui::Label::new(what).wrap());
                        });
                    }
                }
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAP: Rect = Rect { min: Pos2::ZERO, max: Pos2 { x: 400.0, y: 800.0 } };

    #[test]
    fn test_fingers_turn_zoom_and_fly_at_the_same_time() {
        use TouchPhase::{End, Move, Start};
        let mut controls = Controls { is_touch: true, ..Default::default() };
        let (stick, lever) = places(MAP);
        let [a, b, c] = [1, 2, 3].map(TouchId);
        let mut touch = |touches: &[_]| (controls.follow(MAP, touches, |_| true), controls.pushed(MAP));

        // One finger pushes the stick up to its end, while another one turns.
        let up = stick.center() - vec2(0.0, STICK);
        touch(&[(a, Start, stick.center()), (a, Move, up), (b, Start, pos2(200.0, 200.0))]);
        let (gesture, (fly, climb)) = touch(&[(b, Move, pos2(230.0, 190.0))]);
        assert_eq!(gesture, Gesture { turn: vec2(30.0, -10.0), pan: Vec2::ZERO, zoom: 1.0 });
        assert_eq!((fly, climb), (vec2(0.0, 1.0), 0.0));

        // A pinch around the same middle neither turns nor moves.
        touch(&[(a, End, up), (c, Start, pos2(230.0, 390.0))]);
        let (gesture, (fly, _)) =
            touch(&[(b, Move, pos2(230.0, 140.0)), (c, Move, pos2(230.0, 440.0))]);
        assert_eq!((gesture.turn, gesture.pan, fly), (Vec2::ZERO, Vec2::ZERO, Vec2::ZERO));
        assert!((gesture.zoom - 1.5).abs() < 1e-5, "{}", gesture.zoom);

        // The lever, all the way down.
        touch(&[(b, End, Pos2::ZERO), (c, End, Pos2::ZERO), (a, Start, lever.center())]);
        let (gesture, pushed) = touch(&[(a, Move, lever.center() + vec2(0.0, STICK))]);
        assert_eq!((gesture.turn, pushed), (Vec2::ZERO, (Vec2::ZERO, -1.0)));
        assert_eq!(speed_of(1.0), FAST);
    }

    #[test]
    fn test_keys_to_fly_with_go_by_their_places() {
        let mut controls = Controls::default();
        let mut frame = |key: Key, place: Key, pressed: bool, focused: bool| {
            let modifiers = egui::Modifiers::NONE;
            let event = egui::Event::Key { key, physical_key: Some(place), pressed, repeat: false, modifiers };
            let ctx = egui::Context::default();
            ctx.begin_pass(egui::RawInput { events: vec![event], focused, ..Default::default() });
            // egui also remembers keys, but not from one context to the next.
            ctx.input_mut(|i| {
                i.keys_down.insert(Key::F20);
            });
            ctx.input(|i| controls.follow_keys(i));
            let _ = ctx.end_pass();
            controls.held.iter().copied().collect::<Vec<_>>()
        };
        // The key that says Z on a French keyboard.
        assert_eq!(frame(Key::Z, Key::W, true, true), [Key::W]);
        assert_eq!(frame(Key::Z, Key::W, false, true), []);
        assert_eq!(frame(Key::W, Key::W, true, true), [Key::W]);
        assert_eq!(frame(Key::A, Key::A, true, false), []);
    }

    #[test]
    fn test_all_hotkeys_are_in_the_list() {
        let hotkeys = include_str!("gaia3d_ui.rs").split("pub fn hotkeys").nth(1).unwrap();
        let hotkeys = hotkeys.split("\n}\n").next().unwrap();
        let names = hotkeys.split("Key::").skip(1).map(|rest| {
            let end = rest.find(|c: char| !c.is_alphanumeric()).unwrap();
            match &rest[..end] {
                "Escape" => "Esc",
                "Questionmark" => "?",
                "Slash" => "/",
                "Num0" => "0",
                name => name,
            }
        });
        let listed: Vec<&str> = KEYS.iter().flat_map(|(keys, _)| keys.split_whitespace()).collect();
        let missing: Vec<&str> = names.filter(|name| !listed.contains(name)).collect();
        assert!(hotkeys.contains("Key::Tab") && missing.is_empty(), "not in the list: {missing:?}");
    }
}
