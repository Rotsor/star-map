//! Jobs from stations, and measuring distances with a parallax of one's own.

use super::economy::{self, Good};
use super::flight::Craft;
use super::galaxy::Galaxy;
use super::math::Rng;
use super::player::Player;
use super::stars::Kind;
use super::{Note, Tone};
use crate::gaia3d::PC_TO_LY;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mission {
    /// The same offer always has the same number.
    pub number: u64,
    /// For a survey it is the least, and a better measurement gets more.
    pub pay: i64,
    pub job: Job,
    /// The system that it was taken at.
    pub from: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Job {
    /// Bring something small there.
    Courier { to: u64 },
    /// Beat a pirate there. The text only describes the star.
    Bounty { to: u64, ship: String },
    /// Measure how far a star is, from two places.
    Survey { star: u64 },
    /// Bring this many tons of a good here, by its index.
    Prospect { good: u8, tons: u32 },
}

fn name(galaxy: &Galaxy, id: u64) -> &str {
    galaxy.find(id).map_or("a lost star", |i| &galaxy.systems[i].name)
}

/// Light-years from parsecs, for texts.
fn ly(pc: f64) -> String {
    let ly = pc * PC_TO_LY;
    if ly < 9.95 { format!("{ly:.1}") } else { format!("{ly:.0}") }
}

fn describe(kind: Kind) -> &'static str {
    match kind {
        Kind::Blue => "a blue star, hotter than about 10,000 K",
        Kind::White => "a white star, hotter than the Sun",
        Kind::Yellow => "a yellow star, like the Sun or a bit hotter",
        Kind::OrangeDwarf => "an orange dwarf, smaller and cooler than the Sun",
        Kind::OrangeGiant => "an orange giant, much larger than the Sun",
        Kind::RedGiant => "a red giant, very large and cool",
        Kind::Supergiant => "a supergiant, more than a thousand times as bright as the Sun",
    }
}

/// Where a good comes from, without naming a star.
fn hint(good: Good) -> &'static str {
    match good {
        Good::Food => "Farms want a star that shines steadily for billions of years. Try yellow ones.",
        Good::Ice => "Close to a dim star it is cold enough for ice. Try orange dwarfs.",
        Good::Machines => "Old factories need stars that live long. Try orange dwarfs, not giants.",
        Good::PowerCells => "They are charged with starlight, and hot stars give the most. Try blue or white ones.",
        Good::UvCrystals => "They grow in ultraviolet light, and only hot stars give much of it. Try blue or white ones.",
        Good::Archives => "The most homesick people live at stars that look like the Sun.",
        Good::Stardust => "Large cool giants really shed dust. Try red giants.",
        Good::Technetium => {
            "All technetium decays within millions of years. Still it was found in some red giants, so these must make it. Try those."
        }
    }
}

impl Mission {
    pub fn title(&self, galaxy: &Galaxy) -> String {
        match &self.job {
            Job::Courier { to } => format!("Parcel to {}", name(galaxy, *to)),
            Job::Bounty { ship, .. } => format!("Wanted: {ship}"),
            Job::Survey { star } => format!("How far is {}?", name(galaxy, *star)),
            Job::Prospect { good, tons } => format!("{tons} t of {} for {}", good_of(*good).label(), name(galaxy, self.from)),
        }
    }

