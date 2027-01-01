//! The search for the lost ship *Cassandra*. She sends the date all the time. Radio travels at the speed of light, so the
//! date that arrives at a star says how far she is from there.
//!
//! What has happened: she was the first ship that could fly faster than light, and has sent the date by radio since 2050. In
//! her last year she was attacked, but a beacon with its own battery goes on until today. Each station hears another date, so
//! the owners said that her clock was broken, and nobody looked for her. The ship that attacked her still guards the wreck.

use super::flight::Craft;
use super::galaxy::Galaxy;
use super::math::Rng;
use super::player::Player;
use super::{economy, Note, Tone};
use crate::gaia3d::PC_TO_LY;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// The year of the game. It passes in days, which do not matter for light.
pub const NOW: f64 = 2200.0;
/// When she has sent the date for the first time.
pub const FIRST_SIGNAL: f64 = 2050.0;
/// Her clock is old, and may be wrong by this many years. So a date fits a shell and not only a sphere.
pub const CLOCK_ERROR: f64 = 5.0;
/// For so many years around the right moment her end can be seen.
pub const WATCH_YEARS: f64 = 1.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Stage {
    /// Collect dates and find out where she is.
    #[default]
    Search,
    /// The wreck is found. Go where the light of her end arrives now.
    LookBack,
    /// Return to the wreck, where somebody waits.
    Return,
    /// The enemy is beaten, and the player has to decide.
    Choice,
    Done(Ending),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ending {
    Sell,
    Broadcast,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    pub at: u64,
    /// The date that is heard there, as a year with its fraction. None if there is only silence.
    pub year: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Story {
    pub stage: Stage,
    /// Where she is. The player must not see this.
    pub host: u64,
    pub readings: Vec<Reading>,
    /// The year of her end, once the player knows it.
    pub end_year: Option<f64>,
    pub has_watched: bool,
    /// The number of the jump that found her. Nobody attacks during the first visit.
    pub found_at: u32,
    /// Who of [`FOES`] is beaten already, by name.
    pub beaten: Vec<String>,
}

/// The god who made sure that nobody believed Cassandra, and two who were no better to her.
const FOES: [(Craft, &str); 3] = [(Craft::Hulk, "Apollo"), (Craft::Dart, "Ajax"), (Craft::Dart, "Aegisthus")];

/// All that can be reached from the Sun with the second drive. Longer jumps are never needed for the story.
fn reachable(galaxy: &Galaxy) -> &'static [usize] {
    static REACHABLE: OnceLock<Vec<usize>> = OnceLock::new();
    REACHABLE.get_or_init(|| {
        let mut left: Vec<usize> = (1..galaxy.systems.len()).collect();
        let mut found = vec![0];
        let mut next = 0;
        while next < found.len() {
            let a = found[next];
            next += 1;
            left.retain(|&b| {
                let is_near = galaxy.distance(a, b) <= economy::RANGES[1];
                if is_near {
                    found.push(b);
                }
                !is_near
            });
        }
        found
    })
}

fn far_ly(galaxy: &Galaxy, a: usize, b: usize) -> f64 {
    galaxy.distance(a, b) * PC_TO_LY
}

fn listen(galaxy: &Galaxy, at: usize, host: usize) -> Reading {
    let year = NOW - far_ly(galaxy, at, host);
    Reading { at: galaxy.systems[at].id, year: (year >= FIRST_SIGNAL).then_some(year) }
}

/// Where listening helps most, one after another, until only one system fits all dates. The Sun is always the first.
fn best_places(galaxy: &Galaxy, host: usize, most: usize) -> (Vec<usize>, Vec<usize>) {
    let mut places = vec![0];
    let first = listen(galaxy, 0, host);
    let mut left: Vec<usize> = (0..galaxy.systems.len()).filter(|&i| fits(galaxy, &first, i)).collect();
    while left.len() > 1 && places.len() < most {
        let after = |at: usize| {
            let reading = listen(galaxy, at, host);
            left.iter().filter(|&&i| fits(galaxy, &reading, i)).count()
        };
        // Going to the host itself would also tell, but that is no help.
        let places_left = reachable(galaxy).iter().copied().filter(|&i| i != host && !places.contains(&i));
        let Some(best) = places_left.min_by_key(|&i| after(i)) else { break };
        let reading = listen(galaxy, best, host);
        left.retain(|&i| fits(galaxy, &reading, i));
        places.push(best);
    }
    (places, left)
}

/// The year in which she was attacked: one that can be seen now from some places, but not from too many.
fn choose_end(galaxy: &Galaxy, seed: u64, host: usize) -> Option<f64> {
    let far: Vec<f64> = reachable(galaxy).iter().filter(|&&i| i != host).map(|&i| far_ly(galaxy, i, host)).collect();
    let is_good = |ago: &u32| (3..=8).contains(&far.iter().filter(|&&d| (d - *ago as f64).abs() <= WATCH_YEARS).count());
    let good: Vec<u32> = (18..=80).filter(is_good).collect();
    (!good.is_empty()).then(|| NOW - good[Rng::of(&[seed, 11]).below(good.len())] as f64)
}

pub fn begin(galaxy: &Galaxy, seed: u64) -> Story {
    let far_enough = |&i: &usize| (28.0..=45.0).contains(&galaxy.systems[i].distance_pc());
    let hosts: Vec<usize> = reachable(galaxy).iter().copied().filter(far_enough).collect();
    let mut rng = Rng::of(&[seed, 10]);
    let mut host = hosts[rng.below(hosts.len())];
    for _ in 0..50 {
        if choose_end(galaxy, seed, host).is_some() && best_places(galaxy, host, 4).1.len() == 1 {
            break;
        }
        host = hosts[rng.below(hosts.len())];
    }
    Story { host: galaxy.systems[host].id, ..Default::default() }
}

/// Bring a saved game up to date with the places of the stars, which can change when better distances are known. Else the old dates
/// could rule out where she is, or nobody could see her end from anywhere.
pub fn update(galaxy: &Galaxy, player: &mut Player) {
    let Some(host) = galaxy.find(player.story.host).filter(|&h| h != 0) else { return };
    for reading in &mut player.story.readings {
        if let Some(at) = galaxy.find(reading.at) {
            *reading = listen(galaxy, at, host);
        }
    }
    let story = &player.story;
    if story.stage == Stage::LookBack && !reachable(galaxy).iter().any(|&i| sees_the_end(galaxy, story, i)) {
        player.story.end_year = choose_end(galaxy, player.seed, host).or(story.end_year);
    }
}

/// How far she is from the place of a reading, in parsecs.
pub fn radius_pc(reading: &Reading) -> Option<f64> {
    reading.year.map(|y| (NOW - y) / PC_TO_LY)
}

/// Whether she can be at a system, by one reading. Silence means that she is so far away that not even the first signal has arrived.
pub fn fits(galaxy: &Galaxy, reading: &Reading, system: usize) -> bool {
    let Some(at) = galaxy.find(reading.at) else { return true };
    if at == system {
        return radius_pc(reading) == Some(0.0);
    }
    let errors = (galaxy.systems[at].distance_error_pc() + galaxy.systems[system].distance_error_pc()) * PC_TO_LY;
    let (far, tolerance) = (far_ly(galaxy, at, system), CLOCK_ERROR + errors.min(10.0));
    match reading.year {
        Some(year) => (far - (NOW - year)).abs() <= tolerance,
        None => far >= NOW - FIRST_SIGNAL - tolerance,
    }
}

/// All systems that fit all readings.
pub fn candidates(galaxy: &Galaxy, story: &Story) -> Vec<usize> {
    (0..galaxy.systems.len()).filter(|&i| story.readings.iter().all(|r| fits(galaxy, r, i))).collect()
}

/// During [`Stage::LookBack`]: whether the light of her end is at a system about now.
pub fn sees_the_end(galaxy: &Galaxy, story: &Story, system: usize) -> bool {
    let (Some(end), Some(host)) = (story.end_year, galaxy.find(story.host)) else { return false };
    story.stage == Stage::LookBack && (far_ly(galaxy, system, host) - (NOW - end)).abs() <= WATCH_YEARS
}

fn wreck(galaxy: &Galaxy, story: &Story) -> String {
    galaxy.find(story.host).map_or(String::new(), |i| galaxy.systems[i].name.clone())
}

fn list(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => one.to_string(),
        [first @ .., last] => format!("{} or {last}", first.join(", ")),
    }
}

