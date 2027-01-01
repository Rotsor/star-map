//! Draws photos and surveys on the 2D sky, and marks the places that have photos.

use super::cut::Cut;
use super::layers::{Layer, Outline, Photo, PHOTOS, SURVEYS};
use super::{healpix, Sky};
use crate::gaia3d::{Camera3D, MissingDataVizMode, View3D};
use crate::i18n::{t, tf2};
use crate::wcs::{galactic_to_icrs, icrs_to_galactic, TanWcs, Vec3};
use egui::{pos2, vec2, Color32, Mesh, Pos2, Rect, Shape, Stroke, TextureId};
use std::collections::HashSet;

/// Pixels along the side of a cell of a HiPS.
const CELL_PX: f64 = 512.0;
/// The angle that a cell of order 0 has along its side, in radians.
const FACE: f64 = 1.0233;
/// One pixel of a picture covers at most this many of the screen, unless it has no finer ones.
const COARSEST: f64 = 1.25;
/// Smaller photos are not worth a download, in points.
const SMALLEST: f64 = 6.0;
/// Photos with a larger radius on the screen, in points, need no mark, because they can be seen.
const SEEN: f64 = 46.0;
const MOST_MARKS: usize = 12;

/// A cell of a picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Tile {
    pub of: Source,
    /// The number of the level. Each has cells of half the size of the one before.
    pub level: u8,
    /// In nested order for a HiPS, and the row times 2^32 plus the column for an image of our own.
    pub number: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Source {
    Photos(u8),
    Survey(u8),
    /// One of our own images, by its number in the list.
    Packed(u16),
}

impl Source {
    pub fn layer(self) -> Option<&'static Layer> {
        match self {
            Source::Photos(i) => Some(&PHOTOS[i as usize]),
            Source::Survey(i) => Some(&SURVEYS[i as usize]),
            Source::Packed(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Found {
    Ready(TextureId),
    /// It is on its way.
    Loading,
    /// It has to wait: for others, because the last attempt has failed, or because downloads are paused.
    Queued,
    /// The server has no such cell.
    Missing,
}

/// Where the cells come from.
pub trait Tiles {
    /// Ask for a cell that this view needs.
    fn get(&mut self, tile: Tile) -> Found;
    /// The same without a download.
    fn peek(&mut self, tile: Tile) -> Found;
    /// Whether a cell that is there is transparent at some places.
    fn has_gaps(&self, _: Tile) -> bool {
        false
    }
    /// The images in our own storage, by their numbers in the list, with their layers.
    fn packed(&self) -> Vec<(u16, usize, Pyramid)>;
    /// The name of one of them in the archive.
    fn id(&self, _: u16) -> String {
        String::new()
    }
    /// Whether the images of this layer are in our own storage, even if the list is not here yet.
    fn is_packed(&self, layer: usize) -> bool {
        layer == super::layers::ROMAN
    }
}

/// An image in our own storage, cut into squares at several sizes.
#[derive(Debug, Clone, Copy)]
pub struct Pyramid {
    pub wcs: TanWcs,
    /// Where it is by the stars of Gaia, if that is known.
    pub aligned: Option<TanWcs>,
    /// How it is curved compared to that.
    pub bend: Option<Bend>,
    pub width: u32,
    pub height: u32,
    /// Pixels along the side of a cell. Around it, there are `border` more where the image goes on.
    pub cell: u32,
    pub border: u32,
    /// The level at which the image has all of its pixels, and those that there are.
    pub full_level: u8,
    pub levels: (u8, u8),
}

impl Pyramid {
    /// Width and height of the whole image at a level.
    pub fn size(&self, level: u8) -> [u32; 2] {
        let shift = self.full_level.saturating_sub(level) as u32;
        [self.width, self.height].map(|v| v.div_ceil(1 << shift).max(1))
    }

    pub fn cells(&self, level: u8) -> [u32; 2] {
        self.size(level).map(|v| v.div_ceil(self.cell))
    }

    /// The image where its stars are, or where it was published.
    fn placed(self, is_aligned: bool) -> Self {
        match self.aligned.filter(|_| is_aligned) {
            Some(wcs) => Self { wcs, ..self },
            None => Self { bend: None, ..self },
        }
    }

    /// Where a place in the image would be if it was not curved. Both are parts of the width and the height.
    fn straight(&self, [u, v]: [f64; 2]) -> [f64; 2] {
        let Some(bend) = &self.bend else { return [u, v] };
        let (w, h) = (self.width as f64, self.height as f64);
        let half = 0.5 * w.max(h);
        let (x, y) = ((u - 0.5) * w / half, (v - 0.5) * h / half);
        let powers = [1.0, x, y, x * x, x * y, y * y, x * x * x, x * x * y, x * y * y, y * y * y];
        let [dx, dy] = bend.map(|b| b.iter().zip(powers).map(|(b, p)| b * p).sum::<f64>() * half);
        [u + dx / w, v + dy / h]
    }

    /// The direction of a place in the image, in galactic coordinates.
    fn to_sky(&self, u: f64, v: f64) -> Vec3 {
        let [u, v] = self.straight([u, v]);
        icrs_to_galactic(self.wcs.uv_to_vec(u, v))
    }

    /// Its middle, and the radius of a circle around all of it, in radians. This is for all images in every frame, so it only
    /// allows for curves instead of following them.
    fn circle(&self) -> (Vec3, f64) {
        let radius = self.wcs.bounding_radius_rad();
        (icrs_to_galactic(self.wcs.center_vec()), if self.bend.is_some() { 1.1 * radius } else { radius })
    }

    /// Whether this direction, in galactic coordinates, is in the image.
    pub fn contains(&self, direction: Vec3) -> bool {
        let at = self.wcs.vec_to_uv(galactic_to_icrs(direction)).map(|(u, v)| {
            // The curves are slight, so a few steps are enough.
            let mut at = [u, v];
            for _ in 0..if self.bend.is_some() { 6 } else { 0 } {
                let there = self.straight(at);
                at = [at[0] + u - there[0], at[1] + v - there[1]];
            }
            (at[0], at[1])
        });
        at.is_some_and(|(u, v)| (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v))
    }
}

/// What the cells of a picture are on the sky.
#[derive(Clone, Copy)]
enum Grid<'a> {
    Healpix,
    Flat(&'a Pyramid),
}

/// The part of a cell that has a picture, and where that is in its texture: an offset and a scale along both sides.
struct Part {
    filled: [f64; 2],
    offset: [f64; 2],
    scale: [f64; 2],
}

fn column_row(number: u64) -> [u32; 2] {
    [number as u32, (number >> 32) as u32]
}

impl Grid<'_> {
    /// A point in a cell in galactic coordinates. In a HiPS, `x` and `y` are as in [`healpix::point`].
    fn point(&self, tile: Tile, x: f64, y: f64) -> Vec3 {
        match self {
            Grid::Healpix => icrs_to_galactic(healpix::point(tile.level, tile.number, x, y)),
            Grid::Flat(p) => {
                let ([column, row], [width, height]) = (column_row(tile.number), p.size(tile.level));
                let side = p.cell as f64;
                p.to_sky((column as f64 + x) * side / width as f64, (row as f64 + y) * side / height as f64)
            }
        }
    }

    fn part(&self, tile: Tile) -> Part {
        match self {
            Grid::Healpix => Part { filled: [1.0; 2], offset: [0.0; 2], scale: [1.0; 2] },
            Grid::Flat(p) => {
                let (at, size) = (column_row(tile.number), p.size(tile.level));
                let pixels = [0, 1].map(|i| size[i].saturating_sub(at[i] * p.cell).min(p.cell) as f64);
                let before = at.map(|i| if i > 0 { p.border as f64 } else { 0.0 });
                let after = [0, 1].map(|i| if (at[i] + 1) * p.cell < size[i] { p.border as f64 } else { 0.0 });
                let total = [0, 1].map(|i| (before[i] + pixels[i] + after[i]).max(1.0));
                Part {
                    filled: pixels.map(|n| n / p.cell as f64),
                    offset: [0, 1].map(|i| before[i] / total[i]),
                    scale: total.map(|n| p.cell as f64 / n),
                }
            }
        }
    }

    /// The four halves of a cell along both sides, with their places in it.
    fn children(&self, tile: Tile) -> impl Iterator<Item = (Tile, [f64; 2])> {
        let level = tile.level + 1;
        let (is_flat, cells) = match self {
            Grid::Healpix => (false, [u32::MAX; 2]),
            Grid::Flat(p) => (true, p.cells(level)),
        };
        (0..4u64).filter_map(move |i| {
            let half = [i & 1, i >> 1];
            let number = if is_flat {
                let [column, row] = column_row(tile.number).map(|v| 2 * v as u64);
                let (column, row) = (column + half[0], row + half[1]);
                if column >= cells[0] as u64 || row >= cells[1] as u64 {
                    return None;
                }
                row << 32 | column
            } else {
                tile.number << 2 | i
            };
            Some((Tile { level, number, ..tile }, half.map(|h| h as f64 * 0.5)))
        })
    }

    fn parent(&self, tile: Tile) -> Tile {
        let number = match self {
            Grid::Healpix => tile.number >> 2,
            Grid::Flat(_) => {
                let [column, row] = column_row(tile.number).map(|v| v as u64 / 2);
                row << 32 | column
            }
        };
        Tile { level: tile.level - 1, number, ..tile }
    }
}

/// A texture that covers a cell, maybe with more around it.
#[derive(Clone, Copy)]
struct Cover {
    texture: TextureId,
    tile: Tile,
    /// Where the cell is in the one of the texture, and how large.
    corner: [f64; 2],
    size: f64,
}

/// From this level on, a HiPS has every cell that has finer ones inside. The standard only asks for these.
const SURE_PARENTS: u8 = 3;
/// Points between two spinners, at least.
const SPINNERS_APART: f32 = 60.0;

/// How sharp the pictures in the middle of the view are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Detail {
    /// There are none.
    #[default]
    Nothing,
    /// Zooming in shows more.
    More,
    /// No finer ones exist.
    Full,
}

/// What [`pictures`] found.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Seen {
    /// Whether the survey has nothing here, which one could take for a failure, because the Gaia stars stay visible.
    pub is_outside_survey: bool,
    /// Whether the survey covers the whole view, so that no light of the Gaia stars is left.
    pub hides_stars: bool,
    pub middle: Detail,
    /// Layers with a picture in view, whether it is shown or not.
    pub in_view: Vec<usize>,
    /// Single pictures in view, whether they are shown or not, by their places in [`Sky::outlines`].
    pub pictures: Vec<usize>,
    /// Which of our own images are shown, by their numbers.
    pub credits: Vec<u16>,
    /// Places whose pictures are not as sharp yet as they will be.
    pub waiting: Vec<Waiting>,
    /// The cells there, one after the other, for [`MissingDataVizMode::TranslucentCubes`].
    pub cells: Vec<Cell>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Waiting {
    /// On the screen.
    pub at: Pos2,
    /// Whether a download for it is running.
    pub is_loading: bool,
}

/// A cell on the screen that is not there yet.
#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    /// Rows of `CELL_STEPS + 1` points each, or none for those behind the camera.
    points: Vec<Option<Pos2>>,
    is_loading: bool,
}

