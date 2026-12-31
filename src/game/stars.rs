//! What a star is like, from its color and absolute magnitude in Gaia's bands. All rules here are from the literature.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Hotter than about 10,000 K.
    Blue,
    White,
    /// Like the Sun, or a bit hotter.
    Yellow,
    OrangeDwarf,
    OrangeGiant,
    RedGiant,
    Supergiant,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Blue => "Blue star",
            Self::White => "White star",
            Self::Yellow => "Yellow star",
            Self::OrangeDwarf => "Orange dwarf",
            Self::OrangeGiant => "Orange giant",
            Self::RedGiant => "Red giant",
            Self::Supergiant => "Supergiant",
        }
    }
}

/// The names of the kinds are those of astronomy, but where one ends and the next begins is our choice for the game: astronomers
/// decide it by spectra, which the map lacks. Blue stars need more light to be supergiants, since also normal ones like Spica have
/// an absolute magnitude of -3.4, and so do red ones, since the brightest red giants reach nearly -4.
pub fn kind(abs_mag: f32, bp_rp: f32) -> Kind {
    let supergiant = if bp_rp < BLUE { -5.0 } else if bp_rp > 1.6 { -3.9 } else { -3.0 };
    if abs_mag < supergiant {
        Kind::Supergiant
    } else if bp_rp > 1.6 && abs_mag < GIANT_MAG {
        Kind::RedGiant
    } else if bp_rp > GIANT_COLOR && abs_mag < GIANT_MAG {
        Kind::OrangeGiant
    } else if bp_rp < BLUE {
        Kind::Blue
    } else if bp_rp < 0.4 {
        Kind::White
    } else if bp_rp < 1.0 {
        Kind::Yellow
    } else {
        Kind::OrangeDwarf
    }
}

const BLUE: f32 = -0.02;
const GIANT_MAG: f32 = 3.6;
const GIANT_COLOR: f32 = 0.75;

/// What follows from the color and the brightness of a star.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Physics {
    /// In kelvins, or None if the color is outside of what the relation is for.
    pub temperature: Option<f64>,
    /// In those of the Sun. Without a bolometric correction, only for visible light.
    pub luminosity: f64,
    /// In those of the Sun.
    pub radius: Option<f64>,
    /// Where water can be liquid, in astronomical units.
    pub habitable_au: Option<(f64, f64)>,
}

/// Of the Sun, by definition: IAU 2015 resolutions B2 and B3.
const SUN_KELVINS: f64 = 5772.0;
const SUN_BOLOMETRIC: f64 = 4.74;

/// Color, temperature, and bolometric correction in G of normal stars, by the table "A Modern Mean Dwarf Stellar Color and
/// Effective Temperature Sequence", version 2022.04.16, of Pecaut & Mamajek 2013, ApJS 208, 9:
/// https://www.pas.rochester.edu/~emamajek/EEM_dwarf_UBVIJHK_colors_Teff.txt. The correction is its BCv less its G-V.
/// It has no BP-RP for stars hotter than B9.
const DWARFS: [(f64, f64, f64); 23] = [
    (-0.120, 10700.0, -0.438), (-0.087, 10400.0, -0.377), (-0.037, 9700.0, -0.225), (0.005, 9300.0, -0.150),
    (0.068, 8800.0, -0.070), (0.110, 8600.0, -0.035), (0.166, 8250.0, -0.010), (0.194, 8100.0, 0.015),
    (0.222, 7910.0, 0.025), (0.263, 7760.0, 0.040), (0.320, 7590.0, 0.060), (0.377, 7220.0, 0.070),
    (0.434, 7020.0, 0.075), (0.490, 6820.0, 0.075), (0.518, 6750.0, 0.080),
    // The sources agree here. Between these lines, there is the formula for normal stars.
    (1.530, 4300.0, -0.240), (1.700, 4100.0, -0.350), (1.840, 3850.0, -0.450), (2.090, 3660.0, -0.600),
    (2.230, 3560.0, -0.695), (2.500, 3430.0, -0.830), (2.940, 3210.0, -1.110), (3.350, 3060.0, -1.410),
];