/// What to do next, in a sentence or two, for the station and the chart.
pub fn objective(galaxy: &Galaxy, player: &Player) -> String {
    let story = &player.story;
    let at = galaxy.find(player.at).unwrap_or(0);
    let nearest = |mut all: Vec<usize>| {
        all.sort_by(|&a, &b| galaxy.distance(at, a).total_cmp(&galaxy.distance(at, b)));
        all
    };
    match story.stage {
        Stage::Search => {
            let fit = nearest(candidates(galaxy, story));
            let names: Vec<&str> = fit.iter().map(|&i| &galaxy.systems[i].name[..]).collect();
            // The first drive does not get far, and nobody should look for a way that does not exist.
            let drive = if player.drive == 0 { " Sooner or later you will need a better drive, so make some money along the way." } else { "" };
            match fit.len() {
                1 => format!("Only {} fits every date. Go there and look for the Cassandra.{drive}", names[0]),
                2 | 3 => format!("The Cassandra must be at {}. Go and see, or narrow it down by listening at one more star.{drive}", list(&names)),
                n if story.readings.len() < 2 => {
                    format!("Find the Cassandra. {n} stars lie at the right distance from here, so jump to any other star and hear which date arrives there.")
                }
                n => format!(
                    "Find the Cassandra. {n} stars still fit every date. Listen at another, preferably a long way from those you have tried.{drive}"
                ),
            }
        }
        Stage::LookBack => {
            let (Some(end), wreck) = (story.end_year, wreck(galaxy, story)) else { return String::new() };
            let ago = NOW - end;
            let task = format!("Witness how the Cassandra met her end {ago:.0} years ago: go to a star that is {ago:.0} light-years from {wreck}.");
            if player.at == story.host {
                return format!("{task} The amber sphere on the chart marks that distance.");
            }
            let places = nearest((0..galaxy.systems.len()).filter(|&i| sees_the_end(galaxy, story, i)).collect());
            places.first().map_or(task.clone(), |&i| format!("{task} The nearest to you is {}.", galaxy.systems[i].name))
        }
        Stage::Return if player.at == story.host => "Defeat the ships that guard the Cassandra. If there are none in sight, leave and come back.".to_string(),
        Stage::Return => {
            format!(
                "Go back to {} and defeat the Apollo. Have your ship repaired first, and get a better laser and shield if you can afford them.",
                wreck(galaxy, story),
            )
        }
        Stage::Choice => "You have the plans of the drive. At any station, you can sell them or send them to everybody.".to_string(),
        Stage::Done(_) => {
            "The Cassandra is found, but the galaxy is still out there, and with the best drive you could visit Betelgeuse before it explodes.".to_string()
        }
    }
}