    pub fn text(&self, galaxy: &Galaxy) -> String {
        match &self.job {
            Job::Courier { to } => {
                format!("Bring a small parcel to {} and dock there. It needs no space in the hold. Do not shake it.", name(galaxy, *to))
            }
            Job::Bounty { to, ship } => {
                let Some(to) = galaxy.find(*to) else { return String::new() };
                let from = galaxy.find(self.from).unwrap_or(0);
                let s = &galaxy.systems[to];
                let mut place = format!("{}, {} light-years from the Sun", describe(s.kind), ly(s.distance_pc()));
                if from != 0 {
                    place += &format!(" and {} light-years from {}", ly(galaxy.distance(from, to)), galaxy.systems[from].name);
                }
                format!("The pirate {ship} hides at {place}. Find the star on the chart, go there and win.")
            }
            Job::Survey { star } => {
                let Some(star) = galaxy.find(*star).map(|i| &galaxy.systems[i]) else { return String::new() };
                let error = star.distance_error_pc();
                // Gaia's detectors saturate for the brightest stars.
                let why = if star.star.g_mag < 3.0 { "It is so bright that it dazzles Gaia." } else { "Gaia has no good distance for it." };
                format!(
                    "The distance of {} may be wrong by {} light-years. {why} Look at it with your telescope from two systems \
                     that are far apart, as seen from the star. The error has to become {} light-years or less, and less is paid better.",
                    star.name, ly(error), ly(error / ENOUGH),
                )
            }
            Job::Prospect { good, tons } => {
                let good = good_of(*good);
                format!("{} needs {tons} tons of {}. {}", name(galaxy, self.from), good.label().to_lowercase(), hint(good))
            }
        }
    }

    /// The star to show on the chart, unless finding it is the job.
    pub fn target(&self) -> Option<u64> {
        match self.job {
            Job::Courier { to } => Some(to),
            Job::Survey { star } => Some(star),
            Job::Bounty { .. } | Job::Prospect { .. } => None,
        }
    }
}

fn good_of(index: u8) -> Good {
    Good::ALL[(index as usize).min(Good::ALL.len() - 1)]
}

/// Systems that can be reached with up to this many jumps, and with how many.
const JUMPS: u32 = 3;

fn around(galaxy: &Galaxy, from: usize, range: f64) -> Vec<(usize, u32)> {
    // Farther ones would need three long jumps in a line. Leaving them out keeps this fast.
    let near = galaxy.within(from, 2.5 * range);
    let mut found = vec![(from, 0)];
    let mut is_found = vec![false; near.len()];
    let mut next = 0;
    while next < found.len() {
        let (a, jumps) = found[next];
        next += 1;
        if jumps == JUMPS {
            break;
        }
        for (k, &b) in near.iter().enumerate() {
            if !is_found[k] && galaxy.distance(a, b) <= range {
                is_found[k] = true;
                found.push((b, jumps + 1));
            }
        }
    }
    found.remove(0);
    found
}

const DARTS: [&str; 5] = ["Loose Screw", "Petty Cash", "Wasp Nine", "Rude Awakening", "Small Print"];
const LANCERS: [&str; 5] = ["Second Opinion", "Hostile Bid", "Cold Shoulder", "Iron Lung", "Bad Penny"];
const HULKS: [&str; 5] = ["Fat Chance", "Final Notice", "Gross Tonnage", "Heavy Weather", "Old Grudge"];

fn craft(ship: &str) -> Craft {
    if HULKS.contains(&ship) {
        Craft::Hulk
    } else if LANCERS.contains(&ship) {
        Craft::Lancer
    } else {
        Craft::Dart
    }
}

/// Offers change after so many jumps.
const CLOCK: u32 = 4;

/// Seed, place, clock, drive, hold and telescope: all that offers depend on.
type Key = (u64, u64, u32, u8, u8, bool);

thread_local! {
    /// The station asks each frame, and looking for ways takes too long for that.
    static LAST: RefCell<Option<(Key, Vec<Mission>)>> = const { RefCell::new(None) };
}

/// What the station where the player is offers now, without what was taken.
pub fn offers(galaxy: &Galaxy, player: &Player) -> Vec<Mission> {
    let key = (player.seed, player.at, player.jumps / CLOCK, player.drive, player.hold, player.telescope);
    let is_open = |m: &&Mission| {
        !player.taken.contains(&m.number)
            && match m.job {
                Job::Survey { star } => {
                    player.measured.iter().all(|x| x.0 != star) && player.missions.iter().all(|x| x.job != Job::Survey { star })
                }
                _ => true,
            }
    };
    LAST.with_borrow_mut(|last| {
        if last.as_ref().is_none_or(|l| l.0 != key) {
            *last = Some((key, all_offers(galaxy, player)));
        }
        last.iter().flat_map(|l| &l.1).filter(is_open).cloned().collect()
    })
}