fn from_table(bp_rp: f64) -> Option<(f64, f64)> {
    let w = DWARFS.windows(2).find(|w| (w[0].0..=w[1].0).contains(&bp_rp))?;
    let share = (bp_rp - w[0].0) / (w[1].0 - w[0].0);
    Some((w[0].1 + share * (w[1].1 - w[0].1), w[0].2 + share * (w[1].2 - w[0].2)))
}

/// Mucciarelli, Bellazzini & Massari 2021, A&A 653, A90, table 1, for the metals of the Sun: https://arxiv.org/abs/2106.03882.
/// It is right to about 61 K for normal stars and 83 K for giants. Valid for BP-RP of 0.39 to 1.50, and 0.33 to 1.81.
fn from_color(bp_rp: f64, is_giant: bool) -> f64 {
    let [a, b, c] = if is_giant { [0.5323, 0.4775, -0.0344] } else { [0.4929, 0.5092, -0.0353] };
    5040.0 / (a + b * bp_rp + c * bp_rp * bp_rp)
}

/// What to add to an absolute magnitude in G to have all light and not only the visible one. For 3300 to 8000 K:
/// Andrae et al. 2018, A&A 616, A8, equation 7 and table 4: https://arxiv.org/abs/1804.09374
fn bolometric_correction(kelvins: f64) -> f64 {
    let a = if kelvins >= 4000.0 {
        [6.000e-2, 6.731e-5, -6.647e-8, 2.859e-11, -7.197e-15]
    } else {
        [1.749, 1.977e-3, 3.737e-7, -8.966e-11, -4.183e-14]
    };
    let t = kelvins - SUN_KELVINS;
    a.iter().rev().fold(0.0, |sum, a| sum * t + a)
}

/// The temperature and the bolometric correction, if one of the sources is for such a star.
fn heat(abs_mag: f32, bp_rp: f32) -> Option<(f64, f64)> {
    // None of the sources is for supergiants, and none for giants redder than 1.81.
    if kind(abs_mag, bp_rp) == Kind::Supergiant {
        return None;
    }
    let is_giant = abs_mag < GIANT_MAG && bp_rp > GIANT_COLOR;
    let bp_rp = bp_rp as f64;
    let kelvins = match bp_rp {
        c if is_giant && c <= 1.81 => from_color(c, true),
        _ if is_giant => return None,
        // Both sources are for these colors. They cross here, so there is no step.
        c if (0.518..=1.5).contains(&c) => from_color(c, false),
        // The table is up to 60 K hotter than the formula. A redder star should still not be a hotter one.
        c if c > 1.5 => return from_table(c.max(1.53)).map(|(t, bc)| (t.min(from_color(1.5, false)), bc)),
        c => return from_table(c),
    };
    Some((kelvins, bolometric_correction(kelvins)))
}

/// Kopparapu et al. 2014, ApJL 787, L29, equations 4 and 5 and table 1: https://arxiv.org/abs/1404.5292. From where the oceans of a
/// planet like Earth would evaporate, to where no greenhouse of carbon dioxide could keep it warm. Only for 2600 to 7200 K.
fn habitable_au(kelvins: f64, luminosity: f64) -> Option<(f64, f64)> {
    if !(2600.0..=7200.0).contains(&kelvins) {
        return None;
    }
    let t = kelvins - 5780.0;
    let at = |a: [f64; 5]| (luminosity / a.iter().rev().fold(0.0, |sum, a| sum * t + a)).sqrt();
    Some((at([1.107, 1.332e-4, 1.58e-8, -8.308e-12, -1.931e-15]), at([0.356, 6.171e-5, 1.698e-9, -3.198e-12, -5.575e-16])))
}

/// Both without the dust in front of the star.
///
/// The colors of Gaia for stars brighter than a magnitude of about 4 can be wrong, see [`is_color_doubtful`]. The light of a close
/// pair counts as that of one star, which then seems to be too large.
pub fn physics(abs_mag: f32, bp_rp: f32) -> Physics {
    let Some((kelvins, correction)) = heat(abs_mag, bp_rp) else {
        let luminosity = 10f64.powf(0.4 * (super::galaxy::SUN_ABS_MAG - abs_mag) as f64);
        return Physics { temperature: None, luminosity, radius: None, habitable_au: None };
    };
    let luminosity = 10f64.powf(0.4 * (SUN_BOLOMETRIC - abs_mag as f64 - correction));
    // The law of Stefan and Boltzmann: the light of a surface grows with the fourth power of its temperature.
    let radius = luminosity.sqrt() * (SUN_KELVINS / kelvins).powi(2);
    Physics { temperature: Some(kelvins), luminosity, radius: Some(radius), habitable_au: habitable_au(kelvins, luminosity) }
}

