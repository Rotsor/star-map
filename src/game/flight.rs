//! Flying and fighting near a station. Lengths are in meters and times in seconds. Directions are galactic, like on the map.

use super::economy::Fit;
use super::input::Input;
use super::math::{Attitude, Rng};
use crate::wcs::Vec3;
use serde::{Deserialize, Serialize};

/// The front face of the station, which has the slot, is this far from its middle, as a part of its radius.
pub const FACE: f64 = 125.0 / 160.0;
/// Half the size of the slot along `right` and `up` of the station, as parts of its radius. A bit more than one can see.
pub const SLOT: [f64; 2] = [0.24, 0.11];
/// Faster ships do not get in, in meters per second.
pub const SLOT_SPEED: f64 = 65.0;
/// The roll has to fit to the slot as well as this, in radians.
pub const SLOT_ROLL: f64 = 20.0 * DEG;
pub const LASER_RANGE: f64 = 1200.0;
pub const MAX_SPEED: f64 = 200.0;

const DEG: f64 = std::f64::consts::PI / 180.0;
const ACCEL: f64 = 80.0;
const BOOST_SPEED: f64 = 320.0;
const BOOST_S: f64 = 2.0;
const BOOST_WAIT_S: f64 = 8.0;
/// Pitch, roll and yaw per second.
const TURN: [f64; 3] = [70.0 * DEG, 120.0 * DEG, 30.0 * DEG];
const TURN_SMOOTH_S: f64 = 0.13;
const SHOT_S: f64 = 0.25;
const SHOT_HEAT: f64 = 7.0;
const LASER_COOLING: f64 = 12.0;
const LASER_READY: f64 = 40.0;
/// Exact aim is hard with keys, so near misses at enemies count too.
const AIM_ASSIST: f64 = 3.0 * DEG;
const MISSILE_DAMAGE: f64 = 50.0;
const MISSILE_SPEED: f64 = 450.0;
const SHIELD_PAUSE_S: f64 = 4.0;
const SHIELD_RATE: f64 = 3.0;
const FOE_RANGE: f64 = 800.0;
const FOE_AIM: f64 = 12.0 * DEG;
const FOE_SHOT_S: f64 = 1.0 / 1.5;
const BOSS_HULL: f64 = 300.0;
/// Nobody lands with pirates as near as this, or flies to the star with them as near as that.
const DOCK_PEACE: f64 = 3000.0;
const SKIM_PEACE: f64 = 6000.0;
const SKIM_S: f64 = 2.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Craft {
    /// Small and nimble.
    Dart,
    Lancer,
    /// Slow and tough.
    Hulk,
    /// Peaceful.
    Trader,
}

impl Craft {
    pub fn hull(self) -> f64 {
        match self { Craft::Dart => 40.0, Craft::Lancer => 60.0, Craft::Hulk => 160.0, Craft::Trader => 70.0 }
    }

    /// Meters per second, and radians per second.
    fn agility(self) -> (f64, f64) {
        let (speed, turn) = match self {
            Craft::Dart => (220.0, 90.0),
            Craft::Lancer => (180.0, 60.0),
            Craft::Hulk => (110.0, 30.0),
            Craft::Trader => (90.0, 25.0),
        };
        (speed, turn * DEG)
    }

    /// Damage of a shot, and how often one hits from half of the range. The turret of a Hulk always aims, but not well.
    fn gun(self) -> (f64, f64) {
        match self { Craft::Dart => (8.0, 0.4), Craft::Lancer => (11.0, 0.45), Craft::Hulk => (9.0, 0.22), Craft::Trader => (0.0, 0.0) }
    }