fn all_offers(galaxy: &Galaxy, player: &Player) -> Vec<Mission> {
    let Some(at) = galaxy.find(player.at) else { return vec![] };
    let clock = player.jumps / CLOCK;
    let near = around(galaxy, at, economy::fit(player).range);
    if near.is_empty() {
        return vec![];
    }
    let count = 2 + Rng::of(&[player.seed, player.at, clock as u64, 3]).below(3) as u64;
    let mut all: Vec<Mission> = Vec::new();
    for slot in 0..count {
        let mut rng = Rng::of(&[player.seed, player.at, clock as u64, slot, 4]);
        let number = rng.next();
        // The first one is always easy. Pirates come only when the player had time to learn to fly.
        let job = match if slot == 0 { 0 } else { rng.below(5) } {
            0 => None,
            1 if clock > 0 => bounty(galaxy, player, at, &near, &mut rng),
            2 | 3 if player.telescope => survey(galaxy, at, &near, &mut rng),
            _ => prospect(galaxy, player, at, &near, &mut rng),
        };
        let (job, pay) = job.unwrap_or_else(|| {
            let (to, jumps) = near[rng.below(near.len())];
            (Job::Courier { to: galaxy.systems[to].id }, 40 * jumps as i64 + (8.0 * galaxy.distance(at, to)) as i64)
        });
        let is_same = |m: &Mission| match (&m.job, &job) {
            (Job::Prospect { good: a, .. }, Job::Prospect { good: b, .. }) => a == b,
            (a, b) => a == b,
        };
        if !all.iter().any(is_same) {
            all.push(Mission { number, pay, job, from: player.at });
        }
    }
    all
}

fn bounty(galaxy: &Galaxy, player: &Player, at: usize, near: &[(usize, u32)], rng: &mut Rng) -> Option<(Job, i64)> {
    let sun_ly = |i: usize| galaxy.systems[i].distance_pc() * PC_TO_LY;
    let here_ly = |i: usize| galaxy.distance(at, i) * PC_TO_LY;
    // The text must fit only one star, also when its numbers are rounded.
    let is_clear = |to: usize| {
        !galaxy.systems.iter().enumerate().any(|(i, s)| {
            i != to && s.kind == galaxy.systems[to].kind && (sun_ly(i) - sun_ly(to)).abs() < 1.1 && (here_ly(i) - here_ly(to)).abs() < 1.1
        })
    };
    let (to, jumps) = (0..20).map(|_| near[rng.below(near.len())]).find(|n| n.0 != 0 && is_clear(n.0))?;
    let (names, pay) = match rng.below(1 + player.drive.min(2) as usize) {
        0 => (DARTS, 120),
        1 => (LANCERS, 250),
        _ => (HULKS, 500),
    };
    let ship = names[rng.below(names.len())].to_string();
    Some((Job::Bounty { to: galaxy.systems[to].id, ship }, pay + 60 * jumps as i64))
}

fn survey(galaxy: &Galaxy, at: usize, near: &[(usize, u32)], rng: &mut Rng) -> Option<(Job, i64)> {
    // Only what is known badly, and can be done from here and one more system, with something to spare.
    let is_good = |star: usize| {
        let error = galaxy.systems[star].distance_error_pc();
        error > 0.3 && star != at && near.iter().any(|&(b, _)| b != star && parallax(galaxy, star, at, b).error < error / (1.3 * ENOUGH))
    };
    let stars: Vec<usize> = (0..galaxy.systems.len()).filter(|&i| is_good(i)).collect();
    (!stars.is_empty()).then(|| (Job::Survey { star: galaxy.systems[stars[rng.below(stars.len())]].id }, survey_pay(ENOUGH)))
}

