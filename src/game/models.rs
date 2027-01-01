//! Ships and stations as wireframes, with dark faces so that no stars shine through.
//!
//! In models x is to the right, y is up, and z is forward, in meters. A model consists of convex parts that do not overlap. So of
//! each part only the faces that look at the pilot are needed, and the parts can always be drawn from the back to the front.

use super::flight::Craft;
use super::math::{Attitude, Lens};
use crate::wcs::Vec3;
use egui::{pos2, Color32, Painter, Pos2, Shape, Stroke};
use std::sync::OnceLock;

/// Half of the width and height of the slot of a station, and how far in front of its center that is.
pub const SLOT: (f64, f64, f64) = (36.0, 14.0, 125.0);
const SLOT_DEPTH: f64 = 70.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shown {
    Ship(Craft),
    Station,
    Missile,
}

struct Face {
    normal: Vec3,
    /// `normal` times each point of the face.
    offset: f64,
    /// Counterclockwise around the normal.
    corners: Vec<usize>,
}

struct Part {
    points: Vec<Vec3>,
    faces: Vec<Face>,
    /// Two points, and the two faces that meet there.
    edges: Vec<[usize; 4]>,
}

#[derive(Clone, Copy, PartialEq)]
enum Ink {
    Line,
    Window,
    Engine,
}

/// Something on a face, visible from the side of `normal`.
struct Mark {
    part: usize,
    normal: Vec3,
    ink: Ink,
    points: Vec<Vec3>,
}

pub struct Model {
    parts: Vec<Part>,
    marks: Vec<Mark>,
    /// `order[a][b]` is a plane between both, and whether `a` is at the side where the normal points.
    order: Vec<Vec<Option<(Vec3, f64, bool)>>>,
    pub radius: f64,
}

/// The convex hull. That is less work, and leaves less room for mistakes, than to write down all faces.
fn hull(points: Vec<Vec3>) -> Part {
    const EPS: f64 = 1e-6;
    let n = points.len();
    let mut faces: Vec<Face> = Vec::new();
    for i in 0..n {
        for j in i + 1..n {
            for k in j + 1..n {
                let across = points[j].sub(points[i]).cross(points[k].sub(points[i]));
                if across.norm() < EPS {
                    continue;
                }
                let mut normal = across.normalize();
                let side = |normal: Vec3, p: &Vec3| p.sub(points[i]).dot(normal);
                if points.iter().all(|p| side(normal, p) > -EPS) {
                    normal = normal.scale(-1.0);
                } else if !points.iter().all(|p| side(normal, p) < EPS) {
                    continue;
                }
                if faces.iter().any(|f| f.normal.dot(normal) > 1.0 - EPS) {
                    continue;
                }
                let mut corners: Vec<usize> = (0..n).filter(|&p| side(normal, &points[p]).abs() < EPS).collect();
                let middle = corners.iter().fold(Vec3::default(), |s, &c| s.add(points[c])).scale(1.0 / corners.len() as f64);
                let u = points[i].sub(middle).normalize();
                let v = normal.cross(u);
                let angle = |c: usize| points[c].sub(middle).dot(v).atan2(points[c].sub(middle).dot(u));
                corners.sort_by(|&a, &b| angle(a).total_cmp(&angle(b)));
                faces.push(Face { normal, offset: normal.dot(points[i]), corners });
            }
        }
    }
    let mut edges = Vec::new();
    for (f, face) in faces.iter().enumerate() {
        for (i, &a) in face.corners.iter().enumerate() {
            let b = face.corners[(i + 1) % face.corners.len()];
            // The neighbor goes along it the other way.
            let other = faces.iter().position(|o| (0..o.corners.len()).any(|i| o.corners[i] == b && o.corners[(i + 1) % o.corners.len()] == a));
            if let (Some(o), true) = (other, a < b) {
                edges.push([a, b, f, o]);
            }
        }
    }
    Part { points, faces, edges }
}

type P = [f64; 3];

fn v(p: &P) -> Vec3 {
    Vec3::new(p[0], p[1], p[2])
}

