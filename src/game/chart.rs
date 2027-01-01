//! The chart: the real map, with the camera around the system where the player is, and marks on top.

use super::galaxy::Galaxy;
use super::player::Player;
use super::screens::{
    background, button, button_in, faint, far, is_narrow, line, panel_in, rough, uncertain, write, AMBER, CYAN, DIM, GREEN, LARGE, NORMAL, RED, SMALL, TEXT,
};
use super::story::{self, Stage};
use super::{can_jump, economy, jump_cost, missions, Command};
use crate::gaia3d::{Camera3D, View3D, PC_TO_LY};
use crate::i18n::number;
use crate::wcs::Vec3;
use egui::{pos2, vec2, Align2, Color32, FontId, Key, PointerButton, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use std::collections::{HashMap, HashSet};
use std::f64::consts::{PI, TAU};

const TURN_PER_POINT: f64 = 0.005;
/// The nearest and farthest camera, in parsecs.
const DISTANCES: (f64, f64) = (0.5, 900.0);
/// Errors that are smaller are no trouble for a jump.
const NOTABLE_ERROR_PC: f64 = 0.5;
/// Most names at once, without those that matter.
const MOST_NAMES: usize = 42;
const ROW: f32 = 40.0;

pub struct Chart {
    pub yaw: f64,
    pub pitch: f64,
    /// Distance of the camera from the pivot, in parsecs.
    pub distance: f64,
    pub pivot: Vec3,
    pub selected: Option<usize>,
    /// Where the pivot moves to.
    goal: Option<Vec3>,
    shows_signals: bool,
    only_fitting: bool,
    typed: String,
    /// What the search has found for the text.
    found: (String, Vec<usize>),
    /// The way to the selected system, for the start, the end and the range of the ship.
    route: Option<((usize, usize, u64), Option<Vec<usize>>)>,
    /// The systems that fit all readings, for this many of them.
    fitting: Option<(usize, HashSet<usize>)>,
    /// How high the card was in the last frame.
    card_height: f32,
}

/// Color of a reading. None of them means something else in the game.
pub fn hue(reading: usize) -> Color32 {
    const HUES: [Color32; 6] = [
        Color32::from_rgb(190, 145, 255), Color32::from_rgb(255, 130, 205), Color32::from_rgb(135, 160, 255),
        Color32::from_rgb(255, 160, 120), Color32::from_rgb(215, 220, 235), Color32::from_rgb(170, 200, 90),
    ];
    HUES[reading % HUES.len()]
}

/// A circle in space.
struct Ring {
    center: Vec3,
    /// Two radii at right angles.
    a: Vec3,
    b: Vec3,
}

impl Ring {
    fn around(center: Vec3, axis: Vec3, radius: f64) -> Self {
        let axis = axis.normalize();
        let other = if axis.z.abs() > 0.9 { Vec3::new(1.0, 0.0, 0.0) } else { Vec3::new(0.0, 0.0, 1.0) };
        let a = axis.cross(other).normalize();
        Self { center, a: a.scale(radius), b: axis.cross(a).scale(radius) }
    }

    fn at(&self, angle: f64) -> Vec3 {
        self.center.add(self.a.scale(angle.cos())).add(self.b.scale(angle.sin()))
    }

    /// `back` is for the parts that are farther away than the middle of the sphere around `middle`.
    fn draw(&self, p: &egui::Painter, view: &View3D, middle: Vec3, front: Stroke, back: Stroke) {
        // Large ones would have corners.
        let share = self.a.norm() / view.eye.sub(self.center).norm().max(1e-9);
        let parts = (40.0 + 110.0 * share).min(240.0) as usize;
        let depth = middle.sub(view.eye).dot(view.forward);
        let mut before = self.at(0.0);
        for i in 1..=parts {
            let next = self.at(TAU * i as f64 / parts as f64);
            if let Some((a, b)) = view.project_segment(before, next) {
                let is_back = before.add(next).scale(0.5).sub(view.eye).dot(view.forward) > depth;
                p.line_segment([a, b], if is_back { back } else { front });
            }
            before = next;
        }
    }
}

/// The edge of a sphere as the camera sees it, or None from inside.
fn outline(view: &View3D, center: Vec3, radius: f64) -> Option<Ring> {
    let to_eye = view.eye.sub(center);
    let share = radius / to_eye.norm();
    (share < 0.999).then(|| Ring::around(center.add(to_eye.scale(share * share)), to_eye, radius * (1.0 - share * share).sqrt()))
}

/// Where two spheres meet.
fn meeting(a: Vec3, ra: f64, b: Vec3, rb: f64) -> Option<Ring> {
    let between = b.sub(a);
    let d = between.norm();
    if d < 1e-6 || d > ra + rb || d < (ra - rb).abs() {
        return None;
    }
    let along = (d * d + ra * ra - rb * rb) / (2.0 * d);
    Some(Ring::around(a.add(between.scale(along / d)), between, (ra * ra - along * along).max(0.0).sqrt()))
}

fn sphere(p: &egui::Painter, view: &View3D, center: Vec3, radius: f64, color: Color32) {
    let (front, back) = (Stroke::new(1.0_f32, faint(color, 0.26)), Stroke::new(1.0_f32, faint(color, 0.09)));
    let up = Vec3::new(0.0, 0.0, 1.0);
    for degrees in [-60.0f64, -30.0, 0.0, 30.0, 60.0] {
        let (s, c) = degrees.to_radians().sin_cos();
        Ring::around(center.add(up.scale(radius * s)), up, radius * c).draw(p, view, center, front, back);
    }
    for i in 0..4 {
        let (s, c) = (PI * i as f64 / 4.0).sin_cos();
        Ring::around(center, Vec3::new(c, s, 0.0), radius).draw(p, view, center, front, back);
    }
    let edge = Stroke::new(1.5_f32, faint(color, 0.7));
    if let Some(ring) = outline(view, center, radius) {
        ring.draw(p, view, ring.center, edge, edge);
    }
}

fn dashed(p: &egui::Painter, a: Pos2, b: Pos2, stroke: Stroke) {
    p.extend(egui::Shape::dashed_line(&[a, b], stroke, 7.0, 5.0));
}

/// Catalog numbers can be long.
fn short(name: &str) -> String {
    let count = name.chars().count();
    if count <= 20 {
        return name.to_string();
    }
    let end: String = name.chars().skip(count - 6).collect();
    let start: String = name.chars().take(10).collect();
    format!("{}…{end}", start.trim_end())
}

/// The systems with a name like this. The catalog of names knows more names than the one that a system shows.
fn search(galaxy: &Galaxy, typed: &str) -> Vec<usize> {
    let words = crate::star_names::words(typed);
    if words.is_empty() {
        return vec![];
    }
    let fit = |name: &str| crate::star_names::fit(&words, &crate::star_names::words(name).join(" "));
    let mut found: Vec<(u8, i32, usize)> = (galaxy.systems.iter().enumerate())
        .filter_map(|(i, s)| Some((fit(&s.name)?, (s.star.g_mag * 100.0) as i32, i)))
        .collect();
    found.sort();
    let mut all: Vec<usize> = found.into_iter().map(|f| f.2).collect();
    for m in crate::star_names::search(typed, 30, true) {
        all.extend(galaxy.find(m.star.catalog_id).filter(|_| m.star.catalog_id != 0));
    }
    let mut seen = HashSet::new();
    all.retain(|i| seen.insert(*i));
    all.truncate(6);
    all
}

/// Why the ship cannot jump there.
fn obstacle(galaxy: &Galaxy, player: &Player, from: usize, to: usize) -> Option<String> {
    let (distance, _) = jump_cost(galaxy, player, from, to);
    let range = economy::fit(player).range;
    if distance > range {
        Some(format!("{distance:.1} pc is too far: your drive reaches {range:.0} pc"))
    } else if distance > player.fuel {
        Some(format!("Needs {distance:.1} pc of fuel, you have {:.1}", player.fuel))
    } else {
        None
    }
}

/// A system on the screen.
struct Mark {
    at: Pos2,
    system: usize,
    depth: f64,
}

impl Chart {
    pub fn new(galaxy: &Galaxy, player: &Player) -> Self {
        let at = galaxy.find(player.at).unwrap_or(0);
        Self {
            yaw: -0.78, pitch: 0.5, distance: 30.0, pivot: galaxy.systems[at].pos, selected: None, goal: None, shows_signals: true,
            only_fitting: false, typed: String::new(), found: Default::default(), route: None, fitting: None, card_height: 0.0,
        }
    }

    /// Center it on where the player is now, and keep how it was turned.
    pub fn open(&mut self, galaxy: &Galaxy, player: &Player) {
        let at = galaxy.find(player.at).unwrap_or(0);
        self.pivot = galaxy.systems[at].pos;
        self.goal = None;
        // Everything in reach should be visible, also with a better drive.
        self.distance = self.distance.clamp(economy::fit(player).range * 1.5, 200.0);
        if self.selected == Some(at) {
            self.selected = None;
        }
    }

    /// The camera for the map below.
    pub fn camera(&self) -> Camera3D {
        Camera3D { target: self.pivot, distance: self.distance, yaw: self.yaw, pitch: self.pitch, fov_deg: 50.0, attitude: None }
    }

    fn select(&mut self, system: usize, galaxy: &Galaxy, flies: bool) {
        self.selected = Some(system);
        if flies {
            self.goal = Some(galaxy.systems[system].pos);
        }
    }

    /// Handle the mouse, keys and fingers and draw on top of the map, which already fills `ui`. Also the card of the
    /// selected system, with its buttons. `is_docked` only matters for what `Command::Back` leads to.
    pub fn show(&mut self, ui: &mut Ui, view: &View3D, galaxy: &Galaxy, player: &mut Player, is_docked: bool, now: f64) -> Option<Command> {
        let window = ui.max_rect();
        let narrow = is_narrow(window.width());
        let here = galaxy.find(player.at).unwrap_or(0);
        let range = economy::fit(player).range;
        // First, so that panels and buttons get clicks before the map does.
        let response = ui.interact(window, ui.id().with("chart"), Sense::click_and_drag());
        self.steer(ui, &response, view);

        if self.fitting.as_ref().is_none_or(|f| f.0 != player.story.readings.len()) {
            self.fitting = Some((player.story.readings.len(), story::candidates(galaxy, &player.story).into_iter().collect()));
        }
        if let Some(to) = self.selected.filter(|&to| to != here) {
            let key = (here, to, range.to_bits());
            if self.route.as_ref().is_none_or(|r| r.0 != key) {
                self.route = Some((key, galaxy.route(here, to, range)));
            }
        } else {
            self.route = None;
        }

        let p = ui.painter().with_clip_rect(window);
        let marks = self.marks(view, galaxy, player, here);
        self.draw_space(&p, view, galaxy, player, here, range, now);
        let hovered = response.hover_pos().and_then(|at| nearest(&marks, at, 16.0));
        self.draw_marks(&p, view, galaxy, player, here, range, &marks, hovered, now);
        if response.clicked() {
            // Fingers are not as exact.
            let reach = if ui.input(|i| i.any_touches()) || narrow { 26.0 } else { 16.0 };
            self.selected = response.interact_pointer_pos().and_then(|at| nearest(&marks, at, reach));
        }

        let mut command = None;
        let is_typing = ui.ctx().wants_keyboard_input();
        self.top(ui, window, galaxy, player, narrow);
        let low = self.bottom(ui, window, galaxy, player, is_docked, narrow, &mut command);
        if let Some(to) = self.selected {
            self.card(ui, window, low, galaxy, player, here, to, narrow, &mut command);
        }
        if !is_typing && command.is_none() && ui.input(|i| i.key_pressed(Key::Enter)) {
            command = self.next_hop().filter(|&hop| can_jump(galaxy, player, here, hop)).map(Command::Jump);
        }
        command
    }

    fn filters(&self, player: &Player) -> bool {
        self.only_fitting && player.story.stage == Stage::Search && !player.story.readings.is_empty()
    }

    fn next_hop(&self) -> Option<usize> {
        self.route.as_ref()?.1.as_ref()?.first().copied()
    }

    fn steer(&mut self, ui: &Ui, response: &egui::Response, view: &View3D) {
        let (mut turn, mut pan, mut zoom) = (Vec2::ZERO, Vec2::ZERO, 1.0f64);
        if let Some(touch) = ui.input(|i| i.multi_touch()) {
            (pan, zoom) = (touch.translation_delta, touch.zoom_delta as f64);
        } else {
            let shift = ui.input(|i| i.modifiers.shift);
            if response.dragged_by(PointerButton::Secondary) || response.dragged_by(PointerButton::Middle) || (shift && response.dragged()) {
                pan = response.drag_delta();
            } else if response.dragged() {
                turn = response.drag_delta();
            }
            if response.hovered() {
                let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
                zoom = (scroll as f64 * 0.0022).exp() * pinch as f64;
            }
        }
        if !ui.ctx().wants_keyboard_input() {
            let dt = ui.input(|i| i.stable_dt).min(0.05);
            let axis = |plus, minus| ui.input(|i| i.key_down(plus) as i32 - i.key_down(minus) as i32) as f32;
            turn += vec2(axis(Key::ArrowLeft, Key::ArrowRight), axis(Key::ArrowUp, Key::ArrowDown)) * 260.0 * dt;
            zoom *= (axis(Key::PageUp, Key::PageDown) as f64 * 1.5 * dt as f64).exp();
        }
        self.yaw -= turn.x as f64 * TURN_PER_POINT;
        self.pitch = (self.pitch + turn.y as f64 * TURN_PER_POINT).clamp(-1.53, 1.53);
        self.distance = (self.distance / zoom).clamp(DISTANCES.0, DISTANCES.1);
        if pan != Vec2::ZERO {
            // What is under the pointer stays there.
            let scale = self.distance / view.focal_px;
            self.pivot = self.pivot.sub(view.right.scale(pan.x as f64 * scale)).add(view.up.scale(pan.y as f64 * scale));
            self.goal = None;
        }
        if let Some(goal) = self.goal {
            let dt = ui.input(|i| i.stable_dt).min(0.05) as f64;
            self.pivot = self.pivot.add(goal.sub(self.pivot).scale(1.0 - (-6.0 * dt).exp()));
            if goal.sub(self.pivot).norm() < 1e-3 * self.distance {
                (self.pivot, self.goal) = (goal, None);
            }
        }
    }

    /// All systems in view that the player wants to see.
    fn marks(&self, view: &View3D, galaxy: &Galaxy, player: &Player, here: usize) -> Vec<Mark> {
        let fitting = self.fitting.as_ref().filter(|_| self.filters(player)).map(|f| &f.1);
        let farthest = (4.0 * self.distance).max(60.0);
        let on_way = |i: usize| self.route.as_ref().and_then(|r| r.1.as_ref()).is_some_and(|w| w.contains(&i));
        (galaxy.systems.iter().enumerate())
            .filter_map(|(i, s)| {
                let matters = i == here || self.selected == Some(i) || on_way(i);
                if !matters && fitting.is_some_and(|f| !f.contains(&i)) {
                    return None;
                }
                let (at, depth) = view.project(s.pos)?;
                let is_near = depth < farthest || matters || fitting.is_some();
                (is_near && view.rect.contains(at)).then_some(Mark { at, system: i, depth })
            })
            .collect()
    }

    /// Spheres and lines, which are below the systems.
    #[allow(clippy::too_many_arguments)]
    fn draw_space(&self, p: &egui::Painter, view: &View3D, galaxy: &Galaxy, player: &Player, here: usize, range: f64, now: f64) {
        let center = galaxy.systems[here].pos;
        let s = &player.story;
        // Where the ship can go.
        let (front, back) = (Stroke::new(1.0_f32, faint(GREEN, 0.2)), Stroke::new(1.0_f32, faint(GREEN, 0.07)));
        for axis in [Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, 1.0)] {
            Ring::around(center, axis, range).draw(p, view, center, front, back);
        }
        let edge = Stroke::new(1.2_f32, faint(GREEN, 0.5));
        if let Some(ring) = outline(view, center, range) {
            ring.draw(p, view, ring.center, edge, edge);
        }
        if self.shows_signals && s.stage == Stage::Search {
            let spheres: Vec<(Vec3, f64)> = (s.readings.iter())
                .filter_map(|r| Some((galaxy.systems[galaxy.find(r.at)?].pos, story::radius_pc(r)?)))
                .collect();
            let hues = s.readings.iter().enumerate().filter(|(_, r)| r.year.is_some()).map(|(i, _)| hue(i));
            for ((center, radius), color) in spheres.iter().zip(hues) {
                sphere(p, view, *center, *radius, color);
            }
            // She is where they meet, so these circles are what matters. With many readings, they would cover everything.
            let meets = Stroke::new(2.0_f32, faint(Color32::WHITE, 0.75));
            let few = &spheres[..spheres.len().min(3)];
            for (i, a) in few.iter().enumerate() {
                for b in &few[i + 1..] {
                    if let Some(ring) = meeting(a.0, a.1, b.0, b.1) {
                        ring.draw(p, view, ring.center, meets, Stroke::new(1.2_f32, faint(Color32::WHITE, 0.4)));
                    }
                }
            }
        }
        if let (Stage::LookBack, Some(end), Some(host)) = (s.stage, s.end_year, galaxy.find(s.host)) {
            let radius = (story::NOW - end) / PC_TO_LY;
            sphere(p, view, galaxy.systems[host].pos, radius, AMBER);
        }
        if let Some((_, Some(way))) = &self.route {
            let mut from = here;
            for (i, &to) in way.iter().enumerate() {
                if let Some((a, b)) = view.project_segment(galaxy.systems[from].pos, galaxy.systems[to].pos) {
                    let is_first = i == 0;
                    let stroke = Stroke::new(if is_first { 2.0_f32 } else { 1.2 }, faint(AMBER, if is_first { 0.95 } else { 0.55 }));
                    if is_first { p.line_segment([a, b], stroke); } else { dashed(p, a, b, stroke) }
                    if is_first {
                        // Where the jump leads.
                        let t = (now * 0.6).fract() as f32;
                        p.circle_filled(a + (b - a) * t, 2.5, AMBER);
                    }
                }
                from = to;
            }
        } else if let Some(to) = self.selected.filter(|&to| to != here) {
            if let Some((a, b)) = view.project_segment(center, galaxy.systems[to].pos) {
                dashed(p, a, b, Stroke::new(1.0_f32, faint(RED, 0.6)));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_marks(
        &self, p: &egui::Painter, view: &View3D, galaxy: &Galaxy, player: &Player, here: usize, range: f64, marks: &[Mark],
        hovered: Option<usize>, now: f64,
    ) {
        let mut targets: HashSet<usize> = player.missions.iter().filter_map(|m| galaxy.find(m.target()?)).collect();
        // The player has found the wreck, so its place is no secret any more.
        targets.extend(Some(player.story.host).filter(|_| matches!(player.story.stage, Stage::LookBack | Stage::Return)).and_then(|h| galaxy.find(h)));
        let visited: HashSet<u64> = player.visited.iter().copied().collect();
        let measured: HashMap<u64, f64> = player.measured.iter().copied().collect();
        let way = self.route.as_ref().and_then(|r| r.1.as_ref());
        let looks_back = player.story.stage == Stage::LookBack;
        let filters = self.filters(player);
        // What gets a name, the most important first.
        let mut names: Vec<(f64, &Mark, Color32)> = Vec::new();
        for m in marks {
            let s = &galaxy.systems[m.system];
            let distance = galaxy.distance(here, m.system);
            let in_range = distance <= range && m.system != here;
            let is_target = targets.contains(&m.system) || (looks_back && story::sees_the_end(galaxy, &player.story, m.system));
            let is_selected = self.selected == Some(m.system);
            let was_there = visited.contains(&s.id);
            let on_way = way.is_some_and(|w| w.contains(&m.system));
            let error = measured.get(&s.id).copied().unwrap_or(f64::INFINITY).min(s.distance_error_pc());
            if error > NOTABLE_ERROR_PC && (in_range || is_selected || is_target) {
                // Only how far it is from the Sun is uncertain, not the direction.
                let along = s.pos.normalize().scale(error);
                if let Some((a, b)) = view.project_segment(s.pos.sub(along), s.pos.add(along)) {
                    for (width, alpha) in [(5.0_f32, 0.10), (1.2, 0.5)] {
                        p.line_segment([a, b], Stroke::new(width, faint(CYAN, alpha)));
                    }
                }
            }
            // Smaller if it is farther away, so that one sees the depth.
            let near = (self.distance / m.depth).clamp(0.45, 1.8) as f32;
            let color = if is_selected || is_target { AMBER } else { GREEN };
            if m.system == here {
                let pulse = (now * 0.7).fract() as f32;
                p.circle_stroke(m.at, 7.0 + 12.0 * pulse, Stroke::new(1.5_f32, faint(GREEN, 0.8 * (1.0 - pulse))));
                p.circle_filled(m.at, 4.5, GREEN);
                p.circle_stroke(m.at, 7.5, Stroke::new(1.5_f32, GREEN));
            } else if in_range || is_selected || is_target || on_way || filters {
                let radius = (4.6 * near).clamp(3.0, 7.0);
                let has_fuel = distance <= player.fuel;
                let alpha = if in_range && !has_fuel { 0.4 } else { 0.9 };
                p.circle_filled(m.at, 1.6, faint(color, alpha));
                p.circle_stroke(m.at, radius, Stroke::new(1.2_f32, faint(color, alpha)));
                if was_there {
                    p.circle_filled(m.at, radius - 2.0, faint(color, 0.75));
                }
            } else {
                p.circle_filled(m.at, if was_there { 2.4 } else { 1.1 }, faint(GREEN, if was_there { 0.7 } else { (0.3 * near).min(0.42) }));
            }
            if is_target && !is_selected {
                diamond(p, m.at, 10.0, AMBER);
            }
            if is_selected {
                corners(p, m.at, 13.0, AMBER);
            }
            let rank = if is_selected {
                0.0
            } else if Some(m.system) == hovered {
                1.0
            } else if m.system == here || is_target || way.is_some_and(|w| w.first() == Some(&m.system)) {
                2.0
            } else if in_range || on_way {
                3.0 + distance
            } else if filters || was_there {
                1000.0 + distance
            } else {
                continue;
            };
            names.push((rank, m, if is_selected || is_target { AMBER } else { TEXT }));
        }
        if let Some(i) = hovered.filter(|i| !names.iter().any(|n| n.1.system == *i)) {
            names.extend(marks.iter().find(|m| m.system == i).map(|m| (1.0, m, GREEN)));
        }
        names.sort_by(|a, b| a.0.total_cmp(&b.0));
        // No name may cover what matters.
        let mut taken: Vec<Rect> =
            names.iter().filter(|n| n.0 <= 2.0).map(|n| Rect::from_center_size(n.1.at, Vec2::splat(16.0))).collect();
        for (rank, m, color) in names.into_iter().take(MOST_NAMES) {
            let is_first = rank <= 2.0;
            let mut text = short(&galaxy.systems[m.system].name);
            if (rank == 1.0 || rank == 0.0) && m.system != here {
                text += &format!("  {:.1} pc", galaxy.distance(here, m.system));
            }
            let galley = p.layout_no_wrap(text, FontId::monospace(if is_first { NORMAL } else { SMALL }), color);
            let size = galley.size();
            // Beside the mark on either side, or below or above it.
            let places = [
                m.at + vec2(12.0, -size.y / 2.0), m.at + vec2(-12.0 - size.x, -size.y / 2.0),
                m.at + vec2(-size.x / 2.0, 10.0), m.at + vec2(-size.x / 2.0, -10.0 - size.y),
            ];
            let is_free = |at: &&Pos2| {
                let rect = Rect::from_min_size(**at, size).expand(1.5);
                view.rect.contains_rect(rect) && !taken.iter().any(|t| t.intersects(rect))
            };
            let Some(&at) = places.iter().find(is_free).or(is_first.then_some(&places[0])) else { continue };
            taken.push(Rect::from_min_size(at, size).expand(1.5));
            // Stars can be behind it.
            p.rect_filled(Rect::from_min_size(at, size).expand2(vec2(2.0, 0.0)), 0.0, Color32::from_black_alpha(if is_first { 170 } else { 90 }));
            p.galley(at, galley, color);
        }
    }

    /// What to do, the search, and the dates.
    fn top(&mut self, ui: &mut Ui, window: Rect, galaxy: &Galaxy, player: &Player, narrow: bool) {
        let gap = if narrow { 6.0 } else { 12.0 };
        let width = if narrow { window.width() - 2.0 * gap } else { 300.0 };
        let at = window.min + Vec2::splat(gap);
        let objective = story::objective(galaxy, player);
        let text = ui.painter().layout(objective, FontId::monospace(if narrow { SMALL } else { NORMAL }), AMBER, width - 20.0);
        let mut y = at.y;
        if !text.text().is_empty() {
            let rect = Rect::from_min_size(at, vec2(width, text.size().y + 16.0));
            panel_in(ui, rect, 8.0, |ui| ui.painter().galley(rect.min + vec2(10.0, 8.0), text, AMBER));
            y = rect.bottom() + 6.0;
        }

        let rows = self.found.1.len();
        let is_open = !self.typed.trim().is_empty();
        let list = if !is_open { 0.0 } else { rows.max(1) as f32 * if narrow { ROW } else { 26.0 } + 4.0 };
        let field_height = if narrow { ROW } else { 32.0 };
        let rect = Rect::from_min_size(pos2(at.x, y), vec2(width, field_height + list));
        panel_in(ui, rect, 0.0, |ui| {
            let field = Rect::from_min_size(rect.min, vec2(width, field_height)).shrink(1.0);
            let edit = egui::TextEdit::singleline(&mut self.typed)
                .id(egui::Id::new("game chart search"))
                .hint_text(write("Find a star", NORMAL, DIM))
                .font(FontId::monospace(NORMAL))
                .text_color(TEXT)
                .frame(false)
                .margin(egui::Margin::symmetric(10, ((field_height - 18.0) / 2.0) as i8));
            let response = ui.put(field, edit);
            if self.found.0 != self.typed {
                self.found = (self.typed.clone(), search(galaxy, &self.typed));
            }
            let mut chosen = None;
            if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                chosen = self.found.1.first().copied();
            }
            // This only closes the search, and not the chart.
            if response.lost_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
                self.typed.clear();
            }
            if is_open && self.found.1.is_empty() {
                line(ui.painter(), pos2(rect.left() + 10.0, field.bottom() + 13.0), Align2::LEFT_CENTER, "No station there", SMALL, DIM, width);
            }
            for (i, &system) in self.found.1.iter().enumerate().take(if is_open { rows } else { 0 }) {
                let height = if narrow { ROW } else { 26.0 };
                let row = Rect::from_min_size(pos2(rect.left(), field.bottom() + i as f32 * height), vec2(width, height));
                let response = ui.interact(row, ui.id().with(("found", i)), Sense::click());
                if response.hovered() || i == 0 {
                    ui.painter().rect_filled(row.shrink(1.0), 0.0, faint(GREEN, if response.hovered() { 0.16 } else { 0.06 }));
                }
                let s = &galaxy.systems[system];
                line(ui.painter(), row.left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, &s.name, NORMAL, GREEN, 0.62 * width);
                let here = galaxy.find(player.at).unwrap_or(0);
                let distance = format!("{} pc", rough(galaxy.distance(here, system)));
                line(ui.painter(), row.right_center() - vec2(10.0, 0.0), Align2::RIGHT_CENTER, &distance, SMALL, CYAN, 0.3 * width);
                if response.clicked() {
                    chosen = Some(system);
                }
            }
            if let Some(system) = chosen {
                self.select(system, galaxy, true);
                self.typed.clear();
                ui.memory_mut(|m| m.surrender_focus(egui::Id::new("game chart search")));
            }
        });
        y = rect.bottom() + 6.0;

        let readings = &player.story.readings;
        if readings.is_empty() || player.story.stage != Stage::Search || (narrow && is_open) {
            return;
        }
        // On phones, the list would cover the spheres that it explains.
        let rows = if narrow || !self.shows_signals { 0 } else { readings.len().min(8) };
        let button_height = if narrow { ROW } else { 28.0 };
        let rect = Rect::from_min_size(pos2(at.x, y), vec2(width, button_height + if rows > 0 { 14.0 } else { 8.0 } + rows as f32 * 30.0));
        panel_in(ui, rect, 0.0, |ui| {
            let count = self.fitting.as_ref().map_or(0, |f| f.1.len());
            let row = Rect::from_min_size(rect.min + Vec2::splat(4.0), vec2(width - 8.0, button_height));
            let (a, b) = row.split_left_right_at_fraction(0.36);
            let sign = |on: bool| if on { "■" } else { "□" };
            let text = format!("{} Signals", sign(self.shows_signals));
            if button_in(ui, a.with_max_x(a.right() - 4.0), &text, if self.shows_signals { GREEN } else { DIM }, true).clicked() {
                self.shows_signals = !self.shows_signals;
            }
            let what = if count == 1 { "Only the one that fits".to_string() } else { format!("Only the {} that fit", number(count as f64, 0)) };
            let text = format!("{} {what}", sign(self.only_fitting));
            if button_in(ui, b, &text, if self.only_fitting { AMBER } else { DIM }, true).clicked() {
                self.only_fitting = !self.only_fitting;
            }
            // The last ones are the news.
            for (k, (i, r)) in readings.iter().enumerate().skip(readings.len() - rows).enumerate() {
                let y = row.bottom() + 6.0 + k as f32 * 30.0;
                let p = ui.painter();
                let x = rect.left() + 8.0;
                p.rect_filled(Rect::from_min_size(pos2(x, y + 2.0), vec2(3.0, 24.0)), 0.0, hue(i));
                let place = galaxy.find(r.at).map_or(String::new(), |k| short(&galaxy.systems[k].name));
                line(p, pos2(x + 10.0, y + 8.0), Align2::LEFT_CENTER, &place, SMALL, TEXT, 0.6 * width);
                let (heard, means) = match (r.year, story::radius_pc(r)) {
                    (Some(year), Some(pc)) => (format!("{year:.1}"), format!("{} away from there", far(pc))),
                    _ => ("silence".into(), format!("more than {:.0} ly from there", story::NOW - story::FIRST_SIGNAL)),
                };
                line(p, pos2(rect.right() - 10.0, y + 8.0), Align2::RIGHT_CENTER, &heard, NORMAL, hue(i), 0.35 * width);
                line(p, pos2(x + 10.0, y + 21.0), Align2::LEFT_CENTER, &means, 10.0, DIM, width - 28.0);
            }
        });
    }

    /// The way back, and what is in the tank. Returns where this begins.
    #[allow(clippy::too_many_arguments)]
    fn bottom(
        &mut self, ui: &mut Ui, window: Rect, galaxy: &Galaxy, player: &mut Player, is_docked: bool, narrow: bool, command: &mut Option<Command>,
    ) -> f32 {
        let gap = if narrow { 6.0 } else { 12.0 };
        let height = if narrow { 44.0 } else { 38.0 };
        let y = window.bottom() - gap - height;
        let fit = economy::fit(player);
        let is_stranded = economy::is_stranded(galaxy, player);
        let labels = [if is_docked { "BACK TO THE STATION" } else { "BACK TO THE COCKPIT" }, "BACK"];
        let back = Rect::from_min_size(pos2(window.left() + gap, y), vec2(if narrow { 84.0 } else { 190.0 }, height));
        ui.painter().rect_filled(back, 0.0, background());
        if button_in(ui, back, labels[narrow as usize], GREEN, true).clicked() {
            *command = Some(Command::Back);
        }
        let right = if narrow { window.right() - gap - 62.0 } else { back.right() + 330.0 };
        let info = Rect::from_min_max(pos2(back.right() + 6.0, y), pos2(right, y + height));
        if is_stranded {
            ui.painter().rect_filled(info, 0.0, background());
            if button_in(ui, info, "STRANDED: CALL FOR HELP", RED, true).clicked() {
                economy::call_for_help(player);
                *command = Some(Command::Save);
            }
        } else {
            panel_in(ui, info, 0.0, |ui| {
                let p = ui.painter();
                let color = if player.fuel < fit.range { AMBER } else { TEXT };
                let text = format!("Fuel {:.1} of {:.0} pc", player.fuel, fit.tank);
                line(p, info.left_center() + vec2(10.0, -8.0), Align2::LEFT_CENTER, &text, NORMAL, color, info.width() - 20.0);
                let text = format!("Jumps up to {:.0} pc ({} ly)", fit.range, rough(fit.range * PC_TO_LY));
                line(p, info.left_center() + vec2(10.0, 9.0), Align2::LEFT_CENTER, &text, SMALL, DIM, info.width() - 20.0);
            });
        }
        let home = Rect::from_min_size(pos2(info.right() + 6.0, y), vec2(if narrow { 56.0 } else { 100.0 }, height));
        ui.painter().rect_filled(home, 0.0, background());
        if button_in(ui, home, if narrow { "⌖" } else { "⌖ MY SHIP" }, GREEN, true).clicked() {
            self.goal = galaxy.find(player.at).map(|i| galaxy.systems[i].pos);
        }
        if !narrow && window.width() > 1100.0 {
            let help = "Drag turns • wheel zooms • right button moves • Enter jumps";
            line(ui.painter(), pos2(window.right() - gap, y + height - 6.0), Align2::RIGHT_BOTTOM, help, SMALL, DIM, 500.0);
        }
        y
    }

    /// Everything about the selected system.
    #[allow(clippy::too_many_arguments)]
    fn card(
        &mut self, ui: &mut Ui, window: Rect, low: f32, galaxy: &Galaxy, player: &Player, here: usize, to: usize, narrow: bool,
        command: &mut Option<Command>,
    ) {
        let s = &galaxy.systems[to];
        let physics = s.physics();
        let gap = if narrow { 6.0 } else { 12.0 };
        let width = if narrow { window.width() - 2.0 * gap } else { 310.0 };
        let height = self.card_height.max(60.0);
        let corner = if narrow { pos2(window.left() + gap, low - 6.0 - height) } else { pos2(window.right() - gap - width, window.top() + gap) };
        let rect = Rect::from_min_size(corner, vec2(width, height));
        let used = panel_in(ui, rect, 12.0, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            let full = ui.available_width();
            let (_, top) = ui.allocate_space(vec2(full, 22.0));
            line(ui.painter(), top.left_center(), Align2::LEFT_CENTER, &s.name, LARGE, AMBER, full - 44.0);
            // Larger than it looks, for fingers.
            let close = Rect::from_center_size(top.right_center() - vec2(8.0, 0.0), Vec2::splat(ROW));
            let response = ui.interact(close, ui.id().with("close"), Sense::click());
            line(ui.painter(), top.right_center() - vec2(2.0, 0.0), Align2::RIGHT_CENTER, "×", LARGE, if response.hovered() { GREEN } else { DIM }, 20.0);
            if response.clicked() {
                self.selected = None;
            }
            let what = if s.stars > 1 { format!("{}, {} stars together", s.kind.label(), s.stars) } else { s.kind.label().to_string() };
            ui.label(write(what, NORMAL, CYAN));

            let datum = |ui: &mut Ui, name: &str, value: String| {
                let (_, row) = ui.allocate_space(vec2(full, 16.0));
                let done = line(ui.painter(), row.left_center(), Align2::LEFT_CENTER, name, SMALL, DIM, 0.4 * full);
                line(ui.painter(), row.right_center(), Align2::RIGHT_CENTER, &value, NORMAL, CYAN, full - done.width() - 8.0);
            };
            let distance = galaxy.distance(here, to);
            let error = missions::known_error(galaxy, player, to);
            if to != here {
                datum(ui, "From here", far(distance));
            }
            if !s.is_sun() {
                datum(ui, "From the Sun", uncertain(s.distance_pc(), error));
            }
            let sun = |value: f64| format!("{} × Sun", rough(value));
            if narrow {
                let hot = physics.temperature.map_or(String::new(), |t| format!("{} K, ", number((t / 50.0).round() * 50.0, 0)));
                datum(ui, "Star", format!("{hot}light {}", sun(physics.luminosity)));
            } else {
                if let Some(t) = physics.temperature {
                    datum(ui, "Temperature", format!("{} K", number((t / 50.0).round() * 50.0, 0)));
                }
                datum(ui, "Luminosity", sun(physics.luminosity));
                if let Some(r) = physics.radius {
                    datum(ui, "Radius", sun(r));
                }
            }
            if to != here {
                let left = story::NOW - distance * PC_TO_LY;
                let text = if left >= 1.0 {
                    format!("The light you see from here left it in {left:.0}.")
                } else {
                    format!("The light you see from here is {} years old.", number(distance * PC_TO_LY, 0))
                };
                ui.label(write(text, SMALL, CYAN));
            }
            if error > NOTABLE_ERROR_PC && to != here && !player.visited.contains(&s.id) {
                ui.label(write("Its distance is uncertain, along the blue line. A jump can need more fuel.", SMALL, AMBER));
            }
            if !narrow {
                let text = if player.visited.contains(&s.id) { "You were there." } else { "You were never there, so its prices are unknown." };
                ui.label(write(text, SMALL, DIM));
            }
            for m in player.missions.iter().filter(|m| m.target() == Some(s.id)) {
                ui.label(write(format!("◆ {}", m.title(galaxy)), SMALL, AMBER));
            }
            ui.add_space(2.0);
            let button_height = if narrow { ROW } else { 36.0 };
            if to == here {
                ui.label(write("You are here.", NORMAL, GREEN));
            } else {
                let way = self.route.as_ref().and_then(|r| r.1.as_ref());
                match way.and_then(|w| Some((w.len(), *w.first()?))) {
                    Some((jumps, hop)) => {
                        let (need, more) = jump_cost(galaxy, player, here, hop);
                        let problem = obstacle(galaxy, player, here, hop);
                        let label = if jumps == 1 { "JUMP".to_string() } else { format!("JUMP TO {} (1 of {jumps})", short(&galaxy.systems[hop].name)) };
                        if button(ui, vec2(full, button_height), &label, AMBER, problem.is_none()).clicked() {
                            *command = Some(Command::Jump(hop));
                        }
                        let (text, color) = match problem {
                            Some(problem) => (problem, RED),
                            None if more > 0.05 => (format!("Uses {need:.1} to {:.1} pc of fuel", need + more), DIM),
                            None => (format!("Uses {need:.1} pc of fuel"), DIM),
                        };
                        ui.label(write(text, SMALL, color));
                    }
                    None => {
                        button(ui, vec2(full, button_height), "NO WAY THERE", RED, false);
                        let range = economy::fit(player).range;
                        ui.label(write(format!("Somewhere on the way, the stars are more than {range:.0} pc apart. A better drive helps."), SMALL, RED));
                    }
                }
            }
            let has_sighted = player.sightings.iter().any(|x| x.star == s.id && x.from == player.at);
            let can_sight = player.telescope && to != here && !s.is_sun() && !has_sighted;
            let half = vec2((full - 8.0) / 2.0, button_height);
            ui.horizontal(|ui| {
                if button(ui, half, "FLY THERE", GREEN, true).clicked() {
                    self.goal = Some(s.pos);
                }
                let label = if has_sighted { "SIGHTED" } else { "SIGHTING" };
                if button(ui, half, label, CYAN, can_sight).clicked() {
                    *command = Some(Command::Sight(to));
                }
            });
            let text = if to == here || s.is_sun() {
                None
            } else if !player.telescope {
                (!narrow).then(|| "A telescope could measure its distance from two places.".to_string())
            } else if has_sighted {
                Some("Look at it again from another star.".to_string())
            } else {
                match missions::measurement(galaxy, player, to, true) {
                    Some(m) => Some(format!("Baseline {:.1} pc, angle {:.1}°: error would be {} pc", m.baseline, m.angle, rough(m.error))),
                    None => Some("Measure its direction here, and then from another star.".to_string()),
                }
            };
            if let Some(text) = text {
                ui.label(write(text, SMALL, DIM));
            }
            ui.min_rect().height()
        });
        self.card_height = used + 24.0;
    }
}