fn prospect(galaxy: &Galaxy, player: &Player, at: usize, near: &[(usize, u32)], rng: &mut Rng) -> Option<(Job, i64)> {
    let cheap = |i: usize, good| economy::usual_level(&galaxy.systems[i], good) <= 0.75;
    // Beginners cannot pay for the expensive ones.
    let goods = if player.drive == 0 { &[Good::Ice, Good::PowerCells, Good::Food][..] } else { &Good::ALL };
    let good = goods[rng.below(goods.len())];
    if cheap(at, good) {
        return None;
    }
    let jumps = near.iter().find(|n| cheap(n.0, good))?.1;
    let tons = 5 + rng.below(economy::fit(player).hold as usize / 3) as u32;
    let pay = (tons as f64 * good.base() * 1.3) as i64 + 60 * jumps as i64;
    Some((Job::Prospect { good: good as u8, tons }, pay / 10 * 10))
}

pub fn accept(player: &mut Player, mission: Mission) {
    player.taken.push(mission.number);
    player.missions.push(mission);
}

pub fn drop(player: &mut Player, index: usize) {
    if index < player.missions.len() {
        player.missions.remove(index);
    }
}

/// Take out all jobs that are done, and pay them.
fn finish(player: &mut Player, is_done: impl Fn(&Mission) -> bool) -> Vec<Mission> {
    let (done, open): (Vec<Mission>, Vec<Mission>) = std::mem::take(&mut player.missions).into_iter().partition(is_done);
    player.missions = open;
    earn(player, done.iter().map(|m| m.pay).sum());
    done
}

fn earn(player: &mut Player, pay: i64) {
    player.cash += pay;
    player.earned += pay;
}

/// Finish and pay what is done by docking here. Returns what to tell.
pub fn on_docked(_galaxy: &Galaxy, player: &mut Player) -> Vec<Note> {
    let at = player.at;
    let mut notes: Vec<Note> = finish(player, |m| m.job == Job::Courier { to: at })
        .iter()
        .map(|m| Note::new(Tone::Work, "Parcel delivered", &[&format!("Somebody signs for it and hurries away. You get {} cr.", m.pay)]))
        .collect();
    // One after another, because the same tons cannot be delivered twice.
    while let Some(i) = player
        .missions
        .iter()
        .position(|m| m.from == at && matches!(m.job, Job::Prospect { good, tons } if player.cargo[good as usize] >= tons))
    {
        let m = player.missions.remove(i);
        if let Job::Prospect { good, tons } = m.job {
            economy::unload(player, good as usize, tons);
            earn(player, m.pay);
            let text = format!("You deliver {tons} tons of {} and get {} cr.", good_of(good).label().to_lowercase(), m.pay);
            notes.push(Note::new(Tone::Work, "Just what they needed", &[&text]));
        }
    }
    notes
}

/// The pirates of a bounty that wait at the system where the player has arrived, with their names.
pub fn foes_here(_galaxy: &Galaxy, player: &Player) -> Vec<(Craft, String)> {
    let bounties = player.missions.iter().filter_map(|m| match &m.job {
        Job::Bounty { to, ship } if *to == player.at => Some((craft(ship), ship.clone())),
        _ => None,
    });
    // More than three at once are no fun. The others wait for the next visit.
    bounties.take(3).collect()
}

/// A ship with this name was beaten.
pub fn on_kill(_galaxy: &Galaxy, player: &mut Player, name: &str) -> Vec<Note> {
    let at = player.at;
    finish(player, |m| matches!(&m.job, Job::Bounty { to, ship } if *to == at && ship == name))
        .iter()
        .map(|m| Note::new(Tone::Work, "Job done", &[&format!("{name} will not bother anybody again. You get {} cr for the job.", m.pay)]))
        .collect()
}

/// The direction to a star, seen from a system.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sighting {
    pub star: u64,
    pub from: u64,
}

/// What the sightings of a star so far say about its distance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measurement {
    /// Both systems, by index, that give the best result.
    pub from: (usize, usize),
    /// Their distance across the line of sight, in parsecs.
    pub baseline: f64,
    /// The angle between the two directions, in degrees.
    pub angle: f64,
    /// The error of the distance, in parsecs. Never more than the distance, which would mean nothing.
    pub error: f64,
}

