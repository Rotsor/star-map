//! The 2D sky: the same scene as in 3D, seen from exactly where the Sun is, with a lens that zooms. So it looks the same and
//! needs no files of its own. Photos of telescopes lie on top of it, see [`layers`] and [`draw`]. `docs/sky-2d.md` has more.
//!
//! On the way from 3D to 2D, the camera flies back from the place in the middle of the view to the Sun, and its lens gets
//! longer at the same rate. So that place stays where it is and as large as it is. The exposure grows with the lens, as with
//! a telescope, and what the flight costs in light is exactly what the lens gains: the place stays as bright too.

mod cut;
pub mod draw;
pub mod healpix;
pub mod layers;

use crate::gaia3d::{Camera3D, EARTH_VIEW_PC};
use crate::wcs::Vec3;
use crate::zoom_path::{angles_to_see, closer, dot, ZoomPath};
use layers::{Hidden, Outline, Photo};

/// The field of view of the 2D sky from top to bottom, in degrees.
pub const FIELDS: (f64, f64) = (0.002, 110.0);
/// That of the 3D map, if nothing else is known.
const USUAL_FIELD: f64 = 50.0;
/// Places that are closer to the Sun than this, in parsecs, count as the Sun. It cannot be seen from itself.
const AT_HOME_PC: f64 = 0.5;
/// Where photos count as being that have no known distance, or are shown from the Solar System.
const FAR_PC: f64 = 1e5;
/// The most light that the lens gains, in stops. At a usual exposure, all stars that Gaia has are shown from there on, so
/// more would only make them larger.
const MOST_STOPS: f64 = 17.0;
/// How long photos take to fade out before the camera leaves the Sun, and to fade in when it has arrived there, in seconds.
/// They are only right from there.
const FADE_S: f64 = 0.35;
/// How close to the poles of the Milky Way the 2D sky can look, in radians.
const MOST_PITCH: f64 = std::f64::consts::FRAC_PI_2 - 1e-4;

/// Yaw and pitch of a camera that looks in this direction.
pub fn angles(direction: Vec3) -> (f64, f64) {
    let d = direction.normalize();
    (d.y.atan2(d.x), (-d.z.clamp(-1.0, 1.0).asin()).clamp(-MOST_PITCH, MOST_PITCH))
}

/// Where a camera looks.
pub fn direction(camera: &Camera3D) -> Vec3 {
    camera.basis().3
}

fn half_slope(field: f64) -> f64 {
    (field.to_radians() * 0.5).tan()
}

fn apart(a: Vec3, b: Vec3) -> f64 {
    2.0 * (0.5 * a.sub(b).norm()).min(1.0).asin()
}

/// A part of the way from one direction to another one.
fn between(a: Vec3, b: Vec3, part: f64) -> Vec3 {
    let angle = apart(a, b);
    if angle < 1e-9 {
        return if part < 0.5 { a } else { b };
    }
    if angle > std::f64::consts::PI - 1e-3 {
        // All ways are equally short. Take the one over the pole, or past it if they are poles themselves.
        let over = if a.z.abs() < 0.9 { Vec3::new(0.0, 0.0, 1.0) } else { Vec3::new(1.0, 0.0, 0.0) };
        let middle = over.sub(a.scale(over.x * a.x + over.y * a.y + over.z * a.z)).normalize();
        return if part < 0.5 { between(a, middle, 2.0 * part) } else { between(middle, b, 2.0 * part - 1.0) };
    }
    a.scale(((1.0 - part) * angle).sin()).add(b.scale((part * angle).sin())).normalize()
}

/// A camera at the Sun. `distance` is that of the place in the middle of the view.
pub fn from_sun(direction: Vec3, distance: f64, field: f64) -> Camera3D {
    let (yaw, pitch) = angles(direction);
    let mut camera = Camera3D { target: Vec3::new(0.0, 0.0, 0.0), distance, yaw, pitch, fov_deg: field, attitude: None };
    stay_at_sun(&mut camera);
    camera
}