/// The player has arrived at a system, which `player.at` already says. Returns what to tell.
pub fn on_arrival(galaxy: &Galaxy, player: &mut Player) -> Vec<Note> {
    let (Some(at), Some(host)) = (galaxy.find(player.at), galaxy.find(player.story.host)) else { return vec![] };
    let here = &galaxy.systems[at].name;
    match player.story.stage {
        // Without a story, as in an old or broken file, she would be at the Sun.
        Stage::Search if host != 0 => {
            if player.story.readings.iter().any(|r| r.at == player.at) {
                return vec![];
            }
            let before = candidates(galaxy, &player.story).len();
            player.story.readings.push(listen(galaxy, at, host));
            if at == host { found(galaxy, player, host) } else { heard(galaxy, player, here, before) }
        }
        Stage::LookBack if sees_the_end(galaxy, &player.story, at) => {
            player.story.stage = Stage::Return;
            player.story.has_watched = true;
            let ago = NOW - player.story.end_year.unwrap_or(NOW);
            let wreck = &galaxy.systems[host].name;
            vec![Note::new(
                Tone::Story,
                "The last hour of the Cassandra",
                &[
                    &format!(
                        "{wreck} lies {:.0} light-years away. You are seeing it as it was then, and the Cassandra along with it.",
                        far_ly(galaxy, at, host),
                    ),
                    &format!(
                        "It is {:.0} again. Out of the glare of the star, where nobody ever looks, comes a large ship, in no particular hurry. \
                         There is a single flash, and then it slips back into the light to wait.",
                        NOW - ago,
                    ),
                    "That ship is the Apollo, and in all the years since, nobody has told it to stop waiting. When you return to the wreck, \
                     you will know where it hides.",
                ],
            )]
        }
        _ => vec![],
    }
}

