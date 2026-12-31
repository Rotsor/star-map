//! What the pilot sees: the star, ships and lasers in front of the real sky, and the instruments.

use super::economy::Fit;
use super::flight::{Craft, Other, World, MAX_SPEED};
use super::galaxy::System;
use super::math::{Attitude, Lens, Rng};
use super::models::{self, glow, mix, stroke, Shown, Sight};
use crate::gaia3d::PC_TO_LY;
use crate::wcs::Vec3;
use egui::{pos2, vec2, Align2, Color32, FontId, Mesh, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2};
use std::f32::consts::TAU;

const GREEN: Color32 = Color32::from_rgb(125, 255, 170);
const AMBER: Color32 = Color32::from_rgb(255, 200, 90);
const RED: Color32 = Color32::from_rgb(255, 95, 80);
/// Only for what was measured.
const CYAN: Color32 = Color32::from_rgb(110, 215, 255);
const PANEL: Color32 = Color32::from_rgb(6, 10, 14);

/// How large the star gets in the sky, as the angle from its middle to its edge.
const CLOSEST: f64 = 0.6;
const BEAM_S: f64 = 0.15;
const BLAST_S: f64 = 1.5;
/// Hints for the keys disappear after this time. How to see them again stays.
const HINTS_S: f64 = 25.0;

pub struct Hud<'a> {
    pub system: &'a System,
    pub fit: Fit,
    /// Something to say for a moment, and how visible it is from 0 to 1.
    pub message: Option<(&'a str, f32)>,
    pub is_touch: bool,
    /// Where to go, or nothing.
    pub objective: &'a str,
    pub mouse_steers: bool,
    /// Where the mouse holds the stick, from -1 to 1, right and up.
    pub stick: egui::Vec2,
}

/// How high the console at the bottom is for a window of this size.
pub fn console_height(window: egui::Vec2) -> f32 {
    if window.x < 760.0 { 110.0 } else { (window.y * 0.21).clamp(120.0, 190.0) }
}

fn color_of(other: &Other) -> Color32 {
    if other.is_hostile { RED } else { AMBER }
}

fn star_color(system: &System) -> Color32 {
    let [r, g, b] = system.star.color_rgb;
    Color32::from_rgb(r, g, b)
}

/// Light that is added to what is behind it.
fn light(c: Color32, share: f32) -> Color32 {
    let c = c.gamma_multiply(share.clamp(0.0, 1.0));
    Color32::from_rgba_premultiplied(c.r(), c.g(), c.b(), 0)
}

fn distance_label(m: f64) -> String {
    if m < 1000.0 { format!("{m:.0} m") } else { format!("{:.1} km", m / 1000.0) }
}

/// The longest of these texts that fits, or none at all.
#[allow(clippy::too_many_arguments)]
fn fitting(painter: &Painter, at: Pos2, align: Align2, texts: &[&str], size: f32, color: Color32, width: f32) -> Option<Rect> {
    texts.iter().find_map(|t| {
        let galley = painter.layout_no_wrap(t.to_string(), FontId::monospace(size), color);
        (galley.size().x <= width).then(|| {
            let rect = align.anchor_size(at, galley.size());
            painter.galley(rect.min, galley, color);
            rect
        })
    })
}

/// Text on the sky, with a shadow so that it can be read in front of a star.
fn label(painter: &Painter, at: Pos2, align: Align2, text: &str, size: f32, color: Color32) -> Rect {
    let galley = painter.layout_no_wrap(text.to_string(), FontId::monospace(size), color);
    let mut rect = align.anchor_size(at, galley.size());
    // Labels near the edge stay readable.
    let sky = painter.clip_rect().shrink(4.0);
    if sky.width() > rect.width() {
        rect = rect.translate(vec2((sky.left() - rect.left()).max(0.0) - (rect.right() - sky.right()).max(0.0), 0.0));
    }
    painter.rect_filled(rect.expand2(vec2(3.0, 0.0)), 0.0, Color32::from_black_alpha((color.a() as f32 * 0.8) as u8));
    painter.galley(rect.min, galley, color);
    rect
}

/// Where something near the station is for the eye. The ship leaves it behind on the way to the star, though it does not move
/// there: `World::skim` alone knows how close it is.
fn seen_at(world: &World, pos: Vec3) -> Vec3 {
    let away = world.skim.clamp(0.0, 1.0);
    world.ship.pos.add(pos.sub(world.ship.pos).scale(1.0 + 400.0 * away * away))
}

/// Everything outside, on top of the real sky.
pub fn outside(painter: &Painter, lens: &Lens, world: &World, system: &System) {
    star(painter, lens, world, star_color(system));
    dust(painter, lens, world);
    // From the back to the front.
    let mut sights = Vec::with_capacity(world.others.len() + world.flying.len() + 1);
    let mut add = |what, pos: Vec3, att, color, flash| {
        let pos = seen_at(world, pos);
        sights.push((pos.sub(lens.eye).norm(), Sight { what, pos, att, color, flash, sun: world.sun, time: world.time }));
    };
    add(Shown::Station, world.station.pos, world.station.att, GREEN, 0.0);
    for o in &world.others {
        if o.is_hidden {
            // Who looks closely can see it before it attacks.
            if let Some((at, _)) = lens.project(o.body.pos) {
                painter.circle_filled(at, 1.0, Color32::from_black_alpha(70));
            }
            continue;
        }
        let flash = 1.0 - ((world.time - o.hit_at) / 0.25).clamp(0.0, 1.0) as f32;
        add(Shown::Ship(o.craft), o.body.pos, o.body.att, color_of(o), flash);
    }
    for m in &world.flying {
        add(Shown::Missile, m.body.pos, m.body.att, Color32::WHITE, 0.0);
    }
    sights.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (_, sight) in &sights {
        if sight.what == Shown::Missile {
            let tail = sight.pos.sub(sight.att.forward.scale(20.0));
            if let Some([a, b]) = lens.segment(tail, sight.pos) {
                fading_line(painter, a, b, 2.5, light(AMBER, 0.0), light(AMBER, 0.7));
            }
        }
        models::draw(painter, lens, sight);
    }
    beams(painter, lens, world);
    for blast in &world.blasts {
        let age = (world.time - blast.at) as f32;
        if (0.0..BLAST_S as f32).contains(&age) {
            wreck(painter, lens, blast.pos, blast.size, age, blast.seed);
        }
    }
}

/// A line whose ends have different colors, with soft sides.
fn fading_line(painter: &Painter, a: Pos2, b: Pos2, width: f32, from: Color32, to: Color32) {
    let across = (b - a).normalized().rot90() * (width / 2.0 + 0.5);
    let mut mesh = Mesh::default();
    for (p, color) in [(a, from), (b, to)] {
        for (side, c) in [(-1.0, Color32::TRANSPARENT), (0.0, color), (1.0, Color32::TRANSPARENT)] {
            mesh.colored_vertex(p + across * side, c);
        }
    }
    for i in [0, 1] {
        mesh.add_triangle(i, i + 1, i + 4);
        mesh.add_triangle(i, i + 4, i + 3);
    }
    painter.add(mesh);
}

/// The angle from the middle to the edge of the star. It grows like that of something that comes closer at a steady speed.
fn star_size(world: &World) -> f64 {
    let size = world.star.size.clamp(1e-4, CLOSEST);
    let near = world.skim.clamp(0.0, 1.0);
    let near = near * near * (3.0 - 2.0 * near);
    size * (CLOSEST / size).powf(near)
}

