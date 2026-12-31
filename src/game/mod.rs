//! A game that hides in the map: type `turbo`, or click its title five times. See `docs/game.md`.
//!
//! The sky is the real one. The camera is where the ship is, and stars, their distances, colors and names are those of the map.
//! Stations, pirates, goods and the lost ship are made up, and the game says so where it could be unclear.
//!
//! - [`galaxy`] and [`stars`] know the stars, and [`facts`] what is worth knowing about them.
//! - [`economy`], [`missions`] and [`story`] have the rules, and [`player`] all that is saved.
//! - [`flight`] moves the ships, and [`cockpit`] and [`models`] draw them.
//! - [`chart`] and [`screens`] are the menus.

mod chart;
mod cockpit;
mod economy;
mod facts;
mod flight;
mod galaxy;
mod input;
mod math;
mod missions;
mod models;
mod player;
mod save;
mod screens;
mod stars;
mod story;

pub use input::Listener;
pub use save::Store;

use crate::gaia3d::{Camera3D, ErrorBarMode, Gaia3DSettings, Gaia3DState, MissingDataVizMode};
use crate::gaia3d_ui;
use crate::night_sky::StarGlow;
use crate::wcs::Vec3;
use egui::Rect;
use flight::{Craft, Event, StarEffects, Start, World};
use galaxy::{Galaxy, System};
use math::{Attitude, Lens, Rng};
use player::Player;
use std::collections::VecDeque;

/// What a screen asks for. Buying and the like happen without one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    NewGame,
    Continue,
    /// Back to the map.
    Leave,
    Launch,
    OpenChart,
    /// Close the chart or the pause menu.
    Back,
    /// Jump to this system. From the chart, also while docked.
    Jump(usize),
    /// Measure the direction to this star.
    Sight(usize),
    NextNote,
    WakeUp,
    End(story::Ending),
    Save,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Made up.
    Story,
    Work,
    /// True, with a source at the end.
    Fact,
}

/// Something to read before the game goes on.
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub tone: Tone,
    pub title: String,
    pub paragraphs: Vec<String>,
    /// Name and address.
    pub source: Option<(&'static str, &'static str)>,
}

impl Note {
    pub fn new(tone: Tone, title: impl Into<String>, paragraphs: &[&str]) -> Self {
        Self { tone, title: title.into(), paragraphs: paragraphs.iter().map(|p| p.to_string()).collect(), source: None }
    }
}

enum Screen {
    Title,
    Station,
    Chart { is_docked: bool },
    Flight,
    Jump(Travel),
    Dead,
}

struct Travel {
    from: usize,
    to: usize,
    /// Seconds since it began.
    t: f64,
}

/// How long the ship gets ready, and how long it flies.
const CHARGE_S: f64 = 2.0;
const FLIGHT_S: f64 = 3.4;
/// So small that nobody sees that the eye is not at the star, for angles of the camera.
const EYE_PC: f64 = 0.01;
/// What the station pays for data about a star where the player was never before, and for landing by hand.
const DISCOVERY: i64 = 15;
const NEAT_LANDING: i64 = 25;

/// Looks and place of the map before the game.
struct Before {
    settings: Gaia3DSettings,
    camera: Camera3D,
    without_dust: bool,
    sidebar_open: bool,
}

/// A game that runs. The app has one only while somebody plays.
pub struct Game {
    store: Store,
    before: Before,
    galaxy: Galaxy,
    player: Player,
    saved: Option<Player>,
    screen: Screen,
    is_paused: bool,
    notes: VecDeque<Note>,
    screens: screens::Screens,
    chart: chart::Chart,
    world: World,
    pilot: input::Pilot,
    /// Where the camera looks while no ship decides that.
    look: Attitude,
    message: Option<(String, f64)>,
    /// After a kill, notes wait until this time and until the fight is over.
    notes_wait: Option<f64>,
    last: f64,
}