/// Both halves of something, from the right one.
fn both(half: &[P]) -> Part {
    let left = half.iter().filter(|p| p[0] != 0.0).map(|p| Vec3::new(-p[0], p[1], p[2]));
    hull(half.iter().map(v).chain(left).collect())
}

/// The same thing at the right and at the left.
fn pair(points: &[P]) -> [Part; 2] {
    [1.0, -1.0].map(|s| hull(points.iter().map(|p| Vec3::new(s * p[0], p[1], p[2])).collect()))
}

fn block(from: P, to: P) -> Part {
    hull((0..8).map(|i| Vec3::new([from, to][i & 1][0], [from, to][i >> 1 & 1][1], [from, to][i >> 2][2])).collect())
}

/// Rings with eight corners around z, with a flat side up. Radius and z.
fn rings(all: &[(f64, f64)]) -> Part {
    let corner = |i: usize| ((i as f64 + 0.5) * std::f64::consts::FRAC_PI_4).sin_cos();
    hull(all.iter().flat_map(|&(r, z)| (0..8).map(move |i| Vec3::new(r * corner(i).1, r * corner(i).0, z))).collect())
}

impl Model {
    fn new(parts: Vec<Part>, marks: Vec<Mark>) -> Self {
        let between = |a: &Part, b: &Part| {
            a.faces.iter().find(|f| b.points.iter().all(|p| p.dot(f.normal) >= f.offset - 1e-6)).map(|f| (f.normal, f.offset))
        };
        let order = parts.iter().map(|a| {
            parts.iter().map(|b| {
                between(a, b).map(|(n, o)| (n, o, false)).or_else(|| between(b, a).map(|(n, o)| (n, o, true)))
            }).collect()
        }).collect();
        let radius = parts.iter().flat_map(|p| &p.points).map(|p| p.norm()).fold(0.0, f64::max);
        Self { parts, marks, order, radius }
    }

    /// Parts from the back to the front.
    fn sorted(&self, eye: Vec3) -> Vec<usize> {
        let hides = |a: usize, b: usize| self.order[a][b].is_some_and(|(n, o, a_is_out)| (eye.dot(n) > o) == a_is_out);
        let mut left: Vec<usize> = (0..self.parts.len()).collect();
        let mut sorted = Vec::with_capacity(left.len());
        while !left.is_empty() {
            let next = left.iter().position(|&a| !left.iter().any(|&b| a != b && hides(a, b))).unwrap_or(0);
            sorted.push(left.remove(next));
        }
        sorted
    }
}

fn mark(part: usize, ink: Ink, normal: P, points: &[P]) -> Mark {
    Mark { part, ink, normal: v(&normal).normalize(), points: points.iter().map(v).collect() }
}

/// An engine that glows at the back of a part.
fn engine(part: usize, x: f64, y: f64, z: f64, w: f64, h: f64) -> Mark {
    let p = |a: f64, b: f64| [x + a * w, y + b * h, z];
    mark(part, Ink::Engine, [0.0, 0.0, -1.0], &[p(-1.0, -0.4), p(-0.6, -1.0), p(0.6, -1.0), p(1.0, -0.4), p(1.0, 0.4), p(0.6, 1.0), p(-0.6, 1.0), p(-1.0, 0.4)])
}

/// A needle with swept wings.
fn dart() -> Model {
    let mut parts = vec![both(&[[0.0, -0.3, 7.5], [0.0, 1.5, -1.5], [1.5, 0.9, -5.5], [1.5, -0.8, -5.5], [1.5, -0.8, -1.5], [1.5, 0.35, -1.5]])];
    parts.extend(pair(&[[1.5, 0.0, 0.0], [1.5, 0.35, -5.0], [1.5, -0.35, -5.0], [6.2, -1.4, -5.6], [6.2, -1.4, -7.4]]));
    let marks = vec![engine(0, 0.0, 0.05, -5.5, 1.0, 0.5)];
    Model::new(parts, marks)
}

