//! True facts about stars in the game, with their sources.

use super::galaxy::Galaxy;

pub struct Fact {
    /// The name of the star, as the map shows it in English.
    pub star: &'static str,
    pub text: &'static str,
    /// Who says so, short: "Kervella et al. 2003".
    pub source: &'static str,
    pub url: &'static str,
}

/// Each source was read, and says so. Only papers and pages of space agencies and observatories count, no encyclopedias.
/// All are about a star of the game: the list of what the player has learned counts them, so each must be possible to find.
pub const FACTS: &[Fact] = &[
    Fact {
        star: "Sun",
        text: "The Sun is in the Local Bubble, a cavity in the gas of the Galaxy. Nearly all places nearby where stars are \
            born lie on its surface.",
        source: "Zucker et al. 2022",
        url: "https://arxiv.org/abs/2201.05124",
    },
    Fact {
        star: "Sun",
        text: "The star Gliese 710 will come close to the Sun, with a chance of 95% closer than 0.08 parsecs. That is \
            inside of the cloud of comets.",
        source: "Bailer-Jones et al. 2018",
        url: "https://arxiv.org/abs/1805.07581",
    },
    Fact {
        star: "Sun",
        text: "About 70,000 years ago, a pair of dim dwarfs flew by at only 0.25 parsecs, through the outer cloud of \
            comets. It is called Scholz's Star.",
        source: "Mamajek et al. 2015",
        url: "https://arxiv.org/abs/1502.04655",
    },
    Fact {
        star: "Sun",
        text: "From New Horizons, 47 times as far from the Sun as Earth, the nearest stars are at other places in the sky. \
            From two of them, astronomers calculated where the probe was.",
        source: "Lauer et al. 2025",
        url: "https://arxiv.org/abs/2506.21666",
    },
    Fact {
        star: "Sun",
        text: "The center of the Galaxy is about 8,178 parsecs from here, which is known to 0.3%. A star that circles the \
            black hole there in 16 years gave it away.",
        source: "GRAVITY Collaboration 2019",
        url: "https://arxiv.org/abs/1904.05721",
    },
    Fact {
        star: "Rigil Kentaurus",
        text: "The dim third star here, Proxima, belongs to the two bright ones. But it is so far out that one round takes \
            about 550,000 years.",
        source: "Kervella et al. 2017",
        url: "https://arxiv.org/abs/1611.03495",
    },
    Fact {
        star: "Rigil Kentaurus",
        text: "The dim third star here, Proxima, has a planet at least 1.3 times as heavy as Earth. It goes around in 11.2 \
            days, and water could be liquid there.",
        source: "Anglada-Escudé et al. 2016",
        url: "https://arxiv.org/abs/1609.03449",
    },
    Fact {
        star: "Sirius",
        text: "The dim companion Sirius B is a dead star, a white dwarf: as heavy as the Sun, and the brightest of its \
            kind. The two circle each other in 50 years.",
        source: "Bond et al. 2017",
        url: "https://arxiv.org/abs/1703.10625",
    },
    Fact {
        star: "Procyon",
        text: "A white dwarf circles Procyon in 41 years. It was once the heavier one of the two, so it died first. Now it \
            has only 0.6 times the mass of the Sun.",
        source: "Bond et al. 2015",
        url: "https://arxiv.org/abs/1510.00485",
    },
    Fact {
        star: "Altair",
        text: "Altair turns so fast that it is not round. It was the first normal star besides the Sun for which that was \
            seen directly.",
        source: "van Belle et al. 2001",
        url: "https://arxiv.org/abs/astro-ph/0106184",
    },
    Fact {
        star: "Altair",
        text: "There is a picture of the surface of Altair. It shows that this fast-turning star is brighter at its poles \
            than at its equator.",
        source: "Monnier et al. 2007",
        url: "https://arxiv.org/abs/0706.0867",
    },
    Fact {
        star: "ξ Bootis B",
        text: "The brighter star here has a magnetic field that changed clearly within 40 nights. Such stars help to \
            understand the activity of the Sun.",
        source: "Petit et al. 2005",
        url: "https://arxiv.org/abs/astro-ph/0505438",
    },
    Fact {
        star: "Vega",
        text: "Vega turns so fast that it nearly breaks apart. That was hard to notice, since one of its poles points \
            almost exactly at Earth.",
        source: "Aufdenberg et al. 2006",
        url: "https://arxiv.org/abs/astro-ph/0603327",
    },
    Fact {
        star: "Vega",
        text: "A day of Vega lasts less than 18 hours. Its magnetic field gave that away: there is a spot of it near the pole.",
        source: "Petit et al. 2010",
        url: "https://arxiv.org/abs/1006.5868",
    },
    Fact {
        star: "Fomalhaut",
        text: "Two more stars belong to Fomalhaut, one of them 0.77 parsecs away. From Earth, it is nearly 6 degrees from \
            Fomalhaut, which is about 12 full Moons.",
        source: "Mamajek et al. 2013",
        url: "https://arxiv.org/abs/1310.0764",
    },
    Fact {
        star: "Fomalhaut",
        text: "A planet of Fomalhaut was famous for being visible. But it faded and grew: it seems to be a cloud of dust, \
            maybe from a crash of two small worlds.",
        source: "Janson et al. 2020",
        url: "https://arxiv.org/abs/2007.06912",
    },
    Fact {
        star: "Pollux",
        text: "Pollux needs about 660 days to turn once. Its magnetic field is very weak, only 0.44 gauss, but it was measured from Earth.",
        source: "Aurière et al. 2021",
        url: "https://arxiv.org/abs/2101.02016",
    },
    Fact {
        star: "GJ 86",
        text: "This star has a giant planet and a dead companion, a white dwarf. The dead one was once nearly twice as \
            heavy as the Sun, and the planet is still here.",
        source: "Farihi et al. 2013",
        url: "https://arxiv.org/abs/1212.5601",
    },
    Fact {
        star: "Denebola",
        text: "Denebola has rings of dust. Some of it is hot and as close to the star as asteroids are to the Sun, and some \
            is cold and far out.",
        source: "Churcher et al. 2011",
        url: "https://arxiv.org/abs/1107.0316",
    },
    Fact {
        star: "Arcturus",
        text: "Arcturus is hardly heavier than the Sun, but 25 times as large, and about 7 billion years old.",
        source: "Ramírez & Allende Prieto 2011",
        url: "https://arxiv.org/abs/1109.4425",
    },
    Fact {
        star: "Muphrid",
        text: "Muphrid rings like a bell. Waves let it swing in many tones, which take about 17 to 40 minutes each, and \
            tell what is inside.",
        source: "Carrier et al. 2005",
        url: "https://arxiv.org/abs/astro-ph/0501262",
    },
    Fact {
        star: "Quadrans",
        text: "Two of the stars here touch each other. Their hot gas shines in X-rays, and one sees by its spectrum how it \
            is carried around.",
        source: "Brickhouse et al. 2001",
        url: "https://arxiv.org/abs/astro-ph/0110560",
    },
    Fact {
        star: "Capella",
        text: "Capella is not one star but two giants of nearly the same mass. One is 12 times as large as the Sun and the \
            other 9 times.",
        source: "Torres et al. 2015",
        url: "https://arxiv.org/abs/1505.07461",
    },
    Fact {
        star: "OU Geminorum",
        text: "Two very similar stars circle each other here. Both are restless, but the cooler one usually more so.",
        source: "Latorre et al. 1999",
        url: "https://arxiv.org/abs/astro-ph/9912160",
    },
    Fact {
        star: "Rasalhague",
        text: "Rasalhague turns once in 14.5 hours. That makes it flat, and about 2,000 K hotter at its poles than at its \
            equator.",
        source: "Zhao et al. 2009",
        url: "https://arxiv.org/abs/0906.2241",
    },
    Fact {
        star: "AB Doradus",
        text: "This young star turns once in only 12 hours. Its magnetic field was mapped from Earth.",
        source: "Jardine et al. 2002",
        url: "https://arxiv.org/abs/astro-ph/0205132",
    },
    Fact {
        star: "Castor",
        text: "Castor looks like one star, but there are six: three pairs. The two bright pairs circle each other in about \
            450 years.",
        source: "Torres et al. 2022",
        url: "https://arxiv.org/abs/2210.16322",
    },
    Fact {
        star: "Diadem",
        text: "In 2015, astronomers waited for one star here to hide the other. They had probably missed it by two months: \
            three wrong numbers from 100 years ago had spoiled the prediction.",
        source: "Muterspaugh et al. 2015",
        url: "https://arxiv.org/abs/1501.05639",
    },
    Fact {
        star: "14 Herculis",
        text: "The orbits of the two giant planets here are tilted against each other. It seems that planets once came too \
            close here and threw each other around.",
        source: "Bardalez Gagliuffi et al. 2021",
        url: "https://arxiv.org/abs/2111.06004",
    },
    Fact {
        star: "Aldebaran",
        text: "The probe Pioneer 10 is on its way towards Aldebaran. It will need about two million years.",
        source: "NASA",
        url: "https://science.nasa.gov/mission/pioneer-10/",
    },
    Fact {
        star: "Aldebaran",
        text: "A giant planet of Aldebaran was reported, but newer measurements speak against it. Giant stars can pretend \
            to have planets.",
        source: "Reichert et al. 2019",
        url: "https://arxiv.org/abs/1903.09157",
    },
    Fact {
        star: "94 Aquarii",
        text: "One of the three stars here has begun to become a giant. It turns much faster than it should at its age, so \
            something is missing in the theory.",
        source: "Metcalfe et al. 2020",
        url: "https://arxiv.org/abs/2007.12755",
    },
    Fact {
        star: "16 Cygni B",
        text: "Two near twins of the Sun belong together here. We know a giant planet of only one of them, and the other \
            one has four times as much lithium.",
        source: "Ramírez et al. 2011",
        url: "https://arxiv.org/abs/1107.5814",
    },
    Fact {
        star: "κ Fornacis",
        text: "The bright star here swings around something dark that is about as heavy as itself. It is a pair of dim red \
            dwarfs.",
        source: "Tokovinin 2013",
        url: "https://arxiv.org/abs/1301.1352",
    },
    Fact {
        star: "Regulus",
        text: "Regulus turns at 96.5% of the speed that would tear it apart. That was measured with polarized light.",
        source: "Cotton et al. 2018",
        url: "https://arxiv.org/abs/1804.06576",
    },
    Fact {
        star: "Regulus",
        text: "Regulus got its mass and its fast spin from a companion. What is left of that is nearly a white dwarf, and \
            goes around in 40 days.",
        source: "Gies et al. 2020",
        url: "https://arxiv.org/abs/2009.02409",
    },
    Fact {
        star: "Menkalinan",
        text: "Two white stars hide each other here in turns. A satellite measured that better than ever before, with the \
            camera that was only meant for steering.",
        source: "Southworth et al. 2007",
        url: "https://arxiv.org/abs/astro-ph/0703634",
    },
    Fact {
        star: "Tegmine",
        text: "One star here was known for many years only because it makes another one swing. When it was finally seen in \
            2000, it was too heavy for its color, so it may be two.",
        source: "Hutchings et al. 2000",
        url: "https://arxiv.org/abs/astro-ph/0004284",
    },
    Fact {
        star: "Alioth",
        text: "Alioth has spots of iron and chromium. As it turns, once in 5.1 days, they change its brightness a little.",
        source: "Shulyak et al. 2010",
        url: "https://arxiv.org/abs/1009.1297",
    },
    Fact {
        star: "HD 33632",
        text: "A brown dwarf circles this star, 53 times as heavy as Jupiter, but too light to be a star. There are direct \
            pictures of it.",
        source: "Stone et al. 2025",
        url: "https://arxiv.org/abs/2512.05860",
    },
    Fact {
        star: "AF Leporis",
        text: "This star is only about 24 million years old. Its planet, three times as heavy as Jupiter, was seen in \
            pictures.",
        source: "Franson et al. 2023",
        url: "https://arxiv.org/abs/2302.05420",
    },
    Fact {
        star: "Algol",
        text: "In 1783, John Goodricke found that Algol gets dim every 2.867 days, because one star hides another. No other \
            such pair has been known for longer.",
        source: "Jetsu et al. 2013",
        url: "https://arxiv.org/abs/1204.6206",
    },
    Fact {
        star: "Algol",
        text: "The third star here tilts the orbit of the inner two: by about 170 degrees, there and back in some 20,000 \
            years.",
        source: "Borkovits et al. 2009",
        url: "https://arxiv.org/abs/0909.5047",
    },
    Fact {
        star: "Achernar",
        text: "Achernar turns so fast that it is not round at all. When it was measured in 2003, it was the flattest star \
            ever seen.",
        source: "ESO 2003",
        url: "https://www.eso.org/public/news/eso0316/",
    },
    Fact {
        star: "Kaus Australis",
        text: "Kaus Australis turns at 99.5% or more of the speed that would tear it apart. No star of our Galaxy is known \
            to be closer to that.",
        source: "Bailey et al. 2024",
        url: "https://arxiv.org/abs/2407.11352",
    },
    Fact {
        star: "Eltanin",
        text: "For eight years, Eltanin swung as if it had a giant planet. Then it stopped, and began again out of step. So \
            it was the star itself.",
        source: "Hatzes et al. 2018",
        url: "https://arxiv.org/abs/1801.05239",
    },
    Fact {
        star: "Mirach",
        text: "A galaxy hides in the glare of Mirach. It is NGC 404, called the Ghost of Mirach.",
        source: "NASA/JPL-Caltech",
        url: "https://science.nasa.gov/photojournal/ghost-of-mirach-rears-its-spooky-head/",
    },
    Fact {
        star: "Spica",
        text: "Spica means an ear of grain. An astronomer thinks that the name could be from the time when people began to \
            farm.",
        source: "Antonello 2013",
        url: "https://arxiv.org/abs/1304.2176",
    },
    Fact {
        star: "Acrux",
        text: "Acrux looks like one star, but there are seven. The last one was found in 2026.",
        source: "Waisberg & Katz 2026",
        url: "https://arxiv.org/abs/2603.11194",
    },
    Fact {
        star: "Hadar",
        text: "Two of the stars here are 12 and 11 times as heavy as the Sun. Both pulsate in many ways at once.",
        source: "Pigulski et al. 2016",
        url: "https://arxiv.org/abs/1602.02806",
    },
    Fact {
        star: "Adhara",
        text: "The Sun flies through a thin cloud of gas. The star that ionizes most of its hydrogen is Adhara, although it \
            is more than 100 parsecs away.",
        source: "Shull et al. 2025",
        url: "https://arxiv.org/abs/2412.06919",
    },
    Fact {
        star: "Betelgeuse",
        text: "In early 2020, Betelgeuse was much dimmer than usual. Pictures of its surface showed why: dust had formed in \
            front of it.",
        source: "Montargès et al. 2021",
        url: "https://arxiv.org/abs/2201.10551",
    },
    Fact {
        star: "Antares",
        text: "Antares gets faster and slower in 6.4 years. Most likely, a star circles it very closely, as at Betelgeuse.",
        source: "Jadlovský et al. 2026",
        url: "https://arxiv.org/abs/2612.02226",
    },
    Fact {
        star: "Mintaka",
        text: "Two hot, heavy stars circle each other here in 5.7 days and hide each other. No other pair of such stars \
            that does that is closer to the Sun.",
        source: "Pablo et al. 2015",
        url: "https://arxiv.org/abs/1504.08002",
    },
    Fact {
        star: "Alnitak",
        text: "A second hot star circles the bright one here in 7 years. Astronomers watched a whole round to weigh both.",
        source: "Hummel et al. 2013",
        url: "https://arxiv.org/abs/1306.0330",
    },
    Fact {
        star: "Deneb",
        text: "Deneb gets brighter and dimmer in about 12 days. Every few months, that suddenly gets stronger again. The cause is \
            not known.",
        source: "Guzik et al. 2024",
        url: "https://arxiv.org/abs/2410.23985",
    },
];