const CELL_STEPS: usize = 4;

struct Drawing<'a, T> {
    painter: &'a egui::Painter,
    view: &'a View3D,
    tiles: &'a mut T,
    grid: Grid<'a>,
    /// The levels that there are, and the one that this view needs.
    first: u8,
    goal: u8,
    /// The level whose pixels are as fine as those of the screen, even if there is none.
    needed: u8,
    /// Circles that the picture is in, or none if it is everywhere.
    circles: Option<Vec<(Vec3, f64)>>,
    /// What is not shown of it.
    cut: Cut,
    /// Half of the diagonal of the view, in radians.
    reach: f64,
    /// How far away the picture is drawn, in parsecs.
    depth: f64,
    tint: Color32,
    /// Whether what is behind the picture can be seen at some place so far.
    is_open: bool,
    /// Whether the server has no cell for any place so far.
    is_empty: bool,
    middle: Detail,
    seen: &'a mut Seen,
    /// Cells with a place in `seen` already, because several pictures of CDS have the same ones.
    marked: &'a mut HashSet<(u8, u64)>,
}

fn angle(a: Vec3, b: Vec3) -> f64 {
    2.0 * (0.5 * a.sub(b).norm()).min(1.0).asin()
}

/// Half of the diagonal of a view, in radians.
fn reach(view: &View3D) -> f64 {
    ((view.rect.size().length() * 0.5) as f64 / view.focal_px).atan()
}