/// Put the place in the middle of the view where the camera looks, so that the camera itself is at the Sun.
fn stay_at_sun(camera: &mut Camera3D) {
    camera.pitch = camera.pitch.clamp(-MOST_PITCH, MOST_PITCH);
    camera.fov_deg = camera.fov_deg.clamp(FIELDS.0, FIELDS.1);
    camera.target = direction(camera).scale(camera.distance);
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Way {
    /// From 3D to the Sun.
    In,
    /// Back to 3D.
    Out,
    /// Around in the 2D sky.
    Turn,
    /// Something else moves the camera. Only the lens goes back to that of the 3D map.
    Lens,
}

#[derive(Debug, Clone)]
struct Flight {
    way: Way,
    from: Camera3D,
    to: Camera3D,
    /// When the camera starts to move. Before that, photos fade out.
    start: f64,
    duration: f64,
}

impl Flight {
    /// How much of the way is done, from 0 to 1, with a smooth start and end.
    fn eased(&self, now: f64) -> f64 {
        let t = ((now - self.start) / self.duration).clamp(0.0, 1.0);
        if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (2.0 - 2.0 * t).powi(3) * 0.5 }
    }

    fn apply(&self, camera: &mut Camera3D, now: f64) {
        let (from, to, e) = (&self.from, &self.to, self.eased(now));
        let mix = |a: f64, b: f64| a + (b - a) * e;
        let mix_logs = |a: f64, b: f64| mix(a.ln(), b.ln()).exp();
        let field = |slope: f64| 2.0 * slope.atan().to_degrees();
        let slopes = [from, to].map(|c| half_slope(c.fov_deg));
        match self.way {
            _ if now >= self.start + self.duration && self.way != Way::Lens => *camera = to.clone(),
            Way::Turn => {
                let (a, b) = (direction(from), direction(to));
                let (to_go, width) = ZoomPath::new(apart(a, b), from.fov_deg.to_radians(), to.fov_deg.to_radians()).at(e);
                *camera = from_sun(between(a, b, 1.0 - to_go), mix_logs(from.distance, to.distance), width.to_degrees());
            }
            Way::In | Way::Out => {
                // Of both ends, one is in 3D and one is at the Sun. All is about the place in the middle of the 2D sky. In 3D
                // it can be elsewhere in the view, if somebody has clicked it there. Then it goes straight to the middle.
                let (space, sky, done) = if self.way == Way::In { (from, to, e) } else { (to, from, 1.0 - e) };
                let mix = |a: f64, b: f64| a + (b - a) * done;
                let mix_logs = |a: f64, b: f64| mix(a.ln(), b.ln()).exp();
                let place = direction(sky).scale(if sky.distance < AT_HOME_PC { FAR_PC } else { sky.distance });
                let (eye, right, up, forward) = space.basis();
                let ways = [place.sub(eye), place.sub(sky.eye())];
                let [near, far] = ways.map(|w| w.norm());
                let toward = between(ways[0].normalize(), ways[1].normalize(), done);
                let away = mix_logs(near, far);
                // How wide the view is there. It stays the same if the place is in the middle from the start.
                let slopes = [space, sky].map(|c| half_slope(c.fov_deg));
                let slope = mix_logs(near * slopes[0], far * slopes[1]) / away;
                let [x, y, z] = [right, up, forward].map(|axis| dot(ways[0], axis) / near);
                let seen = closer(Vec3::new(x, y, z), |off| off * (1.0 - done) * slope / slopes[0]);
                let (yaw, pitch) = angles_to_see(toward, seen, mix(space.pitch, sky.pitch));
                *camera = Camera3D {
                    target: Vec3::new(0.0, 0.0, 0.0),
                    distance: mix_logs(space.distance, sky.distance),
                    yaw,
                    pitch,
                    fov_deg: field(slope).clamp(FIELDS.0, FIELDS.1),
                    attitude: None,
                };
                camera.target = place.sub(toward.scale(away)).add(direction(camera).scale(camera.distance));
            }
            Way::Lens => camera.fov_deg = field(mix_logs(slopes[0], slopes[1])),
        }
    }
}

/// The 3D view that somebody came from.
#[derive(Debug, Clone)]
struct Origin {
    camera: Camera3D,
    /// The view of the 2D sky that it led to.
    arrived: Camera3D,
    night: bool,
    focus: bool,
}

/// How the photos of a telescope are shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shown {
    /// Number in [`layers::PHOTOS`], or [`layers::ROMAN`].
    pub layer: usize,
    pub is_on: bool,
    pub opacity: f32,
}

/// Photos with more detail are higher up: those of Roman are wide, but not as sharp as those of Hubble and Webb.
/// Those of ESO are only shown when somebody wants them, because they would hide the stars of half the inner Milky Way.
pub fn usual_stack() -> Vec<Shown> {
    let ids = ["eso", "rubin", "euclid", "roman", "andromeda", "hubble", "webb"];
    let shown = |id| Some(Shown { layer: layers::number_of(id)?, is_on: id != "eso", opacity: 1.0 });
    ids.into_iter().filter_map(shown).collect()
}

/// For links: the layers that are shown, from the lowest to the topmost, with their opacity if they are not solid. Empty if all
/// is as usual.
pub fn stack_text(stack: &[Shown]) -> String {
    if *stack == usual_stack() {
        return String::new();
    }
    let shown = stack.iter().filter(|s| s.is_on).map(|s| {
        let id = layers::id_of(s.layer);
        if s.opacity < 1.0 { format!("{id}:{:.2}", s.opacity) } else { id.to_string() }
    });
    let shown: Vec<String> = shown.collect();
    if shown.is_empty() { "none".to_string() } else { shown.join(",") }
}

pub fn read_stack(text: Option<&str>) -> Vec<Shown> {
    let usual = usual_stack();
    let Some(text) = text else { return usual };
    let mut stack: Vec<Shown> = Vec::new();
    for part in text.split(',') {
        let (id, opacity) = part.split_once(':').unwrap_or((part, "1"));
        let opacity = opacity.parse::<f32>().ok().filter(|o| o.is_finite()).map_or(1.0, |o| o.clamp(0.0, 1.0));
        if let Some(layer) = layers::number_of(id).filter(|l| stack.iter().all(|s| s.layer != *l)) {
            stack.push(Shown { layer, is_on: true, opacity });
        }
    }
    let mut hidden: Vec<Shown> = usual.into_iter().filter(|u| stack.iter().all(|s| s.layer != u.layer)).collect();
    hidden.iter_mut().for_each(|s| s.is_on = false);
    hidden.append(&mut stack);
    hidden
}

pub struct Sky {
    /// Whether the 2D sky is shown, or on its way.
    pub active: bool,
    /// Whether to go on with it after the game.
    is_paused: bool,
    flight: Option<Flight>,
    /// When the camera has arrived at the Sun, while photos fade in.
    arrived: Option<f64>,
    /// The time of the last step.
    now: f64,
    origin: Option<Origin>,
    /// The field of view in 3D.
    pub usual_field: f64,
    /// The photos of each telescope, from the lowest to the topmost.
    pub stack: Vec<Shown>,
    /// Whether places with photos are marked.
    pub hints: bool,
    /// What was found when the pictures were drawn.
    pub seen: draw::Seen,
    /// Since when some of it is on its way.
    waiting_since: Option<f64>,
    /// Which of [`layers::SURVEYS`] covers the stars.
    pub survey: Option<usize>,
    /// Whether photos are where the stars of Gaia say, instead of where they were published.
    pub is_aligned: bool,
    pub photos: Vec<Photo>,
    /// The single pictures in them, by their titles.
    pub outlines: Vec<Outline>,
    /// Those that somebody has switched off.
    pub hidden: Hidden,
    /// Where the marks are on the screen, and for which photos.
    pub marks: Vec<(usize, egui::Rect)>,
}

