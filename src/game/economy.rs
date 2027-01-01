//! Goods, prices, and what can be bought for the ship. The game made all of this up, but the prices follow from real stars.

use super::galaxy::{Galaxy, System};
use super::math::Rng;
use super::missions::{self, Job};
use super::player::{Player, NUM_GOODS};
use super::stars::Kind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Good {
    Food,
    Ice,
    Machines,
    PowerCells,
    UvCrystals,
    Archives,
    Stardust,
    Technetium,
}

impl Good {
    pub const ALL: [Self; NUM_GOODS] = [
        Self::Food, Self::Ice, Self::Machines, Self::PowerCells, Self::UvCrystals, Self::Archives, Self::Stardust, Self::Technetium,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Food => "Food",
            Self::Ice => "Ice",
            Self::Machines => "Machines",
            Self::PowerCells => "Power cells",
            Self::UvCrystals => "UV crystals",
            Self::Archives => "Archives",
            Self::Stardust => "Stardust",
            Self::Technetium => "Technetium",
        }
    }

    /// The usual price of a ton.
    pub fn base(self) -> f64 {
        [20.0, 12.0, 60.0, 45.0, 90.0, 110.0, 75.0, 220.0][self as usize]
    }

    /// How the price differs, by [`column`].
    fn levels(self) -> [f64; 6] {
        match self {
            Self::Food => [1.0, 0.6, 1.4, 1.7, 1.3, 1.5],
            Self::Ice => [0.5, 0.9, 1.6, 1.8, 1.5, 1.7],
            Self::Machines => [0.7, 0.9, 1.2, 1.3, 1.2, 1.3],
            Self::PowerCells => [1.4, 1.1, 0.7, 0.55, 0.9, 0.8],
            Self::UvCrystals => [1.2, 1.3, 0.75, 0.65, 1.1, 1.0],
            Self::Archives => [1.1, 0.8, 1.2, 1.3, 1.1, 1.3],
            Self::Stardust => [1.2, 1.2, 1.1, 1.0, 0.8, 0.6],
            Self::Technetium => [1.15, 1.25, 1.1, 1.1, 0.9, 0.6],
        }
    }

    /// What is true about the star comes first, and then what the game makes of it.
    fn reasons(self) -> [&'static str; 6] {
        match self {
            Self::Food => [
                "Orange dwarfs will still be shining long after the Sun has given up, so the farms here see no reason to hurry.",
                "A star like this shines steadily for billions of years, which is as much as any farmer could ask of it.",
                "White stars burn out sooner than the Sun, and nobody has thought it worth planting anything.",
                "Blue stars pour out ultraviolet light, which is hard on lettuce.",
                "As this star swelled, it grew brighter, and the farms that used to be comfortably warm had to be given up.",
                "This giant was once a far fainter star. Anything that grew in its light back then is toast.",
            ],
            Self::Ice => [
                "Around so dim a star it is cold enough for ice quite close in, and the tugs are home by supper.",
                "Ice lasts only in the outer reaches of a system like this one, though the tugs do bring some in.",
                "In the light of so bright a star, ice survives only far out, and every ton of it has to be towed all the way back.",
                "Near a star this brilliant nothing stays frozen for long, which makes ice a luxury.",
                "Whatever ice there was nearby vanished as the star brightened, and the rest is a long way out.",
                "A giant shines so fiercely that you have to go a very long way out before you find anything frozen.",
            ],
            Self::Machines => [
                "No star on the chart outlives an orange dwarf, and the factories here, long since paid off, sell cheaply.",
                "This star will last for billions of years, which makes it a safe place to build a factory.",
                "White stars squander their hydrogen and die young, so those who had factories to build went and built them elsewhere.",
                "A blue star is spent in less than a billion years, and industry prefers a longer lease.",
                "The hydrogen in the core of this star has run out, and investors have taken their factories elsewhere.",
                "A red giant is nearing the end of its life. Nobody builds factories here, and every last bolt arrives by ship.",
            ],
            Self::PowerCells => [
                "An orange dwarf is fainter than the Sun, so the cells take a long time to charge here.",
                "The light is much like the Sun's, and the cells charge neither quickly nor slowly.",
                "A white star outshines the Sun many times over, and its cells charge quickly and sell cheaply.",
                "Blue stars throw out light in such enormous quantities that power here costs next to nothing.",
                "Giants are generous with their light, which keeps the chargers humming and the price down.",
                "A large giant gives plenty of light, although a good part of it is infrared.",
            ],
            Self::UvCrystals => [
                "These crystals grow in ultraviolet light, and a star this cool has hardly any to offer.",
                "There is some ultraviolet in the light here, enough for a sunburn but not for growing crystals.",
                "Hot stars are rich in ultraviolet light, which is exactly what these crystals need to grow.",
                "Much of what a blue star gives off is ultraviolet. People stay indoors, and the crystals flourish.",
                "For all its size, this giant is not hot enough to give much ultraviolet light, so the crystals have to come from elsewhere.",
                "Red giants give off next to no ultraviolet light, but there is not much demand for the crystals here either.",
            ],
            Self::Archives => [
                "Orange dwarfs have been around for a very long time, but people have not, and records from Earth are scarce here.",
                "The star could almost pass for the Sun, so the homesick settled here and brought all their records with them.",
                "The light is whiter here than it is at home, and people will pay for pictures of how things used to look.",
                "Nothing looks quite right in this blue light, and old pictures from Earth fetch a good price.",
                "One day the Sun will swell into a giant like this, which gives people here a taste for reading about the time before.",
                "News from Earth has a very long way to come, and by the time it gets here it is both scarce and stale.",
            ],
            Self::Stardust => [
                "Dwarf stars blow no dust into space, so every gram on sale here came by ship.",
                "A star like the Sun makes no dust worth sweeping up, and what there is has been shipped in.",
                "Fresh stardust forms around large, cool stars, and this one is neither, so the dust has to be shipped in.",
                "Fresh stardust forms around cool giants. Near a star as hot as this, all of it has to be shipped in.",
                "Giants shed dust once they have swollen further than this one has. A little is already being collected here.",
                "Large, cool giants really do shed dust, and here it is swept up, bagged and sold.",
            ],
            Self::Technetium => [
                "Dwarf stars make no technetium, and since it decays within millions of years, none is left from before they formed.",
                "Neither the Sun nor any star like it contains technetium. Whatever there was at the beginning decayed long ago.",
                "Technetium is not made here, and the element does not keep: whatever there once was has long since decayed.",
                "This star makes no technetium, and any that was lying around when it formed has decayed.",
                "Some giants do make technetium, but only once they are larger than this one. The owner of the smelter remains hopeful.",
                "Technetium has been found in some red giants, which must have made it themselves. Here it is collected.",
            ],
        }
    }
}