fn star(painter: &Painter, lens: &Lens, world: &World, color: Color32) {
    let size = star_size(world);
    let axis = Attitude::towards(world.sun);
    let toward = lens.att.into(world.sun.normalize());
    let is_large = (size / CLOSEST).powi(2).min(1.0) as f32;
    let reach = size * 1.15 + 0.075;
    // Not even its glow is in front of the pilot.
    if toward.z < -(size + reach).min(1.5).sin() {
        return;
    }
    let deep = [0, 1, 2].map(|i| (255.0 * (color[i] as f32 / 255.0).powf(1.7) * 0.8) as u8);
    // Real stars are darker at the edge, where one sees higher and cooler layers. This is the usual linear law.
    let mut rings: Vec<(f64, Color32)> = [0.0, 0.3, 0.5, 0.65, 0.78, 0.87, 0.94, 0.98, 1.0].iter().map(|&r: &f64| {
        let bright = 1.0 - 0.6 * (1.0 - (1.0 - r * r).sqrt()) as f32;
        // The colors on the screen are not proportional to the light, so this is less dark than the law. Blue light fades most.
        let hue = Color32::from_rgb(deep[0], deep[1], deep[2]);
        (size * r, mix(hue, mix(color, Color32::WHITE, 0.7), (bright - 0.4) / 0.6))
    }).collect();
    let point = 1.0 / lens.focal;
    for i in 0..=11 {
        let far = i as f64 / 11.0;
        let far = far * far;
        let falls = (1.0 - far as f32).powi(3) * (0.62 / (1.0 + 7.0 * far as f32) + 0.1);
        rings.push((size + point + reach * far, light(mix(Color32::from_rgb(deep[0], deep[1], deep[2]), color, 0.6), falls)));
    }
    let around = (24.0 + (size * lens.focal) as f32 * 0.5).min(96.0) as u32;
    let mut mesh = Mesh::default();
    let mut is_ahead = Vec::with_capacity(rings.len() * around as usize);
    for (ring, &(angle, c)) in rings.iter().enumerate() {
        let (s, z) = angle.sin_cos();
        for i in 0..around {
            let turn = i as f64 * std::f64::consts::TAU / around as f64;
            let direction = axis.forward.scale(z).add(axis.right.scale(s * turn.cos())).add(axis.up.scale(s * turn.sin()));
            // Streamers of the corona, which only show close to the star.
            let t = turn as f32;
            let wave = (3.0 * t + 0.05 * world.time as f32).sin() + (7.0 * t - 0.08 * world.time as f32).sin() + (13.0 * t + 1.0).sin();
            let c = if ring > 9 { c.gamma_multiply(1.0 - 0.13 * is_large * (3.0 - wave).min(4.0)) } else { c };
            let at = (lens.att.into(direction).z > 0.12).then(|| lens.project_direction(direction)).flatten();
            is_ahead.push(at.is_some());
            mesh.colored_vertex(at.unwrap_or(Pos2::ZERO), c);
        }
    }
    let mut triangle = |a: u32, b: u32, c: u32| {
        if [a, b, c].iter().all(|&i| is_ahead[i as usize]) {
            mesh.add_triangle(a, b, c);
        }
    };
    for ring in 1..rings.len() as u32 {
        for i in 0..around {
            let j = (i + 1) % around;
            let (a, b) = ((ring - 1) * around, ring * around);
            triangle(a + i, b + i, b + j);
            triangle(a + i, b + j, a + j);
        }
    }
    painter.add(mesh);
}

/// Grains that stream by. Each has one place in a box that repeats in all directions, so there are always some around the ship.
fn dust(painter: &Painter, lens: &Lens, world: &World) {
    const BOX_M: f64 = 160.0;
    let boost = world.boost.clamp(0.0, 0.4) / 0.4;
    let way = world.ship.vel.scale((0.035 + 0.09 * boost) * (1.0 - 0.6 * world.skim));
    let num = if boost > 0.0 { 110 } else { 60 };
    for i in 0..num {
        let mut rng = Rng::of(&[i, 77]);
        let mut near = |eye: f64| (rng.unit() * BOX_M - eye).rem_euclid(BOX_M) - BOX_M / 2.0;
        let to = Vec3::new(near(lens.eye.x), near(lens.eye.y), near(lens.eye.z));
        let far = to.norm();
        // They fade in, and none is right in front of the eyes.
        let share = ((1.0 - far / (BOX_M / 2.0)) * 2.0).min((far - 4.0) / 8.0).clamp(0.0, 1.0) as f32;
        if share <= 0.0 {
            continue;
        }
        let p = lens.eye.add(to);
        if let Some([a, b]) = lens.segment(p, p.add(way)) {
            if painter.clip_rect().contains(a) || painter.clip_rect().contains(b) {
                let c = Color32::from_rgb(190, 215, 225).gamma_multiply(share * (0.32 + 0.25 * boost as f32));
                let long = (b - a).length();
                if long < 1.2 {
                    painter.circle_filled(a, 0.7, c);
                } else {
                    painter.line_segment([a, b], stroke(1.0, c));
                }
            }
        }
    }
}

fn beams(painter: &Painter, lens: &Lens, world: &World) {
    let sky = lens.rect;
    for beam in &world.beams {
        let age = ((world.time - beam.at) / BEAM_S) as f32;
        if !(0.0..1.0).contains(&age) {
            continue;
        }
        let left = 1.0 - age;
        if beam.is_mine {
            let aim = lens.project(beam.to).map_or(lens.center, |p| p.0);
            for corner in [sky.left_bottom() + vec2(sky.width() * 0.08, 0.0), sky.right_bottom() - vec2(sky.width() * 0.08, 0.0)] {
                fading_line(painter, corner, aim, 7.0, light(GREEN, 0.3 * left), light(GREEN, 0.05 * left));
                fading_line(painter, corner, aim, 2.4, light(GREEN, left), light(GREEN, 0.7 * left));
            }
            if beam.hit {
                glow(painter, aim, 16.0, GREEN.gamma_multiply(left));
            }
            continue;
        }
        // A beam that hits would end right in the eye, and look like a point.
        let mut to = beam.to;
        if to.sub(lens.eye).norm() < 8.0 {
            let side = if (beam.at * 97.0).fract() < 0.5 { 2.5 } else { -2.5 };
            to = lens.eye.add(lens.att.right.scale(side)).sub(lens.att.up.scale(3.0));
        }
        if let Some([a, b]) = lens.segment(beam.from, to) {
            fading_line(painter, a, b, 9.0, light(RED, 0.1 * left), light(RED, 0.3 * left));
            fading_line(painter, a, b, 2.4, light(RED, left), light(RED, left));
            glow(painter, a, 14.0, RED.gamma_multiply(0.8 * left));
        }
    }
}

/// What is left of a ship: its edges fly away and turn.
fn wreck(painter: &Painter, lens: &Lens, pos: Vec3, size: f64, age: f32, seed: u64) {
    // That of the own ship would be all around the eye.
    let pos = if pos.sub(lens.eye).norm() < 10.0 { lens.eye.add(lens.att.forward.scale(2.0 * size)) } else { pos };
    let Some((at, far)) = lens.project(pos) else { return };
    let scale = (lens.focal * size / far) as f32;
    // The sparks of a hit are gone sooner than the wreck of a ship.
    let is_spark = size < 5.0;
    let life = if is_spark { 0.45 } else { BLAST_S as f32 };
    if age > life {
        return;
    }
    let left = 1.0 - age / life;
    let hot = (1.0 - age / 0.5).max(0.0);
    glow(painter, at, (scale * (1.5 + 3.0 * age)).clamp(5.0, 700.0), mix(RED, Color32::WHITE, hot).gamma_multiply(0.9 * hot));
    let color = mix(RED, AMBER, hot + 0.3).gamma_multiply(left);
    let mut rng = Rng::of(&[seed]);
    for _ in 0..if is_spark { 7 } else { 18 } {
        let (away, along, spin) = (rng.direction(), rng.direction(), rng.direction());
        let speed = size * rng.between(0.6, 2.6);
        let long = size * rng.between(0.15, 0.5);
        let turn = age as f64 * rng.between(1.0, 6.0);
        // It slows down for the eye only: the smoke of old films, not physics.
        let middle = pos.add(away.scale(speed * (1.0 - (-1.3 * age as f64).exp()) * 1.2 + size * 0.2));
        let half = along.scale(turn.cos()).add(along.cross(spin).normalize().scale(turn.sin())).scale(long);
        if let Some(points) = lens.segment(middle.sub(half), middle.add(half)) {
            models::line(painter, points, 1.3, color, scale > 12.0);
        }
    }
}

/// Light that comes in from the edges of the window.
fn edge_glow(painter: &Painter, rect: Rect, color: Color32, share: f32, width: f32) {
    const STEPS: u32 = 16;
    let mut mesh = Mesh::default();
    let near = |far: f32| (1.0 - far / width).max(0.0).powi(2);
    for y in 0..=STEPS {
        for x in 0..=STEPS {
            // More of them near the edges.
            let ease = |i: u32| { let t = i as f32 / STEPS as f32; t * t * (3.0 - 2.0 * t) };
            let p = rect.lerp_inside(vec2(ease(x), ease(y)));
            let side = near((p.x - rect.left()).min(rect.right() - p.x));
            let top = near((p.y - rect.top()).min(rect.bottom() - p.y));
            mesh.colored_vertex(p, light(color, share * (side + top - side * top)));
        }
    }
    for y in 0..STEPS {
        for x in 0..STEPS {
            let i = y * (STEPS + 1) + x;
            mesh.add_triangle(i, i + 1, i + STEPS + 1);
            mesh.add_triangle(i + 1, i + STEPS + 1, i + STEPS + 2);
        }
    }
    painter.add(mesh);
}

/// Something at the edge that points to what is outside of the window.
fn arrow(painter: &Painter, lens: &Lens, pos: Vec3, color: Color32, text: &str, inset: f32) {
    let to = lens.att.into(pos.sub(lens.eye));
    let mut way = vec2(to.x as f32, -to.y as f32);
    if way.length() < 1e-3 {
        way = vec2(0.0, 1.0);
    }
    let way = way.normalized();
    let half = lens.rect.size() / 2.0 - Vec2::splat(inset);
    let far = (half.x / way.x.abs().max(1e-4)).min(half.y / way.y.abs().max(1e-4));
    let tip = lens.rect.center() + way * far;
    let side = way.rot90();
    let shape = vec![tip, tip - way * 13.0 + side * 6.5, tip - way * 9.0, tip - way * 13.0 - side * 6.5];
    painter.add(Shape::closed_line(shape, stroke(1.3, color)));
    label(painter, tip - way * 26.0, Align2::CENTER_CENTER, text, 11.0, color);
}