/// Settings of the 3D map that do not suit the 2D sky: whether stars look natural, and whether only those around the middle
/// of the view are shown.
pub type Looks = (bool, bool);

impl Sky {
    pub fn new(photos: Vec<Photo>) -> Self {
        Self {
            active: false,
            is_paused: false,
            arrived: None,
            flight: None,
            now: 0.0,
            origin: None,
            usual_field: USUAL_FIELD,
            stack: usual_stack(),
            outlines: Vec::new(),
            hidden: Hidden::default(),
            hints: true,
            seen: Default::default(),
            waiting_since: None,
            survey: None,
            is_aligned: true,
            photos,
            marks: Vec::new(),
        }
    }

    /// Whether the camera is flying between 3D and 2D, or turning. Until then, the user cannot move it.
    pub fn is_flying(&self) -> bool {
        self.flight.as_ref().is_some_and(|f| f.way != Way::Turn)
    }

    /// Whether the camera is on any flight.
    pub fn is_moving(&self) -> bool {
        self.flight.is_some()
    }

    /// Whether the lens or the camera belong to the 2D sky at the moment.
    pub fn is_shown(&self) -> bool {
        self.active || self.flight.is_some()
    }

    /// How many stops of light the lens gains, so that the haze looks equally bright at any field. At that of the 3D map it is 0,
    /// as there, and less for wider ones, which have more sky in each pixel.
    pub fn stops(&self, camera: &Camera3D) -> f32 {
        if !self.is_shown() {
            return 0.0;
        }
        (2.0 * (half_slope(self.usual_field) / half_slope(camera.fov_deg)).log2()).min(MOST_STOPS) as f32
    }

    fn fly(&mut self, way: Way, from: Camera3D, to: Camera3D, now: f64) {
        let turned = apart(direction(&from), direction(&to));
        let widest = from.fov_deg.max(to.fov_deg).to_radians();
        // Far turns zoom out until both ends are in view.
        let rise = if way == Way::Turn { (turned / widest).ln().max(0.0) } else { 0.0 };
        let rise = rise.min((FIELDS.1.to_radians() / widest).ln().max(0.0));
        let zoomed = (half_slope(to.fov_deg) / half_slope(from.fov_deg)).ln().abs();
        let duration = (0.9 + 0.35 * zoomed + 0.35 * rise + 0.3 * turned).min(4.0);
        self.now = now;
        let leaves = matches!(way, Way::Out | Way::Lens);
        // They may not be there completely yet.
        let fade = if leaves && self.has_picture(&from) { FADE_S * self.faded_in() as f64 } else { 0.0 };
        let start = now + fade;
        if way != Way::Turn {
            self.arrived = None;
        }
        self.flight = Some(Flight { way, from, to, start, duration });
    }

    /// How much the photos of a telescope cover what is below them. 0 if they are hidden.
    pub fn opacity(&self, layer: usize) -> f32 {
        self.stack.iter().find(|s| s.layer == layer && s.is_on).map_or(0.0, |s| s.opacity)
    }

    /// Whether a picture of a telescope is switched on, apart from the telescope itself.
    pub fn is_chosen(&self, picture: &Outline) -> bool {
        !self.hidden.has(picture.layer, picture.id)
    }

    /// Whether anything of a photo is shown.
    fn shows(&self, photo: &Photo) -> bool {
        let is_there = |o: &Outline| o.layer == photo.layer && apart(o.middle, photo.direction) < photo.radius + o.radius();
        self.opacity(photo.layer) > 0.0 && (!self.hidden.any_of(photo.layer) || self.outlines.iter().any(|o| is_there(o) && self.is_chosen(o)))
    }

    /// Switch on the pictures in a photo that somebody asks for. Wider ones around it stay as they are, unless there is no other.
    fn choose(&mut self, photo: usize) {
        let p = &self.photos[photo];
        if !self.hidden.any_of(p.layer) {
            return;
        }
        let is_in_it = |o: &&Outline| o.layer == p.layer && apart(o.middle, p.direction) < p.radius;
        let is_around = |o: &&Outline| o.layer == p.layer && o.contains(p.direction);
        self.outlines.iter().filter(is_in_it).for_each(|o| self.hidden.set(o.layer, o.id, false));
        if !self.outlines.iter().filter(is_around).any(|o| !self.hidden.has(o.layer, o.id)) {
            self.outlines.iter().filter(is_around).for_each(|o| self.hidden.set(o.layer, o.id, false));
        }
    }

    /// Show the photos of a telescope over all others.
    pub fn bring_to_front(&mut self, layer: usize) {
        if let Some(i) = self.stack.iter().position(|s| s.layer == layer) {
            let mut shown = self.stack.remove(i);
            shown.is_on = true;
            // Nobody asks for a photo to see nearly nothing of it.
            if shown.opacity < 0.5 {
                shown.opacity = 1.0;
            }
            self.stack.push(shown);
        }
    }