/// How well the telescope of the ship measures the angle between two sightings, in degrees.
pub const SIGHT_ERROR_DEG: f64 = 0.5;
/// How many times better than the catalog a survey has to be, and what is paid for each time.
const ENOUGH: f64 = 1.5;

fn survey_pay(improvement: f64) -> i64 {
    (300.0 * improvement).min(1500.0) as i64 / 10 * 10
}

/// A star at the distance d seems to move by p = B / d if the eye moves by B across the line of sight. So d = B / p, and an
/// error of p makes one of d²/B times that.
fn parallax(galaxy: &Galaxy, star: usize, a: usize, b: usize) -> Measurement {
    let [star, pa, pb] = [star, a, b].map(|i| galaxy.systems[i].pos);
    let (to_a, to_b) = (star.sub(pa), star.sub(pb));
    let middle = to_a.add(to_b).scale(0.5);
    let distance = middle.norm().max(1e-9);
    let baseline = pb.sub(pa).cross(middle).norm() / distance;
    let angle = to_a.cross(to_b).norm().atan2(to_a.dot(to_b)).to_degrees();
    let error = (distance * distance * SIGHT_ERROR_DEG.to_radians() / baseline.max(1e-9)).min(distance);
    Measurement { from: (a, b), baseline, angle, error }
}

/// What a sighting from here, with those before, would give. None if this is the first one.
pub fn measurement(galaxy: &Galaxy, player: &Player, star: usize, with_here: bool) -> Option<Measurement> {
    let id = galaxy.systems[star].id;
    let mut places: Vec<usize> = player.sightings.iter().filter(|s| s.star == id).filter_map(|s| galaxy.find(s.from)).collect();
    if with_here {
        places.extend(galaxy.find(player.at));
    }
    places.sort_unstable();
    places.dedup();
    places.retain(|&p| p != star);
    let pairs = places.iter().enumerate().flat_map(|(i, &a)| places[i + 1..].iter().map(move |&b| (a, b)));
    pairs.map(|(a, b)| parallax(galaxy, star, a, b)).min_by(|a, b| a.error.total_cmp(&b.error))
}