/// Four corners around something.
fn brackets(painter: &Painter, at: Pos2, half: f32, color: Color32, width: f32) {
    let arm = (half * 0.45).clamp(4.0, 16.0);
    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        let corner = at + vec2(x, y) * half;
        painter.line(vec![corner - vec2(x * arm, 0.0), corner, corner - vec2(0.0, y * arm)], stroke(width, color));
    }
}

/// The crosshair, frames around ships, and messages, on the sky.
pub fn on_glass(painter: &Painter, lens: &Lens, world: &World, hud: &Hud) {
    let sky = lens.rect;
    let center = lens.center;
    let is_small = sky.width() < 600.0;
    let near_sun = world.skim as f32;
    if near_sun > 0.25 {
        shimmer(painter, sky, world.time as f32, (near_sun - 0.25) / 0.75, star_color(hud.system));
    }
    if world.hull_heat > 50.0 {
        let share = ((world.hull_heat - 50.0) / 50.0).min(1.0) as f32;
        edge_glow(painter, sky, Color32::from_rgb(255, 120, 40), share * (0.38 + 0.07 * (world.time * 5.0).sin() as f32), sky.height() * 0.3);
    }
    let hurt = 1.0 - ((world.time - world.hurt_at) / 0.5).clamp(0.0, 1.0) as f32;
    if hurt > 0.0 {
        edge_glow(painter, sky, RED, 0.75 * hurt, sky.height() * 0.22);
    }

    let station_pos = seen_at(world, world.station.pos);
    let stations = lens.project(station_pos).filter(|p| sky.shrink(8.0).contains(p.0));
    let station_far = world.station.pos.sub(lens.eye).norm();
    // Close to the star, that would be a number without a meaning.
    let station = if world.skim > 0.1 { "STATION".to_string() } else { format!("STATION {}", distance_label(station_far)) };
    match stations {
        Some((at, _)) => {
            let size = models::size_on_screen(lens, station_pos, world.station.radius).unwrap_or(0.0);
            // From near it is large enough to be found.
            if size < 0.3 * sky.height() {
                let half = size.max(7.0) + 5.0;
                let diamond = [vec2(0.0, -half), vec2(half, 0.0), vec2(0.0, half), vec2(-half, 0.0)];
                if size < 40.0 {
                    for d in diamond {
                        let (a, b) = (at + d * 0.8 + d.rot90() * 0.2, at + d * 0.8 - d.rot90() * 0.2);
                        painter.line(vec![a, at + d, b], stroke(1.2, GREEN.gamma_multiply(0.8)));
                    }
                }
                label(painter, at + vec2(0.0, half + 3.0), Align2::CENTER_TOP, &station, 11.0, GREEN);
            }
        }
        None => arrow(painter, lens, station_pos, GREEN, &station, 14.0),
    }

    for (i, o) in world.others.iter().enumerate().filter(|(_, o)| !o.is_hidden) {
        let is_target = world.target == Some(i);
        if !is_target && !o.is_hostile {
            continue;
        }
        let color = if is_target && !o.is_hostile { AMBER } else { RED };
        let far = distance_label(o.body.pos.sub(lens.eye).norm());
        let pos = seen_at(world, o.body.pos);
        let Some((at, _)) = lens.project(pos).filter(|p| sky.shrink(4.0).contains(p.0)) else {
            if is_target {
                arrow(painter, lens, o.body.pos, color, &far, 52.0);
            }
            continue;
        };
        let radius = models::model(Shown::Ship(o.craft)).radius;
        let half = (models::size_on_screen(lens, pos, radius).unwrap_or(0.0) * 0.8).clamp(9.0, 0.45 * sky.height());
        if !is_target {
            brackets(painter, at, half, color.gamma_multiply(0.5), 1.0);
            label(painter, at + vec2(0.0, half + 2.0), Align2::CENTER_TOP, &far, 10.0, color.gamma_multiply(0.7));
            continue;
        }
        brackets(painter, at, half, color, 1.6);
        label(painter, at - vec2(0.0, half + 4.0), Align2::CENTER_BOTTOM, &o.name, 12.0, color);
        let bar = Rect::from_center_size(at + vec2(0.0, half + 7.0), vec2((2.0 * half).clamp(34.0, 90.0), 3.0));
        meter(painter, bar, (o.hull / o.max_hull.max(1.0)) as f32, color);
        label(painter, bar.center_bottom() + vec2(0.0, 3.0), Align2::CENTER_TOP, &far, 11.0, color);
    }

    let hit = world.beams.iter().filter(|b| b.is_mine && b.hit).map(|b| world.time - b.at).fold(f64::INFINITY, f64::min);
    crosshair(painter, center, world, 1.0 - (hit / 0.2).min(1.0) as f32);
    if hud.mouse_steers && !hud.is_touch && hud.stick.length() > 0.01 {
        // `input` makes small moves smaller. This is where the mouse really is.
        let push = hud.stick.length().min(1.0);
        let far = (0.06 + 0.94 * push.powf(1.0 / 1.4)) * 0.42 * sky.width().min(sky.height());
        let way = vec2(hud.stick.x, -hud.stick.y) / push;
        let end = center + way * far;
        if far > 34.0 {
            fading_line(painter, center + way * 26.0, end - way * 5.0, 1.2, GREEN.gamma_multiply(0.05), GREEN.gamma_multiply(0.5));
        }
        painter.circle_stroke(end, 5.0, stroke(1.2, GREEN.gamma_multiply(0.8)));
    }

    if !hud.objective.is_empty() {
        label(painter, sky.center_top() + vec2(0.0, 10.0), Align2::CENTER_TOP, hud.objective, 11.0, GREEN.gamma_multiply(0.75));
    }
    if let Some((text, share)) = hud.message {
        let size = if is_small { 13.0 } else { 16.0 };
        let galley = painter.layout(text.to_string(), FontId::monospace(size), AMBER, (sky.width() - 40.0).max(80.0));
        let rect = Align2::CENTER_CENTER.anchor_size(sky.center_top() + vec2(0.0, 0.2 * sky.height()), galley.size());
        painter.rect_filled(rect.expand2(vec2(10.0, 5.0)), 0.0, PANEL.gamma_multiply(0.7 * share));
        painter.galley_with_override_text_color(rect.min, galley, AMBER.gamma_multiply(share));
    }
    warnings(painter, sky, world, station_far);
    star_hint(painter, lens, world, hud);
    if !hud.is_touch {
        hints(painter, sky, world);
    }
}

fn crosshair(painter: &Painter, at: Pos2, world: &World, hit: f32) {
    let color = if world.laser_locked { RED } else { mix(GREEN, Color32::WHITE, hit) };
    for i in 0..4 {
        let way = Vec2::angled(i as f32 * TAU / 4.0);
        painter.line_segment([at + way * 8.0, at + way * 22.0], stroke(4.0, Color32::from_black_alpha(if world.skim > 0.1 { 150 } else { 60 })));
        models::line(painter, [at + way * 9.0, at + way * 21.0], 1.4, color, true);
    }
    painter.circle_filled(at, 1.2, color.gamma_multiply(0.8));
    if hit > 0.0 {
        for i in 0..4 {
            let way = Vec2::angled((i as f32 + 0.5) * TAU / 4.0);
            let from = 8.0 + 4.0 * (1.0 - hit);
            models::line(painter, [at + way * from, at + way * (from + 9.0)], 1.8, AMBER.gamma_multiply(hit), true);
        }
    }
    // The heat of the laser as an arc, where the pilot looks anyway.
    if world.laser_heat > 4.0 {
        let share = (world.laser_heat / 100.0).min(1.0) as f32;
        let arc = (0..=16).map(|i| at + Vec2::angled(TAU * (0.36 - 0.22 * share * i as f32 / 16.0)) * 27.0).collect();
        painter.line(arc, stroke(2.0, mix(AMBER, RED, share * share).gamma_multiply(0.75)));
    }
}

/// Bands of light that waver, like hot air. There is none here, but it feels hot.
fn shimmer(painter: &Painter, sky: Rect, time: f32, share: f32, color: Color32) {
    const ACROSS: u32 = 28;
    for band in 0..4 {
        let i = band as f32;
        let middle = sky.top() + sky.height() * ((i + 0.5) / 4.0 + 0.05 * (time * 0.5 + 2.0 * i).sin());
        let half = 0.1 * sky.height();
        let mut mesh = Mesh::default();
        for x in 0..=ACROSS {
            let t = x as f32 / ACROSS as f32;
            let wave = 0.25 * half * ((t * 11.0 + i * 1.7 + time * 2.3).sin() + (t * 19.0 - time * 3.1 + i).sin());
            for (side, c) in [(-1.0, 0.0), (0.0, 0.09 * share), (1.0, 0.0)] {
                mesh.colored_vertex(pos2(sky.left() + t * sky.width(), middle + wave + side * half), light(color, c));
            }
            if x < ACROSS {
                for row in [0, 1] {
                    let a = 3 * x + row;
                    mesh.add_triangle(a, a + 1, a + 4);
                    mesh.add_triangle(a, a + 4, a + 3);
                }
            }
        }
        painter.add(mesh);
    }
}