    /// Whether other photos hide most of this one.
    fn is_covered(&self, photo: &Photo) -> bool {
        let above = self.stack.iter().rev().take_while(|s| s.layer != photo.layer).filter(|s| s.is_on && s.opacity > 0.5);
        let covers = |q: &Photo| apart(q.direction, photo.direction) + 0.5 * photo.radius < q.radius;
        above.into_iter().any(|s| self.photos.iter().any(|q| q.layer == s.layer && covers(q) && self.shows(q)))
    }

    /// Whether a photo or a survey is in the view, or nearly.
    fn has_picture(&self, camera: &Camera3D) -> bool {
        let (forward, field) = (direction(camera), camera.fov_deg.to_radians());
        let is_near = |p: &Photo| p.radius > 0.01 * field && apart(p.direction, forward) < p.radius + field && self.shows(p);
        self.survey.is_some() || self.photos.iter().any(is_near)
    }

    /// Seconds until the camera may leave the Sun, because photos fade out first.
    pub fn wait(&self, now: f64) -> f64 {
        self.flight.as_ref().map_or(0.0, |f| (f.start - now).max(0.0))
    }

    /// Go from 3D to the 2D sky: to the same place in the middle of the view, as large as it is now.
    pub fn enter(&mut self, camera: &Camera3D, looks: Looks, now: f64) {
        let (place, field) = (camera.target, camera.fov_deg);
        let to = if place.norm() < AT_HOME_PC {
            from_sun(direction(camera), EARTH_VIEW_PC, field)
        } else {
            let slope = camera.distance * half_slope(field) / place.norm();
            from_sun(place, place.norm(), 2.0 * slope.atan().to_degrees())
        };
        self.enter_at(camera, to, looks, now);
    }

    fn enter_at(&mut self, camera: &Camera3D, to: Camera3D, (night, focus): Looks, now: f64) {
        self.usual_field = camera.fov_deg;
        self.origin = Some(Origin { camera: camera.clone(), arrived: to.clone(), night, focus });
        self.active = true;
        self.fly(Way::In, camera.clone(), to, now);
    }

    /// How far the place in the middle of the view is from the Sun. The 2D sky keeps it until something else is chosen.
    fn kept_distance(&self, camera: &Camera3D) -> f64 {
        self.goal(camera).target.norm().max(EARTH_VIEW_PC)
    }

    /// Show a photo, from 3D or from elsewhere in the 2D sky.
    pub fn show_photo(&mut self, camera: &Camera3D, photo: usize, looks: Looks, now: f64) {
        let layer = self.photos[photo].layer;
        self.bring_to_front(layer);
        self.choose(photo);
        let p = &self.photos[photo];
        let field = (2.0 * 1.25 * p.radius).to_degrees().clamp(FIELDS.0, 60.0);
        let to = from_sun(p.direction, p.distance.unwrap_or(self.kept_distance(camera)), field);
        if self.active {
            self.fly(Way::Turn, camera.clone(), to, now);
        } else {
            self.enter_at(camera, to, looks, now);
        }
    }

    /// Turn the 2D sky to a place. `distance` is how far it is, if the 3D map can go there. `radius` is how large it looks in
    /// radians, if it should fill the view.
    pub fn look_at(&mut self, camera: &Camera3D, place: Vec3, distance: Option<f64>, radius: Option<f64>, now: f64) {
        let field = match radius.filter(|r| *r > 0.0) {
            Some(r) => (2.0 * 1.6 * r).to_degrees().clamp(0.05, 80.0),
            None => camera.fov_deg.min(30.0),
        };
        let distance = distance.map_or(self.kept_distance(camera), |d| d.max(EARTH_VIEW_PC));
        self.fly(Way::Turn, camera.clone(), from_sun(place, distance, field), now);
    }

    /// Somebody has chosen something at this distance, so the 3D map will go there.
    pub fn choose_distance(&mut self, camera: &mut Camera3D, distance: f64) {
        let distance = distance.max(EARTH_VIEW_PC);
        if let Some(f) = self.flight.as_mut().filter(|f| f.way == Way::Turn) {
            f.to = from_sun(direction(&f.to), distance, f.to.fov_deg);
        } else {
            camera.distance = distance;
            stay_at_sun(camera);
        }
    }

    /// Where the 3D camera will be after the way back. If nothing has moved and nothing else was chosen, that is exactly where it
    /// came from. Else it is where the 2D sky looks now, at the distance that it has kept from there or from what was chosen
    /// last, and as large as now. So it never depends on what happens to be in the view.
    pub fn way_back(&self, camera: &Camera3D) -> Camera3D {
        let is_same = |o: &&Origin| {
            let field = camera.fov_deg.to_radians();
            let is_near = |a: f64, b: f64| (a / b).ln().abs() < 0.05;
            apart(direction(camera), direction(&o.arrived)) < 0.03 * field
                && is_near(half_slope(camera.fov_deg), half_slope(o.arrived.fov_deg))
                && is_near(camera.distance, o.arrived.distance)
        };
        if let Some(o) = self.origin.as_ref().filter(is_same) {
            return o.camera.clone();
        }
        if camera.distance < AT_HOME_PC {
            return Camera3D { target: Vec3::new(0.0, 0.0, 0.0), distance: EARTH_VIEW_PC, fov_deg: self.usual_field, ..camera.clone() };
        }
        let distance = camera.distance * half_slope(camera.fov_deg) / half_slope(self.usual_field);
        let mut to = Camera3D { target: direction(camera).scale(camera.distance), distance, fov_deg: self.usual_field, ..camera.clone() };
        to.clamp();
        to
    }

    /// Go back to 3D. Returns the settings from before.
    pub fn leave(&mut self, camera: &Camera3D, now: f64) -> Option<Looks> {
        let to = self.way_back(camera);
        self.active = false;
        self.fly(Way::Out, camera.clone(), to, now);
        self.origin.take().map(|o| (o.night, o.focus))
    }