/// The system at a place on the screen. Of several, the nearest to the pointer, but rather one in front.
fn nearest(marks: &[Mark], at: Pos2, reach: f32) -> Option<usize> {
    let rank = |m: &Mark| m.at.distance(at) as f64 + 2.0 * m.depth.max(0.1).ln();
    marks.iter().filter(|m| m.at.distance(at) < reach).min_by(|a, b| rank(a).total_cmp(&rank(b))).map(|m| m.system)
}

fn diamond(p: &egui::Painter, at: Pos2, size: f32, color: Color32) {
    let points = [vec2(0.0, -size), vec2(size, 0.0), vec2(0.0, size), vec2(-size, 0.0)].map(|d| at + d);
    p.add(egui::Shape::closed_line(points.to_vec(), Stroke::new(1.5_f32, color)));
}

fn corners(p: &egui::Painter, at: Pos2, size: f32, color: Color32) {
    let stroke = Stroke::new(2.0_f32, color);
    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        let corner = at + vec2(x, y) * size;
        p.line_segment([corner, corner - vec2(x * 6.0, 0.0)], stroke);
        p.line_segment([corner, corner - vec2(0.0, y * 6.0)], stroke);
    }
}

#[cfg(test)]
mod tests {
    use super::super::cockpit::picture;
    use super::super::galaxy::tests::galaxy;
    use super::super::screens::{style, tests::{busy, click_around, SIZES}};
    use super::*;