fn heard(galaxy: &Galaxy, player: &Player, here: &str, before: usize) -> Vec<Note> {
    let readings = &player.story.readings;
    let after = candidates(galaxy, &player.story).len();
    let stars = if after == 1 { "Only one star fits".to_string() } else { format!("{after} stars fit") };
    let Some(year) = readings.last().and_then(|r| r.year) else {
        let silence = format!(
            "At {here} the receiver picks up nothing but static. The Cassandra has been sending since {FIRST_SIGNAL:.0}, so if not even her first \
             signal has made it this far, she must be more than {:.0} light-years away. {stars} everything you know so far.",
            NOW - FIRST_SIGNAL,
        );
        return vec![Note::new(Tone::Story, "Silence", &[&silence])];
    };
    let ago = (NOW - year).round();
    let year = NOW - ago;
    let sun_name = if here == "Sun" { "the Sun" } else { here };
    match readings.len() {
        1 => vec![Note::new(
            Tone::Story,
            "An old signal",
            &[
                &format!(
                    "Through the static comes a faint voice: \"Cassandra. It is {year:.0}.\" She was the first ship ever to outrun light, and \
                     nobody knows what became of her."
                ),
                &format!(
                    "Her radio is no faster than anybody else's. Here it is {NOW:.0}, so the words you have just heard spent {ago:.0} years on \
                     the way, and she is {ago:.0} light-years from {sun_name}."
                ),
                "No two stations hear the same date. Her owners put that down to a broken clock, and on the strength of it nobody ever went \
                 to look for her. Try listening at a second star.",
            ],
        )],
        2 => vec![Note::new(
            Tone::Story,
            "Another date",
            &[
                &format!(
                    "Here she says {year:.0}, which puts her {ago:.0} light-years from {sun_name}. Her clock was never broken. What \
                     changes from one star to the next is the distance."
                ),
                &format!(
                    "Every date draws a sphere around the star where you heard it, and she is to be found where all the spheres meet. {stars} so \
                     far, allowing her old clock an error of {CLOCK_ERROR:.0} years. Satellite navigation works in much the same way."
                ),
            ],
        )],
        // Later only what helps, because there is a new date after each jump.
        _ if after < before => vec![Note::new(
            Tone::Story, format!("Her date here: {year:.0}"), &[&format!("That puts her {ago:.0} light-years from {sun_name}. {stars} every date.")],
        )],
        _ => vec![],
    }
}

fn found(galaxy: &Galaxy, player: &mut Player, host: usize) -> Vec<Note> {
    let end = choose_end(galaxy, player.seed, host).unwrap_or(NOW - 40.0);
    let story = &mut player.story;
    (story.stage, story.end_year, story.found_at) = (Stage::LookBack, Some(end), player.jumps);
    let ago = NOW - end;
    vec![
        Note::new(
            Tone::Story,
            "The Cassandra",
            &[
                &format!(
                    "\"Cassandra. It is {NOW:.0}.\" For once the date is right, since the signal has no distance to cover. She is drifting near \
                     the station of {}, unlit, with a hole torn in her side.",
                    galaxy.systems[host].name,
                ),
                &format!(
                    "Nothing aboard still works except the beacon, which runs on a battery of its own. Her log breaks off in {end:.0}, in the \
                     middle of a word. The plans of her drive are still there, locked away, and something is still guarding them."
                ),
            ],
        ),
        Note::new(
            Tone::Story,
            "Looking back",
            &[
                &format!(
                    "What happened here {ago:.0} years ago? The answer is not lost. It is traveling outward as light, and by now it has come \
                     {ago:.0} light-years."
                ),
                &format!(
                    "You can outrun it. Go to a star that is {ago:.0} light-years from here, give or take {WATCH_YEARS}, and when you look back, \
                     you will see it happen."
                ),
            ],
        ),
    ]
}