fn warnings(painter: &Painter, sky: Rect, world: &World, station_far: f64) {
    let mut at = sky.center_top() + vec2(0.0, 0.3 * sky.height());
    let blinks = (world.time * 2.5).fract() < 0.65;
    let mut say = |text: &str, color: Color32| {
        at.y = label(painter, at, Align2::CENTER_TOP, text, 13.0, color).bottom() + 3.0;
    };
    if world.hull_heat > 70.0 && blinks {
        say(&format!("TOO HOT  {:.0}%", world.hull_heat), RED);
    }
    if world.laser_locked {
        say("LASER TOO HOT", RED);
    }
    if world.is_docking {
        say(&format!("DOCKING  {}", distance_label(station_far)), GREEN);
    }
}

/// How to get to the star, for who looks at it, and back. It is too far away to just fly there.
fn star_hint(painter: &Painter, lens: &Lens, world: &World, hud: &Hud) {
    let sky = lens.rect;
    let key = if hud.is_touch { "STAR" } else { "F" };
    if world.skim > 0.05 {
        let text = if !world.has_scoop {
            format!("No fuel scoop: only heat here. Let go of {key} to return")
        } else if world.fuel >= world.fit.tank {
            format!("The tank is full. Let go of {key} to return")
        } else {
            format!("Hold {key} to fill the tank, let go to return before the hull is too hot")
        };
        label(painter, sky.center_bottom() - vec2(0.0, 14.0), Align2::CENTER_BOTTOM, &text, 11.0, AMBER);
        let star = world.ship.pos.add(world.sun.normalize().scale(1e6));
        if lens.project(star).is_none_or(|p| !sky.contains(p.0)) {
            arrow(painter, lens, star, AMBER, "STAR", 32.0);
        }
        return;
    }
    let has_foes = world.others.iter().any(|o| o.is_hostile && !o.is_hidden);
    if has_foes || world.is_docking {
        return;
    }
    let Some(at) = lens.project_direction(world.sun).filter(|p| p.distance(lens.center) < 0.3 * sky.height()) else { return };
    let text = if world.has_scoop { format!("HOLD {key}: GET FUEL FROM THE STAR") } else { format!("HOLD {key}: FLY TO THE STAR") };
    // On the side of the star where the crosshair is not.
    let (first, second) = if at.y < lens.center.y { (-42.0, -26.0) } else { (26.0, 42.0) };
    label(painter, at + vec2(0.0, first), Align2::CENTER_CENTER, &text, 11.0, AMBER);
    if !world.has_scoop {
        label(painter, at + vec2(0.0, second), Align2::CENTER_CENTER, "Stations sell fuel scoops", 10.0, AMBER.gamma_multiply(0.7));
    }
}

fn hints(painter: &Painter, sky: Rect, world: &World) {
    label(painter, sky.left_top() + vec2(16.0, 10.0), Align2::LEFT_TOP, "Esc  all controls", 11.0, GREEN.gamma_multiply(0.6));
    let share = ((HINTS_S - world.time) / 2.0).clamp(0.0, 1.0) as f32;
    if share <= 0.0 {
        return;
    }
    const KEYS: [(&str, &str); 6] =
        [("Arrows, mouse", "steer"), ("W / S", "throttle"), ("Space, click", "fire"), ("C", "dock"), ("J", "chart, jump"), ("Hold F", "fly to the star")];
    let step = 17.0;
    let start = sky.left_bottom() + vec2(16.0, -10.0 - step * KEYS.len() as f32);
    for (i, (key, what)) in KEYS.into_iter().enumerate() {
        let y = i as f32 * step;
        label(painter, start + vec2(0.0, y), Align2::LEFT_TOP, key, 11.0, AMBER.gamma_multiply(0.85 * share));
        label(painter, start + vec2(100.0, y), Align2::LEFT_TOP, what, 11.0, GREEN.gamma_multiply(0.75 * share));
    }
}

fn meter(painter: &Painter, rect: Rect, share: f32, color: Color32) {
    let share = if share.is_finite() { share.clamp(0.0, 1.0) } else { 0.0 };
    painter.rect_filled(rect, 0.0, color.gamma_multiply(0.14));
    if share > 0.0 {
        painter.rect_filled(Rect::from_min_size(rect.min, vec2(rect.width() * share, rect.height())), 0.0, color.gamma_multiply(0.85));
    }
}