/// The column of the tables above. A supergiant can also be hot and blue, and then it neither sheds dust nor has technetium.
fn column(s: &System) -> usize {
    match s.kind {
        Kind::OrangeDwarf => 0,
        Kind::Yellow => 1,
        Kind::White => 2,
        Kind::Blue => 3,
        Kind::OrangeGiant => 4,
        Kind::RedGiant => 5,
        Kind::Supergiant if s.star.bp_rp < 0.4 => 3,
        // Neither hot nor cool: they have swollen as well, and most is like at an orange giant.
        Kind::Supergiant if s.star.bp_rp < 1.6 => 4,
        Kind::Supergiant => 5,
    }
}

/// How the price of a good at this kind of star compares to the usual one, before each station adds its whims.
pub fn usual_level(system: &System, good: Good) -> f64 {
    good.levels()[column(system)]
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    /// What the player pays for the next ton, and gets for it.
    pub buy: i64,
    pub sell: i64,
    /// Compared to the usual price: less than 1 is cheap here.
    pub level: f64,
    /// Why it is cheap or expensive at this star, in a short sentence.
    pub reason: &'static str,
}

/// What the station keeps of each ton that it sells.
const FEE: f64 = 0.03;
/// How much less each ton already sold makes the next one worth, and the least that is paid.
const DROP: f64 = 0.012;
const LEAST: f64 = 0.4;
/// Tons that a station gets rid of while the player makes one jump.
const RECOVERY: f64 = 0.04 / DROP;

/// Tons that the player has sold here lately.
fn glut(player: &Player, system: u64, good: Good) -> f64 {
    let sold = player.sold.iter().find(|s| s.0 == system && s.1 == good as u8);
    sold.map_or(0.0, |s| (s.2 as f64 - RECOVERY * player.jumps.saturating_sub(s.3) as f64).max(0.0))
}

fn sell_price(middle: f64, glut: f64) -> i64 {
    ((middle * (1.0 - DROP * glut).max(LEAST)).floor() as i64).max(1)
}

fn level(galaxy: &Galaxy, player: &Player, system: usize, good: Good) -> f64 {
    let s = &galaxy.systems[system];
    usual_level(s, good) * Rng::of(&[player.seed, s.id, good as u64, 2]).between(0.9, 1.1)
}