/// Who waits here because of the story. The first one is the boss, and it is hidden if the player does not know better.
pub fn foes_here(_galaxy: &Galaxy, player: &Player) -> Vec<(Craft, String)> {
    let story = &player.story;
    let is_time = match story.stage {
        // Who returns without having looked is attacked by surprise.
        Stage::LookBack => player.jumps > story.found_at,
        Stage::Return => true,
        _ => false,
    };
    if !is_time || player.at != story.host {
        return vec![];
    }
    FOES.iter().filter(|f| !story.beaten.iter().any(|b| b == f.1)).map(|&(craft, name)| (craft, name.to_string())).collect()
}

pub fn on_kill(galaxy: &Galaxy, player: &mut Player, name: &str) -> Vec<Note> {
    if !foes_here(galaxy, player).iter().any(|f| f.1 == name) {
        return vec![];
    }
    player.story.beaten.push(name.to_string());
    if !foes_here(galaxy, player).is_empty() {
        return vec![];
    }
    player.story.stage = Stage::Choice;
    vec![Note::new(
        Tone::Story,
        "The guards are gone",
        &[
            "It is quiet now. On board the Apollo you find an old order from the owners of the Cassandra, to the effect that nobody may ever \
             have her plans.",
            "She had meant to give them away: a drive so simple that any village could build one. Her owners are in the business of selling \
             drives.",
            "The plans are in your hands now. Dock at a station, and decide what is to become of them.",
        ],
    )]
}

/// What the owners pay.
pub const REWARD: i64 = 10_000;

/// Well known stars, by their numbers in the Hipparcos catalog, with something true to say about some of them.
const LISTENERS: [(u64, &str); 8] = [
    (32349, ""), (91262, ""), (113368, ""), (69673, ""), (24608, ""), (21421, ""),
    (80763, ""), (27989, ", if it has not exploded by then"),
];

/// Who hears a radio signal from a system, and in which year, the first ones first.
fn hearings(galaxy: &Galaxy, from: usize) -> Vec<(usize, i64, &'static str)> {
    let mut all: Vec<_> = LISTENERS.iter().filter_map(|l| Some((galaxy.find(l.0)?, l.1))).chain([(0, "")]).filter(|l| l.0 != from)
        .map(|(i, remark)| (i, (NOW + far_ly(galaxy, i, from)).round() as i64, remark))
        .collect();
    all.sort_by_key(|h| h.1);
    all
}