impl<T: Tiles> Drawing<'_, T> {
    fn is_needed(&self, tile: Tile) -> bool {
        let middle = self.grid.point(tile, 0.5, 0.5);
        let corners = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)];
        let radius = corners.iter().map(|&(x, y)| angle(self.grid.point(tile, x, y), middle)).fold(0.0, f64::max) * 1.05;
        // The sides of the largest cells are far from straight.
        let radius = if matches!(self.grid, Grid::Healpix) && tile.level < 2 { 1.25 * radius } else { radius };
        angle(middle, self.view.forward) < self.reach + radius
            && self.circles.as_ref().is_none_or(|c| c.iter().any(|(center, r)| angle(middle, *center) < r + radius))
    }

    fn visit(&mut self, tile: Tile, mut cover: Option<Cover>) {
        if !self.is_needed(tile) {
            return;
        }
        let whole = |texture| Cover { texture, tile, corner: [0.0; 2], size: 1.0 };
        if tile.level >= self.goal {
            self.finish(tile, cover);
            return;
        }
        if tile.level >= self.first {
            // One that is a bit coarser arrives sooner.
            let is_first = tile.level + 2 == self.goal;
            let found = if is_first { self.tiles.get(tile) } else { self.tiles.peek(tile) };
            // In a HiPS, a cell of these levels is there if any finer one inside of it is.
            let is_parent = matches!(self.grid, Grid::Healpix) && tile.level >= SURE_PARENTS;
            match found {
                Found::Ready(texture) => cover = Some(whole(texture)),
                Found::Missing if is_parent => {
                    self.finish(tile, cover);
                    return;
                }
                // So it is not worth asking for 16 finer ones before that is known.
                Found::Loading | Found::Queued if is_parent && is_first && self.has_gaps(tile) && !self.has_finer(tile) => {
                    self.wait(tile, found);
                    self.paint_cover(tile, cover);
                    return;
                }
                _ => {}
            }
        }
        for (child, half) in self.grid.children(tile) {
            let part = cover.map(|c| Cover { corner: [0, 1].map(|i| c.corner[i] + half[i] * c.size), size: 0.5 * c.size, ..c });
            self.visit(child, part);
        }
    }

    /// Whether the picture can be missing at some places.
    fn has_gaps(&self, tile: Tile) -> bool {
        self.circles.is_some() || tile.of.layer().is_some_and(|l| l.has_gaps())
    }

    /// Whether any of the cells two levels below is there or on its way.
    fn has_finer(&mut self, tile: Tile) -> bool {
        let finer: Vec<Tile> = self.grid.children(tile).flat_map(|(child, _)| self.grid.children(child).map(|(t, _)| t)).collect();
        finer.into_iter().any(|t| matches!(self.tiles.peek(t), Found::Ready(_) | Found::Loading))
    }

    /// Draw a cell as sharp as it can be at the moment. It is not finer than the view needs, and nothing finer is there if it is
    /// coarser.
    fn finish(&mut self, tile: Tile, mut cover: Option<Cover>) {
        // Coarser cells say little: they are so large that they can be there because of something far from this view.
        self.is_empty &= self.tiles.peek(tile) == Found::Missing;
        let mut above = tile;
        let found = loop {
            match self.tiles.get(above) {
                // Some photos end at a coarser level than others.
                Found::Missing if above.level > self.first => above = self.grid.parent(above),
                found => break found,
            }
        };
        match found {
            Found::Ready(texture) => {
                if above == tile {
                    cover = Some(Cover { texture, tile, corner: [0.0; 2], size: 1.0 });
                }
                // Surveys have the same levels everywhere, so a coarser cell only means that there is nothing here. Photos have
                // different ones, but only within their circles.
                let is_here = above == tile || self.circles.as_ref().is_some_and(|c| c.iter().any(|(at, r)| angle(*at, self.view.forward) < *r));
                if is_here && self.is_in_middle(tile) {
                    self.middle = if above.level < self.needed { Detail::Full } else { Detail::More };
                }
            }
            Found::Loading | Found::Queued => self.wait(tile, found),
            Found::Missing => {}
        }
        self.paint_cover(tile, cover);
    }

    /// Remember that something sharper comes here.
    fn wait(&mut self, tile: Tile, found: Found) {
        let is_loading = found == Found::Loading;
        // Nobody knows yet.
        self.is_empty = false;
        if self.is_in_middle(tile) {
            self.middle = Detail::More;
        }
        let places: Vec<Pos2> = self.parts_in_view(tile).map(|part| part.center()).collect();
        for at in places {
            // One is enough for several pictures on each other, and for small cells.
            match self.seen.waiting.iter_mut().find(|other| other.at.distance(at) < SPINNERS_APART) {
                Some(other) => other.is_loading |= is_loading,
                None => self.seen.waiting.push(Waiting { at, is_loading }),
            }
        }
        if matches!(self.grid, Grid::Flat(_)) || self.marked.insert((tile.level, tile.number)) {
            let [x, y] = self.grid.part(tile).filled;
            let steps = || (0..=CELL_STEPS).map(|i| i as f64 / CELL_STEPS as f64);
            let places = steps().flat_map(|i| steps().map(move |j| (j * x, i * y)));
            let points = places.map(|(x, y)| self.view.project(self.grid.point(tile, x, y).scale(self.depth)).map(|(at, _)| at)).collect();
            self.seen.cells.push(Cell { points, is_loading });
        }
    }

    fn paint_cover(&mut self, tile: Tile, cover: Option<Cover>) {
        let is_closed = cover.as_ref().is_some_and(|c| self.tint.is_opaque() && !self.tiles.has_gaps(c.tile));
        self.is_open |= !is_closed && self.parts_in_view(tile).next().is_some();
        if let Some(cover) = cover.filter(|_| self.tint != Color32::TRANSPARENT) {
            self.paint(tile, cover);
        }
    }

    /// The rectangles around the parts of a cell that are in view and have a picture.
    fn parts_in_view(&self, tile: Tile) -> impl Iterator<Item = Rect> {
        let [x, y] = self.grid.part(tile).filled;
        let on_screen = |v: Vec3| self.view.project(v.scale(self.depth)).map(|(at, _)| at);
        let corners: Vec<Pos2> = [(0.0, 0.0), (x, 0.0), (0.0, y), (x, y)].into_iter().filter_map(|(x, y)| on_screen(self.grid.point(tile, x, y))).collect();
        let cell = Rect::from_points(&corners).intersect(self.view.rect);
        let circles: Vec<Rect> = match &self.circles {
            Some(circles) => circles.iter().filter_map(|(center, r)| {
                Some(Rect::from_center_size(on_screen(*center)?, egui::Vec2::splat((2.0 * r.tan() * self.view.focal_px) as f32)))
            }).collect(),
            None => vec![Rect::EVERYTHING],
        };
        circles.into_iter().map(move |c| c.intersect(cell)).filter(|part| part.width() > 4.0 && part.height() > 4.0)
    }

    fn is_in_middle(&self, tile: Tile) -> bool {
        let [x, y] = self.grid.part(tile).filled;
        let corners = [(0.0, 0.0), (x, 0.0), (x, y), (0.0, y)].map(|(x, y)| self.view.project(self.grid.point(tile, x, y).scale(self.depth)));
        let [Some(a), Some(b), Some(c), Some(d)] = corners.map(|c| c.map(|(at, _)| at - self.view.center)) else { return false };
        // The middle is on the same side of all four sides.
        let sides = [(a, b), (b, c), (c, d), (d, a)].map(|(p, q)| p.x * q.y - p.y * q.x);
        sides.iter().all(|s| *s >= 0.0) || sides.iter().all(|s| *s <= 0.0)
    }

    fn paint(&self, tile: Tile, cover: Cover) {
        let is_flat = matches!(self.grid, Grid::Flat(_));
        let steps = if let Grid::Flat(p) = self.grid {
            // The largest cells can be a whole photo.
            if p.bend.is_some() { [8, 6, 4].get((tile.level - self.first) as usize).copied().unwrap_or(2) } else { 2 }
        } else { [12, 8, 6, 4, 4, 3].get(tile.level as usize).copied().unwrap_or(2) };
        let (filled, part) = (self.grid.part(tile).filled, self.grid.part(cover.tile));
        let mut mesh = Mesh::with_texture(cover.texture);
        let mut is_shown = Vec::with_capacity((steps + 1) * (steps + 1));
        for i in 0..=steps {
            for j in 0..=steps {
                let at = [j, i].map(|v| v as f64 / steps as f64);
                let at = [at[0] * filled[0], at[1] * filled[1]];
                let place = self.grid.point(tile, at[0], at[1]).scale(self.depth);
                let on_screen = self.view.project(place).map(|(p, _)| p);
                is_shown.push(on_screen.is_some());
                let uv = [0, 1].map(|k| (part.offset[k] + (cover.corner[k] + at[k] * cover.size) * part.scale[k]) as f32);
                // Pictures of a HiPS are stored with both sides swapped.
                let uv = if is_flat { pos2(uv[0], uv[1]) } else { pos2(uv[1], uv[0]) };
                mesh.vertices.push(egui::epaint::Vertex { pos: on_screen.unwrap_or(Pos2::ZERO), uv, color: self.tint });
            }
        }
        for i in 0..steps {
            for j in 0..steps {
                let a = i * (steps + 1) + j;
                let corners = [a, a + 1, a + steps + 1, a + steps + 2];
                if corners.iter().all(|&c| is_shown[c]) {
                    let [a, b, c, d] = corners.map(|c| c as u32);
                    mesh.indices.extend([a, b, c, b, d, c]);
                }
            }
        }
        let mesh = if self.cut.is_empty() { mesh } else { self.cut.apply(mesh) };
        if !mesh.indices.is_empty() {
            self.painter.add(Shape::mesh(mesh));
        }
    }
}

/// The coarsest level of a HiPS that has all detail of pictures with this many arc seconds per pixel.
fn sharpest_level(pixel: f64) -> u8 {
    (FACE / CELL_PX / (pixel / 3600.0).to_radians() / COARSEST).log2().ceil().max(0.0) as u8
}

/// Whether a picture is in the view. Looks at a few places in both.
fn is_in_view(outline: &Outline, view: &View3D, reach: f64) -> bool {
    if angle(outline.middle, view.forward) > reach + outline.radius() || outline.radius() * view.focal_px < SMALLEST {
        return false;
    }
    let places = || (0..25).map(|i| ((i % 5) as f64 / 2.0 - 1.0, (i / 5) as f64 / 2.0 - 1.0));
    places().any(|(x, y)| view.project(outline.point(x, y).scale(1e4).add(view.eye)).is_some_and(|(at, _)| view.rect.contains(at)))
        || places().any(|(x, y)| {
            let at = view.rect.center() + 0.5 * vec2(x as f32, y as f32) * view.rect.size() - view.center;
            let sideways = view.right.scale(at.x as f64).sub(view.up.scale(at.y as f64));
            outline.contains(view.forward.scale(view.focal_px).add(sideways))
        })
}

/// How much the places in an image have to move to make it straight, along both sides. These are the factors of 1, x, y, x², xy, y²,
/// x³, x²y, xy² and y³, where 0 is the middle, and 1 is half of the longer side.
pub type Bend = [[f64; 10]; 2];

/// Instead of a level, for pictures that say nothing about the detail in the middle.
const NOT_ASKED: u8 = u8::MAX;