/// Selling here makes only selling worse. If it made buying cheaper as well, buying everything back would earn money.
pub fn price(galaxy: &Galaxy, player: &Player, system: usize, good: Good) -> Price {
    let s = &galaxy.systems[system];
    let level = level(galaxy, player, system, good);
    let middle = good.base() * level;
    let reason = if is_sold_out(galaxy, player, system, good) {
        "Sold out, and so badly missed that somebody here is offering a job to fetch more."
    } else if s.is_sun() && good == Good::Archives {
        "All the old archives came from here in the first place, and nobody has the shelves for them."
    } else {
        good.reasons()[column(s)]
    };
    Price { buy: (middle * (1.0 + FEE)).ceil() as i64, sell: sell_price(middle, glut(player, s.id, good)), level, reason }
}

/// Whoever pays extra for a good to be brought here cannot get it here. Otherwise the player would just buy it next door.
pub fn is_sold_out(galaxy: &Galaxy, player: &Player, system: usize, good: Good) -> bool {
    let id = galaxy.systems[system].id;
    let asks = |m: &missions::Mission| m.from == id && matches!(m.job, Job::Prospect { good: g, .. } if g == good as u8);
    player.missions.iter().any(asks) || player.at == id && missions::offers(galaxy, player).iter().any(asks)
}

pub fn cargo_tons(player: &Player) -> u32 {
    player.cargo.iter().sum()
}

/// Buy up to this many tons at the system where the player is. Returns how many it was.
pub fn buy(galaxy: &Galaxy, player: &mut Player, good: Good, tons: u32) -> u32 {
    let Some(at) = galaxy.find(player.at) else { return 0 };
    if is_sold_out(galaxy, player, at, good) {
        return 0;
    }
    let price = price(galaxy, player, at, good).buy;
    let space = fit(player).hold.saturating_sub(cargo_tons(player));
    let tons = tons.min(space).min((player.cash.max(0) / price) as u32);
    player.cash -= price * tons as i64;
    player.cargo[good as usize] += tons;
    player.paid[good as usize] += price * tons as i64;
    tons
}

pub fn sell(galaxy: &Galaxy, player: &mut Player, good: Good, tons: u32) -> u32 {
    let Some(at) = galaxy.find(player.at) else { return 0 };
    let middle = good.base() * level(galaxy, player, at, good);
    let tons = tons.min(player.cargo[good as usize]);
    if tons == 0 {
        return 0;
    }
    let before = glut(player, player.at, good);
    let income: i64 = (0..tons).map(|i| sell_price(middle, before + i as f64)).sum();
    let cost = unload(player, good as usize, tons);
    player.cash += income;
    player.earned += (income - cost).max(0);
    // More than what makes the lowest price is forgotten, so that no market is spoiled forever.
    let after = (before + tons as f64).min((1.0 - LEAST) / DROP);
    let (now, id) = (player.jumps, player.at);
    player.sold.retain(|s| (s.0, s.1) != (id, good as u8) && s.2 as f64 > RECOVERY * now.saturating_sub(s.3) as f64);
    player.sold.push((id, good as u8, after as f32, now));
    tons
}

/// Take goods off the ship. Returns what these had cost.
pub fn unload(player: &mut Player, good: usize, tons: u32) -> i64 {
    let had = player.cargo[good];
    let tons = tons.min(had);
    if tons == 0 {
        return 0;
    }
    let cost = player.paid[good] * tons as i64 / had as i64;
    player.cargo[good] -= tons;
    player.paid[good] -= cost;
    cost
}

/// What the ship can do with its equipment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fit {
    /// In tons.
    pub hold: u32,
    /// Longest jump, and size of the tank, in parsecs.
    pub range: f64,
    pub tank: f64,
    pub laser_damage: f64,
    pub shield: f64,
    pub hull: f64,
}

const HOLDS: [u32; 3] = [20, 35, 60];
pub const RANGES: [f64; 4] = [8.0, 12.0, 20.0, 30.0];
const LASERS: [f64; 3] = [8.0, 12.0, 18.0];
const SHIELDS: [f64; 2] = [60.0, 110.0];
const HULL: f64 = 80.0;
pub const MAX_MISSILES: u32 = 4;

fn of_level<T: Copy>(levels: &[T], level: u8) -> T {
    levels[(level as usize).min(levels.len() - 1)]
}