pub fn finish(galaxy: &Galaxy, player: &mut Player, ending: Ending) -> Vec<Note> {
    if player.story.stage != Stage::Choice {
        return vec![];
    }
    player.story.stage = Stage::Done(ending);
    match ending {
        Ending::Sell => {
            player.cash += REWARD;
            player.earned += REWARD;
            vec![Note::new(
                Tone::Story,
                "Sold",
                &[
                    &format!(
                        "A friendly lawyer counts {REWARD} cr onto the table, feeds the plans into a stove and wishes you a pleasant journey. \
                         You never met."
                    ),
                    "The Cassandra goes on telling everybody the date. It is a different one at each star, and all of them are right.",
                    "Thank you for playing. The ship is yours to keep, and the stars are real.",
                ],
            )]
        }
        Ending::Broadcast => {
            let host = galaxy.find(player.story.host).unwrap_or(0);
            let years: Vec<String> = hearings(galaxy, host)
                .iter()
                .map(|&(i, year, remark)| format!("{} in {year}{remark}", if i == 0 { "the Sun" } else { &galaxy.systems[i].name }))
                .collect();
            vec![
                Note::new(
                    Tone::Story,
                    "To everybody",
                    &[
                        "The old beacon has stopped sending the date. In its place it sends the plans, over and over, in every direction and free of \
                         charge.",
                        &format!(
                            "They travel at the speed of light, and nobody can call them back. They will reach {}.",
                            years.join(", "),
                        ),
                    ],
                ),
                Note::new(
                    Tone::Story,
                    "This time they will believe her",
                    &[
                        "Nobody will pay you for this. But for centuries to come, on one world after another, somebody will build a ship from those \
                         plans and wonder who you were.",
                        "Thank you for playing. The ship is yours to keep, and the stars are real.",
                    ],
                ),
            ]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::economy::{Good, Upgrade};
    use super::super::galaxy::tests::galaxy;
    use super::super::missions::{self, Job};
    use super::super::{can_jump, jump_cost, DISCOVERY};
    use super::*;

    #[test]
    fn test_the_dates_lead_to_her_for_all_seeds() {
        let g = galaxy();
        let (mut hosts, mut most, mut places_sum, mut first) = (std::collections::HashSet::new(), 0, 0, 0);
        for seed in 0..200 {
            let story = begin(&g, seed);
            let host = g.find(story.host).unwrap();
            hosts.insert(host);
            assert!((28.0..=45.0).contains(&g.systems[host].distance_pc()));
            let (places, left) = best_places(&g, host, 4);
            let readings: Vec<Reading> = places.iter().map(|&at| listen(&g, at, host)).collect();
            assert_eq!(left, vec![host]);
            assert_eq!(candidates(&g, &Story { readings: readings.clone(), ..Default::default() }), left);
            assert!(readings[0].year.is_some());
            first += candidates(&g, &Story { readings: readings[..1].to_vec(), ..Default::default() }).len();
            most = most.max(places.len());
            places_sum += places.len();
            // Whatever is heard anywhere, also silence, never excludes her.
            assert!(reachable(&g).iter().all(|&at| fits(&g, &listen(&g, at, host), host)));
            let end = choose_end(&g, seed, host).unwrap();
            assert!(end > FIRST_SIGNAL && end < NOW);
            let s = Story { stage: Stage::LookBack, end_year: Some(end), ..story };
            assert!(reachable(&g).iter().filter(|&&i| sees_the_end(&g, &s, i)).count() >= 3);
        }
        println!("{} hosts; best case {} places on average, at most {most}; {} fit the first date", hosts.len(), places_sum as f64 / 200.0, first / 200);
        assert!(hosts.len() > 50);
    }

    #[test]
    fn test_foes_come_only_after_the_first_visit_and_both_endings_work() {
        let g = galaxy();
        for (seed, ending) in [(3, Ending::Sell), (4, Ending::Broadcast)] {
            let mut p = Player { seed, story: begin(&g, seed), ..Default::default() };
            assert_eq!(on_arrival(&g, &mut p).len(), 1);
            assert!(on_arrival(&g, &mut p).is_empty() && p.story.readings.len() == 1);
            assert!(finish(&g, &mut p, ending).is_empty() && p.story.stage == Stage::Search);
            (p.at, p.jumps) = (p.story.host, 5);
            assert!(foes_here(&g, &p).is_empty());
            assert_eq!(on_arrival(&g, &mut p).len(), 2);
            assert!(foes_here(&g, &p).is_empty() && p.story.stage == Stage::LookBack);
            p.jumps = 7;
            let foes = foes_here(&g, &p);
            assert!(foes.len() == 3 && foes[0].0 == Craft::Hulk);
            assert!(on_kill(&g, &mut p, "Magpie").is_empty());
            let notes: usize = foes.iter().map(|f| on_kill(&g, &mut p, &f.1).len()).sum();
            assert!(notes == 1 && p.story.stage == Stage::Choice && foes_here(&g, &p).is_empty());
            let notes = finish(&g, &mut p, ending);
            assert!(p.story.stage == Stage::Done(ending) && !notes.is_empty());
            assert!(ending == Ending::Sell || notes[0].paragraphs[1].contains("the Sun in 22") || notes[0].paragraphs[1].contains("the Sun in 23"));
        }
        assert_eq!(hearings(&g, 0).len(), LISTENERS.len());
    }

    #[test]
    fn test_a_saved_game_can_still_be_won_when_stars_have_moved() {
        let g = galaxy();
        let mut p = Player { seed: 5, story: begin(&g, 5), ..Default::default() };
        let host = g.find(p.story.host).unwrap();
        let there = g.systems[g.within(0, 10.0)[0]].id;
        p.story.readings = [0, there].map(|at| Reading { at, year: Some(2060.0) }).to_vec();
        assert!(!candidates(&g, &p.story).contains(&host));
        update(&g, &mut p);
        assert!(candidates(&g, &p.story).contains(&host) && p.story.end_year.is_none());
        (p.story.stage, p.story.end_year) = (Stage::LookBack, Some(NOW - 0.1));
        update(&g, &mut p);
        assert!(reachable(&g).iter().any(|&i| sees_the_end(&g, &p.story, i)));
        let before = p.clone();
        update(&g, &mut p);
        assert_eq!(before, p);
    }

    /// Somebody who plays sensibly but not perfectly, and wins all fights with some damage.
    struct Bot<'a> {
        g: &'a Galaxy,
        p: Player,
        rng: Rng,
        log: Vec<String>,
        shown: Vec<Note>,
    }

    impl Bot<'_> {
        fn at(&self) -> usize {
            self.g.find(self.p.at).unwrap()
        }

        fn shop(&mut self) {
            economy::repair(&mut self.p);
            economy::buy_fuel(&mut self.p);
            use Upgrade::*;
            // Money for goods has to stay, and what is not needed for the story comes last.
            for upgrade in [Hold, Drive, Laser, Shield, Telescope] {
                let Some(o) = economy::upgrades(&self.p).into_iter().find(|o| o.upgrade == upgrade) else { continue };
                if upgrade == Drive && self.p.drive >= 2 {
                    continue;
                }
                if self.p.cash >= o.price * 5 / 4 && economy::install(&mut self.p, upgrade) {
                    self.log.push(format!("{}@{}({})", o.name, self.p.jumps, self.p.cash));
                }
                if upgrade == Drive && self.p.drive == 0 {
                    break;
                }
            }
        }

        /// Fill the hold with what earns most at the next stop.
        fn load(&mut self, to: usize) -> i64 {
            let at = self.at();
            let profit = |good: Good| {
                let (here, there) = (economy::price(self.g, &self.p, at, good), economy::price(self.g, &self.p, to, good));
                let tons = economy::fit(&self.p).hold.saturating_sub(economy::cargo_tons(&self.p)).min((self.p.cash / here.buy) as u32) as i64;
                // Each ton lowers the price for the next.
                if economy::is_sold_out(self.g, &self.p, at, good) { 0 } else { tons * (there.sell * (1000 - 6 * tons) / 1000 - here.buy) }
            };
            let good = Good::ALL.into_iter().max_by_key(|&good| profit(good)).unwrap();
            let expected = profit(good);
            if expected > 0 {
                economy::buy(self.g, &mut self.p, good, 99);
            }
            expected
        }

        fn sell(&mut self) {
            for good in Good::ALL {
                economy::sell(self.g, &mut self.p, good, 999);
            }
        }

        fn jump(&mut self, to: usize) {
            self.load(to);
            economy::buy_fuel(&mut self.p);
            let from = self.at();
            assert!(can_jump(self.g, &self.p, from, to), "jump {}: {:?}", self.p.jumps, self.p);
            let (distance, extra) = jump_cost(self.g, &self.p, from, to);
            self.p.fuel = (self.p.fuel - distance - extra * self.rng.unit()).max(0.0);
            self.p.jumps += 1;
            self.p.at = self.g.systems[to].id;
            if !self.p.visited.contains(&self.p.at) {
                self.p.visited.push(self.p.at);
                self.p.cash += DISCOVERY;
            }
            let story = foes_here(self.g, &self.p);
            let foes = if story.is_empty() { missions::foes_here(self.g, &self.p) } else { story };
            if foes.is_empty() && self.p.jumps > 3 && self.rng.chance(0.3) {
                self.p.hull -= 30.0;
                self.p.cash += 60;
            }
            self.shown.extend(on_arrival(self.g, &mut self.p));
            for (craft, name) in foes {
                self.p.hull -= 15.0;
                self.p.cash += if craft == Craft::Hulk { 200 } else { 60 };
                missions::on_kill(self.g, &mut self.p, &name);
                self.shown.extend(on_kill(self.g, &mut self.p, &name));
            }
            missions::on_docked(self.g, &mut self.p);
            self.sell();
            self.shop();
        }

        fn go(&mut self, to: usize) {
            let way = self.g.route(self.at(), to, economy::fit(&self.p).range).expect("a way");
            let stage = self.p.story.stage;
            for next in way {
                // She can also be on the way to somewhere else.
                if self.p.story.stage == stage {
                    self.jump(next);
                }
            }
        }

        /// One jump for money, to one of the better places. Parcels that fit the way come along.
        fn trade(&mut self) {
            let at = self.at();
            for m in missions::offers(self.g, &self.p) {
                if matches!(m.job, Job::Courier { to } if self.g.distance(at, self.g.find(to).unwrap()) <= economy::fit(&self.p).range) {
                    missions::accept(&mut self.p, m);
                }
            }
            let mut goals: Vec<(i64, usize)> = Vec::new();
            for to in self.g.within(at, economy::fit(&self.p).range.min(self.p.fuel)) {
                let before = self.p.clone();
                let parcel: i64 = self.p.missions.iter().filter(|m| m.target() == Some(self.g.systems[to].id)).map(|m| m.pay).sum();
                let profit = self.load(to) + parcel;
                self.p = before;
                goals.push((profit, to));
            }
            goals.sort_by_key(|g| -g.0);
            let k = self.rng.below(goals.len().min(3));
            self.jump(goals[k].1);
        }
    }

    #[test]
    fn test_a_bot_finishes_the_game() {
        let g = galaxy();
        for seed in 0..8 {
            let mut b = Bot {
                g: &g, p: Player { seed, story: begin(&g, seed), ..Default::default() }, rng: Rng::of(&[seed, 99]), log: vec![], shown: vec![],
            };
            b.shown = on_arrival(&g, &mut b.p);
            while b.p.story.stage == Stage::Search {
                assert!(!objective(&g, &b.p).is_empty() && b.p.jumps < 60);
                let fit = candidates(&g, &b.p.story);
                // Where she really is can always be reached, but not everywhere she could be.
                let to = fit.iter().copied().find(|&i| g.route(b.at(), i, economy::fit(&b.p).range).is_some());
                match to {
                    // When more dates do not help, only looking does.
                    Some(to) if b.p.drive > 0 && (fit.len() <= 3 || b.p.jumps > 30) => b.go(to),
                    _ => b.trade(),
                }
            }
            let found = b.p.jumps;
            assert_eq!(b.p.story.stage, Stage::LookBack);
            let watch = reachable(&g).iter().copied().filter(|&i| sees_the_end(&g, &b.p.story, i));
            let watch = watch.min_by(|&a, &c| g.distance(b.at(), a).total_cmp(&g.distance(b.at(), c))).unwrap();
            assert!(objective(&g, &b.p).contains("light-years from"));
            b.go(watch);
            assert!(b.p.story.has_watched && b.p.story.stage == Stage::Return);
            let watched = b.p.jumps;
            while b.p.laser == 0 || b.p.shield == 0 {
                b.trade();
            }
            b.go(g.find(b.p.story.host).unwrap());
            assert_eq!(b.p.story.stage, Stage::Choice);
            let (jumps, cash) = (b.p.jumps, b.p.cash);
            b.shown.extend(finish(&g, &mut b.p, Ending::Broadcast));
            println!("seed {seed}: found {found}, watched {watched}, end {jumps} with {cash} cr; {}", b.log.join(", "));
            if seed == 0 {
                for n in &b.shown {
                    println!("  [{}] {}", n.title, n.paragraphs.join(" / "));
                }
            }
            assert!((10..=70).contains(&jumps), "{jumps}");
        }
    }
}