/// Whether Gaia was blinded by the star, so that its color can be far off: BP is too faint below a magnitude of 3.94, says appendix
/// C.1 of Riello et al. 2021, A&A 649, A3: https://arxiv.org/abs/2012.01916. `has_gaia_color` is false for stars that Gaia lacks.
/// Then the temperature should not be shown.
#[cfg(test)]
pub fn is_color_doubtful(g_mag: f32, has_gaia_color: bool) -> bool {
    has_gaia_color && g_mag < 3.94
}

/// The spectral types of all stars whose color is doubtful, by their numbers in Gaia, and the kind that follows from each. From
/// SIMBAD, https://simbad.cds.unistra.fr, read on 2026-12-31 and shortened to the brightest star and without peculiarities.
const SPECTRA: [(u64, &str, Kind); 180] = [
    (2369243568387284736, "G9.5III", Kind::OrangeGiant),
    (321243148353445760, "M0III", Kind::RedGiant),
    (97054342356243712, "A5V", Kind::White),
    (2155699921606912, "M1.5III", Kind::RedGiant),
    (239863001382455424, "B8V", Kind::Blue),
    (441695506175390848, "F5Ib", Kind::Supergiant),
    (4775977077371368960, "B8III", Kind::Blue),
    (3220756843825383936, "O9.5II", Kind::Blue),
    (196656661177637632, "A1IV-V", Kind::White),
    (3456842228197438080, "A0V", Kind::White),
    (3424609014036994816, "G5III", Kind::OrangeGiant),
    (2943532166754766208, "B1II-III", Kind::Blue),
    (3358657557824960640, "A1.5IV", Kind::White),
    (5611037089022251776, "F8Ia", Kind::Supergiant),
    (5222619488220576384, "A1III", Kind::White),
    (5300300156538723328, "A7Ib", Kind::Supergiant),
    (5310393535853560576, "B2IV", Kind::Blue),
    (5741512800985225088, "K3III", Kind::OrangeGiant),
    (5426587107145955712, "F3V", Kind::Yellow),
    (3765867289804696960, "K0III", Kind::OrangeGiant),
    (625473686430421120, "K1III", Kind::OrangeGiant),
    (3924326397338685696, "A3V", Kind::White),
    (3520774534381990144, "B8III", Kind::Blue),
    (6127791439360208640, "A1IV", Kind::White),
    (1576683529448755328, "A1III-IV", Kind::White),
    (6161403234933741312, "G8II/III", Kind::OrangeGiant),
    (1244946371540479616, "G0IV", Kind::Yellow),
    (6095156525495021568, "B2.5IV", Kind::Blue),
    (6121236494623356928, "K0III", Kind::OrangeGiant),
    (1700515682931707904, "K4III", Kind::OrangeGiant),
    (5907202503156812032, "B3V", Kind::Blue),
    (6319542659461082752, "B8V", Kind::Blue),
    (6002777448331421952, "B2IV", Kind::Blue),
    (6048602103664769408, "B1III", Kind::Blue),
    (6044420729667868928, "B0V", Kind::Blue),
    (5808357163731789312, "K2III", Kind::OrangeGiant),
    (6026152137856166912, "K1III", Kind::OrangeGiant),
    (4136366183978856960, "A2IV-V", Kind::White),
    (4541877995121030272, "M5Ib-II", Kind::RedGiant),
    (4110730486352950144, "OB", Kind::Blue),
    (5974205058129154688, "B2IV", Kind::Blue),
    (4493746564376875520, "A5IV", Kind::White),
    (5961206940987571200, "B1.5III", Kind::Blue),
    (1367669598826561408, "K5III", Kind::OrangeGiant),
    (4072953671943400832, "B8III", Kind::Blue),
    (4289041379340453376, "F1IV-V", Kind::Yellow),
    (6468936087464472192, "B2IV", Kind::Blue),
    (1810448909929171712, "F5IV", Kind::Yellow),
    (1884863856895285120, "M2.5II-III", Kind::RedGiant),
    (6518817665843312000, "S5", Kind::RedGiant),
    (5922299347569528832, "B1Ib", Kind::Supergiant),
    (2084154943646648320, "K7Ib-II", Kind::OrangeGiant),
    (2082600852679281408, "K3Ib", Kind::Supergiant),
    (200929706966014976, "K5II", Kind::OrangeGiant),
    (1977100856572910336, "M4III", Kind::RedGiant),
    (1696877570753454208, "A2III", Kind::White),
    (5971289565647972608, "B1V", Kind::Blue),
    (2200153454733285248, "F5Iab", Kind::Supergiant),
    (5253796346624992128, "B4V", Kind::Blue),
    (6801963487915169920, "M0III", Kind::RedGiant),
    (6005678131794806528, "B1.5IV", Kind::Blue),
    (246265388874592768, "G0Ib", Kind::Supergiant),
    (1887953690728237568, "G8II", Kind::OrangeGiant),
    (4255143126653060352, "G4II", Kind::OrangeGiant),
    (5333974693006467328, "B9III", Kind::Blue),
    (6456322112116572160, "K1II", Kind::OrangeGiant),
    (243276881910517120, "F4II", Kind::Yellow),
    (5557271829408912896, "B8III", Kind::Blue),
    (1197588859547184640, "M0.5III", Kind::RedGiant),
    (1632499034644723968, "B8III", Kind::Blue),
    (66526127137440128, "B8III", Kind::Blue),
    (5300534077635861888, "B2IV-V", Kind::Blue),
    (418001477279154304, "B2IV", Kind::Blue),
    (1621259036510505344, "M4.5III", Kind::RedGiant),
    (1671148277108755200, "M3.5III", Kind::RedGiant),
    (804753180515722624, "M0III", Kind::RedGiant),
    (6828125061423674752, "G4Ib", Kind::Supergiant),
    (5909069886210174080, "K2II", Kind::OrangeGiant),
    (4935615308047192576, "M0III", Kind::RedGiant),
    (5449188358930264704, "K3III", Kind::OrangeGiant),
    (1362451076122760320, "B3IV", Kind::Blue),
    (5306951892646516992, "K5III", Kind::OrangeGiant),
    (702343774145932544, "K6III", Kind::OrangeGiant),
    (6634378296431076864, "K4III", Kind::OrangeGiant),
    (40834354322264832, "K0III", Kind::OrangeGiant),
    (5301472064124336000, "B8II-III", Kind::Blue),
    (201261278441958656, "B3V", Kind::Blue),
    (1667976701458958848, "A0III", Kind::White),
    (2962546605447869184, "K4III", Kind::OrangeGiant),
    (5842864786417716608, "B5V", Kind::Blue),
    (5502164890740285696, "K1III", Kind::OrangeGiant),
    (5512070906394195968, "K5III", Kind::OrangeGiant),
    (4822106194362165760, "K1II/III", Kind::OrangeGiant),
    (725422076533653504, "F0III", Kind::Yellow),
    (1296713990316692096, "G8III", Kind::OrangeGiant),
    (6125166320994675456, "B3V", Kind::Blue),
    (1297565458994346240, "G7III", Kind::OrangeGiant),
    (11166438229308672, "G6III", Kind::OrangeGiant),
    (441161693272718336, "G8III", Kind::OrangeGiant),
    (2891816671700460288, "G7II", Kind::OrangeGiant),
    (2632117385335567872, "M1.5III", Kind::RedGiant),
    (2968097043228517120, "G5II-III", Kind::OrangeGiant),
    (2079784488001577600, "B9.5IV", Kind::Blue),
    (6903096911032851584, "B9.5V", Kind::Blue),
    (3458053271537093248, "K0.5III", Kind::OrangeGiant),
    (5642935536248627456, "K2.5III", Kind::OrangeGiant),
    (1851924859353116928, "G8III", Kind::OrangeGiant),
    (5912398348432135552, "B8V", Kind::Blue),
    (4676528209144882304, "G8III", Kind::OrangeGiant),
    (3557567320183657472, "K1.5III", Kind::OrangeGiant),
    (3970052886914547712, "A2IV", Kind::White),
    (6194563955869054848, "G8III", Kind::OrangeGiant),
    (5361403934691772160, "G6III", Kind::OrangeGiant),
    (4164319171172759040, "G9III", Kind::OrangeGiant),
    (1732693474833518720, "G6IV", Kind::Yellow),
    (6539947667988856320, "K1III", Kind::OrangeGiant),
    (3312744219988782720, "A7III", Kind::White),
    (3314024566919613952, "G9.5III", Kind::OrangeGiant),
    (2804918316384272128, "K1III", Kind::OrangeGiant),
    (6762701233364896000, "K1.5III", Kind::OrangeGiant),
    (2404579570000684544, "A3V", Kind::White),
    (1195823284391343104, "A2IV", Kind::White),
    (6425343818681031040, "A7III", Kind::White),
    (2858629802998456576, "K3III", Kind::OrangeGiant),
    (805881416880407936, "A1IV", Kind::White),
    (588551501854159744, "F8III", Kind::Yellow),
    (3736865265441207424, "G8III", Kind::OrangeGiant),
    (6270558110774003968, "K2III", Kind::OrangeGiant),
    (216172202295911808, "K0III", Kind::OrangeGiant),
    (1790202365373760256, "K1III", Kind::OrangeGiant),
    (4254220979971917056, "K1III", Kind::OrangeGiant),
    (856096765753549056, "A1IV", Kind::White),
    (2211820991085587584, "K0III", Kind::OrangeGiant),
    (4254395871029677952, "B8.5V", Kind::Blue),
    (6838023243053666688, "F1V", Kind::Yellow),
    (4506929502678142336, "K1III", Kind::OrangeGiant),
    (5888394463447019392, "G8III", Kind::OrangeGiant),
    (1222646935698492160, "A1IV", Kind::White),
    (1869302503206674304, "K0III", Kind::OrangeGiant),
    (5236306071562633344, "A7V", Kind::White),
    (6512396139980581376, "K1III", Kind::OrangeGiant),
    (6880093650314169984, "G9III", Kind::OrangeGiant),
    (2887731882922767744, "K1III", Kind::OrangeGiant),
    (1876510592179455744, "G8III", Kind::OrangeGiant),
    (2677558895241364864, "A0V", Kind::White),
    (4444057469252265984, "K2III", Kind::OrangeGiant),
    (433103132037681536, "G9.5III", Kind::OrangeGiant),
    (5478862906452936960, "A8V", Kind::White),
    (1487434040320076800, "A7IV", Kind::White),
    (5843518239925459456, "K2III", Kind::OrangeGiant),
    (4125171197089493760, "A9III", Kind::White),
    (3845263368043470080, "B9.5V", Kind::Blue),
    (4672726716408826240, "K2III", Kind::OrangeGiant),
    (4713424658275847168, "F0IV", Kind::Yellow),
    (738259665062428416, "K0III-IV", Kind::OrangeGiant),
    (364785939116867072, "A6V", Kind::White),
    (2720428303852574336, "A1V", Kind::White),
    (1575287046603605888, "A2V", Kind::White),
    (3168265196643846400, "A4IV", Kind::White),
    (5965222838410499328, "F5IV", Kind::Yellow),
    (6356375508718385024, "K1III", Kind::OrangeGiant),
    (299464296907113984, "F5III", Kind::Yellow),
    (5849837854861497856, "A7V", Kind::White),
    (6492406743706907776, "F4V", Kind::Yellow),
    (1563590510627624064, "A1IV-V", Kind::White),
    (1623289903206300928, "F9V", Kind::Yellow),
    (4937200425857908992, "G8III", Kind::OrangeGiant),
    (2281778105594488192, "K1III-IV", Kind::OrangeGiant),
    (4792774797545800832, "A6V", Kind::White),
    (1018776176872261248, "F7V", Kind::Yellow),
    (6337717036911729024, "F2V", Kind::Yellow),
    (5059348952161258624, "F6V", Kind::Yellow),
    (4683897617110115200, "G0V", Kind::Yellow),
    (1891598193816300544, "F5V", Kind::Yellow),
    (3288921720025503360, "F6V", Kind::Yellow),
    (4594497769768230528, "G5IV", Kind::Yellow),
    (2266693630693936512, "F7V", Kind::Yellow),
    (6427464123776727168, "G8IV", Kind::Yellow),
    (425040000962559616, "F9V", Kind::Yellow),
    (5164707970261890560, "K2V", Kind::OrangeDwarf),
];

