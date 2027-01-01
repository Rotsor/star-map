//! Cuts single pictures out of the photos of a telescope. CDS has merged them into one tile set, so only their outlines say which
//! is where. Each has straight sides on the screen, because the map is a flat projection, as the pictures are.

use egui::epaint::Vertex;
use egui::{Mesh, Pos2, Rect};

type Corners = Vec<Pos2>;

/// Parts of the screen that show nothing, except where a picture that is shown is as well.
#[derive(Default)]
pub struct Cut {
    hidden: Vec<(Rect, Corners)>,
    shown: Vec<(Rect, Corners)>,
}

impl Cut {
    /// From the corners of pictures on the screen, one after the other around each.
    pub fn new(hidden: impl Iterator<Item = Corners>, shown: impl Iterator<Item = Corners>) -> Self {
        let with_rect = |corners: Corners| (Rect::from_points(&corners), corners);
        let hidden: Vec<(Rect, Corners)> = hidden.map(with_rect).collect();
        let shown = shown.map(with_rect).filter(|(rect, _)| hidden.iter().any(|(other, _)| other.intersects(*rect))).collect();
        Self { hidden, shown }
    }

    pub fn is_empty(&self) -> bool {
        self.hidden.is_empty()
    }

    pub fn apply(&self, mesh: Mesh) -> Mesh {
        let bounds = mesh.calc_bounds();
        if !self.hidden.iter().any(|(rect, _)| rect.intersects(bounds)) {
            return mesh;
        }
        let mut cut = Mesh::with_texture(mesh.texture_id);
        for triangle in mesh.indices.chunks_exact(3) {
            let mut left = vec![triangle.iter().map(|i| mesh.vertices[*i as usize]).collect::<Vec<Vertex>>()];
            for (rect, corners) in &self.hidden {
                let mut next = Vec::new();
                for piece in left {
                    if !rect.intersects(bounds_of(&piece)) {
                        next.push(piece);
                        continue;
                    }
                    let mut inside: Vec<Vec<Vertex>> = split(piece, corners, &mut next).into_iter().collect();
                    for (_, corners) in self.shown.iter().filter(|(other, _)| other.intersects(*rect)) {
                        let mut others = Vec::new();
                        for piece in inside {
                            // Nothing else may hide this part.
                            if let Some(kept) = split(piece, corners, &mut others) {
                                add(&mut cut, &kept);
                            }
                        }
                        inside = others;
                    }
                }
                left = next;
            }
            left.iter().for_each(|piece| add(&mut cut, piece));
        }
        cut
    }
}

fn bounds_of(piece: &[Vertex]) -> Rect {
    let mut rect = Rect::NOTHING;
    piece.iter().for_each(|v| rect.extend_with(v.pos));
    rect
}

fn add(mesh: &mut Mesh, piece: &[Vertex]) {
    let first = mesh.vertices.len() as u32;
    mesh.vertices.extend_from_slice(piece);
    for i in 2..piece.len() as u32 {
        mesh.add_triangle(first, first + i - 1, first + i);
    }
}

/// The part of a convex piece that is inside of a convex shape. The other parts go to `outside`.
fn split(mut piece: Vec<Vertex>, corners: &[Pos2], outside: &mut Vec<Vec<Vertex>>) -> Option<Vec<Vertex>> {
    let sides = || corners.iter().zip(corners.iter().cycle().skip(1));
    let area: f32 = sides().map(|(a, b)| a.x * b.y - a.y * b.x).sum();
    for (a, b) in sides() {
        let along = *b - *a;
        let depth = |v: &Vertex| (along.x * (v.pos.y - a.y) - along.y * (v.pos.x - a.x)) * area.signum();
        let (mut inner, mut outer) = (Vec::new(), Vec::new());
        for (p, q) in piece.iter().zip(piece.iter().cycle().skip(1)) {
            let (from, to) = (depth(p), depth(q));
            if from >= 0.0 { inner.push(*p) } else { outer.push(*p) }
            if (from >= 0.0) != (to >= 0.0) {
                let part = from / (from - to);
                let middle = Vertex { pos: p.pos + (q.pos - p.pos) * part, uv: p.uv + (q.uv - p.uv) * part, color: p.color };
                inner.push(middle);
                outer.push(middle);
            }
        }
        if outer.len() > 2 {
            outside.push(outer);
        }
        if inner.len() < 3 {
            return None;
        }
        piece = inner;
    }
    Some(piece)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, Color32, TextureId};

    fn square(x: f32, y: f32, side: f32) -> Corners {
        vec![pos2(x, y), pos2(x + side, y), pos2(x + side, y + side), pos2(x, y + side)]
    }

    fn area(mesh: &Mesh) -> f32 {
        mesh.indices.chunks_exact(3).map(|t| {
            let [a, b, c] = [t[0], t[1], t[2]].map(|i| mesh.vertices[i as usize].pos);
            0.5 * ((b - a).x * (c - a).y - (b - a).y * (c - a).x).abs()
        }).sum()
    }

    /// 100 points wide, with a texture all over it
    fn cell() -> Mesh {
        let mut mesh = Mesh::with_texture(TextureId::User(1));
        mesh.add_rect_with_uv(Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 100.0)), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        mesh
    }

    #[test]
    fn test_hidden_pictures_are_cut_out_but_not_what_others_show() {
        let after = |hidden: Vec<Corners>, shown: Vec<Corners>| {
            let mesh = Cut::new(hidden.into_iter(), shown.into_iter()).apply(cell());
            for v in &mesh.vertices {
                assert!((v.uv.to_vec2() * 100.0 - v.pos.to_vec2()).length() < 1e-3, "{v:?}");
            }
            area(&mesh)
        };
        let is_near = |a: f32, b: f32| assert!((a - b).abs() < 0.5, "{a} {b}");
        is_near(after(vec![], vec![]), 10_000.0);
        is_near(after(vec![square(200.0, 0.0, 50.0)], vec![]), 10_000.0);
        is_near(after(vec![square(20.0, 30.0, 40.0)], vec![]), 8_400.0);
        // In the other direction around, and partly outside of the cell
        is_near(after(vec![square(80.0, 80.0, 40.0).into_iter().rev().collect()], vec![]), 9_600.0);
        // Two that overlap are only missing once.
        is_near(after(vec![square(10.0, 10.0, 40.0), square(30.0, 30.0, 40.0)], vec![]), 7_200.0);
        // One in the middle that is shown stays, also if two others there are hidden.
        let (large, small) = (square(10.0, 10.0, 80.0), square(40.0, 40.0, 20.0));
        is_near(after(vec![large.clone()], vec![small.clone()]), 4_000.0);
        is_near(after(vec![large.clone(), square(30.0, 30.0, 50.0)], vec![small]), 4_000.0);
        is_near(after(vec![large.clone()], vec![large]), 10_000.0);
        is_near(after(vec![square(-10.0, -10.0, 200.0)], vec![]), 0.0);
    }
}