    /// Meters from the middle to about where it ends.
    pub fn radius(self) -> f64 {
        match self { Craft::Dart => 9.0, Craft::Lancer => 11.0, Craft::Hulk => 20.0, Craft::Trader => 16.0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Body {
    pub pos: Vec3,
    pub vel: Vec3,
    pub att: Attitude,
}

#[derive(Debug, Clone)]
pub struct Other {
    pub craft: Craft,
    pub name: String,
    pub body: Body,
    pub hull: f64,
    pub max_hull: f64,
    pub is_hostile: bool,
    /// It hides in the glare of the star, and is on no instrument, until it attacks.
    pub is_hidden: bool,
    /// When it was hit last, for a flash.
    pub hit_at: f64,
    /// For the AI.
    pub plan: Plan,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Plan {
    pub mode: u8,
    pub until: f64,
    pub next_shot: f64,
    pub jink: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct Station {
    pub pos: Vec3,
    /// `forward` points out of the slot. It rolls around that.
    pub att: Attitude,
    pub radius: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct Beam {
    pub from: Vec3,
    pub to: Vec3,
    pub at: f64,
    pub is_mine: bool,
    pub hit: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Blast {
    pub pos: Vec3,
    pub at: f64,
    pub size: f64,
    pub seed: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct Missile {
    pub body: Body,
    pub target: usize,
    pub until: f64,
}

/// What a ship is doing, in `Plan::mode`.
const ATTACK: u8 = 0;
/// Gaining distance after a pass.
const EXTEND: u8 = 1;
/// Out of the line of fire.
const JINK: u8 = 2;
const HIDE: u8 = 3;
const TRADE: u8 = 4;
const FLEE: u8 = 5;

/// The way into the station: a Bezier curve, and the speed along it at both ends.
#[derive(Debug, Clone, Copy)]
struct Way {
    points: [Vec3; 4],
    done_s: f64,
    total_s: f64,
    ends: [f64; 2],
    /// Where the stick was. The mouse can hold it somewhere all the time, so only moving it takes over.
    stick: [f64; 3],
}

impl Way {
    fn at(&self, u: f64) -> Vec3 {
        let (v, [a, b, c, d]) = (1.0 - u, self.points);
        a.scale(v * v * v).add(b.scale(3.0 * v * v * u)).add(c.scale(3.0 * v * u * u)).add(d.scale(u * u * u))
    }

    fn now(&self) -> Vec3 {
        let s = (self.done_s / self.total_s).min(1.0);
        let (s2, s3) = (s * s, s * s * s);
        self.at((self.ends[0] * (s - 2.0 * s2 + s3) + 3.0 * s2 - 2.0 * s3 + self.ends[1] * (s3 - s2)).clamp(0.0, 1.0))
    }
}

/// How the star of the system acts on the ship.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StarEffects {
    /// Parsecs of fuel per second close to it.
    pub scoop: f64,
    /// Heat per second close to it.
    pub heat: f64,
    /// Factor for how fast shields recover.
    pub shield: f64,
    /// The radius of its disc in the sky as seen from the station, in radians.
    pub size: f64,
}

pub struct World {
    pub time: f64,
    pub ship: Body,
    /// From 0 to 1.
    pub throttle: f64,
    pub speed: f64,
    /// How fast the ship turns now, in radians per second: pitch, roll, yaw.
    pub turning: [f64; 3],
    /// Seconds of boost that are left, and until the next one.
    pub boost: f64,
    pub boost_wait: f64,
    pub shield: f64,
    pub hull: f64,
    /// Fuel in parsecs.
    pub fuel: f64,
    pub missiles: u32,
    /// From 0 to 100. The laser stops at 100 until it is cooler.
    pub laser_heat: f64,
    pub laser_locked: bool,
    pub next_shot: f64,
    /// Heat of the hull from the star, from 0 to 100 and more.
    pub hull_heat: f64,
    /// 0 is at the station, and 1 is as close to the star as it gets.
    pub skim: f64,
    /// When the ship was hurt last.
    pub hurt_at: f64,
    pub station: Station,
    pub others: Vec<Other>,
    pub beams: Vec<Beam>,
    pub blasts: Vec<Blast>,
    pub flying: Vec<Missile>,
    /// Index in `others`.
    pub target: Option<usize>,
    pub sun: Vec3,
    pub star: StarEffects,
    pub fit: Fit,
    pub has_scoop: bool,
    pub is_docking: bool,
    pub rng: Rng,
    way: Option<Way>,
    /// Away from what the ship has hit, in meters per second.
    push: Vec3,
    bumped_at: f64,
    /// Seconds close to the star.
    lingered: f64,
    /// The pilot was told about it, until the key is released.
    told_skim: bool,
    told_full: bool,
    /// Docked or dead.
    is_over: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Fired,
    /// The laser of the player has hit something.
    Hit,
    /// The player was hit.
    Hurt { shield_is_down: bool },
    Killed { name: String, craft: Craft, was_hostile: bool },
    Docked { by_hand: bool },
    Bumped,
    Overheated,
    Died,
    /// Something to say on the screen for a moment.
    Say(&'static str),
}

pub struct Start<'a> {
    pub fit: Fit,
    pub hull: f64,
    pub fuel: f64,
    pub missiles: u32,
    pub has_scoop: bool,
    /// The ship comes out of the station instead of out of a jump.
    pub launched: bool,
    /// Where the ship points after a jump.
    pub heading: Vec3,
    pub foes: &'a [(Craft, String)],
    /// The first one hides.
    pub ambush: bool,
    pub star: StarEffects,
    pub seed: u64,
}

/// Some direction at a right angle to this one.
fn across(direction: Vec3, angle: f64) -> Vec3 {
    Attitude::towards(direction).out(Vec3::new(angle.cos(), angle.sin(), 0.0))
}

fn mix(a: Vec3, b: Vec3, t: f64) -> Vec3 {
    a.add(b.sub(a).scale(t))
}

/// How far the nose is from this direction, in radians.
fn off_nose(att: Attitude, direction: Vec3) -> f64 {
    let d = att.into(direction);
    d.x.hypot(d.y).atan2(d.z)
}

/// Turn the nose towards a direction by at most `most`, and lean into the turn by at most `lean`.
fn steered(att: Attitude, direction: Vec3, most: f64, lean: f64) -> Attitude {
    let d = att.into(direction);
    let h = d.x.hypot(d.y);
    let off = h.atan2(d.z);
    // Straight behind, all ways are as good: up.
    let (x, y) = if h > 1e-9 { (d.x / h, d.y / h) } else { (0.0, 1.0) };
    let step = off.min(most);
    let roll = if off > 4.0 * DEG { x.atan2(y).clamp(-lean, lean) } else { 0.0 };
    att.turned(step * y, 0.0, step * x).turned(0.0, roll, 0.0)
}

impl World {
    /// The first foe is a boss with a stronger hull if it hides, or if it is a Hulk that has others with it.
    pub fn new(start: Start) -> Self {
        let mut rng = Rng::of(&[start.seed]);
        let att = Attitude::towards(start.heading);
        // The star is on one side and the station on the other, so that they cannot cover each other. Both are in view.
        let side = if rng.chance(0.5) { 0.0 } else { 180.0 };
        let mut near_nose = |off: [f64; 2], side: f64| {
            let (off, a) = (rng.between(off[0], off[1]) * DEG, (side + rng.between(-25.0, 25.0)) * DEG);
            att.out(Vec3::new(off.sin() * a.cos(), off.sin() * a.sin(), off.cos()))
        };
        let sun = near_nose([36.0, 45.0], side);
        let to_station = near_nose([7.0, 11.0], side + 180.0);
        let radius = 160.0;
        let station = if start.launched {
            Station { pos: att.forward.scale(-(FACE * radius + 50.0)), att, radius }
        } else {
            // The slot can be seen, but one has to fly around a bit to get in front of it.
            let facing = mix(to_station.scale(-1.0), across(to_station, rng.between(0.0, 6.3)), rng.between(0.2, 0.5));
            Station { pos: to_station.scale(rng.between(4000.0, 5000.0)), att: Attitude::towards(facing), radius }
        };
        let mut others = vec![];
        for (i, (craft, name)) in start.foes.iter().enumerate() {
            let is_hidden = i == 0 && start.ambush;
            let is_boss = is_hidden || (i == 0 && *craft == Craft::Hulk && start.foes.len() > 1);
            let away = mix(att.forward, across(att.forward, rng.between(0.0, 6.3)), rng.between(0.1, 0.5)).normalize();
            let pos = if is_hidden { sun.scale(2200.0) } else { away.scale(rng.between(1500.0, 2500.0)) };
            let mut o = other(*craft, name.clone(), pos, pos.scale(-1.0));
            (o.is_hostile, o.is_hidden) = (true, is_hidden);
            if is_boss {
                (o.hull, o.max_hull) = (BOSS_HULL, BOSS_HULL);
            }
            if is_hidden {
                (o.plan.mode, o.plan.until) = (HIDE, rng.between(9.0, 14.0));
            }
            o.plan.jink = rng.between(0.0, 6.3);
            o.plan.next_shot = 1.5;
            others.push(o);
        }
        if rng.chance(0.5) {
            const NAMES: [&str; 6] = ["Patience", "Long Haul", "Second Moon", "Slow Light", "Fair Copy", "Kepler's Third"];
            let out = station.att.out(across(Vec3::new(0.0, 0.0, 1.0), rng.between(0.0, 6.3)).add(Vec3::new(0.0, 0.0, 1.0)));
            let mut o = other(Craft::Trader, NAMES[rng.below(NAMES.len())].into(), station.pos.add(out.scale(700.0)), out);
            o.plan.mode = TRADE;
            others.push(o);
        }
        let speed = 0.5 * MAX_SPEED;
        Self {
            time: 0.0,
            ship: Body { pos: Vec3::default(), vel: att.forward.scale(speed), att },
            throttle: 0.5, speed, turning: [0.0; 3], boost: 0.0, boost_wait: 0.0,
            shield: start.fit.shield, hull: start.hull.max(1.0), fuel: start.fuel, missiles: start.missiles,
            laser_heat: 0.0, laser_locked: false, next_shot: 0.0, hull_heat: 0.0, skim: 0.0, hurt_at: -100.0,
            station, others, beams: vec![], blasts: vec![], flying: vec![], target: None, sun,
            star: start.star, fit: start.fit, has_scoop: start.has_scoop, is_docking: false, rng,
            way: None, push: Vec3::default(), bumped_at: -100.0, lingered: 0.0, told_skim: false, told_full: false, is_over: false,
        }
    }

    pub fn foes_left(&self) -> usize {
        self.others.iter().filter(|o| o.is_hostile).count()
    }

    /// Meters to the nearest enemy that the instruments show.
    pub fn nearest_foe(&self) -> Option<f64> {
        self.foes().map(|i| self.distance(i)).min_by(f64::total_cmp)
    }

    /// How far the ship has to roll until its wings fit into the slot, in radians. Upside down is fine too.
    pub fn slot_roll(&self) -> f64 {
        let r = self.ship.att.into(self.station.att.right);
        let a = -r.y.atan2(r.x);
        a - (a / std::f64::consts::PI).round() * std::f64::consts::PI
    }

    /// The indices of the enemies that can be seen.
    fn foes(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.others.len()).filter(|&i| self.others[i].is_hostile && !self.others[i].is_hidden)
    }

    fn distance(&self, i: usize) -> f64 {
        self.others[i].body.pos.sub(self.ship.pos).norm()
    }

    /// Move everything on by `dt`, which can be up to 0.05 s. After docking or dying nothing moves any more.
    pub fn step(&mut self, input: &Input, dt: f64) -> Vec<Event> {
        let mut events = vec![];
        if self.is_over {
            return events;
        }
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.05) } else { 0.0 };
        self.time += dt;
        let clean = |x: f32| if x.is_finite() { x.clamp(-1.0, 1.0) as f64 } else { 0.0 };
        let stick = [clean(input.pitch), clean(input.roll), clean(input.yaw)];

        if input.next_target {
            self.choose_target();
        }
        if input.dock {
            self.toggle_docking(stick, &mut events);
        }
        self.station.att = self.station.att.turned(0.0, 6.0 * DEG * dt, 0.0);
        self.fly(input, stick, clean(input.throttle), dt);
        if self.way.is_some_and(|w| w.done_s >= w.total_s) {
            return self.dock(false, events);
        }
        if self.way.is_none() && self.skim < 0.3 && self.touch_station(&mut events) {
            return self.dock(true, events);
        }
        if input.missile {
            self.launch_missile(&mut events);
        }
        self.shoot(input.fire && self.way.is_none(), dt, &mut events);
        self.move_missiles(dt, &mut events);
        // Taken out, so that they can act on the rest.
        let mut others = std::mem::take(&mut self.others);
        let places: Vec<Vec3> = others.iter().map(|o| o.body.pos).collect();
        for (i, o) in others.iter_mut().enumerate() {
            self.move_other(i, o, &places, dt, &mut events);
        }
        self.others = others;
        while let Some(i) = self.others.iter().position(|o| o.hull <= 0.0) {
            self.remove(i, &mut events);
        }
        self.visit_star(input.skim, dt, &mut events);
        if self.time - self.hurt_at > SHIELD_PAUSE_S {
            self.shield = (self.shield + SHIELD_RATE * self.star.shield * dt).min(self.fit.shield);
        }
        let now = self.time;
        self.beams.retain(|b| now - b.at < 0.15);
        self.blasts.retain(|b| now - b.at < 1.5);
        if self.target.is_none() {
            self.target = self.foes().min_by(|&a, &b| self.distance(a).total_cmp(&self.distance(b)));
        }
        if self.hull <= 0.0 {
            self.hull = 0.0;
            self.is_over = true;
            self.blast(self.ship.pos, 40.0);
            events.push(Event::Died);
        }
        events
    }

    /// The next enemy, or anybody if there is none.
    fn choose_target(&mut self) {
        let mut all: Vec<usize> = self.foes().collect();
        if all.is_empty() {
            all = (0..self.others.len()).filter(|&i| !self.others[i].is_hidden).collect();
        }
        let next = self.target.and_then(|t| all.iter().find(|&&i| i > t));
        self.target = next.or(all.first()).copied();
    }

    fn dock(&mut self, by_hand: bool, mut events: Vec<Event>) -> Vec<Event> {
        (self.is_over, self.is_docking, self.way) = (true, false, None);
        events.push(Event::Docked { by_hand });
        events
    }

    fn stop_docking(&mut self) {
        (self.is_docking, self.way) = (false, None);
        self.speed = self.speed.min(MAX_SPEED);
        self.throttle = (self.speed / MAX_SPEED).max(0.3);
    }

    fn toggle_docking(&mut self, stick: [f64; 3], events: &mut Vec<Event>) {
        if self.is_docking {
            self.stop_docking();
            return events.push(Event::Say("Docking computer off"));
        }
        if self.nearest_foe().is_some_and(|d| d < DOCK_PEACE) {
            return events.push(Event::Say("No clearance to land while pirates are near"));
        }
        let (s, pos) = (self.station, self.ship.pos);
        let end = s.pos.add(s.att.forward.scale(FACE * s.radius));
        let distance = end.sub(pos).norm();
        let total_s = 4.5 + 3.5 * (distance / 4000.0).min(1.0);
        let lead = (1.2 * self.speed).max(100.0);
        let before = (0.35 * distance).max(400.0);
        let local = s.att.into(pos.sub(s.pos));
        let h = local.x.hypot(local.y);
        let outwards = if h > 1.0 { s.att.right.scale(local.x / h).add(s.att.up.scale(local.y / h)) } else { s.att.right };
        let mut way = Way {
            points: [pos, pos.add(self.ship.att.forward.scale(lead)), end.add(s.att.forward.scale(before)), end],
            done_s: 0.0, total_s, ends: [0.0, 45.0 * total_s / (3.0 * before)], stick,
        };
        // Around the station if it is in the way, and in a bow instead of on the spot if the ship points away.
        let first = way.points[1];
        let is_free = |way: &Way| (1..30).all(|i| {
            let p = s.att.into(way.at(i as f64 / 30.0).sub(s.pos));
            p.norm() > s.radius + 30.0 || p.z > FACE * s.radius
        });
        let mut aside = if self.ship.att.forward.dot(s.pos.sub(pos)) < 0.0 { 500.0 } else { 0.0 };
        loop {
            way.points[1] = first.add(outwards.scale(aside));
            if aside > 5000.0 || is_free(&way) {
                break;
            }
            aside = 1.6 * aside + 300.0;
        }
        // Then the speed does not jump at the start. At the other end it is right for the slot.
        way.ends[0] = self.speed * total_s / (3.0 * way.points[1].sub(pos).norm());
        (self.way, self.is_docking, self.boost) = (Some(way), true, 0.0);
    }

    fn fly(&mut self, input: &Input, stick: [f64; 3], throttle: f64, dt: f64) {
        self.boost_wait = (self.boost_wait - dt).max(0.0);
        self.boost = (self.boost - dt).max(0.0);
        if let Some(way) = &mut self.way {
            let mut takes_over = false;
            for (now, was) in stick.iter().zip(&mut way.stick) {
                takes_over |= now.abs() > 0.25 && (now - *was).abs() > 0.4;
                if now.abs() < was.abs() {
                    *was = *now;
                }
            }
            if takes_over {
                self.stop_docking();
            }
        }
        if let Some(way) = &mut self.way {
            way.done_s += dt;
            let (s, before, after) = (way.done_s / way.total_s, self.ship.pos, way.now());
            self.turning = [0.0; 3];
            self.ship.pos = after;
            if dt > 0.0 {
                self.ship.vel = after.sub(before).scale(1.0 / dt);
                self.speed = self.ship.vel.norm();
            }
            // Look along the way, but softly, and turn the wings like the slot.
            let ahead = if s > 0.6 { self.station.att.forward.scale(-1.0) } else { self.ship.vel };
            if self.speed > 1.0 {
                let off = off_nose(self.ship.att, ahead);
                self.ship.att = steered(self.ship.att, ahead, (5.0 * off).min(150.0 * DEG) * dt, 0.0);
            }
            if s > 0.4 {
                self.ship.att = self.ship.att.turned(0.0, (4.0 * self.slot_roll()).clamp(-100.0 * DEG, 100.0 * DEG) * dt, 0.0);
            }
            return;
        }
        let k = 1.0 - (-dt / TURN_SMOOTH_S).exp();
        for i in 0..3 {
            self.turning[i] += (stick[i] * TURN[i] - self.turning[i]) * k;
        }
        let [pitch, roll, yaw] = self.turning.map(|t| t * dt);
        self.ship.att = self.ship.att.turned(pitch, roll, yaw);
        self.throttle = (self.throttle + 0.6 * throttle * dt).clamp(0.0, 1.0);
        if input.boost && self.boost_wait <= 0.0 {
            (self.boost, self.boost_wait) = (BOOST_S, BOOST_S + BOOST_WAIT_S);
        }
        let (wanted, accel) = if self.boost > 0.0 { (BOOST_SPEED, 4.0 * ACCEL) } else { (self.throttle * MAX_SPEED, ACCEL) };
        self.speed += (wanted - self.speed).clamp(-accel * dt, accel * dt);
        self.push = self.push.scale((-2.0 * dt).exp());
        self.ship.vel = self.ship.att.forward.scale(self.speed).add(self.push);
        // Close to the star the ship is far from the station, and it does not get lost there.
        self.ship.pos = self.ship.pos.add(self.ship.vel.scale(dt * (1.0 - self.skim)));
    }

    /// Whether the ship got into the slot. If it hits the station anywhere else, it bounces off.
    fn touch_station(&mut self, events: &mut Vec<Event>) -> bool {
        let s = self.station;
        let p = s.att.into(self.ship.pos.sub(s.pos));
        let (face, d) = (FACE * s.radius, p.norm());
        if d >= s.radius || p.z >= face {
            return false;
        }
        let is_in_slot = p.x.abs() < SLOT[0] * s.radius && p.y.abs() < SLOT[1] * s.radius && face - p.z < 30.0;
        if is_in_slot {
            let fits = self.slot_roll().abs() < SLOT_ROLL && self.ship.att.forward.dot(s.att.forward) < -0.8;
            if fits && self.speed < SLOT_SPEED {
                return true;
            }
            events.push(Event::Say(if fits { "Too fast for the slot" } else { "Turn with the slot to fit in" }));
        }
        // Out where it is nearest.
        let (front, side) = (face - p.z, s.radius - d);
        let (normal, depth) = if front < side { (s.att.forward, front) } else { (s.att.out(p).normalize(), side) };
        self.ship.pos = self.ship.pos.add(normal.scale(depth + 1.0));
        self.bump(normal, events);
        false
    }

    fn bump(&mut self, normal: Vec3, events: &mut Vec<Event>) {
        self.push = normal.scale(50.0 + 0.4 * self.speed);
        if self.time - self.bumped_at > 0.7 {
            self.bumped_at = self.time;
            events.push(Event::Bumped);
            self.hurt(4.0 + 0.08 * self.speed, events);
        }
        self.boost = 0.0;
        self.speed *= 0.3;
        self.throttle = self.throttle.min(0.3);
    }

    fn hurt(&mut self, damage: f64, events: &mut Vec<Event>) {
        let rest = (damage - self.shield).max(0.0);
        self.shield = (self.shield - damage).max(0.0);
        self.hull -= rest;
        self.hurt_at = self.time;
        events.push(Event::Hurt { shield_is_down: self.shield <= 0.0 });
    }

    /// One can hide behind the station.
    fn station_between(&self, a: Vec3, b: Vec3) -> bool {
        let (ab, ac) = (b.sub(a), self.station.pos.sub(a));
        let t = (ac.dot(ab) / ab.dot(ab).max(1e-9)).clamp(0.0, 1.0);
        ac.sub(ab.scale(t)).norm() < 0.85 * self.station.radius
    }

    fn blast(&mut self, pos: Vec3, size: f64) {
        let seed = self.rng.next();
        self.blasts.push(Blast { pos, at: self.time, size, seed });
    }

    fn shoot(&mut self, fire: bool, dt: f64, events: &mut Vec<Event>) {
        self.laser_heat = (self.laser_heat - LASER_COOLING * dt).max(0.0);
        self.laser_locked &= self.laser_heat > LASER_READY;
        if !fire || self.laser_locked || self.time < self.next_shot {
            return;
        }
        self.next_shot = self.time + SHOT_S;
        self.laser_heat += SHOT_HEAT;
        if self.laser_heat >= 100.0 {
            (self.laser_heat, self.laser_locked) = (100.0, true);
            events.push(Event::Say("The laser is too hot"));
        }
        events.push(Event::Fired);
        let Body { pos, att, .. } = self.ship;
        // The help is only for enemies: nobody hits a peaceful ship by accident.
        let hit = (0..self.others.len())
            .filter(|&i| !self.others[i].is_hidden && self.distance(i) < LASER_RANGE)
            .filter_map(|i| {
                let o = &self.others[i];
                let wide = (o.craft.radius() / self.distance(i).max(1.0)).atan() + if o.is_hostile { AIM_ASSIST } else { 0.0 };
                let off = off_nose(att, o.body.pos.sub(pos));
                (off < wide && !self.station_between(pos, o.body.pos)).then_some((i, off))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));
        let side = if (self.time / SHOT_S) as i64 % 2 == 0 { 4.0 } else { -4.0 };
        let to = hit.map_or(pos.add(att.forward.scale(LASER_RANGE)), |(i, _)| self.others[i].body.pos);
        self.beams.push(Beam { from: pos.add(att.out(Vec3::new(side, -3.0, 3.0))), to, at: self.time, is_mine: true, hit: hit.is_some() });
        if let Some((i, _)) = hit {
            self.blast(to, 3.0);
            // Beams get wider, so it is worth to come close.
            let far = ((self.distance(i) - 500.0) / (LASER_RANGE - 500.0)).clamp(0.0, 1.0);
            self.damage(i, self.fit.laser_damage * (1.0 - 0.6 * far), events);
        }
    }

    /// The player has hit it.
    fn damage(&mut self, i: usize, damage: f64, events: &mut Vec<Event>) {
        events.push(Event::Hit);
        let o = &mut self.others[i];
        o.hull -= damage;
        o.hit_at = self.time;
        if o.craft == Craft::Trader {
            (o.plan.mode, o.plan.until) = (FLEE, self.time + 25.0);
        } else if o.plan.mode == ATTACK && self.rng.chance(0.2) {
            o.plan = Plan { mode: JINK, until: self.time + self.rng.between(0.9, 1.8), jink: self.rng.between(0.0, 6.3), ..o.plan };
        }
        if o.hull <= 0.0 {
            self.remove(i, events);
        }
    }

    /// It is destroyed. All indices after it change.
    fn remove(&mut self, i: usize, events: &mut Vec<Event>) {
        let o = self.others.remove(i);
        self.blast(o.body.pos, 2.5 * o.craft.radius());
        events.push(Event::Killed { name: o.name, craft: o.craft, was_hostile: o.is_hostile });
        let moved = |t: usize| (t != i).then_some(if t > i { t - 1 } else { t });
        self.target = self.target.and_then(moved);
        self.flying.retain_mut(|m| moved(m.target).map(|t| m.target = t).is_some());
    }

    fn launch_missile(&mut self, events: &mut Vec<Event>) {
        let target = self.target.filter(|&t| self.others.get(t).is_some_and(|o| o.is_hostile && !o.is_hidden));
        match target {
            _ if self.missiles == 0 => events.push(Event::Say("No missiles left")),
            None => events.push(Event::Say("The missile needs an enemy as its target")),
            Some(target) => {
                self.missiles -= 1;
                let att = self.ship.att;
                let body = Body { pos: self.ship.pos.add(att.out(Vec3::new(0.0, -6.0, 8.0))), vel: att.forward.scale(MISSILE_SPEED), att };
                self.flying.push(Missile { body, target, until: self.time + 10.0 });
                events.push(Event::Fired);
            }
        }
    }

    fn move_missiles(&mut self, dt: f64, events: &mut Vec<Event>) {
        let mut i = 0;
        while i < self.flying.len() {
            let m = &mut self.flying[i];
            let target = &self.others[m.target];
            let to = target.body.pos.sub(m.body.pos);
            m.body.att = steered(m.body.att, to, 150.0 * DEG * dt, 0.0);
            m.body.vel = m.body.att.forward.scale(MISSILE_SPEED);
            m.body.pos = m.body.pos.add(m.body.vel.scale(dt));
            let m = *m;
            let hits = to.norm() < target.craft.radius() + 12.0 + MISSILE_SPEED * dt;
            if hits || self.time > m.until || m.body.pos.sub(self.station.pos).norm() < self.station.radius {
                self.flying.remove(i);
                self.blast(m.body.pos, 12.0);
                if hits {
                    // This can remove other missiles with the same target, also before this one. They are only a step late then.
                    self.damage(m.target, MISSILE_DAMAGE, events);
                }
            } else {
                i += 1;
            }
        }
    }

    fn move_other(&mut self, index: usize, o: &mut Other, places: &[Vec3], dt: f64, events: &mut Vec<Event>) {
        let now = self.time;
        let rel = self.ship.pos.sub(o.body.pos);
        let distance = rel.norm().max(0.1);
        let to = rel.scale(1.0 / distance);
        let (mut max_speed, turn) = o.craft.agility();
        if o.plan.mode == HIDE {
            // It stays in the light, wherever the ship goes, and comes nearer. Whoever comes to it or turns to other things is attacked.
            if now > o.plan.until || distance < 900.0 || self.is_docking || self.skim > 0.3 {
                (o.is_hidden, o.plan.mode, o.plan.next_shot) = (false, ATTACK, now + 1.0);
                if self.is_docking {
                    self.stop_docking();
                }
                self.target = Some(index);
                events.push(Event::Say("A ship comes out of the glare of the star!"));
            } else {
                o.body.pos = self.ship.pos.add(self.sun.scale(distance - 70.0 * dt));
                o.body.att = Attitude::towards(self.sun.scale(-1.0));
                o.body.vel = o.body.att.forward.scale(70.0);
                return;
            }
        }
        if o.is_hostile && o.plan.mode != ATTACK && (now > o.plan.until || (o.plan.mode == EXTEND && distance > 750.0)) {
            (o.plan.mode, o.plan.until) = (ATTACK, now + 4.0);
        }
        // Two ships that turn after each other would do so forever. The foe gives up first, and tries again from farther away.
        if o.plan.mode == ATTACK {
            if off_nose(o.body.att, rel) < 40.0 * DEG || distance > 700.0 {
                o.plan.until = now + self.rng.between(2.0, 3.5);
            } else if now > o.plan.until {
                o.plan = Plan { mode: EXTEND, until: now + self.rng.between(4.0, 6.0), jink: self.rng.between(0.0, 6.3), ..o.plan };
            }
        }
        let closing = o.body.vel.sub(self.ship.vel).dot(to).max(0.0);
        let near = 110.0 + 0.2 * closing;
        if o.plan.mode == ATTACK && distance < near {
            // Past the ship, on the side where it is not.
            let miss = o.body.att.into(rel);
            let side = Attitude::towards(to).into(o.body.att.out(Vec3::new(-miss.x, -miss.y, 0.0)));
            let jink = side.y.atan2(side.x) + self.rng.between(-0.6, 0.6);
            o.plan = Plan { mode: EXTEND, until: now + self.rng.between(3.5, 5.5), jink, ..o.plan };
        }
        let mut speed = max_speed;
        let mut ahead = match o.plan.mode {
            ATTACK => {
                if distance > 2500.0 {
                    // It would be boring to wait for it.
                    max_speed *= 1.7;
                    speed = max_speed;
                } else if distance < 500.0 && self.ship.att.forward.dot(to) > 0.3 {
                    // Behind the ship it stays there.
                    speed = (self.speed + 0.4 * (distance - near - 40.0)).clamp(0.45 * max_speed, max_speed);
                }
                let weave = if distance > 450.0 { 0.25 * (1.7 * now + o.plan.jink).sin() } else { 0.0 };
                to.add(across(to, o.plan.jink).scale(weave))
            }
            EXTEND => {
                let t = ((distance - 100.0) / 300.0).clamp(0.0, 1.0);
                mix(across(to, o.plan.jink), to.scale(-1.0).add(across(to, o.plan.jink + now).scale(0.3)), t)
            }
            JINK => across(to, o.plan.jink).add(to.scale(0.3)),
            FLEE if now < o.plan.until => {
                speed = 1.8 * max_speed;
                to.scale(-1.0)
            }
            _ => {
                o.plan.mode = TRADE;
                // From one place around the station to the next.
                let s = self.station;
                let place = |k: f64| s.pos.add(across(s.att.forward, 2.4 * k).add(s.att.forward).scale(900.0));
                if place(o.plan.jink).sub(o.body.pos).norm() < 150.0 {
                    o.plan.jink += 1.0;
                }
                place(o.plan.jink).sub(o.body.pos)
            }
        }
        .normalize();
        for (i, p) in places.iter().enumerate() {
            let apart = o.body.pos.sub(*p);
            if i != index && apart.norm() < 90.0 {
                ahead = ahead.add(apart.normalize().scale(0.8));
            }
        }
        if o.craft == Craft::Trader && distance < 120.0 {
            ahead = ahead.sub(to);
        }
        // Around the station.
        let (station, r) = (self.station.pos.sub(o.body.pos), self.station.radius);
        let along = station.dot(ahead.normalize());
        let beside = ahead.normalize().scale(along).sub(station);
        if station.norm() < r + 60.0 {
            ahead = station.normalize().scale(-1.0);
        } else if along > 0.0 && station.norm() < r + 5.0 * speed && beside.norm() < r + 80.0 {
            let out = if beside.norm() > 1.0 { beside.normalize() } else { across(station, 0.0) };
            ahead = ahead.normalize().scale(0.4).add(out);
        }
        let was = o.body.vel.norm();
        let speed = was + (speed - was).clamp(-90.0 * dt, 90.0 * dt);
        o.body.att = steered(o.body.att, ahead, turn * dt, 2.0 * turn * dt);
        o.body.vel = o.body.att.forward.scale(speed);
        o.body.pos = o.body.pos.add(o.body.vel.scale(dt));
        let out = o.body.pos.sub(self.station.pos);
        if out.norm() < r + 15.0 {
            o.body.pos = self.station.pos.add(out.normalize().scale(r + 15.0));
        }
        let rel = self.ship.pos.sub(o.body.pos);
        if rel.norm() < o.craft.radius() + 6.0 && self.skim < 0.3 && self.way.is_none() {
            let normal = rel.normalize();
            o.body.pos = o.body.pos.sub(normal.scale(10.0));
            if now - self.bumped_at > 0.7 {
                o.hull -= 12.0;
                o.hit_at = now;
            }
            self.bump(normal, events);
        }
        let aims = o.craft == Craft::Hulk || off_nose(o.body.att, rel) < FOE_AIM;
        if o.is_hostile && aims && distance < FOE_RANGE && now >= o.plan.next_shot && self.skim < 0.3
            && o.hull > 0.0 && !self.station_between(o.body.pos, self.ship.pos)
        {
            o.plan.next_shot = now + FOE_SHOT_S * self.rng.between(0.7, 1.3);
            // Hard turns help, and a boost helps more.
            let turning = self.turning[0].abs() / TURN[0] + self.turning[2].abs() / TURN[2];
            let (damage, luck) = o.craft.gun();
            let escape = (1.0 - 0.35 * turning.min(1.0)) * if self.boost > 0.0 { 0.4 } else { 1.0 };
            let hit = self.rng.chance(luck * (1.4 - 0.8 * distance / FOE_RANGE) * escape);
            let past = across(rel, self.rng.between(0.0, 6.3)).scale(self.rng.between(8.0, 25.0)).add(rel.normalize().scale(300.0));
            let end = self.ship.pos.add(if hit { self.ship.att.up.scale(-2.0) } else { past });
            self.beams.push(Beam { from: o.body.pos, to: end, at: now, is_mine: false, hit });
            if hit {
                self.hurt(damage, events);
            }
        }
    }

    /// Fly close to the star for fuel, and back.
    fn visit_star(&mut self, wants: bool, dt: f64, events: &mut Vec<Event>) {
        let has_peace = self.nearest_foe().is_none_or(|d| d > SKIM_PEACE);
        let goes = wants && has_peace && !self.is_docking;
        self.told_skim &= wants;
        if wants && !self.told_skim {
            self.told_skim = true;
            if !has_peace {
                events.push(Event::Say("Not to the star while pirates are near"));
            } else if goes && !self.has_scoop {
                events.push(Event::Say("Without a fuel scoop you only get heat here. Stations sell scoops"));
            }
        }
        self.skim = (self.skim + if goes { dt } else { -dt } / SKIM_S).clamp(0.0, 1.0);
        if self.skim < 0.3 {
            self.hull_heat = (self.hull_heat - 15.0 * dt).max(0.0);
            (self.lingered, self.told_full) = (0.0, false);
            return;
        }
        self.lingered += dt;
        let was = self.hull_heat;
        self.hull_heat = (was + self.star.heat * self.skim * (1.0 + 0.1 * self.lingered) * dt).min(150.0);
        if self.hull_heat >= 100.0 {
            if was < 100.0 {
                events.push(Event::Overheated);
            }
            self.hull -= 8.0 * dt;
            self.hurt_at = self.time;
        }
        if self.skim > 0.6 && self.has_scoop {
            let is_new = self.fuel < self.fit.tank;
            self.fuel = (self.fuel + self.star.scoop * self.skim * dt).min(self.fit.tank.max(self.fuel));
            if is_new && self.fuel >= self.fit.tank && !self.told_full {
                self.told_full = true;
                events.push(Event::Say("The tank is full"));
            }
        }
    }
}

fn other(craft: Craft, name: String, pos: Vec3, towards: Vec3) -> Other {
    let att = Attitude::towards(towards);
    Other {
        craft, name, body: Body { pos, vel: att.forward.scale(0.6 * craft.agility().0), att },
        hull: craft.hull(), max_hull: craft.hull(), is_hostile: false, is_hidden: false, hit_at: -100.0, plan: Plan::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f64 = 1.0 / 60.0;

    fn world(foes: &[Craft], launched: bool, ambush: bool, seed: u64) -> World {
        let foes: Vec<_> = foes.iter().map(|&c| (c, format!("{c:?}"))).collect();
        World::new(Start {
            fit: Fit { hold: 20, range: 8.0, tank: 20.0, laser_damage: 8.0, shield: 60.0, hull: 80.0 },
            hull: 80.0, fuel: 5.0, missiles: 2, has_scoop: true, launched, heading: Vec3::new(0.3, -0.8, 0.1), foes: &foes, ambush,
            star: StarEffects { scoop: 0.5, heat: 8.0, shield: 1.0, size: 0.005 }, seed,
        })
    }

    /// Not a good pilot: sees things a quarter of a second late, and only points at the enemy and shoots.
    fn pilot(w: &World, seen: &mut std::collections::VecDeque<Vec3>) -> Input {
        let Some(t) = w.target.filter(|&t| w.others[t].is_hostile) else { return Input::default() };
        seen.push_back(w.ship.att.into(w.others[t].body.pos.sub(w.ship.pos)));
        if seen.len() > 15 {
            seen.pop_front();
        }
        let p = seen[0];
        let (d, n) = (p.norm(), p.normalize());
        let off = n.x.hypot(n.y).atan2(n.z);
        let roll = if off > 0.1 { n.x.atan2(n.y) as f32 } else { 0.0 };
        let push = |x: f64| if n.z < 0.0 { x.signum() as f32 } else { (3.0 * x) as f32 };
        let throttle = if d > 700.0 { 1.0 } else if w.throttle > 0.55 { -1.0 } else { 0.0 };
        Input { pitch: push(n.y), yaw: push(n.x), roll, throttle, fire: off < 0.1 && d < 1100.0, ..Default::default() }
    }

    /// Whether the enemies were beaten, how long it took, and how much it was hurt.
    fn fight(w: &mut World, acts: bool) -> (Option<bool>, f64, f64) {
        let (mut seen, mut hurt) = (Default::default(), 0.0);
        while w.time < 300.0 {
            let input = if acts { pilot(w, &mut seen) } else { Input::default() };
            let before = w.shield + w.hull;
            let died = w.step(&input, DT).contains(&Event::Died);
            hurt += (before - w.shield - w.hull).max(0.0);
            assert!(w.target.is_none_or(|t| t < w.others.len()) && w.flying.iter().all(|m| m.target < w.others.len()));
            if died || w.foes_left() == 0 {
                return (Some(!died), w.time, hurt);
            }
        }
        (None, w.time, hurt)
    }

    #[test]
    fn test_a_simple_pilot_beats_a_dart_but_a_sleeping_one_does_not() {
        let mut sums = vec![];
        for (foes, acts, ambush) in [
            (vec![Craft::Dart], true, false), (vec![Craft::Dart], false, false), (vec![Craft::Lancer], true, false),
            (vec![Craft::Dart, Craft::Dart], true, false), (vec![Craft::Hulk], true, false), (vec![Craft::Hulk, Craft::Dart], true, true),
        ] {
            let all: Vec<_> = (0..20).map(|seed| fight(&mut world(&foes, false, ambush, seed), acts)).collect();
            let count = |x| all.iter().filter(|r| r.0 == x).count();
            let mean = |f: fn(&(Option<bool>, f64, f64)) -> f64| all.iter().map(f).sum::<f64>() / 20.0;
            let (won, lost, time) = (count(Some(true)), count(Some(false)), mean(|r| r.1));
            println!("{foes:?} acts {acts}: won {won}, lost {lost}, {time:.0} s, hurt by {:.0} with 140 at the start", mean(|r| r.2));
            sums.push((won, lost, time));
        }
        assert!(sums[0].0 >= 15 && (10.0..60.0).contains(&sums[0].2));
        assert!(sums[1].1 >= 18);
    }

    #[test]
    fn test_the_docking_computer_is_quick_and_smooth_from_everywhere() {
        let mut longest = 0.0_f64;
        for seed in 0..60 {
            let mut w = world(&[], seed % 4 == 0, false, seed);
            if seed % 4 > 1 {
                let away = w.rng.direction().scale(if seed % 4 == 2 { 175.0 } else { 30_000.0 });
                w.ship.pos = w.station.pos.add(away);
                w.ship.att = Attitude::towards(w.rng.direction());
            }
            let mut input = Input { dock: true, ..Default::default() };
            loop {
                let (before, speed) = (w.ship.att, w.speed);
                let events = w.step(&input, DT);
                input.dock = false;
                if events.contains(&Event::Docked { by_hand: false }) {
                    break;
                }
                assert!(events.is_empty() && w.time < 10.0, "{events:?}");
                assert!(off_nose(before, w.ship.att.forward) < 3.0 * DEG);
                let p = w.station.att.into(w.ship.pos.sub(w.station.pos));
                assert!(p.norm() > 158.0 || p.z > FACE * 160.0 - 1.0, "seed {seed}: through the wall at {p:?}");
                assert!(seed % 4 > 1 || (w.speed - speed).abs() < 60.0, "seed {seed}: {speed} to {}", w.speed);
            }
            assert!(w.slot_roll().abs() < 0.1 && w.ship.att.forward.dot(w.station.att.forward) < -0.99);
            longest = longest.max(w.time);
        }
        println!("docking takes up to {longest:.1} s");
        // A stick that is held still by the mouse does not matter, but moving it does. And not with pirates near.
        let mut w = world(&[], false, false, 1);
        let mut input = Input { dock: true, yaw: 0.6, ..Default::default() };
        w.step(&input, DT);
        input.dock = false;
        w.step(&input, DT);
        assert!(w.is_docking);
        input.yaw = -0.3;
        w.step(&input, DT);
        assert!(!w.is_docking && w.speed <= MAX_SPEED);
        let mut w = world(&[Craft::Dart], false, false, 1);
        assert!(matches!(w.step(&Input { dock: true, ..Default::default() }, DT)[..], [Event::Say(_)]) && !w.is_docking);
    }

    #[test]
    fn test_landing_by_hand_needs_the_right_place_speed_and_roll() {
        let land = |x: f64, throttle: f64, roll: f64| {
            let mut w = world(&[], true, false, 1);
            let s = w.station;
            w.ship.att = Attitude { right: s.att.right.scale(-1.0), up: s.att.up, forward: s.att.forward.scale(-1.0) }.turned(0.0, roll, 0.0);
            w.ship.pos = s.pos.add(s.att.out(Vec3::new(x, 0.0, 150.0)));
            (w.throttle, w.speed) = (throttle, throttle * MAX_SPEED);
            let mut all = vec![];
            while w.time < 5.0 && all.is_empty() {
                all.extend(w.step(&Input::default(), DT));
                let p = w.station.att.into(w.ship.pos.sub(w.station.pos));
                assert!(w.is_over || p.norm() > 159.0 || p.z > FACE * 160.0 - 1.0);
            }
            (all.contains(&Event::Docked { by_hand: true }), all.contains(&Event::Bumped))
        };
        assert_eq!(land(0.0, 0.25, 0.0), (true, false));
        assert_eq!(land(30.0, 0.25, 180.0 * DEG), (true, false));
        assert_eq!(land(0.0, 0.25, 60.0 * DEG), (false, true));
        assert_eq!(land(0.0, 0.8, 0.0), (false, true));
        assert_eq!(land(80.0, 0.25, 0.0), (false, true));
    }

    #[test]
    fn test_targets_stay_right_when_ships_are_gone() {
        let mut w = world(&[Craft::Dart, Craft::Lancer, Craft::Hulk], false, false, 3);
        assert_eq!(w.others[0].max_hull, 40.0);
        w.step(&Input::default(), DT);
        while w.target != Some(2) {
            w.step(&Input { next_target: true, ..Default::default() }, DT);
        }
        w.step(&Input { missile: true, ..Default::default() }, DT);
        let mut events = vec![];
        w.remove(0, &mut events);
        assert_eq!((w.target, w.flying[0].target, w.others[1].craft), (Some(1), 1, Craft::Hulk));
        w.remove(1, &mut events);
        assert!(w.target.is_none() && w.flying.is_empty());
        // A missile finds its target.
        w.step(&Input::default(), DT);
        w.step(&Input { missile: true, ..Default::default() }, DT);
        assert!((0..600).any(|_| w.step(&Input::default(), DT).contains(&Event::Hit)));
    }

    #[test]
    fn test_heat_locks_the_laser_and_the_star_fills_the_tank() {
        let mut w = world(&[], false, false, 1);
        let fire = Input { fire: true, ..Default::default() };
        while !w.laser_locked {
            w.step(&fire, DT);
        }
        println!("the laser locks after {:.1} s", w.time);
        assert!(!w.step(&fire, DT).contains(&Event::Fired) && (3.0..10.0).contains(&w.time));
        while w.laser_locked {
            w.step(&fire, DT);
        }
        assert!(w.laser_heat < 50.0 && w.time < 16.0);

        let skim = Input { skim: true, ..Default::default() };
        let (mut events, start) = (vec![], w.time);
        while w.time < start + 40.0 && w.hull > 40.0 {
            let new = w.step(&skim, DT);
            assert!(w.fuel <= w.fit.tank);
            if new.contains(&Event::Overheated) {
                println!("too hot after {:.1} s with {:.1} pc more", w.time - start, w.fuel - 5.0);
            }
            events.extend(new);
        }
        assert_eq!(events.iter().filter(|e| **e == Event::Overheated).count(), 1);
        assert!(w.fuel > 8.0);
        w.fuel = 19.9;
        for _ in 0..400 {
            w.step(&skim, DT);
        }
        assert!(w.fuel <= 20.0);
    }

    #[test]
    fn test_the_start_shows_everything_and_nothing_breaks_it() {
        for seed in 0..200 {
            let mut w = world(&[Craft::Lancer, Craft::Dart], false, seed % 2 == 0, seed);
            let nose = w.ship.att;
            assert!(off_nose(nose, w.station.pos) < 12.0 * DEG && (30.0..50.0).contains(&(off_nose(nose, w.sun) / DEG)));
            assert!(w.station.pos.normalize().dot(w.sun) < (40.0 * DEG).cos(), "seed {seed}");
            let bad = Input { pitch: f32::NAN, roll: f32::INFINITY, throttle: f32::NAN, ..Default::default() };
            for dt in [0.0, f64::NAN, -1.0, 1e9, 0.05, f64::INFINITY] {
                w.step(&bad, dt);
            }
            assert!(w.ship.pos.norm().is_finite() && w.time < 0.2 && w.others.iter().all(|o| o.body.pos.norm().is_finite()));
        }
        // The hidden one attacks sooner or later.
        let mut w = world(&[Craft::Hulk], false, true, 2);
        assert!(w.others[0].is_hidden && w.nearest_foe().is_none() && w.others[0].hull == BOSS_HULL);
        while w.others[0].is_hidden {
            assert!(w.target != Some(0) && w.time < 15.0);
            assert!(off_nose(Attitude::towards(w.sun), w.others[0].body.pos.sub(w.ship.pos)) < DEG);
            w.step(&Input::default(), DT);
        }
        assert_eq!(w.target, Some(0));
    }
}