struct Gauge {
    /// The long name, and one for little space.
    names: [&'static str; 2],
    share: f64,
    value: String,
    color: Color32,
    /// A small mark, like for the throttle.
    mark: Option<f64>,
}

/// Bars below each other. All start at the same place, and are as long as there is space.
fn gauges(painter: &Painter, rect: Rect, all: &[Gauge]) {
    let row = (rect.height() / all.len() as f32).min(26.0);
    let is_wide = rect.width() > 190.0;
    let size = if is_wide { 11.0 } else { 10.0 };
    let (name_width, value_width) = if is_wide { (72.0, if rect.width() > 230.0 { 58.0 } else { 0.0 }) } else { (28.0, 0.0) };
    for (i, g) in all.iter().enumerate() {
        let y = rect.top() + (i as f32 + 0.5) * row;
        let name = g.names[!is_wide as usize];
        fitting(painter, pos2(rect.left(), y), Align2::LEFT_CENTER, &[name], size, GREEN.gamma_multiply(0.7), name_width);
        let high = (row * 0.32).clamp(5.0, 8.0);
        let bar = Rect::from_x_y_ranges(rect.left() + name_width..=rect.right() - value_width, y - high / 2.0..=y + high / 2.0);
        meter(painter, bar, g.share as f32, g.color);
        for t in 1..4 {
            painter.vline(bar.left() + bar.width() * t as f32 / 4.0, bar.y_range(), stroke(1.0, PANEL));
        }
        if let Some(mark) = g.mark {
            let x = bar.left() + bar.width() * mark.clamp(0.0, 1.0) as f32;
            painter.vline(x, bar.y_range().expand(3.0), stroke(1.5, AMBER));
        }
        if value_width > 0.0 {
            fitting(painter, pos2(rect.right(), y), Align2::RIGHT_CENTER, &[&g.value], size, g.color, value_width - 4.0);
        }
    }
}

/// The instruments below the sky.
pub fn console(painter: &Painter, rect: Rect, world: &World, hud: &Hud) {
    painter.rect_filled(rect, 0.0, PANEL);
    painter.hline(rect.x_range(), rect.top() + 2.0, stroke(4.0, GREEN.gamma_multiply(0.06)));
    painter.hline(rect.x_range(), rect.top() + 0.5, stroke(1.0, GREEN.gamma_multiply(0.4)));

    // The radar is in the middle, with a column on each side. Large windows have another two outside of these, for the star and
    // the target. Small ones have a line at the bottom for the star instead.
    let pad = if rect.width() < 600.0 { 8.0 } else { 14.0 };
    let has_line = rect.height() < 135.0;
    let mut main = rect.shrink2(vec2(pad, 6.0));
    if has_line {
        main.max.y -= 16.0;
    }
    let radar_width = (main.height() * 2.1).min(0.42 * rect.width());
    let radar = Rect::from_center_size(main.center(), vec2(radar_width, main.height()));
    let side = radar.left() - pad - main.left();
    let has_outer = side > 440.0;
    let inner = if has_outer { side.min(660.0) * 0.52 } else { side };
    let left = Rect::from_min_max(pos2(radar.left() - pad - inner, main.top()), pos2(radar.left() - pad, main.bottom()));
    let right = Rect::from_min_max(pos2(radar.right() + pad, main.top()), pos2(radar.right() + pad + inner, main.bottom()));
    let is_low = has_line || has_outer;
    let bars_height = if is_low { main.height() } else { (main.height() * 0.5).max(66.0) };

    draw_radar(painter, radar, world, star_color(hud.system));

    let level = |share: f64, color: Color32| if share < 0.3 { RED } else { color };
    let (shield, hull) = (world.shield / hud.fit.shield.max(1.0), world.hull / hud.fit.hull.max(1.0));
    let fuel = world.fuel / hud.fit.tank.max(0.1);
    let middle = |r: Rect, num: f32| {
        let high = (num * 26.0).min(bars_height);
        let top = if is_low { r.top() + (bars_height - high) / 2.0 } else { r.top() + 2.0 };
        Rect::from_min_size(pos2(r.left(), top), vec2(r.width(), high))
    };
    gauges(painter, middle(left, 3.0), &[
        Gauge {
            names: ["SPEED", "SPD"], share: world.speed / MAX_SPEED, value: format!("{:.0} m/s", world.speed),
            color: if world.boost > 0.0 { AMBER } else { GREEN }, mark: Some(world.throttle),
        },
        Gauge { names: ["SHIELD", "SHD"], share: shield, value: format!("{:.0}%", 100.0 * shield), color: level(shield, GREEN), mark: None },
        Gauge { names: ["HULL", "HULL"], share: hull, value: format!("{:.0}%", 100.0 * hull), color: level(hull, GREEN), mark: None },
    ]);
    let laser = world.laser_heat / 100.0;
    let heat = world.hull_heat / 100.0;
    let hot = |share: f64, is_bad: bool| if is_bad { RED } else { mix(GREEN, AMBER, share as f32 * 1.6) };
    gauges(painter, middle(right, 3.0), &[
        Gauge { names: ["FUEL", "FUEL"], share: fuel, value: format!("{:.1} pc", world.fuel), color: level(fuel, GREEN), mark: None },
        Gauge { names: ["LASER", "LAS"], share: laser, value: format!("{:.0}%", world.laser_heat), color: hot(laser, world.laser_locked), mark: None },
        Gauge { names: ["HULL HEAT", "HEAT"], share: heat, value: format!("{:.0}%", world.hull_heat), color: hot(heat, heat > 0.7), mark: None },
    ]);

    let target = world.target.and_then(|t| world.others.get(t)).filter(|o| !o.is_hidden);
    if has_line {
        let y = rect.bottom() - 10.0;
        let missiles = missile_marks(painter, pos2(rect.right() - pad, y), world.missiles);
        star_line(painter, pos2(rect.left() + pad, y), missiles - rect.left() - 2.0 * pad, hud.system);
    } else if has_outer {
        let edge = |r: Rect| painter.vline(r.center().x, main.y_range().shrink(8.0), stroke(1.0, GREEN.gamma_multiply(0.18)));
        let outer = side - inner - 2.0 * pad;
        let block = outer.min(330.0);
        let star = Rect::from_min_max(pos2(left.left() - 2.0 * pad - block, main.top()), pos2(left.left() - 2.0 * pad, main.bottom()));
        edge(Rect::from_min_max(star.right_top(), left.left_bottom()));
        star_block(painter, star, hud.system);
        let aim = Rect::from_min_max(pos2(right.right() + 2.0 * pad, main.top()), pos2(right.right() + 2.0 * pad + block, main.bottom()));
        edge(Rect::from_min_max(right.right_top(), aim.left_bottom()));
        target_block(painter, aim, world, target);
    } else {
        let below = |r: Rect| Rect::from_min_max(pos2(r.left(), r.top() + bars_height + 8.0), r.max);
        for r in [below(left), below(right)] {
            painter.hline(r.x_range(), r.top() - 5.0, stroke(1.0, GREEN.gamma_multiply(0.18)));
        }
        star_block(painter, below(left), hud.system);
        target_block(painter, below(right), world, target);
    }
}

/// Small triangles, one for each missile. Returns where they begin.
fn missile_marks(painter: &Painter, right: Pos2, num: u32) -> f32 {
    let mut x = right.x;
    if num > 8 {
        return painter.text(right, Align2::RIGHT_CENTER, format!("▲ {num}"), FontId::monospace(10.0), AMBER).left();
    }
    for _ in 0..num {
        let shape = vec![pos2(x, right.y + 4.0), pos2(x - 3.0, right.y - 5.0), pos2(x - 6.0, right.y + 4.0)];
        painter.add(Shape::convex_polygon(shape, AMBER.gamma_multiply(0.8), Stroke::NONE));
        x -= 9.0;
    }
    x
}

/// Name, kind, and distance of the star: all of this is real.
fn star_texts(system: &System) -> [String; 4] {
    let ly = system.distance_pc() * PC_TO_LY;
    let ly = if system.is_sun() {
        String::new()
    } else if ly < 100.0 {
        format!("{ly:.1}")
    } else {
        format!("{ly:.0}")
    };
    if system.is_sun() {
        return [system.name.clone(), system.kind.label().into(), "The star of the Earth".into(), "Home".into()];
    }
    [system.name.clone(), system.kind.label().into(), format!("{ly} light-years from the Sun"), format!("{ly} ly from Sun")]
}

fn star_line(painter: &Painter, at: Pos2, width: f32, system: &System) {
    let [name, kind, far, short] = star_texts(system);
    glow(painter, at + vec2(4.0, 0.0), 8.0, star_color(system));
    painter.circle_filled(at + vec2(4.0, 0.0), 2.5, mix(star_color(system), Color32::WHITE, 0.3));
    let all = [format!("{name} · {kind} · {far}"), format!("{name} · {kind} · {short}"), format!("{name} · {short}"), name.clone()];
    let all: Vec<&str> = all.iter().map(|t| &t[..]).collect();
    fitting(painter, at + vec2(14.0, 0.0), Align2::LEFT_CENTER, &all, 10.5, CYAN, width - 14.0);
}

fn star_block(painter: &Painter, rect: Rect, system: &System) {
    let [name, kind, far, short] = star_texts(system);
    let is_high = rect.height() > 100.0;
    let (name_size, size) = if is_high { (18.0, 12.0) } else { (13.0, 11.0) };
    let step = size + 6.0;
    let mut y = if is_high { rect.center().y - 32.0 } else { rect.top() + 8.0 };
    let dot = pos2(rect.left() + 7.0, y);
    glow(painter, dot, 14.0, star_color(system).gamma_multiply(0.8));
    painter.circle_filled(dot, 4.0, mix(star_color(system), Color32::WHITE, 0.3));
    let width = rect.width() - 22.0;
    let small = name_size - 4.0;
    if fitting(painter, pos2(rect.left() + 22.0, y), Align2::LEFT_CENTER, &[&name], name_size, CYAN, width).is_none() {
        fitting(painter, pos2(rect.left() + 22.0, y), Align2::LEFT_CENTER, &[&name], small, CYAN, width);
    }
    y += name_size / 2.0 + step * 0.75;
    for texts in [vec![&kind[..]], vec![&far[..], &short]] {
        if y + size / 2.0 <= rect.bottom() + 2.0 {
            fitting(painter, pos2(rect.left() + 22.0, y), Align2::LEFT_CENTER, &texts, size, CYAN.gamma_multiply(0.8), width);
        }
        y += step;
    }
}

fn target_block(painter: &Painter, rect: Rect, world: &World, target: Option<&Other>) {
    let is_high = rect.height() > 100.0;
    let size = if is_high { 12.0 } else { 11.0 };
    let missiles_y = rect.bottom() - 7.0;
    if world.missiles > 0 {
        let end = missile_marks(painter, pos2(rect.right(), missiles_y), world.missiles);
        let space = end - rect.left() - 8.0;
        fitting(painter, pos2(end - 5.0, missiles_y), Align2::RIGHT_CENTER, &["MISSILES"], 10.0, GREEN.gamma_multiply(0.6), space);
    }
    let Some(o) = target else {
        let y = if is_high { rect.center().y } else { rect.top() + 9.0 };
        fitting(painter, pos2(rect.left(), y), Align2::LEFT_CENTER, &["NO TARGET"], size, GREEN.gamma_multiply(0.4), rect.width());
        return;
    };
    let color = color_of(o);
    let to = o.body.pos.sub(world.ship.pos);
    let mut text = rect;
    // The target as it is turned now, seen from here.
    if rect.width() > 200.0 {
        let side = rect.height().min(rect.width() * 0.45).min(rect.height() - if is_high { 14.0 } else { 0.0 });
        let view = Rect::from_min_size(rect.min, vec2(side, side));
        text.min.x = view.right() + 10.0;
        let radius = models::model(Shown::Ship(o.craft)).radius;
        let att = Attitude::towards(to);
        let lens = Lens { eye: Vec3::default(), att, center: view.center(), focal: side as f64 * 1.9, rect: view };
        let flash = 1.0 - ((world.time - o.hit_at) / 0.25).clamp(0.0, 1.0) as f32;
        models::draw(&painter.with_clip_rect(view.intersect(painter.clip_rect())), &lens, &Sight {
            what: Shown::Ship(o.craft), pos: att.forward.scale(4.2 * radius), att: o.body.att, color, flash, sun: world.sun, time: world.time,
        });
    }
    let craft = match o.craft {
        Craft::Dart => "Dart",
        Craft::Lancer => "Lancer",
        Craft::Hulk => "Hulk",
        Craft::Trader => "Trader",
    };
    let mut y = if is_high { rect.top() + 0.18 * rect.height() } else { rect.top() + 8.0 };
    fitting(painter, pos2(text.left(), y), Align2::LEFT_CENTER, &[&o.name], size + 1.0, color, text.width());
    y += size + 5.0;
    let far = distance_label(to.norm());
    let both = format!("{craft} · {far}");
    fitting(painter, pos2(text.left(), y), Align2::LEFT_CENTER, &[&both, &far], size, color.gamma_multiply(0.8), text.width());
    y += size + 3.0;
    let bar = Rect::from_min_size(pos2(text.left(), y - 2.0), vec2(text.width().min(130.0), 5.0));
    if bar.bottom() < missiles_y - 6.0 {
        meter(painter, bar, (o.hull / o.max_hull.max(1.0)) as f32, color);
    }
}

/// Everything around the ship, seen from behind and above. What is higher or lower stands on a stalk.
fn draw_radar(painter: &Painter, rect: Rect, world: &World, sun_color: Color32) {
    const RANGE_M: f64 = 5000.0;
    let center = rect.center();
    let ry = (rect.height() * 0.43).min(rect.width() * 0.22);
    let rx = (ry / 0.42).min(rect.width() / 2.0);
    let ellipse = |share: f32| Shape::ellipse_stroke(center, vec2(rx, ry) * share, stroke(1.0, GREEN.gamma_multiply(0.15 + 0.35 * share * share)));
    painter.add(Shape::ellipse_filled(center, vec2(rx, ry), GREEN.gamma_multiply(0.035)));
    painter.add(Shape::ellipse_stroke(center, vec2(rx, ry), stroke(4.0, GREEN.gamma_multiply(0.07))));
    painter.extend([1.0, 0.7, 0.35].map(ellipse));
    let faint = stroke(1.0, GREEN.gamma_multiply(0.14));
    painter.hline(center.x - rx..=center.x + rx, center.y, faint);
    painter.vline(center.x, center.y - ry..=center.y + ry, faint);
    // What the window shows.
    for s in [-1.0, 1.0] {
        let way = vec2(0.62 * s, -0.78);
        painter.line_segment([center, center + way * vec2(rx, ry)], stroke(1.0, GREEN.gamma_multiply(0.22)));
    }
    let me = [vec2(0.0, -5.0), vec2(4.0, 4.0), vec2(-4.0, 4.0)].map(|d| center + d);
    painter.add(Shape::closed_line(me.to_vec(), stroke(1.0, GREEN)));

    // The place on the ellipse, and above or below it. Near things get more space than far ones.
    let place = |to: Vec3| {
        let p = world.ship.att.into(to);
        let far = p.norm().max(1e-9);
        let share = (far / RANGE_M).min(1.0).sqrt() / far;
        let base = center + vec2((p.x * share) as f32 * rx, -(p.z * share) as f32 * ry);
        (base, base - vec2(0.0, (p.y * share) as f32 * (rect.height() * 0.46)))
    };
    let stalk = |(base, tip): (Pos2, Pos2), color: Color32, size: f32| {
        painter.line_segment([base, tip], stroke(1.0, color.gamma_multiply(0.5)));
        painter.add(Shape::ellipse_filled(base, vec2(2.4, 1.2), color.gamma_multiply(0.5)));
        painter.rect_filled(Rect::from_center_size(tip, Vec2::splat(size)), 0.0, color);
    };
    let sun = place(world.sun.normalize().scale(RANGE_M));
    painter.line_segment([sun.0, sun.1], stroke(1.0, sun_color.gamma_multiply(0.35)));
    glow(painter, sun.1, 9.0, sun_color.gamma_multiply(0.8));
    painter.circle_filled(sun.1, 2.6, mix(sun_color, Color32::WHITE, 0.3));
    let station = place(world.station.pos.sub(world.ship.pos));
    stalk(station, GREEN, 5.0);
    painter.rect_stroke(Rect::from_center_size(station.1, Vec2::splat(9.0)), 0.0, stroke(1.0, GREEN.gamma_multiply(0.7)), StrokeKind::Middle);
    for (i, o) in world.others.iter().enumerate().filter(|(_, o)| !o.is_hidden) {
        let at = place(o.body.pos.sub(world.ship.pos));
        stalk(at, color_of(o), 4.0);
        if world.target == Some(i) {
            painter.circle_stroke(at.1, 6.0, stroke(1.0, color_of(o)));
        }
    }
    for m in &world.flying {
        painter.circle_filled(place(m.body.pos.sub(world.ship.pos)).1, 1.3, Color32::WHITE);
    }
}

pub struct Jump<'a> {
    pub from: &'a System,
    pub to: &'a System,
    /// The phase from 0 to 1: of getting ready, and of the flight.
    pub charge: f32,
    pub flight: f32,
    /// How far the ship is from where it started, in parsecs, and how far it has to go.
    pub done_pc: f64,
    pub total_pc: f64,
    pub calm: bool,
}