/// Look at a star from the system where the player is. Returns what to tell, and pays a survey that this finishes.
pub fn sight(galaxy: &Galaxy, player: &mut Player, star: usize) -> Vec<Note> {
    let s = &galaxy.systems[star];
    let note = |title: &str, paragraphs: &[&str]| vec![Note::new(Tone::Work, title, paragraphs)];
    let Some(at) = galaxy.find(player.at) else { return vec![] };
    if !player.telescope {
        return note("No telescope", &["The window of the ship is nice, but not for measuring. Stations sell a survey telescope."]);
    }
    if star == at || s.is_sun() {
        return note("Nothing to measure", &[if star == at { "You are already there." } else { "The place of the Sun is where the chart begins." }]);
    }
    let sighting = Sighting { star: s.id, from: player.at };
    if player.sightings.contains(&sighting) {
        return note("Seen before", &["You have already looked at this star from here. The other look has to be from another system."]);
    }
    player.sightings.push(sighting);
    let known = known_error(galaxy, player, star);
    let catalog = s.distance_error_pc();
    let Some(m) = measurement(galaxy, player, star, true) else {
        let far = galaxy.distance(at, star);
        let needed = far * far * SIGHT_ERROR_DEG.to_radians() / (catalog / ENOUGH);
        let advice = if needed > far {
            "But the catalog knows this distance so well that your telescope will not beat it. Gaia is good.".to_string()
        } else {
            format!("To beat the catalog clearly, look again from a system about {} light-years to the side, as seen from the star.", ly(needed))
        };
        return note(&format!("First look at {}", s.name), &["One direction does not say how far a star is. Two do.", &advice]);
    };
    let (a, b) = m.from;
    let mut first = format!(
        "{} and {} are {} light-years apart, and {} of these are across the view to {}.",
        galaxy.systems[a].name, galaxy.systems[b].name, ly(galaxy.distance(a, b)), ly(m.baseline), s.name,
    );
    first += &format!(" That moved the star by {:.1}°.", m.angle);
    if m.baseline < 0.3 * galaxy.distance(a, b) {
        first += " Going towards a star or away from it hardly moves it. Go to the side.";
    } else if m.angle < 2.0 * SIGHT_ERROR_DEG {
        first += " That is hardly more than the error of your telescope, so this says almost nothing. Go farther to the side.";
    }
    let second = format!(
        "Your telescope can be wrong by half a degree, which makes {} light-years here. The best value before: {} light-years.",
        ly(m.error), ly(known),
    );
    let mut paragraphs = vec![first, second];
    let is_first = player.measured.is_empty();
    if m.error < known {
        player.measured.retain(|x| x.0 != s.id);
        player.measured.push((s.id, m.error));
        if is_first {
            paragraphs.push(
                "On Earth it works the same way, but there the two places are only 17 light-minutes apart: both sides of its orbit.".into(),
            );
        }
    }
    let mut title = if m.error < known { "A better distance" } else { "No better than before" };
    let survey = Job::Survey { star: s.id };
    if player.missions.iter().any(|m| m.job == survey) {
        if m.error <= catalog / ENOUGH {
            // More for a better one, on top of the least.
            let extra = survey_pay(catalog / m.error);
            let pay: i64 = finish(player, |m| m.job == survey).iter().map(|m| extra.max(m.pay) - m.pay).sum::<i64>();
            earn(player, pay);
            paragraphs.push(format!("The survey is done, and you get {} cr.", extra.max(survey_pay(ENOUGH))));
            title = "Survey done";
        } else {
            paragraphs.push(format!("The survey needs {} light-years or less.", ly(catalog / ENOUGH)));
        }
    }
    let paragraphs: Vec<&str> = paragraphs.iter().map(|p| &p[..]).collect();
    note(title, &paragraphs)
}

/// The error of the distance that the player knows: the measured one of the catalog, or a better one of their own.
pub fn known_error(galaxy: &Galaxy, player: &Player, system: usize) -> f64 {
    let s = &galaxy.systems[system];
    let own = player.measured.iter().find(|m| m.0 == s.id).map(|m| m.1);
    own.unwrap_or(f64::INFINITY).min(s.distance_error_pc())
}

#[cfg(test)]
mod tests {
    use super::super::galaxy::tests::galaxy;
    use super::*;
    use crate::wcs::Vec3;

    #[test]
    fn test_the_error_of_a_parallax_is_as_computed_by_hand() {
        let mut g = galaxy();
        g.systems[1].pos = Vec3::new(100.0, 0.0, 0.0);
        g.systems[2].pos = Vec3::new(0.0, 5.0, 0.0);
        g.systems[3].pos = Vec3::new(0.0, -5.0, 0.0);
        g.systems[4].pos = Vec3::new(10.0, 0.0, 0.0);
        // 100² x 0.0087266 / 10, and 2 x atan(5 / 100).
        let m = parallax(&g, 1, 2, 3);
        assert!((m.error - 8.7266).abs() < 1e-3 && (m.baseline - 10.0).abs() < 1e-9 && (m.angle - 5.7248).abs() < 1e-3, "{m:?}");
        // Straight towards the star there is nothing to see.
        let m = parallax(&g, 1, 0, 4);
        assert!(m.baseline < 1e-6 && m.angle < 1e-6 && m.error == 95.0, "{m:?}");
    }