/// All facts about a system.
pub fn about(galaxy: &Galaxy, system: usize) -> impl Iterator<Item = (usize, &'static Fact)> {
    let name = galaxy.systems[system].name.clone();
    FACTS.iter().enumerate().filter(move |(_, f)| f.star == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::galaxy::tests::galaxy;

    #[test]
    fn test_facts_are_about_stars_of_the_game() {
        let g = galaxy();
        for f in FACTS {
            let system = g.named(f.star).unwrap_or_else(|| panic!("no {}", f.star));
            assert!(about(&g, system).any(|(_, other)| other.text == f.text), "{}", f.star);
        }
    }

    #[test]
    fn test_facts_are_short_and_have_sources() {
        for (i, f) in FACTS.iter().enumerate() {
            assert!(f.text.chars().count() < 260 && f.text.ends_with('.'), "{}", f.text);
            assert!(!f.source.is_empty() && f.url.starts_with("https://") && !f.url.contains("wikipedia"), "{}", f.text);
            assert!(FACTS[..i].iter().all(|other| other.text != f.text), "{}", f.text);
        }
    }

    #[test]
    fn test_first_jumps_have_facts() {
        let g = galaxy();
        assert!(g.within(0, 25.0).into_iter().filter(|&s| about(&g, s).next().is_some()).count() >= 25);
    }

    /// `cargo test print_names -- --ignored --nocapture`, to write new facts.
    #[test]
    #[ignore]
    fn print_names() {
        let g = galaxy();
        for s in g.within(0, 1e6) {
            println!("{:.1} pc  {}  {}", g.systems[s].distance_pc(), g.systems[s].name, about(&g, s).count());
        }
    }
}