/// Two long guns at a flat hull.
fn lancer() -> Model {
    let mut parts = vec![both(&[[0.0, 0.0, 7.0], [0.0, 2.2, -2.0], [1.6, 1.6, -7.0], [3.6, 0.0, -3.0], [3.6, 0.0, -7.0], [1.6, -1.4, -7.0], [0.0, -1.6, -2.0]])];
    // The wings touch the edge of the hull.
    parts.extend(pair(&[[3.6, 0.0, -3.0], [3.6, 0.0, -7.0], [6.0, 0.4, -4.0], [6.0, 0.4, -7.0], [6.0, -0.4, -4.0], [6.0, -0.4, -7.0]]));
    parts.extend(pair(&[
        [6.0, 1.0, -8.5], [7.8, 1.0, -8.5], [6.0, -1.0, -8.5], [7.8, -1.0, -8.5],
        [6.0, 1.0, 1.0], [7.8, 1.0, 1.0], [6.0, -1.0, 1.0], [7.8, -1.0, 1.0], [6.9, 0.0, 11.0],
    ]));
    let marks = vec![engine(0, 0.0, 0.1, -7.0, 1.4, 0.8), engine(3, 6.9, 0.0, -8.5, 0.6, 0.6), engine(4, -6.9, 0.0, -8.5, 0.6, 0.6)];
    Model::new(parts, marks)
}

/// A brick with armor, a bridge at the top, and thick engines.
fn hulk() -> Model {
    let mut parts = vec![
        both(&[
            [4.0, 2.5, 22.0], [4.0, -2.5, 22.0], [9.0, 5.0, 8.0], [11.0, -1.0, 8.0], [7.0, -6.0, 8.0],
            [9.0, 5.0, -14.0], [11.0, -1.0, -14.0], [7.0, -6.0, -14.0],
        ]),
        both(&[[2.5, 5.0, 3.0], [4.0, 5.0, -10.0], [2.0, 9.0, -3.0], [2.5, 9.0, -9.0]]),
    ];
    parts.extend(pair(&[
        [1.5, 3.5, -14.0], [8.0, 3.5, -14.0], [1.5, -4.0, -14.0], [8.0, -4.0, -14.0],
        [2.5, 2.8, -22.0], [7.5, 2.8, -22.0], [2.5, -3.2, -22.0], [7.5, -3.2, -22.0],
    ]));
    let front = v(&[0.0, 6.0, 4.0]);
    let on = |x: f64, t: f64| [x, 5.0 + 4.0 * t, 3.0 - 6.0 * t];
    let marks = vec![
        engine(2, 5.0, -0.2, -22.0, 1.9, 2.0),
        engine(3, -5.0, -0.2, -22.0, 1.9, 2.0),
        mark(1, Ink::Window, [front.x, front.y, front.z], &[on(-1.6, 0.6), on(1.6, 0.6), on(1.5, 0.8), on(-1.5, 0.8), on(-1.6, 0.6)]),
        mark(0, Ink::Line, [0.0, 1.0, 0.0], &[[-9.0, 5.0, -11.5], [9.0, 5.0, -11.5]]),
    ];
    Model::new(parts, marks)
}

/// A cabin, containers in a row, and an engine.
fn trader() -> Model {
    let mut parts = vec![both(&[
        [1.5, -1.0, 20.0], [1.8, 1.2, 18.5], [3.0, 3.0, 12.0], [3.5, -2.5, 12.0], [2.0, -2.5, 18.0],
    ])];
    for z in [2.0, -7.0, -16.0] {
        parts.push(block([-5.0, -3.8, z], [5.0, 3.8, z + 8.0]));
    }
    // The beams that hold them together, one in each gap.
    for (from, to) in [(10.0, 12.0), (1.0, 2.0), (-8.0, -7.0), (-17.0, -16.0)] {
        parts.push(block([-1.6, -1.6, from], [1.6, 1.6, to]));
    }
    parts.push(both(&[[4.0, 2.4, -17.0], [4.0, -2.4, -17.0], [2.8, 1.7, -21.0], [2.8, -1.7, -21.0]]));
    let last = parts.len() - 1;
    let mut marks = vec![engine(last, 1.4, 0.0, -21.0, 1.0, 1.0), engine(last, -1.4, 0.0, -21.0, 1.0, 1.0)];
    for (part, z) in [(1, 6.0), (2, -3.0), (3, -12.0)] {
        for s in [1.0, -1.0] {
            marks.push(mark(part, Ink::Line, [s, 0.0, 0.0], &[[s * 5.0, -3.8, z], [s * 5.0, 3.8, z]]));
            marks.push(mark(part, Ink::Line, [0.0, s, 0.0], &[[-5.0, s * 3.8, z], [5.0, s * 3.8, z]]));
        }
    }
    // The front window: on the sloping face between its corners.
    let on = |x: f64, t: f64| [x, 1.2 + 1.8 * t, 18.5 - 6.5 * t];
    marks.push(mark(0, Ink::Window, [0.0, 6.5, 1.8], &[on(-1.5, 0.1), on(1.5, 0.1), on(1.8, 0.45), on(-1.8, 0.45), on(-1.5, 0.1)]));
    Model::new(parts, marks)
}