impl Game {
    pub fn start(store: Store, sky: &mut Gaia3DState, sidebar_open: &mut bool, now: f64) -> Self {
        let before = Before {
            settings: sky.settings.clone(),
            camera: sky.camera.clone(),
            without_dust: sky.dr4.wants_no_dust(),
            sidebar_open: *sidebar_open,
        };
        *sidebar_open = false;
        sky.animation = None;
        sky.visit = None;
        sky.selected_star = None;
        sky.selected_landmark = None;
        sky.prev_view = None;
        set_look(&mut sky.settings);
        if before.without_dust {
            sky.set_without_dust(false);
        }
        let galaxy = Galaxy::new();
        let player = Player::default();
        let mut saved = store.load(&galaxy).filter(|p| galaxy.find(p.at).is_some());
        if let Some(player) = &mut saved {
            story::update(&galaxy, player);
        }
        let chart = chart::Chart::new(&galaxy, &player);
        let world = new_world(&galaxy, &player, false, Vec3::new(1.0, 0.0, 0.0), &[], false);
        let look = Attitude::towards(Vec3::new(1.0, 0.25, 0.1));
        Self {
            store, before, galaxy, player, saved, chart, world, look, screen: Screen::Title, is_paused: false,
            notes: VecDeque::new(), screens: Default::default(), pilot: Default::default(), message: None, notes_wait: None, last: now,
        }
    }

    /// Give the map back as it was.
    pub fn stop(self, sky: &mut Gaia3DState, sidebar_open: &mut bool) {
        sky.settings = self.before.settings;
        sky.camera = self.before.camera;
        sky.prev_view = None;
        if self.before.without_dust {
            sky.set_without_dust(true);
        }
        *sidebar_open = self.before.sidebar_open;
    }