/// "4.2 years", or "25 years" when it is more than that.
fn years(ly: f64) -> String {
    if ly < 10.0 { format!("{ly:.1} years") } else { format!("{ly:.0} years") }
}

/// During a jump the camera flies past the real stars. This is what is drawn on top.
pub fn jump(painter: &Painter, rect: Rect, lens: &Lens, jump: &Jump) {
    let ahead = lens.project_direction(jump.to.pos.sub(jump.from.pos)).filter(|p| rect.expand(rect.width()).contains(*p));
    // The ship still turns there at first, and then it is right in the middle.
    let at = ahead.unwrap_or(lens.center);
    let small = rect.width().min(rect.height());
    if jump.flight <= 0.0 {
        charging(painter, rect, at, small, jump);
    } else if !jump.calm {
        streaks(painter, rect, at, jump.flight);
    }
    travel_text(painter, rect, jump);
    let color = star_color(jump.to);
    if jump.calm {
        // Only the edges get a little lighter, and slowly.
        let share = ((jump.flight - 0.85) / 0.15).clamp(0.0, 1.0);
        if share > 0.0 {
            edge_glow(painter, rect, color, 0.18 * share, small * 0.4);
        }
    } else if jump.flight > 0.94 {
        // It is soon over, so that the new place does not appear out of plain white.
        let share = (jump.flight - 0.94) / 0.06;
        let share = (share / 0.6).min((1.0 - share) / 0.4).max(0.0);
        glow(painter, at, rect.width() * (0.3 + 0.9 * share), mix(color, Color32::WHITE, 0.5).gamma_multiply(share));
        painter.rect_filled(rect, 0.0, mix(color, Color32::WHITE, 0.6).gamma_multiply(0.85 * share * share));
    }
}

/// Rings gather around the place where the ship will go.
fn charging(painter: &Painter, rect: Rect, at: Pos2, small: f32, jump: &Jump) {
    let charge = jump.charge;
    let radius = 0.17 * small;
    // A ring that closes while the drive gets ready.
    painter.circle_stroke(at, radius, stroke(1.0, GREEN.gamma_multiply(0.25)));
    let arc: Vec<Pos2> = (0..=64).map(|i| at + Vec2::angled(TAU * (charge * i as f32 / 64.0 - 0.25)) * radius).collect();
    painter.line(arc.clone(), stroke(6.0, AMBER.gamma_multiply(0.15)));
    painter.line(arc, stroke(2.0, AMBER));
    for i in 0..12 {
        let way = Vec2::angled(i as f32 * TAU / 12.0);
        painter.line_segment([at + way * (radius + 5.0), at + way * (radius + 10.0)], stroke(1.0, GREEN.gamma_multiply(0.5)));
    }
    if !jump.calm {
        for i in 0..6 {
            // They come from far away, faster and faster.
            let t = (charge * 1.6 + i as f32 / 6.0).fract();
            let r = radius * (1.0 + 5.0 * (1.0 - t).powi(2));
            painter.circle_stroke(at, r, stroke(1.0 + t, GREEN.gamma_multiply(0.45 * t * charge.sqrt())));
        }
        let mut rng = Rng::of(&[5]);
        for _ in 0..36 {
            let way = Vec2::angled(rng.unit() as f32 * TAU);
            let t = (rng.unit() as f32 + charge * 1.8).fract();
            let r = radius * 1.3 + rect.width() * 0.6 * (1.0 - t).powi(2);
            let long = 10.0 + 0.14 * r;
            fading_line(painter, at + way * (r + long), at + way * r, 1.2, GREEN.gamma_multiply(0.0), GREEN.gamma_multiply(0.5 * charge * t));
        }
    }
    let left = (1.0 - charge as f64) * super::CHARGE_S;
    // Inside of the ring, but below the star that waits in the middle.
    label(painter, at + vec2(0.0, 0.5 * radius), Align2::CENTER_CENTER, &format!("JUMP IN {left:.1} s"), (0.12 * radius).clamp(10.0, 15.0), AMBER);
}

/// Thin lines that rush by, so faint that the real stars stay visible between them.
fn streaks(painter: &Painter, rect: Rect, at: Pos2, flight: f32) {
    let speed = (flight * std::f32::consts::PI).sin().max(0.0);
    let far = rect.size().length();
    let mut rng = Rng::of(&[9]);
    for _ in 0..70 {
        let way = Vec2::angled(rng.unit() as f32 * TAU);
        let (start, rate) = (rng.unit() as f32, rng.between(2.0, 4.5) as f32);
        // Like things at a steady speed: slow far ahead, and fast near by.
        let t = (start + flight * rate).fract();
        let r = 0.05 * far / (1.03 - t);
        let long = r * (0.12 + 0.5 * speed);
        let share = (t * 4.0).min(1.0) * speed * 0.45;
        let color = Color32::from_rgb(200, 225, 255);
        fading_line(painter, at + way * r, at + way * (r + long), 1.1, light(color, 0.0), light(color, share));
    }
}