/// A drum with eight sides. It is not the same after a quarter turn, so that one can see how it rolls.
fn station() -> Model {
    let mut parts = vec![rings(&[(98.0, SLOT.2), (148.0, 35.0), (148.0, -35.0), (70.0, -130.0)])];
    let flat = 148.0 * (std::f64::consts::PI / 8.0).cos();
    parts.extend(pair(&[
        [flat, 20.0, 60.0], [flat, -20.0, 60.0], [flat, 20.0, -45.0], [flat, -20.0, -45.0],
        [flat + 16.0, 10.0, 25.0], [flat + 16.0, -10.0, 25.0], [flat + 16.0, 10.0, -45.0], [flat + 16.0, -10.0, -45.0],
    ]));
    parts.push(both(&[[5.0, 5.0, -130.0], [5.0, -5.0, -130.0], [0.0, 0.0, -160.0]]));
    let mut marks = vec![];
    // Windows on the sides, but not where the arms are.
    for side in [1, 2, 3, 5, 6, 7] {
        let (s, c) = (side as f64 * std::f64::consts::FRAC_PI_4).sin_cos();
        for (row, z) in [18.0, 2.0, -14.0].into_iter().enumerate() {
            for i in 0..5 {
                // Some are dark.
                if (i * 3 + row * 5 + side) % 7 < 2 {
                    continue;
                }
                let p = |t: f64| [flat * c - t * s, flat * s + t * c, z];
                let t = i as f64 * 20.0 - 45.0;
                marks.push(mark(0, Ink::Window, [c, s, 0.0], &[p(t), p(t + 9.0)]));
            }
        }
    }
    // Arrows that point to the slot, along its longer side.
    for s in [1.0, -1.0] {
        for i in 0..3 {
            let x = SLOT.0 + 12.0 + 11.0 * i as f64;
            marks.push(mark(0, Ink::Line, [0.0, 0.0, 1.0], &[[s * (x + 6.0), 8.0, SLOT.2], [s * x, 0.0, SLOT.2], [s * (x + 6.0), -8.0, SLOT.2]]));
        }
    }
    let ring: Vec<P> = (0..=8).map(|i| {
        let (s, c) = ((i as f64 + 0.5) * std::f64::consts::FRAC_PI_4).sin_cos();
        [88.0 * c, 88.0 * s, SLOT.2]
    }).collect();
    marks.push(mark(0, Ink::Line, [0.0, 0.0, 1.0], &ring));
    Model::new(parts, marks)
}

fn missile() -> Model {
    let parts = vec![both(&[[0.0, 0.0, 2.2], [0.35, 0.35, 1.0], [0.35, -0.35, 1.0], [0.35, 0.35, -2.0], [0.35, -0.35, -2.0]])];
    Model::new(parts, vec![engine(0, 0.0, 0.0, -2.0, 0.3, 0.3)])
}

pub fn model(what: Shown) -> &'static Model {
    static ALL: OnceLock<[Model; 6]> = OnceLock::new();
    let all = ALL.get_or_init(|| [dart(), lancer(), hulk(), trader(), station(), missile()]);
    &all[match what {
        Shown::Ship(Craft::Dart) => 0,
        Shown::Ship(Craft::Lancer) => 1,
        Shown::Ship(Craft::Hulk) => 2,
        Shown::Ship(Craft::Trader) => 3,
        Shown::Station => 4,
        Shown::Missile => 5,
    }]
}