    /// Draw the whole window. Returns false when the player leaves.
    pub fn frame(&mut self, ctx: &egui::Context, sky: &mut Gaia3DState, now: f64) -> bool {
        let dt = (now - self.last).clamp(0.0, 0.05);
        self.last = now;
        self.galaxy.refresh_names();
        ctx.request_repaint();
        let mut command = None;
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
            screens::style(ui);
            command = self.show(ui, sky, now, dt);
        });
        match command {
            Some(Command::Leave) => false,
            Some(command) => {
                self.obey(command, now);
                true
            }
            None => true,
        }
    }

    fn at(&self) -> usize {
        self.galaxy.find(self.player.at).unwrap_or(0)
    }

    fn show(&mut self, ui: &mut egui::Ui, sky: &mut Gaia3DState, now: f64, dt: f64) -> Option<Command> {
        let ctx = ui.ctx().clone();
        let window = ui.max_rect();
        let is_flying = matches!(self.screen, Screen::Flight | Screen::Jump(_));
        let mut outside = window;
        if is_flying {
            outside.max.y -= cockpit::console_height(window.size());
        }
        if self.notes_wait.is_some_and(|t| !matches!(self.screen, Screen::Flight) || (now >= t && self.world.foes_left() == 0)) {
            self.notes_wait = None;
        }
        let shows_note = !self.notes.is_empty() && self.notes_wait.is_none();
        let is_busy = self.is_paused || shows_note;

        // First what moves, and then what is seen.
        let place = self.galaxy.systems[self.at()].pos;
        let mut camera = Camera3D { target: place, distance: 0.0, fov_deg: 60.0, ..Default::default() };
        match &mut self.screen {
            Screen::Flight => {
                if is_busy {
                    self.pilot.release();
                } else {
                    let input = self.pilot.read(&ctx, outside, self.player.inverted);
                    let events = self.world.step(&input, dt);
                    for e in events {
                        self.on_event(e, now);
                    }
                    if input.chart && matches!(self.screen, Screen::Flight) {
                        self.obey(Command::OpenChart, now);
                    }
                }
                self.look = self.world.ship.att;
            }
            Screen::Jump(travel) => {
                if !is_busy {
                    travel.t += dt;
                }
                let (from, to) = (self.galaxy.systems[travel.from].pos, self.galaxy.systems[travel.to].pos);
                let ahead = self.look.into(to.sub(from));
                let share = 1.0 - (-dt * 5.0).exp();
                let yaw = ahead.x.atan2(ahead.z);
                let pitch = ahead.y.atan2(ahead.x.hypot(ahead.z));
                self.look = self.look.turned(pitch * share, 0.0, yaw * share);
                camera.target = from.add(to.sub(from).scale(way(travel.t)));
                if travel.t >= CHARGE_S + FLIGHT_S {
                    let (from, to) = (travel.from, travel.to);
                    self.arrive(from, to, now);
                    camera.target = self.galaxy.systems[self.at()].pos;
                }
            }
            Screen::Title | Screen::Station | Screen::Dead => {
                self.look = self.look.turned(0.0, 0.0, 0.012 * dt);
            }
            Screen::Chart { .. } => {}
        }
        // The screen can have changed, but this frame still looks like the old one.
        if let Screen::Chart { .. } = self.screen {
            camera = self.chart.camera();
            outside = window;
        } else {
            let look = self.look;
            camera.attitude = Some([look.right, look.up, look.forward]);
            camera.yaw = look.forward.y.atan2(look.forward.x);
            camera.pitch = (-look.forward.z).clamp(-1.0, 1.0).asin();
            // Other code expects that it is not at its target.
            camera.distance = EYE_PC;
            camera.target = camera.target.add(look.forward.scale(EYE_PC));
        }
        let is_jump = matches!(self.screen, Screen::Jump(_));
        let is_chart = matches!(self.screen, Screen::Chart { .. });
        sky.settings.exposure_ev = if is_chart { 2.5 } else { 1.5 };
        sky.settings.night_motion_blur = if is_jump && !self.player.calm { 0.5 } else { 0.0 };
        sky.camera = camera;
        let painter = ui.painter().with_clip_rect(outside);
        gaia3d_ui::sky(&ctx, &painter, outside, sky, None, now);
        let view = sky.camera.build_view(outside);

        let mut command = None;
        match &self.screen {
            Screen::Title => {
                command = self.screens.title(ui, self.saved.as_ref(), now);
            }
            Screen::Station => {
                if !is_busy {
                    command = self.screens.station(ui, &self.galaxy, &mut self.player, now);
                }
            }
            Screen::Chart { is_docked } => {
                let is_docked = *is_docked;
                command = self.chart.show(ui, &view, &self.galaxy, &mut self.player, is_docked, now);
            }
            Screen::Flight => self.draw_flight(ui, &view, window, outside, now),
            Screen::Jump(travel) => {
                let lens = Lens::new(&view, Vec3::default());
                let (from, to) = (&self.galaxy.systems[travel.from], &self.galaxy.systems[travel.to]);
                let total_pc = to.pos.sub(from.pos).norm();
                let jump = cockpit::Jump {
                    from, to, total_pc,
                    charge: (travel.t / CHARGE_S).clamp(0.0, 1.0) as f32,
                    flight: ((travel.t - CHARGE_S) / FLIGHT_S).clamp(0.0, 1.0) as f32,
                    done_pc: total_pc * way(travel.t),
                    calm: self.player.calm,
                };
                cockpit::jump(&painter, outside, &lens, &jump);
                let console = Rect::from_min_max(egui::pos2(window.left(), outside.bottom()), window.max);
                cockpit::console(&ui.painter().with_clip_rect(console), console, &self.world, &self.hud(now));
            }
            Screen::Dead => command = self.screens.dead(ui, &self.player),
        }
        if self.is_paused {
            command = self.screens.pause(ui, &mut self.player);
        } else if let Some(note) = self.notes.front().filter(|_| shows_note) {
            command = self.screens.note(ui, &self.galaxy, &self.player, note, now);
        }
        let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if escape && command.is_none() {
            command = if self.is_paused {
                Some(Command::Back)
            } else if shows_note {
                Some(Command::NextNote)
            } else {
                match self.screen {
                    Screen::Title => Some(Command::Leave),
                    Screen::Chart { .. } => Some(Command::Back),
                    Screen::Dead => None,
                    _ => {
                        self.is_paused = true;
                        None
                    }
                }
            };
        }
        command
    }

    fn hud(&self, now: f64) -> cockpit::Hud<'_> {
        let message = self.message.as_ref().filter(|m| now < m.1).map(|m| (&m.0[..], ((m.1 - now) / 0.6).min(1.0) as f32));
        cockpit::Hud {
            system: &self.galaxy.systems[self.at()],
            fit: economy::fit(&self.player),
            message,
            is_touch: self.pilot.is_touch,
            objective: "",
            mouse_steers: self.pilot.mouse_steers,
            stick: self.pilot.stick,
        }
    }

    fn draw_flight(&self, ui: &egui::Ui, view: &crate::gaia3d::View3D, window: Rect, outside: Rect, now: f64) {
        let painter = ui.painter().with_clip_rect(outside);
        let lens = Lens::new(view, self.world.ship.pos);
        let hud = self.hud(now);
        cockpit::outside(&painter, &lens, &self.world, hud.system);
        cockpit::on_glass(&painter, &lens, &self.world, &hud);
        let console = Rect::from_min_max(egui::pos2(window.left(), outside.bottom()), window.max);
        cockpit::console(&ui.painter().with_clip_rect(console), console, &self.world, &hud);
        self.pilot.draw(&painter, outside);
    }

    fn say(&mut self, text: impl Into<String>, now: f64) {
        self.message = Some((text.into(), now + 3.5));
    }

    /// Take over what the flight has changed.
    fn sync(&mut self) {
        (self.player.hull, self.player.fuel, self.player.missiles) = (self.world.hull, self.world.fuel, self.world.missiles);
    }

    fn on_event(&mut self, event: Event, now: f64) {
        match event {
            Event::Say(text) => self.say(text, now),
            Event::Killed { name, craft, was_hostile } => {
                if was_hostile {
                    let pay = match craft {
                        Craft::Dart => 60,
                        Craft::Lancer => 100,
                        Craft::Hulk => 200,
                        Craft::Trader => 0,
                    };
                    self.player.kills += 1;
                    self.player.cash += pay;
                    self.player.earned += pay;
                    self.say(format!("{name} destroyed. Bounty: {pay} cr"), now);
                }
                self.sync();
                self.notes_wait = Some(now + 2.0);
                self.notes.extend(missions::on_kill(&self.galaxy, &mut self.player, &name));
                self.notes.extend(story::on_kill(&self.galaxy, &mut self.player, &name));
            }
            Event::Docked { by_hand } => {
                self.sync();
                if by_hand {
                    self.player.cash += NEAT_LANDING;
                    self.player.earned += NEAT_LANDING;
                    self.notes.push_back(Note::new(
                        Tone::Work, "Landed by hand", &[&format!("Not many pilots still do that. The harbor pays you {NEAT_LANDING} cr for the show.")],
                    ));
                }
                self.dock(now);
            }
            Event::Died => {
                self.sync();
                economy::lose_ship(&mut self.player);
                self.save(now);
                self.screen = Screen::Dead;
            }
            _ => {}
        }
    }

    fn dock(&mut self, now: f64) {
        self.player.docked = true;
        self.player.last_dock = self.player.at;
        self.screen = Screen::Station;
        self.pilot.release();
        let at = self.at();
        self.notes.extend(missions::on_docked(&self.galaxy, &mut self.player));
        // One fact at a time, so that there is a reason to come back.
        let new = facts::about(&self.galaxy, at).find(|(_, f)| !self.player.facts.contains(&fact_id(f)));
        if let Some((_, fact)) = new {
            self.player.facts.push(fact_id(fact));
            let mut note = Note::new(Tone::Fact, self.galaxy.systems[at].name.clone(), &[fact.text]);
            note.source = Some((fact.source, fact.url));
            self.notes.push_back(note);
        }
        self.save(now);
    }

    fn save(&mut self, now: f64) {
        if let Err(e) = self.store.save(&self.player) {
            self.say(format!("The game could not be saved: {e}"), now);
        }
    }

    fn arrive(&mut self, from: usize, to: usize, now: f64) {
        let is_new = !self.player.visited.contains(&self.galaxy.systems[to].id);
        let (distance, extra) = jump_cost(&self.galaxy, &self.player, from, to);
        let mut rng = Rng::of(&[self.player.seed, self.player.jumps as u64, 1]);
        let used = distance + extra * rng.unit();
        self.player.fuel = (self.player.fuel - used).max(0.0);
        self.player.jumps += 1;
        self.player.at = self.galaxy.systems[to].id;
        self.player.docked = false;
        if is_new {
            self.player.visited.push(self.player.at);
            self.player.cash += DISCOVERY;
            self.player.earned += DISCOVERY;
        }
        let story_foes = story::foes_here(&self.galaxy, &self.player);
        let ambush = !story_foes.is_empty() && !self.player.story.has_watched;
        let mut foes = if story_foes.is_empty() { missions::foes_here(&self.galaxy, &self.player) } else { story_foes };
        if foes.is_empty() {
            foes = pirates(&self.player, &mut rng);
        }
        let heading = self.galaxy.systems[to].pos.sub(self.galaxy.systems[from].pos);
        self.world = new_world(&self.galaxy, &self.player, false, heading, &foes, ambush);
        self.world.ship.att = self.look;
        self.screen = Screen::Flight;
        self.pilot.release();
        let name = self.galaxy.systems[to].name.clone();
        self.say(if is_new { format!("{name}: first visit, +{DISCOVERY} cr") } else { name }, now);
        self.notes.extend(story::on_arrival(&self.galaxy, &mut self.player));
        self.save(now);
    }

    fn obey(&mut self, command: Command, now: f64) {
        match command {
            Command::NewGame => {
                // The clock is the only thing that differs from game to game.
                let seed = Rng::of(&[now.to_bits(), self.last.to_bits()]).next();
                self.player = Player { seed, story: story::begin(&self.galaxy, seed), ..Player::default() };
                self.chart = chart::Chart::new(&self.galaxy, &self.player);
                self.screens = Default::default();
                self.screen = Screen::Station;
                self.notes.clear();
                self.notes.extend(screens::prologue());
                self.notes.extend(story::on_arrival(&self.galaxy, &mut self.player));
                self.save(now);
            }
            Command::Continue => {
                if let Some(saved) = self.saved.take() {
                    self.player = saved;
                    self.chart = chart::Chart::new(&self.galaxy, &self.player);
                    if self.player.docked { self.screen = Screen::Station } else { self.launch(true) }
                }
            }
            Command::Launch => {
                self.player.docked = false;
                self.launch(true);
            }
            Command::OpenChart => {
                self.pilot.release();
                if !matches!(self.screen, Screen::Station) {
                    self.sync();
                }
                self.chart.open(&self.galaxy, &self.player);
                self.screen = Screen::Chart { is_docked: self.player.docked };
            }
            Command::Back => {
                if self.is_paused {
                    self.is_paused = false;
                } else if let Screen::Chart { is_docked } = self.screen {
                    self.screen = if is_docked { Screen::Station } else { Screen::Flight };
                    // Fuel can have been bought or brought meanwhile.
                    self.world.fuel = self.player.fuel;
                }
            }
            Command::Jump(to) => {
                let from = self.at();
                if can_jump(&self.galaxy, &self.player, from, to) {
                    if self.player.docked {
                        self.world = new_world(&self.galaxy, &self.player, true, self.look.forward, &[], false);
                    }
                    self.pilot.release();
                    self.screen = Screen::Jump(Travel { from, to, t: 0.0 });
                }
            }
            Command::Sight(star) => {
                let notes = missions::sight(&self.galaxy, &mut self.player, star);
                self.notes.extend(notes);
            }
            Command::NextNote => {
                self.notes.pop_front();
                self.pilot.release();
            }
            Command::WakeUp => {
                self.player.docked = true;
                self.screen = Screen::Station;
            }
            Command::End(ending) => {
                let notes = story::finish(&self.galaxy, &mut self.player, ending);
                self.notes.extend(notes);
                self.save(now);
            }
            Command::Save => self.save(now),
            Command::Leave => {}
        }
    }

    fn launch(&mut self, launched: bool) {
        // Whoever waits because of the story or a job is still there.
        let story_foes = story::foes_here(&self.galaxy, &self.player);
        let ambush = !story_foes.is_empty() && !self.player.story.has_watched;
        let foes = if story_foes.is_empty() { missions::foes_here(&self.galaxy, &self.player) } else { story_foes };
        self.world = new_world(&self.galaxy, &self.player, launched, self.look.forward, &foes, ambush);
        self.look = self.world.ship.att;
        self.screen = Screen::Flight;
        self.pilot.release();
    }
}