/// Whether all of an image that is in the view is below others. Looks at many places.
fn is_hidden(image: &Pyramid, above: &[(u16, Pyramid)], view: &View3D) -> bool {
    const STEPS: usize = 12;
    let (center, radius) = image.circle();
    let near: Vec<&Pyramid> = above.iter().map(|(_, p)| p).filter(|p| {
        let (other, other_radius) = p.circle();
        angle(other, center) < other_radius + radius
    }).collect();
    !near.is_empty() && (0..=STEPS).flat_map(|i| (0..=STEPS).map(move |j| (i, j))).all(|(i, j)| {
        // Not at the edge itself, because there are several pictures of exactly the same place.
        let [u, v] = [i, j].map(|n| 0.01 + 0.98 * n as f64 / STEPS as f64);
        let place = image.to_sky(u, v);
        let on_screen = view.project(place.scale(1e4).add(view.eye)).is_some_and(|(at, _)| view.rect.expand(40.0).contains(at));
        !on_screen || near.iter().any(|p| p.contains(place))
    })
}

/// Draw the chosen survey and the photos in view, or only ask for them while the camera flies there.
pub fn pictures(painter: &egui::Painter, view: &View3D, camera: &Camera3D, sky: &Sky, tiles: &mut impl Tiles) -> Seen {
    let strength = sky.strength();
    if strength <= 0.0 && sky.arriving_at().is_none() {
        return Seen::default();
    }
    let solid = Color32::WHITE.gamma_multiply(strength);
    let (reach, px_per_point) = (reach(view), painter.ctx().pixels_per_point() as f64);
    // During the flight from 3D, they are where the place in the middle is. Afterwards it does not matter.
    let depth = camera.target.norm().max(1.0);
    let pixels = view.focal_px * px_per_point;
    let level = |angle_per_pixel: f64| (angle_per_pixel * pixels / COARSEST).log2().ceil().max(0.0) as u8;
    let mut packed = tiles.packed();
    if !sky.hidden.is_empty() {
        packed.retain(|(number, layer, _)| !sky.hidden.any_of(*layer) || !sky.hidden.has(*layer, &tiles.id(*number)));
    }
    let mut credits = Vec::new();
    let tiles_packed: Vec<bool> = (0..PHOTOS.len()).map(|i| tiles.is_packed(i)).collect();
    let (mut middle, mut seen, mut marked) = (Detail::Nothing, Seen::default(), HashSet::new());
    let mut draw = |grid: Grid, of: Source, (first, last): (u8, u8), goal: u8, in_middle: Option<u8>, circles: Option<Vec<(Vec3, f64)>>, cut: Cut, tint: Color32| {
        let (needed, goal) = (goal, goal.clamp(first, last));
        let mut drawing = Drawing { painter, view, tiles: &mut *tiles, grid, first, goal, needed, circles, cut, reach, depth, tint, is_open: false, is_empty: true, middle: Detail::Nothing, seen: &mut seen, marked: &mut marked };
        let roots: Vec<Tile> = match grid {
            Grid::Healpix => (0..12).map(|number| Tile { of, level: 0, number }).collect(),
            Grid::Flat(p) => {
                let [columns, rows] = p.cells(first).map(u64::from);
                (0..rows).flat_map(|r| (0..columns).map(move |c| Tile { of, level: first, number: r << 32 | c })).collect()
            }
        };
        for root in roots {
            drawing.visit(root, None);
        }
        if in_middle == Some(NOT_ASKED) {
            drawing.middle = Detail::Nothing;
        } else if drawing.middle == Detail::More && in_middle.is_some_and(|sharpest| sharpest < needed) {
            drawing.middle = Detail::Full;
        }
        // More detail in one of several pictures on each other is reason enough to zoom in.
        middle = match (middle, drawing.middle) {
            (Detail::More, _) | (_, Detail::More) => Detail::More,
            (Detail::Full, _) | (_, Detail::Full) => Detail::Full,
            _ => Detail::Nothing,
        };
        (drawing.is_empty, drawing.is_open)
    };
    let (is_outside_survey, is_open) = sky.survey.map_or((false, true), |i| {
        draw(Grid::Healpix, Source::Survey(i as u8), (0, SURVEYS[i].max_order), level(FACE / CELL_PX), None, None, Cut::default(), solid)
    });
    let in_view = |p: &Photo| angle(p.direction, view.forward) < reach + p.radius && p.radius * view.focal_px > SMALLEST;
    let pictures: Vec<usize> = (0..sky.outlines.len()).filter(|i| is_in_view(&sky.outlines[*i], view, reach)).collect();
    let outlines: Vec<&Outline> = pictures.iter().map(|i| &sky.outlines[*i]).collect();
    let has_outlines = |layer: usize| sky.outlines.iter().any(|o| o.layer == layer);
    let has_picture = |layer: usize| match has_outlines(layer) {
        true => outlines.iter().any(|o| o.layer == layer),
        false => sky.photos.iter().any(|p| p.layer == layer && in_view(p)),
    };
    let layers_in_view = sky.stack.iter().map(|s| s.layer).filter(|l| has_picture(*l)).collect();
    for shown in sky.stack.iter().filter(|s| s.is_on && s.opacity > 0.0) {
        let (i, tint) = (shown.layer, solid.gamma_multiply(shown.opacity));
        if let Some(layer) = PHOTOS.get(i).filter(|_| !tiles_packed[i]) {
            let circles: Vec<(Vec3, f64)> = sky.photos.iter().filter(|p| p.layer == i && in_view(p)).map(|p| (p.direction, p.radius)).collect();
            let (here, hidden): (Vec<&Outline>, Vec<&Outline>) = outlines.iter().copied().filter(|o| o.layer == i).partition(|o| sky.is_chosen(o));
            // Nothing is worth a download where all pictures are hidden.
            let is_shown = |(at, r): &(Vec3, f64)| hidden.is_empty() || here.iter().any(|o| angle(o.middle, *at) < r + o.radius());
            let circles: Vec<(Vec3, f64)> = circles.into_iter().filter(is_shown).collect();
            if !circles.is_empty() {
                // CDS enlarges pictures to finer cells, which are not worth a download.
                let finest = |found: &mut dyn Iterator<Item = &&Outline>| found.map(|o| o.pixel).min_by(f64::total_cmp).map(sharpest_level);
                let all = layer.pixel_arcsec().map(sharpest_level);
                let last = all.or_else(|| finest(&mut here.iter())).unwrap_or(layer.max_order).min(layer.max_order);
                let in_middle = all.or_else(|| finest(&mut here.iter().filter(|o| o.contains(view.forward))));
                let is_cut = hidden.iter().any(|o| o.contains(view.forward)) && !here.iter().any(|o| o.contains(view.forward));
                let in_middle = if is_cut { Some(NOT_ASKED) } else { in_middle };
                let on_screen = |o: &&Outline| {
                    // Coarse cells are blurred over the edges by about a pixel.
                    let more = 0.01 + 1.5 / (o.smaller_half() * view.focal_px);
                    o.corners(more).into_iter().map(|c| view.project(c.scale(depth)).map(|(at, _)| at)).collect::<Option<Vec<Pos2>>>()
                };
                let cut = if hidden.is_empty() { Cut::default() } else { Cut::new(hidden.iter().filter_map(on_screen), here.iter().filter_map(on_screen)) };
                draw(Grid::Healpix, Source::Photos(i as u8), (0, last), level(FACE / CELL_PX), in_middle, Some(circles), cut, tint);
            }
            continue;
        }
        // The sharpest are on top. Those that they hide are not worth a download.
        let in_view = packed.iter().filter(|(_, layer, _)| *layer == i).map(|(number, _, p)| {
            (*number, p.placed(sky.is_aligned))
        });
        let in_view: Vec<(u16, Pyramid)> = in_view.filter(|(_, p)| {
            let (center, radius) = p.circle();
            angle(center, view.forward) < reach + radius && radius * view.focal_px > SMALLEST
        }).collect();
        let shown: Vec<&(u16, Pyramid)> = (0..in_view.len()).filter(|k| !is_hidden(&in_view[*k].1, &in_view[k + 1..], view)).map(|k| &in_view[k]).collect();
        let top = shown.iter().rposition(|(_, p)| p.contains(view.forward));
        for (k, (number, pyramid)) in shown.into_iter().enumerate() {
            // The size of its pixels at level 0. Its coordinates can be about an image with more pixels.
            let pixel = (pyramid.wcs.pixel_scale_arcsec() / 3600.0).to_radians() * pyramid.wcs.ref_width / pyramid.width as f64;
            let coarsest = pixel * (1u64 << pyramid.full_level) as f64;
            // Only the topmost in the middle says whether there is more detail.
            let in_middle = (top != Some(k)).then_some(NOT_ASKED);
            draw(Grid::Flat(pyramid), Source::Packed(*number), pyramid.levels, level(coarsest), in_middle, None, Cut::default(), tint);
            credits.push(*number);
        }
    }
    Seen { is_outside_survey, hides_stars: !is_open, middle, in_view: layers_in_view, pictures, credits, ..seen }
}