/// One thing to draw.
pub struct Sight {
    pub what: Shown,
    pub pos: Vec3,
    pub att: Attitude,
    pub color: Color32,
    /// From 0 to 1, after a hit.
    pub flash: f32,
    /// Where the light of the star comes from.
    pub sun: Vec3,
    pub time: f64,
}

/// `Stroke::new` alone does not know which kind of number a literal is.
pub fn stroke(width: f32, color: Color32) -> Stroke {
    Stroke::new(width, color)
}

/// Mix two colors: all of `a` at 0.
pub fn mix(a: Color32, b: Color32, share: f32) -> Color32 {
    let share = share.clamp(0.0, 1.0);
    let part = |i: usize| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * share).round() as u8;
    Color32::from_rgba_premultiplied(part(0), part(1), part(2), part(3))
}

/// Light that is added to what is there, strongest in the middle.
pub fn glow(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    if radius < 0.5 || !painter.clip_rect().expand(radius).contains(center) {
        return;
    }
    let mut mesh = egui::Mesh::default();
    let light = |share: f32| {
        let c = color.gamma_multiply(share);
        Color32::from_rgba_premultiplied(c.r(), c.g(), c.b(), 0)
    };
    const AROUND: u32 = 24;
    mesh.colored_vertex(center, light(1.0));
    for (r, share) in [(0.2, 0.55), (0.45, 0.2), (0.7, 0.06), (1.0, 0.0)] {
        for i in 0..AROUND {
            let angle = i as f32 * std::f32::consts::TAU / AROUND as f32;
            mesh.colored_vertex(center + egui::Vec2::angled(angle) * radius * r, light(share));
        }
    }
    for i in 0..AROUND {
        let j = (i + 1) % AROUND;
        mesh.add_triangle(0, 1 + i, 1 + j);
        for ring in 0..3 {
            let (a, b) = (1 + ring * AROUND, 1 + (ring + 1) * AROUND);
            mesh.add_triangle(a + i, b + i, b + j);
            mesh.add_triangle(a + i, b + j, a + j);
        }
    }
    painter.add(mesh);
}

const NEAR: f64 = Lens::NEAR * 1.01;

fn screen(lens: &Lens, c: Vec3) -> Pos2 {
    let k = lens.focal / c.z;
    pos2(lens.center.x + (c.x * k) as f32, lens.center.y - (c.y * k) as f32)
}

/// A flat shape on the screen, cut off where it gets behind the pilot. The corners are seen from the camera.
fn cut(lens: &Lens, corners: &[Vec3]) -> Vec<Pos2> {
    let mut all = Vec::with_capacity(corners.len() + 1);
    for (i, &a) in corners.iter().enumerate() {
        let b = corners[(i + 1) % corners.len()];
        if a.z > NEAR {
            all.push(screen(lens, a));
        }
        if (a.z > NEAR) != (b.z > NEAR) {
            all.push(screen(lens, a.add(b.sub(a).scale((NEAR - a.z) / (b.z - a.z)))));
        }
    }
    all
}

fn cut_line(lens: &Lens, a: Vec3, b: Vec3) -> Option<[Pos2; 2]> {
    match (a.z > NEAR, b.z > NEAR) {
        (true, true) => Some([screen(lens, a), screen(lens, b)]),
        (false, false) => None,
        (a_is_ahead, _) => {
            let at = screen(lens, a.add(b.sub(a).scale((NEAR - a.z) / (b.z - a.z))));
            Some(if a_is_ahead { [screen(lens, a), at] } else { [at, screen(lens, b)] })
        }
    }
}

/// Faces seen from the side are left out, as egui would draw long spikes at their corners.
fn fill_shape(painter: &Painter, corners: Vec<Pos2>, color: Color32) {
    let (mut area, mut around) = (0.0, 0.0);
    for (i, a) in corners.iter().enumerate() {
        let b = corners[(i + 1) % corners.len()];
        area += (a.x - corners[0].x) * (b.y - corners[0].y) - (b.x - corners[0].x) * (a.y - corners[0].y);
        around += a.distance(b);
    }
    if area.abs() > 1.2 * around {
        painter.add(Shape::convex_polygon(corners, color, Stroke::NONE));
    }
}