    /// Something else flies the camera to a place in 3D, so the 2D sky ends.
    pub fn give_up(&mut self, camera: &Camera3D, now: f64) -> Option<Looks> {
        let to = Camera3D { fov_deg: self.usual_field, ..camera.clone() };
        self.active = false;
        self.fly(Way::Lens, camera.clone(), to, now);
        self.origin.take().map(|o| (o.night, o.focus))
    }

    /// End it at once, with the lens of the 3D map.
    pub fn stop(&mut self, camera: &mut Camera3D) {
        if self.is_shown() {
            camera.fov_deg = self.usual_field;
        }
        (self.active, self.flight, self.origin, self.arrived) = (false, None, None, None);
    }

    /// Show nothing of it until [`Self::resume`]. A flight ends at its goal.
    pub fn pause(&mut self, camera: &mut Camera3D) {
        *camera = self.goal(camera).clone();
        (self.flight, self.arrived) = (None, None);
        self.is_paused = std::mem::take(&mut self.active);
    }

    /// Show the 2D sky again if it was paused. The camera has to be where it was.
    pub fn resume(&mut self) {
        self.active |= std::mem::take(&mut self.is_paused);
    }

    /// Show the 2D sky as a link describes it.
    pub fn open(&mut self, camera: &mut Camera3D) {
        (self.active, self.flight, self.origin, self.usual_field) = (true, None, None, USUAL_FIELD);
        self.arrived = None;
        stay_at_sun(camera);
    }

    /// Move the camera on its flight. Returns whether it goes on.
    pub fn step(&mut self, camera: &mut Camera3D, now: f64) -> bool {
        self.now = now;
        self.arrived = self.arrived.filter(|a| now < a + FADE_S);
        if let Some(flight) = &self.flight {
            flight.apply(camera, now);
            if now >= flight.start + flight.duration {
                if flight.way == Way::In && self.has_picture(&flight.to) {
                    self.arrived = Some(now);
                }
                self.flight = None;
            }
        }
        self.flight.is_some() || self.arrived.is_some()
    }

    /// Where the camera will be after its flight, for links.
    pub fn goal<'a>(&'a self, camera: &'a Camera3D) -> &'a Camera3D {
        self.flight.as_ref().filter(|f| f.way != Way::Lens).map_or(camera, |f| &f.to)
    }

    /// How much of the photos to show. During a flight, they are only right when seen from about where the Sun is.
    pub fn strength(&self) -> f32 {
        match &self.flight {
            Some(f) if f.way == Way::In => 0.0,
            Some(f) if f.way != Way::Turn => ((f.start - self.now) / FADE_S).clamp(0.0, 1.0) as f32,
            _ if !self.active => 0.0,
            _ => self.faded_in(),
        }
    }

    /// How far photos have faded in since the camera has arrived at the Sun.
    fn faded_in(&self) -> f32 {
        if self.arriving_at().is_some() {
            return 0.0;
        }
        self.arrived.map_or(1.0, |a| ((self.now - a) / FADE_S).clamp(0.0, 1.0) as f32)
    }

    /// Where the camera will be in the 2D sky, while it flies there. Photos can load for that view already.
    pub fn arriving_at(&self) -> Option<&Camera3D> {
        self.flight.as_ref().filter(|f| f.way == Way::In).map(|f| &f.to)
    }