    fn show(chart: &mut Chart, ui: &mut Ui, g: &Galaxy, p: &mut Player, now: f64) -> Option<Command> {
        style(ui);
        let view = chart.camera().build_view(ui.max_rect());
        chart.show(ui, &view, g, p, true, now)
    }

    #[test]
    #[ignore = "writes pictures to look at"]
    fn draw_the_chart() {
        let g = galaxy();
        for (name, size) in SIZES {
            let draw = |what: &str, p: &mut Player, change: &dyn Fn(&mut Chart)| {
                let mut c = Chart::new(&g, p);
                c.open(&g, p);
                change(&mut c);
                picture::save_ui(&format!("chart-{what}-{name}"), size, |ui| { show(&mut c, ui, &g, p, 0.5); });
            };
            draw("new", &mut Player::default(), &|_| {});
            draw("near", &mut Player::default(), &|c| (c.selected, c.distance) = (g.named("Sirius"), 14.0));
            draw("busy", &mut busy(&g), &|c| (c.selected, c.distance) = (g.named("Aldebaran"), 45.0));
            draw("signals", &mut busy(&g), &|c| c.distance = 130.0);
            draw("fitting", &mut busy(&g), &|c| (c.distance, c.only_fitting) = (130.0, true));
            draw("search", &mut busy(&g), &|c| c.typed = "alp cen".into());
            let mut back = busy(&g);
            (back.story.stage, back.story.end_year) = (Stage::LookBack, Some(2110.0));
            draw("look-back", &mut back, &|c| c.distance = 90.0);
        }
    }