/// The part of a line that is inside of a convex shape, for what is seen through the slot.
fn inside(shape: &[Pos2], line: [Pos2; 2]) -> Option<[Pos2; 2]> {
    let middle = shape.iter().fold(egui::Vec2::ZERO, |s, p| s + p.to_vec2()) / shape.len().max(1) as f32;
    let (mut from, mut to) = (0.0_f32, 1.0_f32);
    let way = line[1] - line[0];
    for (i, &a) in shape.iter().enumerate() {
        let mut out = (shape[(i + 1) % shape.len()] - a).rot90();
        if out.dot(middle.to_pos2() - a) > 0.0 {
            out = -out;
        }
        let (start, change) = (out.dot(line[0] - a), out.dot(way));
        if change.abs() < 1e-6 {
            if start > 0.0 {
                return None;
            }
        } else if change > 0.0 {
            to = to.min(-start / change);
        } else {
            from = from.max(-start / change);
        }
    }
    (from < to).then(|| [line[0] + way * from, line[0] + way * to])
}

/// A line with a soft glow around it.
pub fn line(painter: &Painter, points: [Pos2; 2], width: f32, color: Color32, glows: bool) {
    if glows {
        painter.line_segment(points, stroke(4.0 * width, color.gamma_multiply(0.15)));
    }
    painter.line_segment(points, stroke(width, color));
}

/// How large something is on the screen, from its middle to its edge, in points. None if it is behind the pilot.
pub fn size_on_screen(lens: &Lens, pos: Vec3, radius: f64) -> Option<f32> {
    let depth = lens.att.into(pos.sub(lens.eye)).z;
    (depth > Lens::NEAR).then(|| (lens.focal * radius / depth) as f32)
}

pub fn draw(painter: &Painter, lens: &Lens, sight: &Sight) {
    let model = model(sight.what);
    let middle = lens.att.into(sight.pos.sub(lens.eye));
    if middle.z < -model.radius {
        return;
    }
    let far = middle.norm();
    let bright = (1.0 - (far - 1500.0) / 9000.0).clamp(0.4, 1.0) as f32;
    let color = mix(sight.color, Color32::WHITE, sight.flash * 0.8).gamma_multiply(bright);
    // Behind the edge of the screen, or only a dot.
    let mut size = f32::INFINITY;
    if middle.z > 2.0 * model.radius {
        let at = screen(lens, middle);
        size = (lens.focal * model.radius / middle.z) as f32;
        if !painter.clip_rect().expand(1.5 * size + 10.0).contains(at) {
            return;
        }
        if size < 2.5 {
            painter.circle_filled(at, 1.3, color);
            return;
        }
    }
    let glows = size > 25.0;
    let width = if size > 60.0 { 1.3 } else { 1.0 };
    let from_model = |p: Vec3| lens.att.into(sight.att.out(p)).add(middle);
    let eye = sight.att.into(lens.eye.sub(sight.pos));
    let sun = sight.att.into(sight.sun);
    for index in model.sorted(eye) {
        let part = &model.parts[index];
        let points: Vec<Vec3> = part.points.iter().map(|&p| from_model(p)).collect();
        let is_seen = |f: usize| eye.dot(part.faces[f].normal) > part.faces[f].offset;
        for (i, face) in part.faces.iter().enumerate().filter(|f| is_seen(f.0)) {
            let corners: Vec<Vec3> = face.corners.iter().map(|&c| points[c]).collect();
            let light = 0.025 + 0.12 * face.normal.dot(sun).max(0.0) as f32 + 0.35 * sight.flash;
            let fill = mix(Color32::from_rgb(4, 6, 9), sight.color, light);
            fill_shape(painter, cut(lens, &corners), fill);
            // The front of a station is not its first face, but the one that looks forward.
            if sight.what == Shown::Station && index == 0 && part.faces[i].normal.z > 0.99 {
                slot(painter, lens, &from_model, color, width, sight.time);
            }
        }
        for &[a, b, f, g] in &part.edges {
            if is_seen(f) || is_seen(g) {
                if let Some(points) = cut_line(lens, points[a], points[b]) {
                    // The outline is what makes a shape easy to see.
                    let is_outline = is_seen(f) != is_seen(g);
                    line(painter, points, width, color.gamma_multiply(if is_outline { 1.0 } else { 0.6 }), glows && is_outline);
                }
            }
        }
        for mark in model.marks.iter().filter(|m| m.part == index && eye.sub(m.points[0]).dot(m.normal) > 0.0) {
            if mark.ink == Ink::Engine {
                let shape = cut(lens, &mark.points.iter().map(|&p| from_model(p)).collect::<Vec<_>>());
                let flicker = 0.9 + 0.1 * (sight.time * 37.0).sin() as f32;
                let hot = Color32::from_rgb(255, 205, 150).gamma_multiply(bright);
                if size > 6.0 {
                    fill_shape(painter, shape.clone(), hot.gamma_multiply(0.85 * flicker));
                }
                if let Some(first) = shape.first() {
                    let at = shape.iter().fold(egui::Vec2::ZERO, |s, p| s + p.to_vec2()) / shape.len() as f32;
                    let r = (*first - at.to_pos2()).length();
                    glow(painter, at.to_pos2(), (3.0 * r).clamp(4.0, 90.0), Color32::from_rgb(255, 150, 70).gamma_multiply(0.5 * flicker * bright));
                }
            } else if size > 14.0 {
                let ink = if mark.ink == Ink::Window { Color32::from_rgb(255, 225, 160).gamma_multiply(0.8 * bright) } else { color.gamma_multiply(0.6) };
                for pair in mark.points.windows(2) {
                    if let Some(points) = cut_line(lens, from_model(pair[0]), from_model(pair[1])) {
                        painter.line_segment(points, stroke(width, ink));
                    }
                }
            }
        }
    }
}