fn travel_text(painter: &Painter, rect: Rect, jump: &Jump) {
    let total_ly = jump.total_pc * PC_TO_LY;
    let is_small = rect.width() < 600.0;
    let (large, size) = if is_small { (15.0, 11.0) } else { (20.0, 13.0) };
    let width = (rect.width() - 32.0).min(520.0);
    let high = 1.2 * (large + 2.0 * size) + 47.0;
    let panel = Rect::from_center_size(pos2(rect.center().x, rect.bottom() - 18.0 - high / 2.0), vec2(width, high));
    painter.rect_filled(panel, 0.0, PANEL.gamma_multiply(0.72));
    painter.rect_stroke(panel, 0.0, stroke(1.0, GREEN.gamma_multiply(0.4)), StrokeKind::Inside);
    let inner = panel.shrink2(vec2(16.0, 12.0));
    let mut y = inner.top();
    let names = format!("{} → {}", jump.from.name, jump.to.name);
    let to = format!("→ {}", jump.to.name);
    if let Some(r) = fitting(painter, pos2(inner.center().x, y), Align2::CENTER_TOP, &[&names, &to, &jump.to.name], size, CYAN, inner.width()) {
        y = r.bottom() + 5.0;
    }
    let ly = |pc: f64| pc * PC_TO_LY;
    let pc = format!("{:.2} / {:.2} pc", jump.done_pc, jump.total_pc);
    let both = format!("{pc}   {:.1} / {:.1} ly", ly(jump.done_pc), total_ly);
    if let Some(r) = fitting(painter, pos2(inner.center().x, y), Align2::CENTER_TOP, &[&both, &pc], large, CYAN, inner.width()) {
        y = r.bottom() + 6.0;
    }
    let bar = Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), 3.0));
    meter(painter, bar, (jump.done_pc / jump.total_pc.max(1e-9)) as f32, GREEN);
    let light = format!("Light takes {} for this", years(total_ly));
    let how = if jump.flight > 0.0 { format!("{light}.") } else { format!("{light}. You take {:.0} seconds.", super::FLIGHT_S) };
    fitting(painter, pos2(inner.center().x, y + 10.0), Align2::CENTER_TOP, &[&how, &light], size, GREEN.gamma_multiply(0.85), inner.width());
}

/// Pictures of what a painter draws, without a window or a graphics card. For tests that are to be looked at.
#[cfg(test)]
pub(super) mod picture {
    use super::*;
    use egui::epaint::{ImageData, Primitive};

    /// Where the pictures go: `GAME_PICTURES`, or the folder for temporary files.
    fn folder() -> std::path::PathBuf {
        std::env::var_os("GAME_PICTURES").map_or_else(std::env::temp_dir, Into::into)
    }

    /// Draw something of this size in front of some stars, and save it as a PNG.
    pub fn save(name: &str, size: Vec2, draw: impl Fn(&Painter, Rect)) {
        save_ui(name, size, |ui| draw(ui.painter(), ui.max_rect()));
    }