    #[test]
    fn test_clicking_everywhere_is_safe() {
        let g = galaxy();
        for (_, size) in SIZES {
            for player in [Player::default(), busy(&g)] {
                let mut p = player;
                let mut c = Chart::new(&g, &p);
                let mut goes_back = false;
                click_around(size, |ui, now| goes_back |= show(&mut c, ui, &g, &mut p, now) == Some(Command::Back));
                assert!(goes_back);
            }
        }
    }

    #[test]
    fn test_enter_jumps_to_the_next_star_of_the_route() {
        let g = galaxy();
        let mut p = Player::default();
        let mut c = Chart::new(&g, &p);
        // Far enough for more than one jump.
        c.selected = (0..g.systems.len()).find(|&i| g.distance(0, i) > 12.0 && g.route(0, i, economy::fit(&p).range).is_some());
        let ctx = egui::Context::default();
        let enter = egui::Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        let mut command = None;
        let input = egui::RawInput { events: vec![enter], ..Default::default() };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| command = show(&mut c, ui, &g, &mut p, 0.0));
        });
        let first = g.route(0, c.selected.unwrap(), economy::fit(&p).range).unwrap()[0];
        assert_eq!(command, Some(Command::Jump(first)));
    }

    #[test]
    fn test_stars_are_found_by_all_their_names() {
        let g = galaxy();
        for (typed, name) in [("sirius", "Sirius"), ("alp cma", "Sirius"), ("α Lyr", "Vega"), ("hip 91262", "Vega"), ("sun", "Sun")] {
            assert_eq!(search(&g, typed).first().map(|&i| &g.systems[i].name[..]), Some(name), "{typed}");
        }
        assert!(search(&g, "").is_empty() && search(&g, "no such star").is_empty());
    }

    #[test]
    fn test_spheres_meet_at_the_same_distance_from_both() {
        let (a, b) = (Vec3::new(1.0, 2.0, 3.0), Vec3::new(5.0, -1.0, 4.0));
        let ring = meeting(a, 4.0, b, 3.0).unwrap();
        for i in 0..8 {
            let at = ring.at(i as f64);
            assert!((at.sub(a).norm() - 4.0).abs() < 1e-9 && (at.sub(b).norm() - 3.0).abs() < 1e-9);
        }
        assert!(meeting(a, 0.5, b, 0.5).is_none() && meeting(a, 30.0, b, 1.0).is_none());
    }
}