/// The way into a station: a lit tunnel behind an opening.
fn slot(painter: &Painter, lens: &Lens, from_model: &impl Fn(Vec3) -> Vec3, color: Color32, width: f32, time: f64) {
    let ring = |depth: f64| {
        let (w, h, z) = SLOT;
        [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)].map(|(x, y): (f64, f64)| from_model(Vec3::new(x * w, y * h, z - depth)))
    };
    let opening = cut(lens, &ring(0.0));
    if opening.len() < 3 {
        return;
    }
    let lit = Color32::from_rgb(255, 225, 160);
    fill_shape(painter, opening.clone(), mix(Color32::BLACK, lit, 0.1));
    let mut last = ring(0.0);
    for i in 1..=4 {
        let next = ring(SLOT_DEPTH * i as f64 / 4.0);
        let ink = lit.gamma_multiply(0.25 + 0.15 * i as f32);
        let lines = (0..4).flat_map(|c| [(next[c], next[(c + 1) % 4]), (last[c], next[c])]);
        for (a, b) in lines {
            if let Some(line) = cut_line(lens, a, b).and_then(|l| inside(&opening, l)) {
                painter.line_segment(line, stroke(1.0, ink));
            }
        }
        last = next;
    }
    let glows = opening[0].distance(opening[opening.len() / 2]) > 12.0;
    for (i, &a) in opening.iter().enumerate() {
        line(painter, [a, opening[(i + 1) % opening.len()]], width + 0.4, mix(color, Color32::WHITE, 0.35), glows);
    }
    // A light at each end shows from afar how the slot is turned.
    let blink = 0.35 + 0.65 * (time * 3.0).sin().max(0.0) as f32;
    for s in [1.0, -1.0] {
        let at = from_model(Vec3::new(s * (SLOT.0 + 5.0), 0.0, SLOT.2 + 0.5));
        if at.z > NEAR {
            let size = (lens.focal * 14.0 / at.z) as f32;
            glow(painter, screen(lens, at), size.clamp(3.0, 60.0), Color32::from_rgb(255, 200, 90).gamma_multiply(blink));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::cockpit::picture;
    use super::*;

    const ALL: [Shown; 6] = [
        Shown::Ship(Craft::Dart), Shown::Ship(Craft::Lancer), Shown::Ship(Craft::Hulk), Shown::Ship(Craft::Trader), Shown::Station, Shown::Missile,
    ];

    #[test]
    fn test_models_are_closed_and_their_faces_look_outward() {
        for what in ALL {
            let model = model(what);
            for (p, part) in model.parts.iter().enumerate() {
                let (points, edges, faces) = (part.points.len(), part.edges.len(), part.faces.len());
                assert_eq!(points + faces, edges + 2, "{what:?}, part {p} has holes, or points that are no corners");
                assert_eq!(part.faces.iter().map(|f| f.corners.len()).sum::<usize>(), 2 * edges, "{what:?}, part {p}");
                let middle = part.points.iter().fold(Vec3::default(), |s, &p| s.add(p)).scale(1.0 / points as f64);
                for face in &part.faces {
                    assert!(middle.dot(face.normal) < face.offset);
                    let at = |i: usize| part.points[face.corners[i % face.corners.len()]];
                    for i in 0..face.corners.len() {
                        assert!((at(i).dot(face.normal) - face.offset).abs() < 1e-6, "{what:?}, part {p} is not flat");
                        assert!(at(i + 1).sub(at(i)).cross(at(i + 2).sub(at(i + 1))).dot(face.normal) > 0.0, "{what:?}, part {p}");
                    }
                }
                for other in 0..model.parts.len() {
                    assert!(p == other || model.order[p][other].is_some(), "{what:?}: parts {p} and {other} overlap");
                }
            }
            for m in &model.marks {
                let part = &model.parts[m.part];
                for p in &m.points {
                    let is_on = part.faces.iter().any(|f| f.normal.dot(m.normal) > 0.999 && (p.dot(f.normal) - f.offset).abs() < 0.05);
                    assert!(is_on, "{what:?}: something floats at {p:?}");
                }
            }
        }
        let long = |craft| {
            let z = |p: &Vec3| p.z;
            let all = || model(Shown::Ship(craft)).parts.iter().flat_map(|p| &p.points).map(z);
            all().fold(f64::MIN, f64::max) - all().fold(f64::MAX, f64::min)
        };
        assert!([Craft::Dart, Craft::Lancer, Craft::Trader, Craft::Hulk].windows(2).all(|c| long(c[0]) < long(c[1])));
        assert!((model(Shown::Station).radius - 160.0).abs() < 8.0);
    }

    /// Each model from the front, the side, the back, and from inside of its near plane.
    #[test]
    #[ignore = "writes a picture to look at"]
    fn draw_all_models() {
        picture::save("models", egui::vec2(1500.0, 1300.0), |painter, rect| {
            for (row, what) in ALL.into_iter().enumerate() {
                for (column, (pitch, yaw)) in [(0.35, 0.5), (0.25, 1.7), (-0.3, 2.7), (0.9, 3.6), (0.0, 0.0)].into_iter().enumerate() {
                    let cell = egui::vec2(rect.width() / 5.0, rect.height() / 6.0);
                    let rect = egui::Rect::from_min_size(rect.min + egui::vec2(column as f32, row as f32) * cell, cell);
                    let r = model(what).radius;
                    let att = Attitude::towards(Vec3::new(1.0, 0.0, 0.0));
                    let lens = Lens { eye: Vec3::default(), att, center: rect.center(), focal: cell.y as f64 * 1.45, rect };
                    let turned = Attitude::towards(Vec3::new(-1.0, 0.0, 0.0)).turned(pitch, 0.0, yaw);
                    draw(&painter.with_clip_rect(rect), &lens, &Sight {
                        what, pos: att.forward.scale(3.2 * r), att: turned, color: Color32::from_rgb(125, 255, 170), flash: 0.0,
                        sun: Vec3::new(-0.7, -0.5, 0.6).normalize(), time: 0.0,
                    });
                }
            }
        });
    }

    #[test]
    fn test_lines_end_at_the_edge_of_the_slot() {
        let shape = [pos2(0.0, 0.0), pos2(10.0, 0.0), pos2(10.0, 5.0), pos2(0.0, 5.0)];
        assert_eq!(inside(&shape, [pos2(-5.0, 2.0), pos2(5.0, 2.0)]), Some([pos2(0.0, 2.0), pos2(5.0, 2.0)]));
        assert_eq!(inside(&shape, [pos2(-5.0, 7.0), pos2(5.0, 7.0)]), None);
    }
}