/// Mark where a sharper picture is missing, by the rules for stars that are not loaded: blue if it is on its way, yellow if not,
/// as shaded cells or as small circles, which turn if they are blue. Where there is no mark, what one sees is all there is at
/// this zoom.
pub fn missing(painter: &egui::Painter, sky: &mut Sky, mode: MissingDataVizMode, opacity: f32, now: f64) {
    if sky.seen.waiting.is_empty() {
        sky.waiting_since = None;
        return;
    }
    if mode == MissingDataVizMode::Off {
        return;
    }
    // Most cells come from the browser's cache at once, which should not flicker.
    let waited = now - *sky.waiting_since.get_or_insert(now);
    let strength = ((waited - 0.25) / 0.25).clamp(0.0, 1.0) as f32 * opacity.clamp(0.1, 2.5);
    let color = |is_loading: bool, alpha: f32| {
        let [r, g, b] = if is_loading { [96, 212, 255] } else { [255, 194, 96] };
        Color32::from_rgba_unmultiplied(r, g, b, (alpha * strength).round().clamp(0.0, 255.0) as u8)
    };
    match mode {
        MissingDataVizMode::TranslucentCubes | MissingDataVizMode::FogOfWar => {
            let has_lines = mode == MissingDataVizMode::TranslucentCubes;
            for cell in &sky.seen.cells {
                let mut mesh = Mesh::default();
                let row = CELL_STEPS + 1;
                for (i, j) in (0..CELL_STEPS).flat_map(|i| (0..CELL_STEPS).map(move |j| (i, j))) {
                    let corners = [i * row + j, i * row + j + 1, (i + 1) * row + j + 1, (i + 1) * row + j];
                    let [Some(a), Some(b), Some(c), Some(d)] = corners.map(|k| cell.points[k]) else { continue };
                    let first = mesh.vertices.len() as u32;
                    for at in [a, b, c, d] {
                        mesh.colored_vertex(at, color(cell.is_loading, 38.0));
                    }
                    mesh.add_triangle(first, first + 1, first + 2);
                    mesh.add_triangle(first, first + 2, first + 3);
                    if has_lines {
                        painter.line_segment([b, d], Stroke::new(0.75_f32, color(cell.is_loading, 60.0)));
                    }
                }
                painter.add(Shape::mesh(mesh));
                let edge = |at: &dyn Fn(usize) -> usize| (0..row).map(|i| cell.points[at(i)]).collect::<Option<Vec<Pos2>>>();
                if has_lines {
                    for line in [edge(&|i| i), edge(&|i| CELL_STEPS * row + i), edge(&|i| i * row), edge(&|i| i * row + CELL_STEPS)].into_iter().flatten() {
                        painter.add(Shape::line(line, Stroke::new(1.0_f32, color(cell.is_loading, 110.0))));
                    }
                }
            }
        }
        _ => {
            for w in &sky.seen.waiting {
                let turned = if w.is_loading { (now * 1.1).fract() * std::f64::consts::TAU } else { -0.5 * std::f64::consts::PI };
                let arc: Vec<Pos2> = (0..=18).map(|i| w.at + 5.5 * egui::Vec2::angled((turned + i as f64 / 18.0 * 4.4) as f32)).collect();
                // Photos can be bright or dark.
                let shadow = Color32::from_black_alpha((110.0 * strength).clamp(0.0, 200.0) as u8);
                painter.add(Shape::line(arc.clone(), Stroke::new(3.0_f32, shadow)));
                painter.add(Shape::line(arc, Stroke::new(1.4_f32, color(w.is_loading, 190.0))));
            }
        }
    }
    if waited < 0.5 || sky.seen.waiting.iter().any(|w| w.is_loading) {
        painter.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    }
}