/// How the map looks during the game.
fn set_look(s: &mut Gaia3DSettings) {
    let haze = s.night_haze_quality.min(1.0);
    *s = Gaia3DSettings {
        realistic_photometry: true,
        night_glow: StarGlow::Round,
        night_glow_strength: 0.6,
        night_haze_quality: haze,
        // Light that spills over the instruments would make them hard to read.
        night_lights_menus: false,
        night_resolution: s.night_resolution,
        night_tone: s.night_tone,
        project_stars_on_gpu: s.project_stars_on_gpu,
        missing_viz_mode: MissingDataVizMode::Off,
        error_bar_mode: ErrorBarMode::Off,
        show_data_end: false,
        show_landmarks: false,
        show_constellations: false,
        show_galactic_grid: false,
        show_cutoff_rings: false,
        show_hud: false,
        ..Default::default()
    };
}

/// How much of the way the ship has made, some seconds after a jump has begun.
fn way(t: f64) -> f64 {
    let t = ((t - CHARGE_S) / FLIGHT_S).clamp(0.0, 1.0);
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

fn fact_id(fact: &facts::Fact) -> u64 {
    // FNV-1a, which stays the same in all versions.
    fact.text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

/// The distance in parsecs, and how much more a jump can need because the distance is not known well.
pub fn jump_cost(galaxy: &Galaxy, player: &Player, from: usize, to: usize) -> (f64, f64) {
    let was_there = player.visited.contains(&galaxy.systems[to].id);
    let extra = if was_there { 0.0 } else { missions::known_error(galaxy, player, to).min(5.0) };
    (galaxy.distance(from, to), extra)
}

pub fn can_jump(galaxy: &Galaxy, player: &Player, from: usize, to: usize) -> bool {
    let (distance, _) = jump_cost(galaxy, player, from, to);
    from != to && distance <= economy::fit(player).range && distance <= player.fuel
}

/// Every station is where its star gives as much light as the Sun gives to the Earth. So the star looks larger the cooler it is:
/// its brightness per area grows with the fourth power of the temperature (Stefan-Boltzmann law).
fn star_effects(system: &System) -> StarEffects {
    let physics = system.physics();
    let sun_radius = 0.004_65;
    // Without a published relation for such a star, a rough guess, which only decides how large the disc is drawn.
    let guess = match system.star.bp_rp {
        c if c > 1.5 => 3700.0,
        c if c < 0.0 => 15_000.0,
        _ => 5772.0,
    };
    let size = sun_radius * (5772.0 / physics.temperature.unwrap_or(guess)).powi(2);
    StarEffects {
        scoop: (0.5 * physics.luminosity.powf(0.25)).clamp(0.3, 4.0),
        heat: (8.0 * physics.luminosity.powf(0.1)).clamp(6.0, 22.0),
        shield: if system.kind == stars::Kind::Blue { 0.5 } else { 1.0 },
        size,
    }
}

fn new_world(galaxy: &Galaxy, player: &Player, launched: bool, heading: Vec3, foes: &[(Craft, String)], ambush: bool) -> World {
    let system = &galaxy.systems[galaxy.find(player.at).unwrap_or(0)];
    World::new(Start {
        fit: economy::fit(player),
        hull: player.hull,
        fuel: player.fuel,
        missiles: player.missiles,
        has_scoop: player.scoop,
        launched,
        heading,
        foes,
        ambush,
        star: star_effects(system),
        seed: player.seed ^ system.id ^ ((player.jumps as u64) << 48),
    })
}

/// Who waits for a ship that is worth it. Nobody at first.
fn pirates(player: &Player, rng: &mut Rng) -> Vec<(Craft, String)> {
    if player.jumps < 3 || !rng.chance(0.3) {
        return vec![];
    }
    const NAMES: [&str; 10] =
        ["Magpie", "Sly Margin", "Red Shift", "Dark Matter", "Gibbous", "Hard Vacuum", "Occam", "Null Result", "Perihelion", "Outlier"];
    let most = 1 + player.drive.min(2) as usize;
    let first = rng.below(NAMES.len());
    (0..1 + rng.below(most))
        .map(|i| {
            let is_lancer = player.drive > 0 && rng.chance(0.4);
            (if is_lancer { Craft::Lancer } else { Craft::Dart }, NAMES[(first + i) % NAMES.len()].to_string())
        })
        .collect()
}