    /// Move the sky with the mouse or with fingers: what was at `from` on the screen is then at `to`. `zoom` is how much
    /// larger everything gets around that point.
    pub fn drag(&mut self, camera: &mut Camera3D, map: egui::Rect, from: egui::Pos2, to: egui::Pos2, zoom: f64) {
        self.flight = None;
        let held = looks_at(camera, map, from);
        camera.fov_deg = (2.0 * (half_slope(camera.fov_deg) / zoom).atan().to_degrees()).clamp(FIELDS.0, FIELDS.1);
        // Yaw and pitch of that point and of what is there now differ by about what the camera has to turn.
        for _ in 0..4 {
            let (now, goal) = (angles(looks_at(camera, map, to)), angles(held));
            let turn = (goal.0 - now.0 + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
            camera.yaw += turn;
            camera.pitch = (camera.pitch + goal.1 - now.1).clamp(-MOST_PITCH, MOST_PITCH);
        }
        stay_at_sun(camera);
    }
}

/// The direction that a point on the screen shows.
pub fn looks_at(camera: &Camera3D, map: egui::Rect, at: egui::Pos2) -> Vec3 {
    let view = camera.build_view(map);
    let off = at - view.center;
    let along = view.right.scale(off.x as f64 / view.focal_px).add(view.up.scale(-off.y as f64 / view.focal_px));
    view.forward.add(along).normalize()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gaia3d::View3D;

    const MAP: egui::Rect = egui::Rect { min: egui::Pos2::ZERO, max: egui::Pos2 { x: 1440.0, y: 900.0 } };
    const LOOKS: Looks = (true, false);

    fn pleiades() -> Camera3D {
        let place = Vec3::new(-120.0, 29.0, -54.0);
        Camera3D { target: place, distance: 20.0, yaw: 1.0, pitch: 0.4, fov_deg: 50.0, attitude: None }
    }

    fn fly(sky: &mut Sky, camera: &mut Camera3D, now: &mut f64, mut each: impl FnMut(&Sky, &Camera3D)) {
        while sky.step(camera, *now) {
            each(sky, camera);
            *now += 0.02;
        }
        each(sky, camera);
    }

    #[test]
    fn test_the_place_in_the_middle_keeps_its_size_and_brightness() {
        let (mut sky, mut camera, mut now) = (Sky::new(Vec::new()), pleiades(), 5.0);
        let start = camera.clone();
        // How large a parsec is there, and how bright a star.
        let size = |view: &View3D| view.project(start.target).map(|(at, depth)| (at, view.focal_px / depth)).unwrap();
        let light = |sky: &Sky, c: &Camera3D| 2f64.powf(sky.stops(c) as f64) / c.distance.powi(2);
        let (at, large) = size(&camera.build_view(MAP));
        let bright = light(&sky, &camera);
        sky.enter(&camera, LOOKS, now);
        fly(&mut sky, &mut camera, &mut now, |sky, c| {
            let (here, now_large) = size(&c.build_view(MAP));
            assert!(here.distance(at) < 0.01 && (now_large / large - 1.0).abs() < 1e-6, "{here:?} {now_large} {large}");
            assert!((light(sky, c) / bright - 1.0).abs() < 1e-4);
        });
        assert!(camera.eye().norm() < 1e-9, "{:?}", camera.eye());
        assert!(sky.active && !sky.is_flying() && sky.strength() == 1.0);

        // And back to exactly where it was.
        assert_eq!(sky.leave(&camera, now), Some(LOOKS));
        fly(&mut sky, &mut camera, &mut now, |_, c| assert!((size(&c.build_view(MAP)).1 / large - 1.0).abs() < 1e-6));
        assert!(!sky.is_shown() && sky.stops(&camera) == 0.0);
        assert_eq!((camera.target, camera.distance, camera.yaw, camera.pitch, camera.fov_deg), (start.target, start.distance, start.yaw, start.pitch, start.fov_deg));
    }

    #[test]
    fn test_after_a_move_it_keeps_the_distance_until_something_is_chosen() {
        let (mut sky, mut camera, mut now) = (Sky::new(Vec::new()), pleiades(), 0.0);
        let kept = camera.target.norm();
        sky.enter(&camera, LOOKS, now);
        fly(&mut sky, &mut camera, &mut now, |_, _| {});
        let back = |sky: &mut Sky, camera: &Camera3D, now: f64| {
            let (origin, mut there, mut later) = (sky.origin.clone(), camera.clone(), now);
            let said = sky.way_back(camera).target;
            sky.leave(camera, now);
            fly(sky, &mut there, &mut later, |_, _| {});
            assert!(there.target.sub(said).norm() < 1e-9);
            (sky.origin, sky.active) = (origin, true);
            // As large as in 2D, and seen from the side of the Sun.
            let width = |c: &Camera3D| c.distance * half_slope(c.fov_deg);
            assert!((width(&there) / width(camera) - 1.0).abs() < 1e-6 && there.fov_deg == 50.0);
            assert!(apart(direction(&there), direction(camera)) < 1e-9);
            there.target
        };

        // Dragging and zooming only turn the place around the Sun.
        sky.drag(&mut camera, MAP, egui::pos2(400.0, 300.0), egui::pos2(900.0, 500.0), 1.7);
        let there = back(&mut sky, &camera, now);
        assert!((there.norm() - kept).abs() < 1e-6 && apart(there.normalize(), direction(&camera)) < 1e-9);

        // So does something without a known distance.
        let other = Vec3::new(-300.0, -60.0, -130.0);
        sky.look_at(&camera, other, None, Some(0.01), now);
        fly(&mut sky, &mut camera, &mut now, |_, c| assert!(c.eye().norm() < 1e-9));
        assert!((back(&mut sky, &camera, now).norm() - kept).abs() < 1e-6);

        // What is chosen brings its own distance, also in the middle of a turn.
        sky.look_at(&camera, other, Some(other.norm()), Some(0.02), now);
        fly(&mut sky, &mut camera, &mut now, |_, _| {});
        assert!(back(&mut sky, &camera, now).sub(other).norm() < 1e-6);
        sky.choose_distance(&mut camera, 77.0);
        assert!((back(&mut sky, &camera, now).norm() - 77.0).abs() < 1e-6);
        sky.look_at(&camera, other, None, None, now);
        sky.step(&mut camera, now + 0.1);
        sky.choose_distance(&mut camera, 88.0);
        fly(&mut sky, &mut camera, &mut now, |_, _| {});
        assert!((back(&mut sky, &camera, now).norm() - 88.0).abs() < 1e-6);
    }

    #[test]
    fn test_a_photo_that_was_chosen_is_on_top() {
        let direction = Vec3::new(1.0, 0.2, 0.1).normalize();
        let photo = |layer, radius| Photo { layer, direction, radius, name: None, distance: None, is_part: false };
        let [roman, webb] = ["roman", "webb"].map(|id| layers::number_of(id).unwrap());
        let mut sky = Sky::new(vec![photo(roman, 0.05), photo(webb, 0.004)]);
        let camera = from_sun(direction, 100.0, 5.0);
        // The sharper one is on top from the start.
        assert!(!sky.is_covered(&sky.photos[1]));
        sky.show_photo(&camera, 0, LOOKS, 0.0);
        assert!(sky.stack.last().unwrap().layer == roman && sky.is_covered(&sky.photos[1]));
        // Even if it was hidden or nearly transparent.
        for (is_on, opacity) in [(false, 1.0), (true, 0.1)] {
            let i = sky.stack.iter().position(|s| s.layer == webb).unwrap();
            (sky.stack[i].is_on, sky.stack[i].opacity) = (is_on, opacity);
            sky.show_photo(&camera, 1, LOOKS, 1.0);
            assert!(sky.stack.last().unwrap().layer == webb && sky.opacity(webb) == 1.0 && !sky.is_covered(&sky.photos[1]));
            sky.bring_to_front(roman);
        }
    }

    #[test]
    fn test_links_keep_the_layers() {
        assert_eq!(stack_text(&usual_stack()), "");
        assert_eq!(read_stack(None), usual_stack());
        let mut stack = usual_stack();
        (stack[1].is_on, stack[3].opacity) = (false, 0.25);
        stack.swap(3, 6);
        let text = stack_text(&stack);
        assert_eq!(text, "euclid,webb,andromeda,hubble,roman:0.25");
        assert_eq!(read_stack(Some(&text)), stack);
        assert!(read_stack(Some("none")).iter().all(|s| !s.is_on) && read_stack(Some("none")).len() == stack.len());
        // Mistakes do no harm.
        assert_eq!(read_stack(Some("webb,webb:2,nothing,hubble:x")).iter().filter(|s| s.is_on).count(), 2);
    }

    #[test]
    fn test_haze_looks_equally_bright_at_any_field() {
        let mut camera = pleiades();
        let mut sky = Sky::new(Vec::new());
        sky.open(&mut camera);
        for field in [0.01, 1.0, 20.0, USUAL_FIELD, 80.0, 110.0] {
            camera.fov_deg = field;
            // How much sky is in a pixel in the middle.
            let sky_per_pixel = half_slope(field).powi(2);
            let light = sky_per_pixel * 2f64.powf(sky.stops(&camera) as f64) / half_slope(USUAL_FIELD).powi(2);
            assert!((light - 1.0).abs() < 1e-3 || sky.stops(&camera) as f64 == MOST_STOPS, "{field} {light}");
        }
    }

    #[test]
    fn test_the_sky_goes_on_after_a_pause() {
        let (mut sky, mut camera, mut now) = (Sky::new(Vec::new()), pleiades(), 0.0);
        let before = camera.clone();
        sky.enter(&camera, LOOKS, now);
        // In the middle of the flight.
        sky.step(&mut camera, now + 0.5);
        sky.pause(&mut camera);
        assert!(!sky.is_shown() && sky.strength() == 0.0 && sky.stops(&camera) == 0.0);
        assert!(camera.eye().norm() < 1e-9);
        sky.resume();
        assert!(sky.active && sky.strength() == 1.0);
        sky.leave(&camera, now);
        fly(&mut sky, &mut camera, &mut now, |_, _| {});
        assert!(camera.target.sub(before.target).norm() < 1e-6 && (camera.yaw - before.yaw).abs() < 1e-9);
        // In 3D, there is nothing to go on with.
        sky.pause(&mut camera);
        sky.resume();
        assert!(!sky.active);
    }

    #[test]
    fn test_photos_come_when_the_camera_is_at_the_sun() {
        let direction = Vec3::new(-120.0, 29.0, -54.0).normalize();
        let photo = Photo { layer: 0, direction, radius: 0.01, name: None, distance: None, is_part: false };
        let (mut sky, mut camera, mut now) = (Sky::new(vec![photo]), pleiades(), 0.0);
        sky.enter(&camera, LOOKS, now);
        assert!(sky.arriving_at().is_some_and(|c| c.eye().norm() < 1e-9));
        let (mut last, mut faded) = (0.0, 0);
        fly(&mut sky, &mut camera, &mut now, |sky, c| {
            let strength = sky.strength();
            assert!(strength == 0.0 || c.eye().norm() < 1e-9 && !sky.is_flying());
            assert!((last..last + 0.1).contains(&strength), "{last} {strength}");
            faded += (strength > 0.0 && strength < 1.0) as i32;
            last = strength;
        });
        assert!(last == 1.0 && faded > 10);
        // Somebody who turns back while they fade in sees no jump.
        fly(&mut sky, &mut camera, &mut now, |_, _| {});
        sky.leave(&camera, now);
        fly(&mut sky, &mut camera, &mut now, |_, _| {});
        sky.enter(&camera, LOOKS, now);
        while sky.strength() < 0.4 {
            now += 0.02;
            sky.step(&mut camera, now);
        }
        let before = sky.strength();
        sky.leave(&camera, now);
        assert!((sky.strength() - before).abs() < 1e-3);
    }

    #[test]
    fn test_photos_are_gone_before_the_camera_leaves_the_sun() {
        let place = Vec3::new(-120.0, 29.0, -54.0);
        let photo = Photo { layer: 0, direction: place.normalize(), radius: 0.01, name: None, distance: None, is_part: false };
        for (photos, has_photo) in [(vec![photo], true), (Vec::new(), false)] {
            let (mut sky, mut camera, mut now) = (Sky::new(photos), pleiades(), 0.0);
            sky.enter(&camera, LOOKS, now);
            fly(&mut sky, &mut camera, &mut now, |_, _| {});
            sky.leave(&camera, now);
            assert_eq!(sky.wait(now) > 0.0, has_photo);
            let mut faded = 0;
            fly(&mut sky, &mut camera, &mut now, |sky, c| {
                assert!(sky.strength() == 0.0 || c.eye().norm() < 1e-9);
                faded += (sky.strength() > 0.0) as i32;
            });
            assert_eq!(faded > 10, has_photo, "{faded}");
            assert!((camera.eye().norm() - 120.0).abs() < 30.0);
        }
    }

    #[test]
    fn test_from_earth_it_stays_there() {
        let (mut sky, mut now) = (Sky::new(Vec::new()), 0.0);
        let mut camera = Camera3D { target: Vec3::new(0.0, 0.0, 0.0), distance: EARTH_VIEW_PC, yaw: -0.07, pitch: 0.08, fov_deg: 50.0, attitude: None };
        sky.enter(&camera, LOOKS, now);
        fly(&mut sky, &mut camera, &mut now, |_, _| {});
        sky.drag(&mut camera, MAP, egui::pos2(400.0, 300.0), egui::pos2(900.0, 500.0), 9.0);
        let looked = direction(&camera);
        sky.leave(&camera, now);
        fly(&mut sky, &mut camera, &mut now, |_, _| {});
        assert!(camera.target.norm() == 0.0 && camera.distance == EARTH_VIEW_PC && camera.fov_deg == 50.0);
        assert!(apart(direction(&camera), looked) < 1e-9);
    }

    /// Where a direction is in the view, in halves of its height from the middle. `None` if it is behind the camera.
    fn off_middle(camera: &Camera3D, place: Vec3) -> Option<f64> {
        let view = camera.build_view(MAP);
        view.project(place).map(|(at, _)| at.distance(view.center) as f64 / 450.0)
    }

    #[test]
    fn test_the_goal_stays_in_view_on_the_way() {
        // Close to the poles there can be jumps, because cameras do not roll.
        let mut state = 7u64;
        let mut random = |from: f64, to: f64| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            from + (to - from) * (state >> 32) as f64 / u32::MAX as f64
        };
        let mut worst = [0.0f64; 3];
        for i in 0..3000 {
            let mut somewhere = |far: f64| Vec3::new(random(-1.0, 1.0), random(-1.0, 1.0), random(-0.9, 0.9)).scale(far);
            let (here, place) = (somewhere(900.0), somewhere(900.0));
            let camera = Camera3D { target: here, distance: random(1.0, 7.0).exp(), yaw: random(-3.1, 3.1), pitch: random(-1.3, 1.3), fov_deg: 50.0, attitude: None };
            let mut sky = Sky::new(Vec::new());
            let narrow = random(-6.0, 3.5).exp();
            // From the 3D map to a place that somebody has clicked, and back.
            let seen = off_middle(&camera, place).filter(|off| *off < 1.0);
            if let Some(start) = seen {
                let (mut flying, mut now, mut before) = (camera.clone(), 0.0, start);
                sky.enter_at(&camera, from_sun(place, place.norm(), narrow), LOOKS, now);
                for back in [false, true] {
                    if back {
                        before = 0.0;
                        sky.leave(&flying.clone(), now);
                    }
                    fly(&mut sky, &mut flying, &mut now, |_, c| {
                        let off = off_middle(c, place).unwrap_or(99.0);
                        worst[0] = worst[0].max(if back { off - start } else { off - before });
                        before = off;
                    });
                }
                assert!((flying.target.sub(camera.target)).norm() < 1e-9 && flying.yaw == camera.yaw, "{i}");
            }
            // In the 2D sky.
            let (mut flying, mut now, mut before) = (from_sun(here, 100.0, random(-6.0, 4.0).exp()), 0.0, f64::INFINITY);
            sky.active = true;
            sky.fly(Way::Turn, flying.clone(), from_sun(place, 100.0, narrow), now);
            fly(&mut sky, &mut flying, &mut now, |_, c| {
                let off = off_middle(c, place.normalize().scale(1e4)).unwrap_or(f64::INFINITY);
                if before < 1.0 {
                    worst[1] = worst[1].max(off - before);
                }
                before = off;
            });
            // In 3D.
            let (mut flying, mut before) = (camera.clone(), f64::INFINITY);
            let flight = crate::gaia3d::Camera3DAnimation::with_context(&camera, place, random(0.0, 5.0).exp(), random(-3.1, 3.1), 0.4, 0.0);
            for step in 0..=100 {
                flight.apply(&mut flying, flight.duration * step as f64 / 100.0);
                let off = off_middle(&flying, place).unwrap_or(f64::INFINITY);
                // Out of view again after it was there.
                if before < 1.0 {
                    worst[2] = worst[2].max(off - 1.0);
                }
                before = before.min(off);
            }
        }
        println!("{worst:?}");
        assert!(worst[0] < 0.15 && worst[1] < 0.02 && worst[2] < 0.1, "{worst:?}");
    }