pub fn fit(player: &Player) -> Fit {
    let range = of_level(&RANGES, player.drive);
    Fit {
        hold: of_level(&HOLDS, player.hold),
        range,
        tank: 2.5 * range,
        laser_damage: of_level(&LASERS, player.laser),
        shield: of_level(&SHIELDS, player.shield),
        hull: HULL,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Upgrade {
    Hold,
    Drive,
    Laser,
    Shield,
    Scoop,
    Telescope,
    Missile,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub upgrade: Upgrade,
    pub name: &'static str,
    /// What it does, in a short sentence.
    pub effect: &'static str,
    pub price: i64,
}

/// The next level of all that the ship does not have yet.
pub fn upgrades(player: &Player) -> Vec<Offer> {
    let offer = |upgrade, name, effect, price| Some(Offer { upgrade, name, effect, price });
    [
        match player.hold {
            0 => offer(Upgrade::Hold, "Larger hold", "Room for 35 tons of cargo where there used to be 20.", 400),
            1 => offer(Upgrade::Hold, "Freighter hold", "Room for 60 tons of cargo instead of 35.", 1800),
            _ => None,
        },
        match player.drive {
            0 => offer(Upgrade::Drive, "Drive II", "Jumps up to 39 light-years instead of 26, on a larger tank.", 900),
            1 => offer(Upgrade::Drive, "Drive III", "Jumps up to 65 light-years instead of 39, on a larger tank still.", 3000),
            2 => offer(Upgrade::Drive, "Drive IV", "Up to 98 light-years a jump instead of 65. Betelgeuse is within reach.", 7000),
            _ => None,
        },
        match player.laser {
            0 => offer(Upgrade::Laser, "Beam laser", "Hits half as hard again as the laser your ship came with.", 700),
            1 => offer(Upgrade::Laser, "Military laser", "Hits half as hard again as the beam laser.", 2500),
            _ => None,
        },
        if player.shield == 0 { offer(Upgrade::Shield, "Shield II", "Soaks up almost twice as much punishment before it fails.", 800) } else { None },
        if player.scoop { None } else { offer(Upgrade::Scoop, "Fuel scoop", "Free fuel, straight from the star, if you dare to go that close.", 500) },
        if player.telescope {
            None
        } else {
            offer(Upgrade::Telescope, "Survey telescope", "Measures how far away stars are, for which stations pay well.", 600)
        },
        if player.missiles >= MAX_MISSILES { None } else { offer(Upgrade::Missile, "Missile", "Finds its own way to the target. The ship has room for 4.", 60) },
    ]
    .into_iter()
    .flatten()
    .collect()
}

pub fn install(player: &mut Player, upgrade: Upgrade) -> bool {
    let Some(offer) = upgrades(player).into_iter().find(|o| o.upgrade == upgrade && o.price <= player.cash) else { return false };
    player.cash -= offer.price;
    match upgrade {
        Upgrade::Hold => player.hold += 1,
        Upgrade::Drive => player.drive += 1,
        Upgrade::Laser => player.laser += 1,
        Upgrade::Shield => player.shield += 1,
        Upgrade::Scoop => player.scoop = true,
        Upgrade::Telescope => player.telescope = true,
        Upgrade::Missile => player.missiles += 1,
    }
    true
}

/// Credits per parsec of fuel, and per point of the hull.
const FUEL: f64 = 2.0;
const HULL_POINT: f64 = 1.0;

/// What filling the tank and mending the hull costs. Buying does as much as the money is enough for.
pub fn fuel_price(player: &Player) -> i64 {
    ((fit(player).tank - player.fuel).max(0.0) * FUEL).ceil() as i64
}

/// Pay for a part of what is missing, and return that part.
fn pay_part(player: &mut Player, price: i64) -> f64 {
    let paid = price.min(player.cash).max(0);
    player.cash -= paid;
    if price > 0 { paid as f64 / price as f64 } else { 0.0 }
}

pub fn buy_fuel(player: &mut Player) {
    let (price, missing) = (fuel_price(player), (fit(player).tank - player.fuel).max(0.0));
    player.fuel += missing * pay_part(player, price);
}

pub fn repair_price(player: &Player) -> i64 {
    ((fit(player).hull - player.hull).max(0.0) * HULL_POINT).ceil() as i64
}

pub fn repair(player: &mut Player) {
    let (price, missing) = (repair_price(player), (fit(player).hull - player.hull).max(0.0));
    player.hull += missing * pay_part(player, price);
}

/// Whether the player cannot get anywhere: no star is in reach with this fuel, and there is no money for more.
pub fn is_stranded(galaxy: &Galaxy, player: &Player) -> bool {
    let Some(at) = galaxy.find(player.at) else { return false };
    let nearest = (0..galaxy.systems.len()).filter(|&i| i != at).map(|i| galaxy.distance(at, i)).fold(f64::INFINITY, f64::min);
    nearest > player.fuel.max((player.fuel + player.cash.max(0) as f64 / FUEL).min(fit(player).tank))
}

/// Let somebody bring fuel for a part of the money. Returns what it cost.
pub fn call_for_help(player: &mut Player) -> i64 {
    let cost = player.cash.max(0) / 4;
    player.cash -= cost;
    fuel_for_a_jump(player);
    cost
}

/// Enough for the longest jump, so the way that the player came is always open.
fn fuel_for_a_jump(player: &mut Player) {
    player.fuel = player.fuel.max(fit(player).range);
}

/// Lose what a lost fight costs. The player wakes up at the last station.
pub fn lose_ship(player: &mut Player) {
    (player.cargo, player.paid) = Default::default();
    player.cash -= player.cash.max(0) / 5;
    player.at = player.last_dock;
    player.docked = true;
    player.hull = fit(player).hull;
    fuel_for_a_jump(player);
}

#[cfg(test)]
mod tests {
    use super::super::galaxy::tests::galaxy;
    use super::*;

    #[test]
    fn test_a_station_alone_never_earns_money() {
        let g = galaxy();
        for system in [0, 1, 5, 100, g.named("Vega").unwrap(), g.named("Arcturus").unwrap()] {
            for good in Good::ALL {
                let at = g.systems[system].id;
                let mut p = Player { cash: 50_000, hold: 2, at, seed: 7, ..Default::default() };
                for tons in [60, 1, 13, 60, 60] {
                    let price = price(&g, &p, system, good);
                    assert!(price.sell < price.buy && price.sell > 0 && !price.reason.is_empty());
                    let before = p.cash;
                    let bought = buy(&g, &mut p, good, tons);
                    assert_eq!(sell(&g, &mut p, good, tons), bought);
                    assert!(bought == 0 || p.cash < before);
                }
                assert_eq!((p.cargo, p.paid), Default::default());
            }
        }
    }

    #[test]
    fn test_markets_recover_and_the_hold_and_cash_limit_buying() {
        let g = galaxy();
        let mut p = Player { cash: 1_000, ..Default::default() };
        assert_eq!(buy(&g, &mut p, Good::Food, 99), 20);
        assert_eq!(buy(&g, &mut p, Good::Ice, 1), 0);
        let fresh = price(&g, &p, 0, Good::Food).sell;
        sell(&g, &mut p, Good::Food, 20);
        assert!(price(&g, &p, 0, Good::Food).sell < fresh);
        p.jumps = 7;
        assert_eq!(price(&g, &p, 0, Good::Food).sell, fresh);
        p.cash = 5;
        assert_eq!(buy(&g, &mut p, Good::Technetium, 1), 0);
    }

    #[test]
    fn test_there_is_always_a_way_to_go_on() {
        let g = galaxy();
        let nearest = |p: &Player| g.distance(g.find(p.at).unwrap(), g.within(g.find(p.at).unwrap(), 1000.0)[0]);
        for drive in 0..4 {
            let mut p = Player { cash: 0, fuel: 0.0, drive, ..Default::default() };
            assert!(is_stranded(&g, &p));
            assert_eq!(call_for_help(&mut p), 0);
            assert!(!is_stranded(&g, &p) && p.fuel >= nearest(&p));
            (p.cash, p.fuel, p.hull, p.cargo[0], p.at) = (101, 0.0, 0.0, 9, 32349);
            lose_ship(&mut p);
            assert_eq!((p.cash, p.cargo[0], p.at, p.docked, p.hull), (81, 0, 0, true, 80.0));
            assert!(p.fuel >= nearest(&p));
        }
        let mut p = Player { cash: 10, fuel: 0.0, hull: 0.0, ..Default::default() };
        assert!(!is_stranded(&g, &p));
        buy_fuel(&mut p);
        assert_eq!((p.cash, p.fuel.round()), (0, 5.0));
        p.cash = 500;
        buy_fuel(&mut p);
        repair(&mut p);
        assert_eq!((fuel_price(&p), repair_price(&p), p.cash), (0, 0, 390));
    }

    #[test]
    fn test_everything_on_offer_can_be_installed_until_nothing_is_left() {
        let mut p = Player { cash: 100_000, ..Default::default() };
        while let Some(o) = upgrades(&p).first().cloned() {
            let before = p.cash;
            assert!(install(&mut p, o.upgrade));
            assert_eq!(p.cash, before - o.price);
        }
        assert_eq!((fit(&p).hold, fit(&p).range, fit(&p).laser_damage, p.missiles), (60, 30.0, 18.0, 4));
        assert!(!install(&mut Player { cash: 399, ..Default::default() }, Upgrade::Hold));
    }
}