pub fn spectrum(gaia_id: u64) -> Option<(&'static str, Kind)> {
    SPECTRA.iter().find(|s| s.0 == gaia_id).map(|s| (s.1, s.2))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::galaxy::{tests::galaxy, SUN_ABS_MAG, SUN_BP_RP};

    fn of(name: &str) -> Physics {
        let g = galaxy();
        let s = &g.systems[g.named(name).unwrap_or_else(|| panic!("no {name}"))];
        physics(s.star.abs_mag, s.star.bp_rp)
    }

    fn is_near(is: Option<f64>, should: f64, share: f64) {
        let is = is.expect("no value");
        assert!((is / should - 1.0).abs() < share, "{is} instead of {should}");
    }

    #[test]
    fn test_the_sun_is_like_the_sun() {
        let sun = physics(SUN_ABS_MAG, SUN_BP_RP);
        is_near(sun.temperature, 5772.0, 0.02);
        is_near(Some(sun.luminosity), 1.0, 0.03);
        is_near(sun.radius, 1.0, 0.05);
        let (near, far) = sun.habitable_au.unwrap();
        // Kopparapu et al. 2014 have 0.95 and 1.68 for exactly 5780 K.
        assert!((near - 0.95).abs() < 0.03 && (far - 1.68).abs() < 0.05, "{near} {far}");
    }

    #[test]
    fn test_known_stars() {
        // Bond et al. 2017 for Sirius A: 9,845 K, 24.7 L, 1.71 R. https://arxiv.org/abs/1703.10625
        let sirius = of("Sirius");
        is_near(sirius.temperature, 9845.0, 0.08);
        is_near(Some(sirius.luminosity), 24.7, 0.15);
        is_near(sirius.radius, 1.71, 0.12);
        // Vega turns so fast that its poles are at 10,150 K and its equator at 7,900 K (Aufdenberg et al. 2006).
        assert!((7900.0..10150.0).contains(&of("Vega").temperature.unwrap()));
        // Ramirez & Allende Prieto 2011: 4,286 K and 25.4 R. https://arxiv.org/abs/1109.4425
        is_near(of("Arcturus").temperature, 4286.0, 0.04);
        is_near(of("Arcturus").radius, 25.4, 0.12);
        // Their colors are redder than what the formula was made for.
        for name in ["Betelgeuse", "Aldebaran"] {
            assert_eq!(of(name).temperature, None);
            assert!(of(name).luminosity > 100.0);
        }
    }

    #[test]
    fn test_redder_is_colder() {
        for mag in [-1.0, 5.0] {
            let temperatures: Vec<f64> =
                (-20..400).filter_map(|c| physics(mag, c as f32 / 100.0).temperature).collect();
            assert!(temperatures.len() > 100 && temperatures.windows(2).all(|w| w[0] >= w[1]));
        }
    }

    #[test]
    fn test_all_systems_have_sensible_numbers() {
        for s in &galaxy().systems {
            let p = physics(s.star.abs_mag, s.star.bp_rp);
            assert!(p.luminosity.is_finite() && p.luminosity > 0.0, "{}", s.name);
            assert!(p.temperature.is_none_or(|t| (2500.0..11000.0).contains(&t)), "{}", s.name);
            assert!(p.radius.is_none_or(|r| (0.05..200.0).contains(&r)), "{} {p:?}", s.name);
            assert!(p.habitable_au.is_none_or(|(a, b)| 0.0 < a && a < b), "{}", s.name);
        }
    }
}