    #[test]
    fn test_what_is_grabbed_stays_under_the_pointer() {
        let mut sky = Sky::new(Vec::new());
        for (direction, field) in [(Vec3::new(1.0, 0.2, 0.1), 50.0), (Vec3::new(-1.0, 0.0, 0.9), 2.0), (Vec3::new(0.3, -1.0, -0.5), 0.01)] {
            let mut camera = from_sun(direction, 100.0, field);
            let (from, to) = (egui::pos2(400.0, 300.0), egui::pos2(520.0, 410.0));
            let held = looks_at(&camera, MAP, from);
            sky.drag(&mut camera, MAP, from, to, 1.3);
            let off = apart(looks_at(&camera, MAP, to), held) / (camera.fov_deg.to_radians() / 900.0);
            assert!(off < 1.0, "{off} points at a field of {field}");
            assert!(camera.eye().norm() < 1e-9 && camera.fov_deg < field);
        }
    }

    #[test]
    fn test_from_earth_only_the_lens_changes() {
        let (mut sky, mut now) = (Sky::new(Vec::new()), 0.0);
        let mut camera = Camera3D { target: Vec3::new(0.0, 0.0, 0.0), distance: EARTH_VIEW_PC, yaw: -0.07, pitch: 0.08, fov_deg: 50.0, attitude: None };
        let before = direction(&camera);
        sky.enter(&camera, LOOKS, now);
        fly(&mut sky, &mut camera, &mut now, |_, c| {
            assert!(apart(direction(c), before) < 1e-9 && (c.fov_deg - 50.0).abs() < 1e-9 && c.eye().norm() < 0.021);
        });
        assert!(camera.eye().norm() < 1e-12);
    }
}