    #[test]
    fn test_all_offers_can_be_done() {
        let g = galaxy();
        let mut kinds = [0; 4];
        for seed in 0..60 {
            let drive = (seed % 4) as u8;
            let range = economy::RANGES[drive as usize];
            let near = around(&g, 0, range);
            let mut p = Player { seed, drive, telescope: true, jumps: 4 * (seed as u32 % 5), cash: 1_000_000, hold: 1, ..Default::default() };
            p.at = g.systems[near[seed as usize * 7 % near.len()].0].id;
            let at = g.find(p.at).unwrap();
            let offers = offers(&g, &p);
            assert!((1..=4).contains(&offers.len()) && offers == super::offers(&g, &p));
            for m in offers {
                assert!(m.pay > 0 && !m.title(&g).is_empty() && m.text(&g).len() > 30);
                let reachable = around(&g, at, range);
                let is_near = |id: u64| reachable.iter().any(|n| g.systems[n.0].id == id);
                let mut p = p.clone();
                accept(&mut p, m.clone());
                assert!(!super::offers(&g, &p).contains(&m));
                let cash = p.cash;
                match &m.job {
                    Job::Courier { to } => {
                        kinds[0] += 1;
                        assert!(is_near(*to) && m.target() == Some(*to));
                        p.at = *to;
                        assert_eq!(on_docked(&g, &mut p).len(), 1);
                    }
                    Job::Bounty { to, ship } => {
                        kinds[1] += 1;
                        assert!(is_near(*to) && m.target().is_none());
                        assert!(!m.text(&g).contains(&g.systems[g.find(*to).unwrap()].name));
                        assert!(on_kill(&g, &mut p, ship).is_empty() || *to == p.at);
                        p.at = *to;
                        assert_eq!(foes_here(&g, &p)[0].1, *ship);
                        assert_eq!(on_kill(&g, &mut p, ship).len(), 1);
                        assert!(foes_here(&g, &p).is_empty());
                    }
                    Job::Survey { star } => {
                        kinds[2] += 1;
                        let star = g.find(*star).unwrap();
                        assert_eq!(sight(&g, &mut p, star).len(), 1);
                        let best = reachable.iter().filter(|n| n.0 != star);
                        let best = best.min_by(|a, b| parallax(&g, star, at, a.0).error.total_cmp(&parallax(&g, star, at, b.0).error));
                        p.at = g.systems[best.unwrap().0].id;
                        assert_eq!(sight(&g, &mut p, star)[0].title, "Survey done");
                        assert!(known_error(&g, &p, star) < g.systems[star].distance_error_pc() / ENOUGH);
                    }
                    Job::Prospect { good, tons } => {
                        kinds[3] += 1;
                        let good = good_of(*good);
                        // Not by buying it at the same station.
                        assert_eq!(economy::buy(&g, &mut p, good, *tons), 0);
                        let source = reachable.iter().find(|n| economy::usual_level(&g.systems[n.0], good) <= 0.75).unwrap();
                        p.at = g.systems[source.0].id;
                        let price = economy::price(&g, &p, source.0, good).buy;
                        assert!(price * (*tons as i64) < m.pay);
                        assert_eq!(economy::buy(&g, &mut p, good, *tons), *tons);
                        p.at = m.from;
                        assert_eq!(on_docked(&g, &mut p).len(), 1);
                        assert_eq!(economy::cargo_tons(&p), 0);
                    }
                }
                assert!(p.cash > cash && p.missions.is_empty(), "{m:?}");
            }
        }
        assert!(kinds.iter().all(|&k| k >= 5), "{kinds:?}");
    }

    #[test]
    fn test_a_useless_sighting_says_so() {
        let g = galaxy();
        let star = g.named("Betelgeuse").unwrap();
        let mut p = Player::default();
        assert_eq!(sight(&g, &mut p, star)[0].title, "No telescope");
        p.telescope = true;
        assert!(sight(&g, &mut p, star)[0].title.starts_with("First look"));
        assert_eq!(sight(&g, &mut p, star)[0].title, "Seen before");
        // The system that is most nearly in line with it.
        let share = |i: usize| parallax(&g, star, 0, i).baseline / g.distance(0, i);
        let near = g.within(0, 40.0);
        p.at = g.systems[*near.iter().min_by(|&&a, &&b| share(a).total_cmp(&share(b))).unwrap()].id;
        let note = sight(&g, &mut p, star).remove(0);
        assert!(note.title.starts_with("No better") && note.paragraphs[0].contains("Go to the side"), "{note:?}");
        assert!(p.measured.is_empty());
    }
}
