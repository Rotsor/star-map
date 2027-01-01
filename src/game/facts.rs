//! True facts about stars in the game, with their sources.

use super::galaxy::Galaxy;

pub struct Fact {
    /// How saved games remember it. It must never change, also when the text does. Any new number will do for a new fact.
    pub id: u64,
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
        id: 0x8b8303d90f43d045,
        text: "The Sun is drifting through the Local Bubble, a cavity in the gas of the Galaxy. Nearly every place \
            nearby where stars are being born lies on the bubble's surface.",
        source: "Zucker et al. 2022",
        url: "https://arxiv.org/abs/2201.05124",
    },
    Fact {
        star: "Sun",
        id: 0x21e09a11c3a427fe,
        text: "The star Gliese 710 is coming our way. The odds are 95% that it will pass within 0.08 parsecs of the Sun, \
            which is inside the cloud of comets that surrounds it.",
        source: "Bailer-Jones et al. 2018",
        url: "https://arxiv.org/abs/1805.07581",
    },
    Fact {
        star: "Sun",
        id: 0xecccbefb61ca1c5c,
        text: "Some 70,000 years ago, a pair of dim dwarfs now known as Scholz's Star slipped past at a distance of only \
            0.25 parsecs, through the outer cloud of comets.",
        source: "Mamajek et al. 2015",
        url: "https://arxiv.org/abs/1502.04655",
    },
    Fact {
        star: "Sun",
        id: 0x79964eb01842ca89,
        text: "Seen from New Horizons, 47 times as far from the Sun as the Earth is, the nearest stars have shifted in \
            the sky. Astronomers used two of them to work out where the probe was.",
        source: "Lauer et al. 2025",
        url: "https://arxiv.org/abs/2506.21666",
    },
    Fact {
        star: "Sun",
        id: 0x1bcb517b60278f2b,
        text: "The center of the Galaxy is about 8,178 parsecs from here, a figure good to 0.3%. We owe it to a star \
            that whirls around the black hole there once every 16 years.",
        source: "GRAVITY Collaboration 2019",
        url: "https://arxiv.org/abs/1904.05721",
    },
    Fact {
        star: "Rigil Kentaurus",
        id: 0x9baf99383ed2437f,
        text: "Proxima, the dim third star of this system, is bound to the two bright ones, but from so far out that a \
            single orbit takes it about 550,000 years.",
        source: "Kervella et al. 2017",
        url: "https://arxiv.org/abs/1611.03495",
    },
    Fact {
        star: "Rigil Kentaurus",
        id: 0x09dc90590c76dff5,
        text: "Proxima, the dim third star here, has a planet at least 1.3 times as heavy as the Earth. Its year lasts \
            11.2 days, and the temperature could be right for liquid water.",
        source: "Anglada-Escudé et al. 2016",
        url: "https://arxiv.org/abs/1609.03449",
    },
    Fact {
        star: "Sirius",
        id: 0x064d13e2cfadbdfd,
        text: "Sirius has a dead companion. The white dwarf Sirius B, the brightest of its kind, packs in as much mass \
            as the Sun, and the two circle each other every 50 years.",
        source: "Bond et al. 2017",
        url: "https://arxiv.org/abs/1703.10625",
    },
    Fact {
        star: "Procyon",
        id: 0xe0eb104120a942df,
        text: "The white dwarf that circles Procyon every 41 years was once the heavier of the pair, which is why it \
            died first. It has since dwindled to 0.6 times the mass of the Sun.",
        source: "Bond et al. 2015",
        url: "https://arxiv.org/abs/1510.00485",
    },
    Fact {
        star: "Altair",
        id: 0xcfe17be3bc172ef6,
        text: "Altair spins so fast that it bulges out of round, something nobody had ever seen directly in an ordinary \
            star other than the Sun.",
        source: "van Belle et al. 2001",
        url: "https://arxiv.org/abs/astro-ph/0106184",
    },
    Fact {
        star: "Altair",
        id: 0x569d9f176148ff0d,
        text: "Astronomers have made a picture of the surface of Altair. It shows that the poles of this fast-spinning \
            star shine more brightly than its equator.",
        source: "Monnier et al. 2007",
        url: "https://arxiv.org/abs/0706.0867",
    },
    Fact {
        star: "ξ Bootis",
        id: 0xbe4dda0c823e2581,
        text: "Within a mere 40 nights, the magnetic field of the brighter star here changed noticeably. Stars like this \
            one help us understand the moods of our own Sun.",
        source: "Petit et al. 2005",
        url: "https://arxiv.org/abs/astro-ph/0505438",
    },
    Fact {
        star: "Vega",
        id: 0x2a8de496fef85d31,
        text: "Vega spins so fast that it is close to flying apart. That was hard to notice, because from the Earth we \
            look almost straight down on one of its poles.",
        source: "Aufdenberg et al. 2006",
        url: "https://arxiv.org/abs/astro-ph/0603327",
    },
    Fact {
        star: "Vega",
        id: 0xb7c8887c39ffeb15,
        text: "A day on Vega lasts less than 18 hours. What gave it away was the star's magnetic field, which has a spot \
            near the pole.",
        source: "Petit et al. 2010",
        url: "https://arxiv.org/abs/1006.5868",
    },
    Fact {
        star: "Fomalhaut",
        id: 0xf071be3d974cf4da,
        text: "Fomalhaut has two companions, one of them 0.77 parsecs away. Seen from the Earth, that one stands nearly \
            6 degrees to the side, far enough to fit about 12 full Moons in between.",
        source: "Mamajek et al. 2013",
        url: "https://arxiv.org/abs/1310.0764",
    },
    Fact {
        star: "Fomalhaut",
        id: 0x06ab19847bf5ed60,
        text: "Fomalhaut was famous for a planet that could actually be seen. Then the planet faded and spread, and it \
            now looks more like a cloud of dust, perhaps from the collision of two small worlds.",
        source: "Janson et al. 2020",
        url: "https://arxiv.org/abs/2007.06912",
    },
    Fact {
        star: "Pollux",
        id: 0x81ded2b61bb2c9e7,
        text: "Pollux takes about 660 days to turn once. Its magnetic field is a feeble 0.44 gauss, and yet it has been \
            measured all the way from Earth.",
        source: "Aurière et al. 2021",
        url: "https://arxiv.org/abs/2101.02016",
    },
    Fact {
        star: "GJ 86",
        id: 0x31a2d8b5d175248f,
        text: "This star has a giant planet and a dead companion, a white dwarf that once had nearly twice the mass of \
            the Sun. Somehow, the planet is still here.",
        source: "Farihi et al. 2013",
        url: "https://arxiv.org/abs/1212.5601",
    },
    Fact {
        star: "Denebola",
        id: 0x3f49c29652545f78,
        text: "Denebola is ringed with dust, some of it hot and no farther out than the asteroids are from the Sun, the \
            rest cold and distant.",
        source: "Churcher et al. 2011",
        url: "https://arxiv.org/abs/1107.0316",
    },
    Fact {
        star: "Arcturus",
        id: 0x70ec80d27e62f4dc,
        text: "Arcturus is hardly heavier than the Sun, yet it has swollen to 25 times the size. It is about 7 billion \
            years old.",
        source: "Ramírez & Allende Prieto 2011",
        url: "https://arxiv.org/abs/1109.4425",
    },
    Fact {
        star: "Muphrid",
        id: 0x514f541fc13bfd7d,
        text: "Muphrid rings like a bell. Waves keep it swinging in many tones at once, each beat lasting some 17 to 40 \
            minutes, and by listening in, astronomers can tell what lies inside.",
        source: "Carrier et al. 2005",
        url: "https://arxiv.org/abs/astro-ph/0501262",
    },
    Fact {
        star: "Quadrans",
        id: 0x9fa9f5334a957fc0,
        text: "Two of the stars here are so close that they touch. Their hot gas glows in X-rays, and its spectrum shows \
            how it is carried along as they circle each other.",
        source: "Brickhouse et al. 2001",
        url: "https://arxiv.org/abs/astro-ph/0110560",
    },
    Fact {
        star: "Capella",
        id: 0xe858e925484b012c,
        text: "What looks like one star is in fact two giants of nearly the same mass, one of them 12 times as large as \
            the Sun and the other 9 times.",
        source: "Torres et al. 2015",
        url: "https://arxiv.org/abs/1505.07461",
    },
    Fact {
        star: "OU Geminorum",
        id: 0x25d7e8560ebe7470,
        text: "Two very similar stars circle each other here. Neither of them ever quite settles down, but the cooler \
            one is usually the more restless.",
        source: "Latorre et al. 1999",
        url: "https://arxiv.org/abs/astro-ph/9912160",
    },
    Fact {
        star: "Rasalhague",
        id: 0x5d3a1baa566ee969,
        text: "Rasalhague turns once every 14.5 hours, fast enough to flatten it and to leave its poles about 2,000 K \
            hotter than its equator.",
        source: "Zhao et al. 2009",
        url: "https://arxiv.org/abs/0906.2241",
    },
    Fact {
        star: "AB Doradus",
        id: 0xa3ca7b615f7cb99f,
        text: "This young star spins around once every 12 hours. From all the way back on Earth, astronomers have drawn \
            a map of its magnetic field.",
        source: "Jardine et al. 2002",
        url: "https://arxiv.org/abs/astro-ph/0205132",
    },
    Fact {
        star: "Castor",
        id: 0x4e3b65ae915a07ee,
        text: "Castor passes for a single star, but there are six of them, in three pairs. The two bright pairs take \
            about 450 years to circle each other.",
        source: "Torres et al. 2022",
        url: "https://arxiv.org/abs/2210.16322",
    },
    Fact {
        star: "Diadem",
        id: 0x71c6555278a5396e,
        text: "In 2015, astronomers waited for one star here to hide the other. They had probably missed it by two \
            months, misled by three wrong numbers recorded a century earlier.",
        source: "Muterspaugh et al. 2015",
        url: "https://arxiv.org/abs/1501.05639",
    },
    Fact {
        star: "14 Herculis",
        id: 0x916980c13fd27f9d,
        text: "The two giant planets here orbit at an angle to each other. It seems that planets once strayed too close \
            together and flung one another about.",
        source: "Bardalez Gagliuffi et al. 2021",
        url: "https://arxiv.org/abs/2111.06004",
    },
    Fact {
        star: "Aldebaran",
        id: 0xd33288ad19f0ef7b,
        text: "The space probe Pioneer 10 is heading in the direction of Aldebaran, a journey that will take it about \
            two million years.",
        source: "NASA",
        url: "https://science.nasa.gov/mission/pioneer-10/",
    },
    Fact {
        star: "Aldebaran",
        id: 0x6b640867fdee86b5,
        text: "Aldebaran was once reported to have a giant planet, but newer measurements speak against it. Giant stars \
            are rather good at pretending to have planets.",
        source: "Reichert et al. 2019",
        url: "https://arxiv.org/abs/1903.09157",
    },
    Fact {
        star: "94 Aquarii",
        id: 0x1fc07bb604ec8e1a,
        text: "One of the three stars here has begun to turn into a giant. It spins much faster than a star of its age \
            should, which means that something is missing from the theory.",
        source: "Metcalfe et al. 2020",
        url: "https://arxiv.org/abs/2007.12755",
    },
    Fact {
        star: "16 Cygni B",
        id: 0x018d04f38c4e26e5,
        text: "Two near twins of the Sun keep each other company here. Only one of them is known to have a giant planet, \
            while the other contains four times as much lithium.",
        source: "Ramírez et al. 2011",
        url: "https://arxiv.org/abs/1107.5814",
    },
    Fact {
        star: "κ Fornacis",
        id: 0x6490021140b75097,
        text: "The bright star here is swinging around something dark and about as heavy as itself, which turns out to \
            be a pair of dim red dwarfs.",
        source: "Tokovinin 2013",
        url: "https://arxiv.org/abs/1301.1352",
    },
    Fact {
        star: "Regulus",
        id: 0x9d70b0e0d154b8a2,
        text: "Regulus spins at 96.5% of the speed that would tear it apart, a figure that astronomers read from the \
            polarization of its light.",
        source: "Cotton et al. 2018",
        url: "https://arxiv.org/abs/1804.06576",
    },
    Fact {
        star: "Regulus",
        id: 0x736887cf42e710da,
        text: "Regulus owes its mass and its furious spin to a companion. What remains of the donor is almost a white \
            dwarf by now, and goes around every 40 days.",
        source: "Gies et al. 2020",
        url: "https://arxiv.org/abs/2009.02409",
    },
    Fact {
        star: "Menkalinan",
        id: 0xe860fa5894fc16d1,
        text: "Two white stars take turns hiding each other here. A satellite has measured this better than anyone \
            before it, using a camera that was only meant to help it steer.",
        source: "Southworth et al. 2007",
        url: "https://arxiv.org/abs/astro-ph/0703634",
    },
    Fact {
        star: "Tegmine",
        id: 0x0e3b969ee09bd5cd,
        text: "For years, one of the stars here was known only from the way it swings another about. When it was finally \
            seen in 2000, it proved too heavy for its color, so it may really be two.",
        source: "Hutchings et al. 2000",
        url: "https://arxiv.org/abs/astro-ph/0004284",
    },
    Fact {
        star: "Alioth",
        id: 0x3131f1edfc1cf9b1,
        text: "Alioth is blotched with iron and chromium. As it turns, once every 5.1 days, the spots make its light \
            rise and fall a little.",
        source: "Shulyak et al. 2010",
        url: "https://arxiv.org/abs/1009.1297",
    },
    Fact {
        star: "HD 33632",
        id: 0x2412aa2155743849,
        text: "A brown dwarf orbits this star, 53 times as heavy as Jupiter and still too light to count as a star \
            itself. It has been photographed directly.",
        source: "Stone et al. 2025",
        url: "https://arxiv.org/abs/2512.05860",
    },
    Fact {
        star: "AF Leporis",
        id: 0x908c024fa4e08155,
        text: "This star is a mere 24 million years old or so, and already has a planet three times as heavy as Jupiter, \
            which has been caught on camera.",
        source: "Franson et al. 2023",
        url: "https://arxiv.org/abs/2302.05420",
    },
    Fact {
        star: "Algol",
        id: 0xb3de2f5907bccd6e,
        text: "Every 2.867 days, Algol dims as one of its stars hides another. John Goodricke worked out the rhythm in \
            1783, and no other such pair has been known for longer.",
        source: "Jetsu et al. 2013",
        url: "https://arxiv.org/abs/1204.6206",
    },
    Fact {
        star: "Algol",
        id: 0x8414a28d2df9d92a,
        text: "The third star here slowly tips the orbit of the inner two, through about 170 degrees and back again, \
            over some 20,000 years.",
        source: "Borkovits et al. 2009",
        url: "https://arxiv.org/abs/0909.5047",
    },
    Fact {
        star: "Achernar",
        id: 0x0ecd3bd56bd3f9cb,
        text: "Achernar spins so fast that it is far from round. When it was measured in 2003, no flatter star had ever \
            been seen.",
        source: "ESO 2003",
        url: "https://www.eso.org/public/news/eso0316/",
    },
    Fact {
        star: "Kaus Australis",
        id: 0x8c3aa9db57c6083b,
        text: "Kaus Australis spins at 99.5% or more of the speed that would tear it apart. No star known in our Galaxy \
            lives closer to the edge.",
        source: "Bailey et al. 2024",
        url: "https://arxiv.org/abs/2407.11352",
    },
    Fact {
        star: "Eltanin",
        id: 0x9d9a6927777124c7,
        text: "For eight years, Eltanin swayed as if a giant planet were tugging at it. Then the swaying stopped, and \
            when it resumed, it was out of step. There was no planet: it was the star itself.",
        source: "Hatzes et al. 2018",
        url: "https://arxiv.org/abs/1801.05239",
    },
    Fact {
        star: "Mirach",
        id: 0x68c229d4d0a7b9cc,
        text: "Hidden in the glare of Mirach is an entire galaxy, NGC 404, also known as the Ghost of Mirach.",
        source: "NASA/JPL-Caltech",
        url: "https://science.nasa.gov/photojournal/ghost-of-mirach-rears-its-spooky-head/",
    },
    Fact {
        star: "Spica",
        id: 0x9646a75361c1cdc6,
        text: "The name Spica means an ear of grain. According to one astronomer, it could go back to the days when \
            people were first learning to farm.",
        source: "Antonello 2013",
        url: "https://arxiv.org/abs/1304.2176",
    },
    Fact {
        star: "Acrux",
        id: 0xb9913907d9404d3a,
        text: "Acrux looks like a single star and consists of seven, the last of which went undiscovered until 2026.",
        source: "Waisberg & Katz 2026",
        url: "https://arxiv.org/abs/2603.11194",
    },
    Fact {
        star: "Hadar",
        id: 0x3461e38efde39513,
        text: "Two of the stars here have 12 and 11 times the mass of the Sun, and both of them pulsate in many \
            different ways at the same time.",
        source: "Pigulski et al. 2016",
        url: "https://arxiv.org/abs/1602.02806",
    },
    Fact {
        star: "Adhara",
        id: 0x49ff4ff5caf4c4be,
        text: "The Sun is flying through a thin cloud of gas. Most of the hydrogen in it that has been ionized is the \
            work of a single star, Adhara, more than 100 parsecs away.",
        source: "Shull et al. 2025",
        url: "https://arxiv.org/abs/2412.06919",
    },
    Fact {
        star: "Betelgeuse",
        id: 0xdd2f8c93f9799afe,
        text: "Early in 2020, Betelgeuse was much dimmer than usual. Pictures of its surface revealed the culprit: dust \
            had formed in front of it.",
        source: "Montargès et al. 2021",
        url: "https://arxiv.org/abs/2201.10551",
    },
    Fact {
        star: "Antares",
        id: 0x37b1b72d42724c20,
        text: "Antares speeds up and slows down again every 6.4 years. Most likely there is a star circling very close \
            to it, as there seems to be at Betelgeuse.",
        source: "Jadlovský et al. 2026",
        url: "https://arxiv.org/abs/2612.02226",
    },
    Fact {
        star: "Mintaka",
        id: 0xc54e6f9b26f9e7c0,
        text: "Two hot, massive stars circle each other here every 5.7 days, each hiding the other in turn. No other \
            pair of their kind that does so is closer to the Sun.",
        source: "Pablo et al. 2015",
        url: "https://arxiv.org/abs/1504.08002",
    },
    Fact {
        star: "Alnitak",
        id: 0x103c3e576d917a96,
        text: "The bright star here has a second hot star for company, which takes 7 years to go around. Astronomers \
            followed it for an entire orbit in order to weigh them both.",
        source: "Hummel et al. 2013",
        url: "https://arxiv.org/abs/1306.0330",
    },
    Fact {
        star: "Deneb",
        id: 0x2e78e6a485852a58,
        text: "Deneb brightens and fades over about 12 days. Every few months the pulsing suddenly gathers strength \
            again, and nobody knows why.",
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
            assert!(FACTS[..i].iter().all(|other| other.text != f.text && other.id != f.id), "{}", f.text);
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