/// Mark places with photos. In 3D, only those whose distance is known can be shown where they are. The other ones are spots in
/// the sky of the Sun's surroundings.
pub fn marks(painter: &egui::Painter, view: &View3D, sky: &mut Sky, hover: Option<Pos2>) {
    sky.marks.clear();
    if !sky.hints {
        return;
    }
    let (is_2d, at_home) = (sky.active, view.eye.norm() < 1.0);
    let area = view.rect.shrink(14.0);
    let mut found: Vec<(f64, usize, Pos2, f64)> = Vec::new();
    for (i, photo) in sky.photos.iter().enumerate() {
        let (place, size) = match photo.distance {
            _ if photo.is_part => continue,
            _ if at_home => (view.eye.add(photo.direction.scale(1e4)), photo.radius * view.focal_px),
            Some(d) => {
                let place = photo.direction.scale(d);
                let away = place.sub(view.eye).norm().max(1e-3);
                (place, photo.radius * d / away * view.focal_px)
            }
            None => continue,
        };
        // A photo that can be seen needs no mark, and neither does a place that the camera is in.
        let is_seen = is_2d && sky.shows(photo) && (size <= SEEN || !sky.is_covered(photo));
        if size > if is_seen { SEEN } else { 0.5 * view.rect.height() as f64 } || size < 0.4 {
            continue;
        }
        if let Some((at, _)) = view.project(place).filter(|(at, _)| area.contains(*at)) {
            found.push((size.ln() + photo.weight() - photo.radius.ln(), i, at, size));
        }
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut tip = None;
    for (_, i, at, size) in found {
        if sky.marks.len() >= MOST_MARKS {
            break;
        }
        let icon = Rect::from_center_size(at + vec2(-12.0, 10.0), vec2(16.0, 12.0));
        if sky.marks.iter().any(|(_, r)| r.expand(26.0).contains(icon.center())) {
            continue;
        }
        let photo = &sky.photos[i];
        let [r, g, b] = PHOTOS.get(photo.layer).map_or(crate::catalog::COLOR_ROMAN, |l| l.color);
        let is_hovered = hover.is_some_and(|p| icon.expand(5.0).contains(p));
        let color = Color32::from_rgb(r, g, b).gamma_multiply(if is_hovered { 1.0 } else { 0.75 });
        if size > 9.0 {
            painter.circle_stroke(at, size as f32, Stroke::new(1.0_f32, color.gamma_multiply(0.45)));
        }
        // A small framed picture: mountains and a sun.
        painter.rect(icon, 2.0, Color32::from_rgb(8, 12, 22), Stroke::new(1.1_f32, color), egui::StrokeKind::Inside);
        let corner = |x: f32, y: f32| icon.min + vec2(x, y);
        painter.add(Shape::convex_polygon(vec![corner(3.0, 10.0), corner(7.0, 5.0), corner(11.0, 10.0)], color, Stroke::NONE));
        painter.circle_filled(corner(11.5, 4.2), 1.3, color);
        if is_hovered {
            tip = Some((icon, i));
        }
        sky.marks.push((i, icon.expand(5.0)));
    }
    if let Some((icon, i)) = tip {
        let photo = &sky.photos[i];
        let text = match photo.name {
            Some(name) => tf2("{0} photo: {1}", photo.telescope(), t(name)),
            None => tf2("{0} photo: {1}", photo.telescope(), t("click to see it")),
        };
        let galley = painter.layout_no_wrap(text, egui::FontId::proportional(12.0), Color32::from_rgb(230, 238, 250));
        let size = galley.size() + vec2(12.0, 6.0);
        let left = (icon.right() + 6.0).min(view.rect.right() - size.x);
        let pill = Rect::from_min_size(pos2(left, icon.center().y - 0.5 * size.y), size);
        painter.rect_filled(pill, 4.0, Color32::from_rgb(8, 12, 22));
        painter.galley(pill.min + vec2(6.0, 3.0), galley, Color32::WHITE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sky::from_sun;
    use std::collections::HashMap;

    /// Has all cells up to a level, and remembers which were asked for.
    #[derive(Default)]
    struct MadeUp {
        last: u8,
        asked: HashMap<Tile, usize>,
        roman: Vec<(u16, usize, Pyramid)>,
    }

    impl Tiles for MadeUp {
        fn get(&mut self, tile: Tile) -> Found {
            *self.asked.entry(tile).or_default() += 1;
            self.peek(tile)
        }
        fn peek(&mut self, tile: Tile) -> Found {
            if tile.level <= self.last { Found::Ready(TextureId::User(tile.level as u64)) } else { Found::Missing }
        }
        fn packed(&self) -> Vec<(u16, usize, Pyramid)> {
            self.roman.clone()
        }
        fn is_packed(&self, layer: usize) -> bool {
            self.roman.iter().any(|(_, l, _)| *l == layer)
        }
    }

    #[test]
    fn test_it_knows_when_there_is_no_more_detail() {
        let map = Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 900.0));
        let here = Vec3::new(0.3, -0.8, 0.2).normalize();
        let photo = || Photo { layer: 0, direction: here, radius: 0.01, name: None, distance: None, is_part: false };
        // Cells end at level 9, although the layer can have finer ones.
        let middle = |photos: Vec<Photo>, survey, field, direction, last| {
            let mut camera = from_sun(direction, 100.0, field);
            let mut sky = Sky::new(photos);
            sky.open(&mut camera);
            sky.survey = survey;
            let mut seen = Seen::default();
            let _ = egui::Context::default().run(egui::RawInput { screen_rect: Some(map), ..Default::default() }, |ctx| {
                let painter = ctx.layer_painter(egui::LayerId::background());
                let mut tiles = MadeUp { last, ..Default::default() };
                seen = pictures(&painter, &camera.build_view(map), &camera, &sky, &mut tiles);
            });
            seen.middle
        };
        assert_eq!(middle(vec![photo()], None, 1.0, here, 9), Detail::More);
        assert_eq!(middle(vec![photo()], None, 0.01, here, 9), Detail::Full);
        // Next to the photo, whose cells are larger than itself.
        let beside = (here.add(Vec3::new(0.0, 0.0, 0.012))).normalize();
        assert_eq!(middle(vec![photo()], None, 0.3, beside, 9), Detail::Nothing);
        assert_eq!(middle(Vec::new(), None, 1.0, here, 9), Detail::Nothing);
        // A survey where nothing fine is there, and one that is there completely.
        assert_eq!(middle(Vec::new(), Some(0), 0.01, here, 2), Detail::Nothing);
        assert_eq!(middle(Vec::new(), Some(0), 0.01, here, 20), Detail::Full);
        assert_eq!(middle(Vec::new(), Some(0), 20.0, here, 20), Detail::More);
    }

    #[test]
    fn test_spinners_are_where_pictures_are_missing() {
        // Cells to the left of a place have arrived.
        struct Half(View3D, f32);
        impl Tiles for Half {
            fn get(&mut self, tile: Tile) -> Found {
                self.peek(tile)
            }
            fn peek(&mut self, tile: Tile) -> Found {
                let at = self.0.project(Grid::Healpix.point(tile, 0.5, 0.5).scale(100.0)).map(|(at, _)| at.x);
                if at.is_some_and(|x| x < self.1) { Found::Ready(TextureId::User(1)) } else { Found::Loading }
            }
            fn packed(&self) -> Vec<(u16, usize, Pyramid)> {
                Vec::new()
            }
        }
        let map = Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 900.0));
        let here = Vec3::new(0.3, -0.8, 0.2).normalize();
        let waiting = |photos: Vec<Photo>, survey, until| {
            let mut camera = from_sun(here, 100.0, 1.0);
            let mut sky = Sky::new(photos);
            sky.open(&mut camera);
            sky.survey = survey;
            let mut seen = Seen::default();
            let _ = egui::Context::default().run(egui::RawInput { screen_rect: Some(map), ..Default::default() }, |ctx| {
                let (painter, view) = (ctx.layer_painter(egui::LayerId::background()), camera.build_view(map));
                seen = pictures(&painter, &view, &camera, &sky, &mut Half(camera.build_view(map), until));
            });
            assert!(seen.waiting.iter().all(|w| w.is_loading) && !seen.cells.is_empty());
            seen.waiting.iter().map(|w| w.at).collect::<Vec<Pos2>>()
        };
        let places = waiting(Vec::new(), Some(0), 720.0);
        assert!((2..60).contains(&places.len()), "{}", places.len());
        assert!(places.iter().all(|at| map.contains(*at) && at.x > 500.0), "{places:?}");
        // Only where the photo is, and not in the empty rest of its cells.
        let radius = 0.0008;
        let photo = Photo { layer: 0, direction: here, radius, name: None, distance: None, is_part: false };
        let places = waiting(vec![photo], None, f32::MIN);
        let size = (radius * from_sun(here, 100.0, 1.0).build_view(map).focal_px) as f32;
        assert!(!places.is_empty() && places.iter().all(|at| at.distance(map.center()) < 1.5 * size), "{places:?} {size}");
    }

    #[test]
    fn test_curved_images() {
        let wcs = TanWcs { ref_width: 2000.0, ref_height: 1000.0, crpix1: 1000.5, crpix2: 500.5, crval1_deg: 100.0, crval2_deg: 0.0, cd: [-0.01, 0.0, 0.0, 0.01] };
        // Moves the right end by 2% of half of the width to the right, and the left end by 1% down.
        let bend = [[0.0, 0.01, 0.0, 0.0, 0.0, 0.0, 0.01, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 0.005, 0.0, 0.0, -0.005, 0.0, 0.0, 0.0]];
        let image = Pyramid { wcs, aligned: Some(wcs), bend: Some(bend), width: 1000, height: 500, cell: 256, border: 1, full_level: 10, levels: (8, 10) };
        let near = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).abs() < 1e-12 && (a[1] - b[1]).abs() < 1e-12;
        assert!(near(image.straight([0.5, 0.5]), [0.5, 0.5]) && near(image.straight([1.0, 0.5]), [1.01, 0.5]) && near(image.straight([0.0, 0.5]), [-0.01, 0.51]));
        let published = image.placed(false);
        assert!(published.bend.is_none() && near(published.straight([1.0, 0.5]), [1.0, 0.5]));
        // The place of a pixel is in the image exactly if the pixel is.
        for (u, v) in [(0.999, 0.5), (1.001, 0.5), (0.001, 0.999), (0.001, 1.001), (-0.001, 0.2), (0.3, 0.001), (0.3, -0.001)] {
            let is_inside = (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v);
            assert_eq!(image.contains(image.to_sky(u, v)), is_inside, "{u} {v}");
        }
        let (middle, radius) = image.circle();
        assert!([(0.0, 0.0), (1.0, 1.0), (1.0, 0.0), (0.0, 1.0)].iter().all(|&(u, v)| angle(image.to_sky(u, v), middle) < radius));
    }

    #[test]
    fn test_own_images_move_to_their_stars_and_hidden_ones_are_not_loaded() {
        let map = Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 900.0));
        let eso = super::super::layers::number_of("eso").unwrap();
        // A fifth of a degree wide, with the given size in pixels
        let image = |ra: f64, size: u32| {
            let pixel = 0.2 / size as f64;
            let middle = size as f64 / 2.0 + 0.5;
            let wcs = TanWcs { ref_width: size as f64, ref_height: size as f64, crpix1: middle, crpix2: middle, crval1_deg: ra, crval2_deg: 0.0, cd: [-pixel, 0.0, 0.0, pixel] };
            Pyramid { wcs, aligned: None, bend: None, width: size, height: size, cell: 256, border: 1, full_level: 32 - (size - 1).leading_zeros() as u8, levels: (8, 32 - (size - 1).leading_zeros() as u8) }
        };
        let look = |images: Vec<Pyramid>, is_aligned: bool| {
            let mut camera = from_sun(icrs_to_galactic(crate::wcs::radec_deg_to_vec(100.0, 0.0)), 100.0, 0.5);
            let mut sky = Sky::new(Vec::new());
            sky.stack.iter_mut().for_each(|s| s.is_on = s.layer == eso);
            sky.is_aligned = is_aligned;
            sky.open(&mut camera);
            let mut seen = Seen::default();
            let _ = egui::Context::default().run(egui::RawInput { screen_rect: Some(map), ..Default::default() }, |ctx| {
                let mut tiles = MadeUp { last: 20, roman: (0..).zip(images.iter()).map(|(i, p)| (i, eso, *p)).collect(), ..Default::default() };
                seen = pictures(&ctx.layer_painter(egui::LayerId::background()), &camera.build_view(map), &camera, &sky, &mut tiles);
            });
            (seen.credits, seen.middle)
        };
        let (coarse, fine) = (image(100.0, 300), image(100.0, 8000));
        assert_eq!(look(vec![coarse, fine], true), (vec![1], Detail::More));
        // The topmost in the middle counts.
        assert_eq!(look(vec![fine, image(100.05, 200)], true), (vec![0, 1], Detail::Full));
        // Its stars say that it is beside the other, or even out of view.
        let moved = Pyramid { aligned: Some(image(100.15, 300).wcs), ..coarse };
        assert_eq!(look(vec![moved, fine], true).0, [0, 1]);
        assert_eq!(look(vec![moved, fine], false).0, [1]);
        let away = Pyramid { aligned: Some(image(140.0, 300).wcs), ..coarse };
        assert!(look(vec![away], true).0.is_empty() && look(vec![away], false).0 == [0]);
    }

    #[test]
    fn test_single_pictures_can_be_hidden() {
        use crate::sky::layers::{all_photos, number_of, squares};
        let map = Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 900.0));
        let (euclid, photos) = (number_of("euclid").unwrap(), || all_photos(&crate::gaia3d::all_3d_landmarks()));
        let m78 = icrs_to_galactic(crate::wcs::radec_deg_to_vec(86.6837, -0.0009));
        // How much of the screen is covered, and how many cells were asked for
        let look = |sky: &mut Sky, field: f64| {
            let mut camera = from_sun(m78, 100.0, field);
            sky.open(&mut camera);
            sky.stack.iter_mut().for_each(|s| s.is_on = s.layer == euclid);
            let (mut asked, mut seen) = (0, Seen::default());
            let drawn = egui::Context::default().run(egui::RawInput { screen_rect: Some(map), ..Default::default() }, |ctx| {
                let mut tiles = MadeUp { last: 20, ..Default::default() };
                seen = pictures(&ctx.layer_painter(egui::LayerId::background()), &camera.build_view(map), &camera, sky, &mut tiles);
                asked = tiles.asked.len();
            });
            let covers = |at: Pos2| drawn.shapes.iter().any(|s| match &s.shape {
                Shape::Mesh(m) => m.indices.chunks_exact(3).any(|t| {
                    let [a, b, c] = [t[0], t[1], t[2]].map(|i| m.vertices[i as usize].pos - at);
                    let sides = [(a, b), (b, c), (c, a)].map(|(p, q)| p.x * q.y - p.y * q.x);
                    sides.iter().all(|s| *s > 0.0) || sides.iter().all(|s| *s < 0.0)
                }),
                _ => false,
            });
            // A bit beside the middle, which is the corner of four cells.
            (covers(map.center() + vec2(1.3, 2.1)), asked, seen)
        };
        let mut sky = Sky::new(photos());
        sky.outlines = squares(&sky.photos);
        let (is_there, asked, seen) = look(&mut sky, 10.0);
        // The Flame Nebula is 3 degrees away.
        assert!(is_there && asked > 0 && seen.pictures.len() == 2, "{:?}", seen.pictures);
        let id = sky.outlines.iter().find(|o| o.contains(m78)).unwrap().id;
        sky.hidden.set(euclid, id, true);
        let (is_there, _, seen) = look(&mut sky, 10.0);
        // It is still listed, so that it can come back.
        assert!(!is_there && seen.middle == Detail::Nothing, "{is_there} {:?}", seen.middle);
        assert!(seen.pictures.len() == 2 && seen.in_view.contains(&euclid));
        assert_eq!(look(&mut sky, 1.0).1, 0);
        // Whoever clicks on its mark wants to see it.
        let photo = sky.photos.iter().position(|p| p.layer == euclid && p.direction.sub(m78).norm() < 1e-6).unwrap();
        sky.show_photo(&from_sun(m78, 100.0, 1.0), photo, (true, false), 0.0);
        assert!(sky.hidden.is_empty());
    }

    #[test]
    fn test_enlarged_cells_are_not_loaded_and_promise_nothing() {
        let map = Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 900.0));
        let landmarks = crate::gaia3d::all_3d_landmarks();
        let eso = super::super::layers::number_of("eso").unwrap();
        let look = |ra: f64, dec: f64, field: f64| {
            let mut camera = from_sun(icrs_to_galactic(crate::wcs::radec_deg_to_vec(ra, dec)), 100.0, field);
            let mut sky = Sky::new(super::super::layers::all_photos(&landmarks));
            sky.outlines = super::super::layers::all_outlines();
            sky.stack.iter_mut().for_each(|s| s.is_on = s.layer == eso);
            sky.open(&mut camera);
            let (mut seen, mut finest) = (Seen::default(), 0);
            let _ = egui::Context::default().run(egui::RawInput { screen_rect: Some(map), ..Default::default() }, |ctx| {
                let mut tiles = MadeUp { last: 12, ..Default::default() };
                seen = pictures(&ctx.layer_painter(egui::LayerId::background()), &camera.build_view(map), &camera, &sky, &mut tiles);
                finest = tiles.asked.keys().map(|t| t.level).max().unwrap_or(0);
            });
            (seen.middle, finest, seen.in_view)
        };
        // A picture of the Milky Way with 26 arc seconds per pixel, as far as there are no others.
        let (middle, finest, in_view) = look(262.66, -26.48, 0.43);
        assert!(middle == Detail::Full && finest <= 4 && in_view == [eso], "{middle:?} {finest} {in_view:?}");
        assert_eq!(look(262.66, -26.48, 20.0).0, Detail::More);
        // Orion has sharp ones of several telescopes, whether they are shown or not.
        let (middle, finest, in_view) = look(83.82, -5.39, 0.1);
        assert!(middle == Detail::More && finest > 8 && in_view.len() >= 3, "{middle:?} {finest} {in_view:?}");
        // Nothing but the sky of the north
        assert!(look(40.0, 80.0, 1.0).2.is_empty());
    }

    #[test]
    fn test_it_does_not_ask_for_what_cannot_be_there() {
        // Answers after a while, and has only cells around one direction.
        #[derive(Default)]
        struct Server {
            known: HashMap<Tile, bool>,
            asked: Vec<Tile>,
        }
        let here = Vec3::new(0.3, -0.8, 0.2).normalize();
        let has = move |tile: Tile| {
            let corner = Grid::Healpix.point(tile, 0.0, 0.0);
            let middle = Grid::Healpix.point(tile, 0.5, 0.5);
            angle(middle, here) < 1.5 * angle(middle, corner)
        };
        impl Tiles for Server {
            fn get(&mut self, tile: Tile) -> Found {
                if !self.known.contains_key(&tile) && !self.asked.contains(&tile) {
                    self.asked.push(tile);
                }
                self.peek(tile)
            }
            fn peek(&mut self, tile: Tile) -> Found {
                match self.known.get(&tile) {
                    Some(true) => Found::Ready(TextureId::User(1)),
                    Some(false) => Found::Missing,
                    None => Found::Queued,
                }
            }
            fn packed(&self) -> Vec<(u16, usize, Pyramid)> {
                Vec::new()
            }
        }
        let map = Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 900.0));
        let mut camera = from_sun(here, 100.0, 2.0);
        // A large circle, most of which is empty.
        let mut sky = Sky::new(vec![Photo { layer: 0, direction: here, radius: 0.05, name: None, distance: None, is_part: false }]);
        sky.open(&mut camera);
        let (mut server, mut missing) = (Server::default(), 0);
        for round in 0.. {
            assert!(round < 20);
            let mut seen = Seen::default();
            let _ = egui::Context::default().run(egui::RawInput { screen_rect: Some(map), ..Default::default() }, |ctx| {
                seen = pictures(&ctx.layer_painter(egui::LayerId::background()), &camera.build_view(map), &camera, &sky, &mut server);
            });
            assert!(seen.waiting.iter().all(|w| !w.is_loading));
            if server.asked.is_empty() {
                assert!(seen.waiting.is_empty() && seen.cells.is_empty());
                break;
            }
            for tile in std::mem::take(&mut server.asked) {
                missing += !has(tile) as usize;
                server.known.insert(tile, has(tile));
            }
        }
        // The finest ones that are there have arrived.
        let finest = server.known.keys().map(|t| t.level).max().unwrap();
        let found = server.known.iter().filter(|(t, has)| t.level == finest && **has).count();
        assert!(found > 0 && missing < 60, "{found} {missing}");
    }

    #[test]
    fn test_it_notices_where_a_survey_has_nothing() {
        // Has all 12 of the largest cells, but finer ones only in one of them.
        struct Part(Found, bool);
        impl Tiles for Part {
            fn get(&mut self, tile: Tile) -> Found {
                self.peek(tile)
            }
            fn peek(&mut self, tile: Tile) -> Found {
                if tile.number >> (2 * tile.level) == 4 || tile.level == 0 { self.0 } else { Found::Missing }
            }
            fn has_gaps(&self, tile: Tile) -> bool {
                self.1 && tile.level == 0
            }
            fn packed(&self) -> Vec<(u16, usize, Pyramid)> {
                Vec::new()
            }
        }
        let map = Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 900.0));
        let inside = Grid::Healpix.point(Tile { of: Source::Survey(0), level: 0, number: 4 }, 0.5, 0.5);
        let look = |survey, direction, tiles: Found, has_gaps| {
            let mut camera = from_sun(direction, 100.0, 5.0);
            let mut sky = Sky::new(Vec::new());
            sky.open(&mut camera);
            sky.survey = survey;
            let mut seen = Seen::default();
            let _ = egui::Context::default().run(egui::RawInput { screen_rect: Some(map), ..Default::default() }, |ctx| {
                let painter = ctx.layer_painter(egui::LayerId::background());
                seen = pictures(&painter, &camera.build_view(map), &camera, &sky, &mut Part(tiles, has_gaps));
            });
            seen
        };
        let is_outside = |survey, direction, tiles| look(survey, direction, tiles, false).is_outside_survey;
        let ready = Found::Ready(TextureId::User(1));
        assert!(!is_outside(Some(0), inside, ready));
        assert!(is_outside(Some(0), inside.scale(-1.0), ready));
        // Nobody knows yet.
        assert!(!is_outside(Some(0), inside, Found::Queued));
        assert!(!is_outside(None, inside.scale(-1.0), ready));
        // The Gaia stars can be seen at its edge, through holes in the large cells, and until it is there.
        let hides = |survey, direction, tiles, has_gaps| look(survey, direction, tiles, has_gaps).hides_stars;
        let edge = Grid::Healpix.point(Tile { of: Source::Survey(0), level: 0, number: 4 }, 0.5, 0.0);
        assert!(hides(Some(0), inside, ready, true) && hides(Some(0), edge, ready, false));
        assert!(!hides(Some(0), edge, ready, true) && !hides(Some(0), inside.scale(-1.0), ready, true));
        assert!(!hides(Some(0), inside, Found::Queued, false) && !hides(None, inside, ready, false));
    }

    fn draw(camera: &Camera3D, sky: &Sky, tiles: &mut MadeUp) -> Vec<std::sync::Arc<Mesh>> {
        let ctx = egui::Context::default();
        let map = Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 900.0));
        let output = ctx.run(egui::RawInput { screen_rect: Some(map), ..Default::default() }, |ctx| {
            pictures(&ctx.layer_painter(egui::LayerId::background()), &camera.build_view(map), camera, sky, tiles);
        });
        output.shapes.into_iter().filter_map(|s| if let Shape::Mesh(m) = s.shape { Some(m) } else { None }).collect()
    }

    fn is_covered(meshes: &[std::sync::Arc<Mesh>], p: Pos2) -> bool {
        meshes.iter().any(|m| m.indices.chunks(3).any(|t| {
            let [a, b, c] = [0, 1, 2].map(|i| m.vertices[t[i] as usize].pos);
            let side = |a: Pos2, b: Pos2| (b - a).x as f64 * (p - a).y as f64 - (b - a).y as f64 * (p - a).x as f64;
            let sides = [side(a, b), side(b, c), side(c, a)];
            sides.iter().all(|s| *s >= -1e-3) || sides.iter().all(|s| *s <= 1e-3)
        }))
    }

    #[test]
    fn test_a_survey_covers_the_view_with_few_cells() {
        let mut sky = Sky::new(Vec::new());
        (sky.active, sky.survey) = (true, Some(0));
        for (direction, field) in [(Vec3::new(1.0, 0.0, 0.0), 110.0), (Vec3::new(0.1, 0.1, 1.0), 50.0), (Vec3::new(-0.4, 0.7, 0.2), 3.0), (Vec3::new(0.2, -0.7, -0.6), 0.02)] {
            let camera = from_sun(direction, 100.0, field);
            let mut tiles = MadeUp { last: 14, ..Default::default() };
            let meshes = draw(&camera, &sky, &mut tiles);
            assert!((1..130).contains(&tiles.asked.len()), "{} cells at {field}", tiles.asked.len());
            for i in 0..=12 {
                for j in 0..=8 {
                    let p = pos2(i as f32 * 119.9 + 0.5, j as f32 * 112.4 + 0.5);
                    assert!(is_covered(&meshes, p), "a hole at {p:?} with a field of {field}");
                }
            }
        }
    }

    #[test]
    fn test_coarser_cells_fill_in_where_finer_ones_are_missing() {
        let mut sky = Sky::new(Vec::new());
        (sky.active, sky.survey) = (true, Some(0));
        let camera = from_sun(Vec3::new(0.3, 0.5, 0.1), 100.0, 0.5);
        let mut tiles = MadeUp { last: 6, ..Default::default() };
        let meshes = draw(&camera, &sky, &mut tiles);
        assert!(!meshes.is_empty() && meshes.iter().all(|m| m.texture_id == TextureId::User(6)));
        assert!(meshes.iter().flat_map(|m| &m.vertices).all(|v| (0.0..=1.0).contains(&v.uv.x) && (0.0..=1.0).contains(&v.uv.y)));
        assert!(is_covered(&meshes, pos2(720.0, 450.0)) && is_covered(&meshes, pos2(3.0, 3.0)));
    }

    #[test]
    fn test_images_of_roman_lie_where_their_coordinates_say() {
        let wcs = crate::catalog::roman_first_images().remove(1).wcs;
        // Smaller than the one that its coordinates are about, which does not matter.
        let pyramid = Pyramid { wcs, aligned: None, bend: None, width: 6695, height: 7000, cell: 256, border: 1, full_level: 13, levels: (8, 13) };
        let mut sky = Sky::new(Vec::new());
        sky.active = true;
        let camera = from_sun(icrs_to_galactic(wcs.center_vec()), 400.0, 2.0);
        let mut tiles = MadeUp { last: 13, roman: vec![(1, super::super::layers::ROMAN, pyramid)], ..Default::default() };
        let meshes = draw(&camera, &sky, &mut tiles);
        let view = camera.build_view(Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 900.0)));
        let on_screen = |u, v| view.project(icrs_to_galactic(wcs.uv_to_vec(u, v)).scale(400.0)).unwrap().0;
        for (u, v, inside) in [(0.5, 0.5, true), (0.02, 0.02, true), (0.98, 0.98, true), (-0.02, 0.5, false), (0.5, 1.02, false)] {
            assert_eq!(is_covered(&meshes, on_screen(u, v)), inside, "{u} {v}");
        }
    }
}