    /// The same for whole screens, which need more than a painter.
    pub fn save_ui(name: &str, size: Vec2, mut draw: impl FnMut(&mut egui::Ui)) {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(Pos2::ZERO, size);
        let mut font: Vec<Color32> = Vec::new();
        let mut font_size = [1, 1];
        let mut last = None;
        // Some things have their size only in the second frame.
        for _ in 0..2 {
            let input = egui::RawInput { screen_rect: Some(rect), ..Default::default() };
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, &mut draw);
            });
            for (_, delta) in &output.textures_delta.set {
                let ImageData::Font(image) = &delta.image else { continue };
                let [x0, y0] = delta.pos.unwrap_or_else(|| {
                    font_size = image.size;
                    font = vec![Color32::TRANSPARENT; image.size[0] * image.size[1]];
                    [0, 0]
                });
                for (i, c) in image.srgba_pixels(None).enumerate() {
                    font[(y0 + i / image.size[0]) * font_size[0] + x0 + i % image.size[0]] = c;
                }
            }
            last = Some(ctx.tessellate(output.shapes, 1.0));
        }
        let (w, h) = (size.x as usize, size.y as usize);
        let mut pixels = vec![[3.0_f32, 4.0, 7.0]; w * h];
        let mut rng = Rng::of(&[3]);
        for _ in 0..w * h / 700 {
            let shine = 255.0 * rng.unit().powi(4) as f32 + 25.0;
            pixels[rng.below(w * h)] = [shine, shine * 0.95, shine * 0.9];
        }
        for clipped in last.unwrap() {
            let Primitive::Mesh(mesh) = clipped.primitive else { continue };
            for t in mesh.indices.chunks_exact(3) {
                triangle(&mut pixels, w, h, clipped.clip_rect, [t[0], t[1], t[2]].map(|i| mesh.vertices[i as usize]), &font, font_size);
            }
        }
        let bytes = pixels.iter().flat_map(|p| p.map(|c| c.round().clamp(0.0, 255.0) as u8)).collect();
        let path = folder().join(format!("{name}.png"));
        image::RgbImage::from_raw(w as u32, h as u32, bytes).unwrap().save(&path).unwrap();
        println!("{}", path.display());
    }

    type Vertex = egui::epaint::Vertex;

    /// Colors are blended like egui does it: premultiplied, and as they are stored.
    fn triangle(pixels: &mut [[f32; 3]], w: usize, h: usize, clip: Rect, [a, b, c]: [Vertex; 3], font: &[Color32], font_size: [usize; 2]) {
        let area = |p: Pos2, q: Pos2, r: Pos2| (q.x - p.x) as f64 * (r.y - p.y) as f64 - (q.y - p.y) as f64 * (r.x - p.x) as f64;
        let all = area(a.pos, b.pos, c.pos);
        if all == 0.0 || !all.is_finite() {
            return;
        }
        let bounds = Rect::from_points(&[a.pos, b.pos, c.pos]).intersect(clip);
        let range = |from: f32, to: f32, most: usize| ((from - 0.5).ceil().max(0.0) as usize)..((to + 0.5).ceil().max(0.0) as usize).min(most);
        for y in range(bounds.min.y, bounds.max.y, h) {
            for x in range(bounds.min.x, bounds.max.x, w) {
                let p = pos2(x as f32 + 0.5, y as f32 + 0.5);
                if !clip.contains(p) {
                    continue;
                }
                // A pixel on an edge belongs to one of the two triangles there, whatever their order.
                let share = [(b, c), (c, a), (a, b)].map(|(q, r)| {
                    let is_turned = (q.pos.x, q.pos.y) > (r.pos.x, r.pos.y);
                    let s = if is_turned { -area(r.pos, q.pos, p) } else { area(q.pos, r.pos, p) } / all;
                    (s, s > 0.0 || (s == 0.0 && is_turned == (all > 0.0)))
                });
                if !share.iter().all(|s| s.1) {
                    continue;
                }
                let s = share.map(|s| s.0 as f32);
                let (u, v) = (s[0] * a.uv.x + s[1] * b.uv.x + s[2] * c.uv.x, s[0] * a.uv.y + s[1] * b.uv.y + s[2] * c.uv.y);
                let place = |t: f32, n: usize| ((t * n as f32) as usize).min(n - 1);
                let texel = font[place(v, font_size[1]) * font_size[0] + place(u, font_size[0])];
                let part = |i: usize| (s[0] * a.color[i] as f32 + s[1] * b.color[i] as f32 + s[2] * c.color[i] as f32) * texel[i] as f32 / 255.0;
                let left = 1.0 - part(3) / 255.0;
                let pixel = &mut pixels[y * w + x];
                *pixel = [0, 1, 2].map(|i| part(i) + pixel[i] * left);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::flight::{Beam, Blast, Body, Missile, Plan, Start, StarEffects};
    use super::super::galaxy::{tests::galaxy, Galaxy};
    use super::*;

    fn world(at: usize, galaxy: &Galaxy) -> World {
        let mut w = World::new(Start {
            fit: Fit { hold: 20, range: 8.0, tank: 20.0, laser_damage: 8.0, shield: 60.0, hull: 80.0 },
            hull: 62.0, fuel: 12.3, missiles: 3, has_scoop: true, launched: false, heading: Vec3::new(1.0, 0.3, 0.1), foes: &[], ambush: false,
            star: StarEffects { scoop: 1.0, heat: 10.0, shield: 1.0, size: 0.0047 * if galaxy.systems[at].is_sun() { 1.0 } else { 2.0 } }, seed: 4,
        });
        let att = w.ship.att;
        w.ship.pos = Vec3::default();
        w.sun = att.out(Vec3::new(-0.45, 0.22, 1.0)).normalize();
        w.station.pos = att.out(Vec3::new(260.0, 80.0, 900.0));
        w.station.att = Attitude::towards(att.out(Vec3::new(-0.1, 0.05, -1.0))).turned(0.0, 0.5, 0.25);
        (w.time, w.speed, w.throttle, w.shield, w.laser_heat, w.missiles) = (5.0, 130.0, 0.7, 41.0, 46.0, 3);
        w.ship.vel = att.forward.scale(130.0);
        w.others.clear();
        let mut add = |craft, name: &str, p: [f64; 3], turn: (f64, f64, f64), is_hostile| w.others.push(Other {
            craft, name: name.into(), is_hostile, hull: 30.0, max_hull: 50.0, is_hidden: false, hit_at: -9.0, plan: Plan::default(),
            body: Body { pos: att.out(Vec3::new(p[0], p[1], p[2])), vel: Vec3::default(), att: att.turned(turn.0, turn.1, turn.2) },
        });
        add(Craft::Lancer, "Red Shift", [-14.0, 6.0, 85.0], (0.4, 0.5, 2.4), true);
        add(Craft::Dart, "Outlier", [-70.0, -28.0, 160.0], (0.2, -0.6, 1.0), true);
        add(Craft::Trader, "Patience", [130.0, -55.0, 330.0], (0.2, 0.1, 1.2), false);
        add(Craft::Hulk, "Occam", [-300.0, -100.0, -900.0], (0.0, 0.0, 0.0), true);
        w.target = Some(0);
        w
    }

    fn hud<'a>(system: &'a System, fit: Fit) -> Hud<'a> {
        Hud { system, fit, message: None, is_touch: false, objective: "", mouse_steers: true, stick: vec2(0.3, 0.25) }
    }

    fn lens(rect: Rect, att: Attitude, eye: Vec3) -> Lens {
        let camera = crate::gaia3d::Camera3D { attitude: Some([att.right, att.up, att.forward]), fov_deg: 60.0, ..Default::default() };
        Lens::new(&camera.build_view(rect), eye)
    }

    fn cockpit(name: &str, size: Vec2, world: &World, hud: &Hud) {
        picture::save(name, size, |painter, window| {
            let mut sky = window;
            sky.max.y -= console_height(window.size());
            let lens = lens(sky, world.ship.att, world.ship.pos);
            let on_sky = painter.with_clip_rect(sky);
            outside(&on_sky, &lens, world, hud.system);
            on_glass(&on_sky, &lens, world, hud);
            let below = Rect::from_min_max(sky.left_bottom(), window.max);
            console(&painter.with_clip_rect(below), below, world, hud);
        });
    }

    #[test]
    #[ignore = "writes pictures to look at"]
    fn draw_the_cockpit() {
        let g = galaxy();
        let vega = g.named("Vega").unwrap();
        let mut w = world(vega, &g);
        let (att, fit) = (w.ship.att, w.fit);
        let mut h = hud(&g.systems[vega], fit);
        h.message = Some(("Vega: first visit, +15 cr", 1.0));
        w.beams.push(Beam { from: w.ship.pos, to: w.others[0].body.pos, at: w.time - 0.03, is_mine: true, hit: true });
        w.beams.push(Beam { from: w.others[1].body.pos, to: w.ship.pos, at: w.time - 0.04, is_mine: false, hit: true });
        w.blasts.push(Blast { pos: att.out(Vec3::new(35.0, 28.0, 130.0)), at: w.time - 0.35, size: 14.0, seed: 8 });
        w.flying.push(Missile { body: Body { pos: att.out(Vec3::new(9.0, -5.0, 40.0)), vel: Vec3::default(), att: att.turned(0.1, 0.0, -0.4) }, target: 1, until: 9.0 });
        cockpit("cockpit-wide", vec2(1440.0, 900.0), &w, &h);
        cockpit("cockpit-middle", vec2(860.0, 560.0), &w, &h);
        h.is_touch = true;
        cockpit("cockpit-phone", vec2(390.0, 800.0), &w, &h);
        cockpit("cockpit-tiny", vec2(360.0, 420.0), &w, &h);

        // Close to a cool star.
        let arcturus = g.named("Arcturus").unwrap();
        let mut w = world(arcturus, &g);
        w.others.clear();
        (w.target, w.skim, w.hull_heat, w.time) = (None, 0.55, 40.0, 20.0);
        let mut h = hud(&g.systems[arcturus], fit);
        (w.skim, w.sun) = (0.0, w.ship.att.out(Vec3::new(0.1, 0.05, 1.0)).normalize());
        cockpit("star-ahead", vec2(1100.0, 700.0), &w, &h);
        w.skim = 0.55;
        cockpit("skim-half", vec2(1100.0, 700.0), &w, &h);
        (w.skim, w.hull_heat, w.hurt_at, w.boost) = (1.0, 84.0, 19.9, 1.0);
        h.mouse_steers = false;
        cockpit("skim-full", vec2(1440.0, 900.0), &w, &h);

        // In front of the slot, and through its walls.
        let mut w = world(0, &g);
        w.others.truncate(3);
        (w.target, w.is_docking, w.time) = (Some(2), true, 30.0);
        let att = w.ship.att;
        w.station.att = Attitude::towards(att.forward.scale(-1.0)).turned(0.1, 0.4, 0.1);
        w.station.pos = att.out(Vec3::new(0.0, 0.0, 380.0));
        let h = hud(&g.systems[0], fit);
        cockpit("station-near", vec2(1100.0, 700.0), &w, &h);
        w.station.att = Attitude::towards(att.forward.scale(-1.0));
        w.station.pos = att.out(Vec3::new(3.0, 2.0, 165.0));
        cockpit("station-slot", vec2(1100.0, 700.0), &w, &h);
    }

    #[test]
    #[ignore = "writes pictures to look at"]
    fn draw_a_jump() {
        let g = galaxy();
        let (from, to) = (&g.systems[0], &g.systems[g.named("Vega").unwrap()]);
        let total_pc = to.pos.sub(from.pos).norm();
        let show = |name: &str, size: Vec2, charge: f32, flight: f32, done: f64, calm: bool| {
            picture::save(name, size, |painter, rect| {
                let turned = if flight > 0.0 { 0.0 } else { 0.12 };
                let lens = lens(rect, Attitude::towards(to.pos).turned(turned, 0.0, turned), Vec3::default());
                jump(painter, rect, &lens, &Jump { from, to, charge, flight, done_pc: done * total_pc, total_pc, calm });
            });
        };
        show("jump-charge", vec2(1440.0, 711.0), 0.7, 0.0, 0.0, false);
        show("jump-charge-calm", vec2(390.0, 690.0), 0.7, 0.0, 0.0, true);
        show("jump-flight", vec2(1440.0, 711.0), 1.0, 0.5, 0.42, false);
        show("jump-end", vec2(860.0, 443.0), 1.0, 0.97, 0.999, false);
    }

    #[test]
    fn test_the_star_grows_while_the_ship_comes_closer() {
        let g = galaxy();
        let mut w = world(0, &g);
        let mut last = 0.0;
        for i in 0..=20 {
            w.skim = i as f64 / 20.0;
            let size = star_size(&w);
            assert!(size > last);
            last = size;
        }
        assert!((last - CLOSEST).abs() < 1e-9);
        w.skim = 0.0;
        assert!((star_size(&w) - w.star.size).abs() < 1e-9);
    }

    /// Wherever things are, nothing may crash or be too much work, like a ship right at the eye.
    #[test]
    fn test_all_directions_and_sizes_work() {
        let g = galaxy();
        let mut w = world(0, &g);
        let ctx = egui::Context::default();
        let mut rng = Rng::of(&[1]);
        for size in [vec2(1440.0, 900.0), vec2(860.0, 560.0), vec2(360.0, 420.0), vec2(120.0, 130.0)] {
            for round in 0..12 {
                w.skim = rng.unit();
                w.sun = rng.direction();
                for o in &mut w.others {
                    o.body.pos = w.ship.pos.add(rng.direction().scale(if round == 0 { 0.0 } else { rng.between(0.0, 300.0) }));
                }
                w.station.pos = w.ship.pos.add(rng.direction().scale(rng.between(0.0, 400.0)));
                let h = hud(&g.systems[0], w.fit);
                let output = ctx.run(egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), ..Default::default() }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let lens = lens(ui.max_rect(), w.ship.att, w.ship.pos);
                        outside(ui.painter(), &lens, &w, h.system);
                        on_glass(ui.painter(), &lens, &w, &h);
                        console(ui.painter(), Rect::from_min_size(Pos2::ZERO, vec2(size.x, console_height(size))), &w, &h);
                    });
                });
                assert!(output.shapes.len() < 2500, "{} shapes", output.shapes.len());
                assert!(output.shapes.iter().all(|s| !s.shape.visual_bounding_rect().any_nan()));
            }
        }
    }
}
