//! Names of stars, and the search for them. `docs/star-names.md` says where they are from.
//!
//! There are two files in `web`: `star-names.bin` has all stars with a name in words or letters, and
//! `star-numbers.bin` those that only have numbers in the catalogs HD, HIP or HR. Each star comes with all that the
//! map knows about it, so that the search can go there and mark it before its surroundings are loaded.
//!
//! A file is a u32 with the unpacked size and one zstd frame: [`MAGIC`], a u32 with the number of stars, their
//! records of [`RECORD`] bytes by columns, sorted by ID, and the names of all stars. Those of a star are divided by
//! `|` and end with a line break. Each begins with a letter for its [`Rank`].

use crate::dr4_chunks::{decompress, ChunkStar};
use crate::dr4_store::star_at;
use crate::bright_stars;
use crate::gaia3d::{bp_rp_to_rgb, Star3D, LAYER_CURATED, LAYER_DR4, LAYER_DR4_NEARBY};
use crate::i18n::names::{self, Reading};
use crate::i18n::{lang, Lang};
use crate::wcs::Vec3;
use anyhow::{ensure, Context, Result};
use std::sync::{Arc, RwLock};

const MAGIC: &[u8] = b"STARNAM1";
/// ID, position, render record without its position, parallax error, `G`, and the numbers in HD, HIP and HR.
const RECORD: usize = 8 + 12 + 6 + 4 + 10;
/// The first file is needed to name stars, the second one only for the search and for less known stars.
pub const FILES: [&str; 2] = ["star-names.bin", "star-numbers.bin"];

/// What kind of name it is, the best known ones first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rank {
    /// Chosen by the International Astronomical Union.
    Official,
    /// A letter and a constellation.
    Bayer,
    /// A number and a constellation.
    Flamsteed,
    /// A name in words that is not official.
    Common,
    Variable,
    Catalog,
    /// Other names in SIMBAD, often of a survey.
    Other,
}

const RANKS: [Rank; 7] =
    [Rank::Official, Rank::Bayer, Rank::Flamsteed, Rank::Common, Rank::Variable, Rank::Catalog, Rank::Other];

/// Abbreviation, name and genitive of the constellations.
pub const CONSTELLATIONS: [(&str, &str, &str); 88] = [
    ("And", "Andromeda", "Andromedae"), ("Ant", "Antlia", "Antliae"), ("Aps", "Apus", "Apodis"),
    ("Aql", "Aquila", "Aquilae"), ("Aqr", "Aquarius", "Aquarii"), ("Ara", "Ara", "Arae"),
    ("Ari", "Aries", "Arietis"), ("Aur", "Auriga", "Aurigae"), ("Boo", "Bootes", "Bootis"),
    ("CMa", "Canis Major", "Canis Majoris"), ("CMi", "Canis Minor", "Canis Minoris"),
    ("CVn", "Canes Venatici", "Canum Venaticorum"), ("Cae", "Caelum", "Caeli"),
    ("Cam", "Camelopardalis", "Camelopardalis"), ("Cap", "Capricornus", "Capricorni"),
    ("Car", "Carina", "Carinae"), ("Cas", "Cassiopeia", "Cassiopeiae"), ("Cen", "Centaurus", "Centauri"),
    ("Cep", "Cepheus", "Cephei"), ("Cet", "Cetus", "Ceti"), ("Cha", "Chamaeleon", "Chamaeleontis"),
    ("Cir", "Circinus", "Circini"), ("Cnc", "Cancer", "Cancri"), ("Col", "Columba", "Columbae"),
    ("Com", "Coma Berenices", "Comae Berenices"), ("CrA", "Corona Australis", "Coronae Australis"),
    ("CrB", "Corona Borealis", "Coronae Borealis"), ("Crt", "Crater", "Crateris"), ("Cru", "Crux", "Crucis"),
    ("Crv", "Corvus", "Corvi"), ("Cyg", "Cygnus", "Cygni"), ("Del", "Delphinus", "Delphini"),
    ("Dor", "Dorado", "Doradus"), ("Dra", "Draco", "Draconis"), ("Equ", "Equuleus", "Equulei"),
    ("Eri", "Eridanus", "Eridani"), ("For", "Fornax", "Fornacis"), ("Gem", "Gemini", "Geminorum"),
    ("Gru", "Grus", "Gruis"), ("Her", "Hercules", "Herculis"), ("Hor", "Horologium", "Horologii"),
    ("Hya", "Hydra", "Hydrae"), ("Hyi", "Hydrus", "Hydri"), ("Ind", "Indus", "Indi"),
    ("LMi", "Leo Minor", "Leonis Minoris"), ("Lac", "Lacerta", "Lacertae"), ("Leo", "Leo", "Leonis"),
    ("Lep", "Lepus", "Leporis"), ("Lib", "Libra", "Librae"), ("Lup", "Lupus", "Lupi"), ("Lyn", "Lynx", "Lyncis"),
    ("Lyr", "Lyra", "Lyrae"), ("Men", "Mensa", "Mensae"), ("Mic", "Microscopium", "Microscopii"),
    ("Mon", "Monoceros", "Monocerotis"), ("Mus", "Musca", "Muscae"), ("Nor", "Norma", "Normae"),
    ("Oct", "Octans", "Octantis"), ("Oph", "Ophiuchus", "Ophiuchi"), ("Ori", "Orion", "Orionis"),
    ("Pav", "Pavo", "Pavonis"), ("Peg", "Pegasus", "Pegasi"), ("Per", "Perseus", "Persei"),
    ("Phe", "Phoenix", "Phoenicis"), ("Pic", "Pictor", "Pictoris"),
    ("PsA", "Piscis Austrinus", "Piscis Austrini"), ("Psc", "Pisces", "Piscium"), ("Pup", "Puppis", "Puppis"),
    ("Pyx", "Pyxis", "Pyxidis"), ("Ret", "Reticulum", "Reticuli"), ("Scl", "Sculptor", "Sculptoris"),
    ("Sco", "Scorpius", "Scorpii"), ("Sct", "Scutum", "Scuti"), ("Ser", "Serpens", "Serpentis"),
    ("Sex", "Sextans", "Sextantis"), ("Sge", "Sagitta", "Sagittae"), ("Sgr", "Sagittarius", "Sagittarii"),
    ("Tau", "Taurus", "Tauri"), ("Tel", "Telescopium", "Telescopii"),
    ("TrA", "Triangulum Australe", "Trianguli Australis"), ("Tri", "Triangulum", "Trianguli"),
    ("Tuc", "Tucana", "Tucanae"), ("UMa", "Ursa Major", "Ursae Majoris"), ("UMi", "Ursa Minor", "Ursae Minoris"),
    ("Vel", "Vela", "Velorum"), ("Vir", "Virgo", "Virginis"), ("Vol", "Volans", "Volantis"),
    ("Vul", "Vulpecula", "Vulpeculae"),
];

/// Greek letters, their names, and their other spellings in catalogs.
const GREEK: [(char, &str, &str); 24] = [
    ('α', "alpha", "alf"), ('β', "beta", "bet"), ('γ', "gamma", "gam"), ('δ', "delta", "del"),
    ('ε', "epsilon", "eps"), ('ζ', "zeta", "zet"), ('η', "eta", "eta"), ('θ', "theta", "tet"),
    ('ι', "iota", "iot"), ('κ', "kappa", "kap"), ('λ', "lambda", "lam"), ('μ', "mu", "mu"), ('ν', "nu", "nu"),
    ('ξ', "xi", "ksi"), ('ο', "omicron", "omi"), ('π', "pi", "pi"), ('ρ', "rho", "rho"), ('σ', "sigma", "sig"),
    ('τ', "tau", "tau"), ('υ', "upsilon", "ups"), ('φ', "phi", "phi"), ('χ', "chi", "chi"), ('ψ', "psi", "psi"),
    ('ω', "omega", "ome"),
];

/// A name as people write it in a language.
fn in_words(l: Lang, rank: Rank, name: &str) -> String {
    match rank {
        Rank::Bayer | Rank::Flamsteed | Rank::Variable => names::designation(l, name),
        Rank::Official | Rank::Common => names::star(l, name).unwrap_or_else(|| name.to_string()),
        Rank::Catalog | Rank::Other => name.to_string(),
    }
}

/// The words of each abbreviation, name and genitive in [`CONSTELLATIONS`], in small letters.
fn constellation_words() -> &'static [[Vec<String>; 3]] {
    static WORDS: std::sync::OnceLock<Vec<[Vec<String>; 3]>> = std::sync::OnceLock::new();
    let split = |text: &str| text.to_lowercase().split(' ').map(str::to_string).collect();
    WORDS.get_or_init(|| CONSTELLATIONS.iter().map(|c| [split(c.0), split(c.1), split(c.2)]).collect())
}

/// The words of a text in small letters, without accents, and with the names of Greek letters.
pub fn plain_words(text: &str) -> Vec<String> {
    let mut plain = String::with_capacity(text.len() + 8);
    let mut before = ' ';
    for c in text.chars().flat_map(char::to_lowercase) {
        let superscript = "⁰¹²³⁴⁵⁶⁷⁸⁹".chars().position(|s| s == c);
        let greek = GREEK.iter().find(|g| g.0 == c || (g.0 == 'σ' && c == 'ς') || (g.0 == 'μ' && c == 'µ'));
        let latin = "àáâãäåçèéêëìíîïñòóôõöùúûüýāēīōūšž".chars().position(|a| a == c);
        match c {
            _ if greek.is_some() => plain.push_str(greek.unwrap().1),
            _ if superscript.is_some() => plain.push((b'0' + superscript.unwrap() as u8) as char),
            _ if latin.is_some() => plain.push(b"aaaaaaceeeeiiiinooooouuuuyaeiousz"[latin.unwrap()] as char),
            '\'' | '’' | '‘' | 'ʻ' | 'ʼ' | '`' => {}
            'ё' => plain.push('е'),
            _ if c.is_alphanumeric() || c == '+' || (c == '.' && before.is_ascii_digit()) => plain.push(c),
            _ => plain.push(' '),
        }
        before = c;
    }
    plain.split_whitespace().map(|w| w.trim_end_matches('.').to_string()).collect()
}

/// The words of a name or of what somebody typed, so that all ways to write a name give the same ones.
pub fn words(text: &str) -> Vec<String> {
    let mut words = plain_words(text);
    // `alf02` is `alpha2`.
    if let Some(first) = words.first_mut() {
        let letters = first.trim_end_matches(|c: char| c.is_ascii_digit());
        if let Some(g) = GREEK.iter().find(|g| g.2 == letters || g.1 == letters) {
            *first = format!("{}{}", g.1, first[letters.len()..].trim_start_matches('0'));
        }
    }
    // The genitive for the name and the abbreviation of a constellation.
    let mut i = 1;
    while i < words.len() {
        for [short, name, genitive] in constellation_words() {
            let is_name = words[i..].len() >= name.len() && words[i..].iter().zip(name).all(|(a, b)| a == b);
            let length = if words[i] == short[0] { 1 } else if is_name { name.len() } else { continue };
            let more = genitive.len();
            words.splice(i..i + length, genitive.iter().cloned());
            i += more - 1;
            break;
        }
        i += 1;
    }
    // `HD213306` and `HIP 1`.
    if let Some(first) = words.first().cloned() {
        for catalog in ["hd", "hip", "hr", "gj"] {
            let number = first.strip_prefix(catalog).unwrap_or_default();
            if number.starts_with(|c: char| c.is_ascii_digit()) {
                words.splice(..1, [catalog.to_string(), number.to_string()]);
                break;
            }
        }
    }
    words
}

/// A file with names.
pub struct Names {
    records: Vec<[u8; RECORD]>,
    /// Where the names of each star end in `text`.
    ends: Vec<u32>,
    text: String,
    /// Stars by their number in the Hipparcos catalog.
    by_hip: Vec<(u32, u32)>,
    /// The words of all names, each with its star and rank. The search needs them.
    words: std::sync::OnceLock<Vec<(String, u32, Rank)>>,
    /// Made for this state of [`Places::changes`].
    notable: std::sync::Mutex<Option<(usize, Arc<Vec<Notable>>)>>,
}

impl Names {
    pub fn read(file: &[u8]) -> Result<Self> {
        let (bytes, data) = file.split_first_chunk().context("the file with names is empty")?;
        let bytes = u32::from_le_bytes(*bytes) as usize;
        ensure!(bytes <= 1 << 27, "the file with names is damaged");
        let data = decompress(data, bytes)?;
        let data = data.strip_prefix(MAGIC).context("the file with names has an unknown format")?;
        let (stars, data) = data.split_first_chunk().context("the file with names is damaged")?;
        let stars = u32::from_le_bytes(*stars) as usize;
        let size = stars.checked_mul(RECORD).context("the file with names is damaged")?;
        let (columns, text) = data.split_at_checked(size).context("the file with names is damaged")?;
        let records: Vec<[u8; RECORD]> =
            (0..stars).map(|i| std::array::from_fn(|b| columns[b * stars + i])).collect();
        let text = String::from_utf8(text.to_vec())?;
        let ends: Vec<u32> = text.match_indices('\n').map(|(i, _)| i as u32).collect();
        ensure!(ends.len() == stars, "the file with names is damaged");
        ensure!(records.windows(2).all(|w| id_of(&w[0]) < id_of(&w[1])), "the file with names is not in order");
        let hips = records.iter().enumerate().map(|(i, r)| (u32_at(r, 34), i as u32));
        let mut by_hip: Vec<(u32, u32)> = hips.filter(|(hip, _)| *hip > 0).collect();
        by_hip.sort_unstable();
        Ok(Self { records, ends, text, by_hip, words: Default::default(), notable: Default::default() })
    }

    fn names(&self, star: usize) -> impl Iterator<Item = (Rank, &str)> {
        let start = if star == 0 { 0 } else { self.ends[star - 1] as usize + 1 };
        let names = self.text[start..self.ends[star] as usize].split('|').filter(|n| n.len() > 1);
        names.map(|n| (RANKS[(n.as_bytes()[0].wrapping_sub(b'a') as usize).min(RANKS.len() - 1)], &n[1..]))
    }

    /// The numbers in HD, HIP and HR, each 0 if there is none.
    fn numbers(&self, star: usize) -> [u32; 3] {
        let r = &self.records[star];
        [u32_at(r, 30), u32_at(r, 34), u16_at(r, 38) as u32]
    }

    fn find(&self, star: &Star3D) -> Option<usize> {
        match star.layer {
            _ if star.catalog_id == 0 => None,
            // The number in the Hipparcos catalog also finds stars that Gaia has.
            LAYER_CURATED => {
                let i = self.by_hip.partition_point(|h| (h.0 as u64) < star.catalog_id);
                self.by_hip.get(i).filter(|h| h.0 as u64 == star.catalog_id).map(|h| h.1 as usize)
            }
            LAYER_DR4 | LAYER_DR4_NEARBY => self.records.binary_search_by_key(&star.catalog_id, id_of).ok(),
            // IDs of DR3 can mean other stars.
            _ => None,
        }
    }

    fn star(&self, i: usize, without_dust: bool) -> Star3D {
        self.star_with(i, without_dust, places().as_deref())
    }

    /// `places` are those of the version of the stars that is shown, if it is another one.
    fn star_with(&self, i: usize, without_dust: bool, places: Option<&Names>) -> Star3D {
        let r = &self.records[i];
        let other = places.and_then(|p| Some(&p.records[p.records.binary_search_by_key(&id_of(r), id_of).ok()?]));
        let r = other.unwrap_or(r);
        // The map shows these instead of what the star files have.
        if let Some(star) = bright_stars::find(id_of(r), without_dust) {
            return *star;
        }
        let [x, y, z] = [8, 12, 16].map(|at| f32::from_bits(u32_at(r, at)) as f64);
        let look = ChunkStar { steps: [0; 3], mag: u16_at(r, 20), color: r[22], quality: r[23], dust: [r[24], r[25]] };
        let look = if without_dust { look.without_dust() } else { look };
        let mut detail = [0; 12];
        detail[..8].copy_from_slice(&r[..8]);
        detail[8..].copy_from_slice(&r[26..30]);
        let mut star = star_at(Vec3::new(x, y, z), look.mag, look.color, look.quality, &detail);
        if star.catalog_id < FIRST_GAIA {
            // Only if the list in `src/bright_stars.rs` has changed since the names were written.
            (star.layer, star.plx_err_mas) = (LAYER_CURATED, u16_at(r, 26) as f32 / 1000.0);
            star.g_mag = u16_at(r, 28) as f32 / 1000.0 - BRIGHTEST;
            star.color_rgb = bp_rp_to_rgb(star.bp_rp);
        }
        star
    }
}

/// Smaller IDs are numbers of the Hipparcos catalog. Those of Gaia have the place in the sky in their upper bits,
/// and none is that small.
const FIRST_GAIA: u64 = 1 << 20;
/// Magnitudes of Hipparcos stars are counted from here, because the brightest are below 0.
const BRIGHTEST: f32 = 5.0;

fn id_of(record: &[u8; RECORD]) -> u64 {
    u64::from_le_bytes(record[..8].try_into().unwrap())
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}

/// The files that are loaded. The names of a star are needed in many places, all of which only know the star.
static LOADED: RwLock<[Option<Arc<Names>>; 2]> = RwLock::new([None, None]);

fn loaded() -> [Option<Arc<Names>>; 2] {
    LOADED.read().unwrap().clone()
}

/// Take in one of [`FILES`].
pub fn take_in(file: usize, data: &[u8]) -> Result<()> {
    let names = Arc::new(Names::read(data)?);
    LOADED.write().unwrap()[file] = Some(names);
    Ok(())
}

/// How many of [`FILES`] are there.
pub fn num_loaded() -> usize {
    loaded().iter().flatten().count()
}

/// Files with the same stars where other versions of the star files have them, but without names. [`FILES`] are for
/// [`crate::dr4_catalog::DEFAULT`]. The first one is for distances from Gaia alone, and the second one for those of
/// `gdr4distvel` without lists of members.
pub const PLACES: [&str; 2] = ["star-places-gaia.bin", "star-places-model.bin"];

struct Places {
    files: [Option<Arc<Names>>; 2],
    shown: Option<usize>,
    /// How often the places of stars have changed.
    changes: usize,
}

static OTHER_PLACES: RwLock<Places> = RwLock::new(Places { files: [None, None], shown: None, changes: 0 });

/// Which of [`PLACES`] a version of the star files needs, by its name and recipe in the catalog.
pub fn places_of(release: &str, recipe: &str) -> Option<usize> {
    match (release, recipe) {
        ("with-members", _) | (_, "kinegeo-members") => None,
        ("milky-way-model", _) | (_, "prefer-kinegeo") => Some(1),
        _ => Some(0),
    }
}

/// Have all stars where this version has them. Returns whether its file is still needed.
pub fn show_places(wanted: Option<usize>) -> bool {
    let is_needed = |p: &Places| wanted.is_some_and(|i| p.files[i].is_none());
    let now = OTHER_PLACES.read().unwrap();
    if now.shown == wanted {
        return is_needed(&now);
    }
    drop(now);
    let mut places = OTHER_PLACES.write().unwrap();
    places.shown = wanted;
    places.changes += 1;
    is_needed(&places)
}

/// Take in one of [`PLACES`].
pub fn take_in_places(file: usize, data: &[u8]) -> Result<()> {
    let names = Arc::new(Names::read(data)?);
    let mut places = OTHER_PLACES.write().unwrap();
    places.files[file] = Some(names);
    places.changes += 1;
    Ok(())
}

fn places() -> Option<Arc<Names>> {
    let places = OTHER_PLACES.read().unwrap();
    places.files[places.shown?].clone()
}

/// Changes when stars are at other places than before.
pub fn places_changed() -> usize {
    OTHER_PLACES.read().unwrap().changes
}

/// The same for the app, which has the files built in. Only few need them, so they are unpacked when somebody does.
#[cfg(not(target_arch = "wasm32"))]
pub fn show_built_in_places(wanted: Option<usize>) {
    static ONCE: [std::sync::Once; 2] = [std::sync::Once::new(), std::sync::Once::new()];
    let is_needed = show_places(wanted);
    if let Some(i) = wanted.filter(|_| is_needed) {
        ONCE[i].call_once(|| {
            std::thread::spawn(move || {
                let files: [&[u8]; 2] = [include_bytes!("../web/star-places-gaia.bin"), include_bytes!("../web/star-places-model.bin")];
                if let Err(e) = take_in_places(i, files[i]) {
                    set_problem(Some(format!("{}: {e:#}", PLACES[i])));
                }
            });
        });
    }
}

static PROBLEM: RwLock<Option<String>> = RwLock::new(None);

/// Why names are missing, if something went wrong.
pub fn problem() -> Option<String> {
    PROBLEM.read().unwrap().clone()
}

pub fn set_problem(problem: Option<String>) {
    *PROBLEM.write().unwrap() = problem;
}

/// A star from the search as it looks with or without dust.
#[cfg(target_arch = "wasm32")]
pub fn as_it_looks(star: &Star3D, without_dust: bool) -> Option<Star3D> {
    let files = loaded();
    files.iter().flatten().find_map(|names| Some(names.star(names.find(star)?, without_dust)))
}

/// The app has its names built in. Tests may ask for them more than once.
#[cfg(not(target_arch = "wasm32"))]
pub fn load_built_in() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let files: [&[u8]; 2] = [include_bytes!("../web/star-names.bin"), include_bytes!("../web/star-numbers.bin")];
        for (i, file) in files.into_iter().enumerate() {
            if let Err(e) = take_in(i, file) {
                set_problem(Some(format!("{}: {e:#}", FILES[i])));
            }
        }
    });
}

/// The best known name of a star, and up to two others, without the catalog number that it has on the map.
#[derive(Debug, Clone, PartialEq)]
pub struct Known {
    pub name: String,
    pub others: Vec<String>,
}

pub fn known(star: &Star3D) -> Option<Known> {
    let files = loaded();
    let (names, i) = files.iter().flatten().find_map(|names| Some((names, names.find(star)?)))?;
    Some(names.known(i, lang()))
}

impl Names {
    fn known(&self, i: usize, l: Lang) -> Known {
        let is_hipparcos = id_of(&self.records[i]) < FIRST_GAIA;
        let mut all: Vec<(Rank, String)> = self.names(i).map(|(rank, name)| (rank, name.to_string())).collect();
        let numbers = self.numbers(i);
        for (catalog, number) in [("HR", numbers[2]), ("HD", numbers[0]), ("HIP", numbers[1])] {
            if number > 0 && !(is_hipparcos && catalog == "HIP") {
                all.push((Rank::Catalog, format!("{catalog} {number}")));
            }
        }
        all.sort_by_key(|(rank, _)| *rank);
        let mut all = all.into_iter();
        let Some((rank, name)) = all.next() else { return Known { name: String::new(), others: Vec::new() } };
        let translated = in_words(l, rank, &name);
        let is_word = matches!(rank, Rank::Official | Rank::Common);
        // One of each kind says more than three catalogs.
        let mut others: Vec<(Rank, String)> = Vec::new();
        // The Chinese names are not those of the IAU in other letters, but older ones, so both are worth knowing.
        if l == Lang::Zh && is_word && translated != name {
            others.push((rank, name));
        }
        for (other, text) in all {
            if other != rank && others.len() < 2 && others.iter().all(|o| o.0 != other) && other != Rank::Other {
                others.push((other, text));
            }
        }
        Known { name: translated, others: others.into_iter().map(|o| o.1).collect() }
    }

    fn all_words(&self) -> &[(String, u32, Rank)] {
        self.words.get_or_init(|| {
            let of = |i: usize| {
                let each = move |(rank, name)| spellings(rank, name).into_iter().map(move |n| (words(&n).join(" "), i as u32, rank));
                self.names(i).flat_map(each)
            };
            (0..self.records.len()).flat_map(of).collect()
        })
    }
}

/// A name, and what it is in other languages if it is in words. All of them can be searched for.
fn spellings(rank: Rank, name: &str) -> Vec<String> {
    let mut all = vec![name.to_string()];
    if matches!(rank, Rank::Official | Rank::Common) {
        all.extend(names::all(name));
    }
    all
}

/// A star with a name that people know, for labels on the map.
pub struct Notable {
    pub position: Vec3,
    pub abs_mag: f32,
    pub is_official: bool,
    star: usize,
}

/// The first file, for labels. Its stars are the ones that have names.
pub fn for_labels() -> Option<Arc<Names>> {
    loaded()[0].clone()
}

/// Positions and magnitudes of the stars that people know, as far as they are loaded, where the map has them now.
pub fn bright_and_named() -> Vec<(Vec3, f32)> {
    let mut stars: Vec<(Vec3, f32)> = bright_stars::stars(false).iter().map(|s| (s.pos(), s.g_mag)).collect();
    if let Some(names) = for_labels() {
        stars.extend((0..names.records.len()).map(|i| names.star(i, false)).map(|s| (s.pos(), s.g_mag)));
    }
    stars
}

impl Names {
    pub fn notable(&self) -> Arc<Vec<Notable>> {
        let changes = places_changed();
        let mut notable = self.notable.lock().unwrap();
        if let Some((_, known)) = notable.as_ref().filter(|n| n.0 == changes) {
            return known.clone();
        }
        let now: Arc<Vec<Notable>> = Arc::new({
            let of = |i: usize| {
                let best = self.names(i).map(|n| n.0).min().filter(|rank| *rank <= Rank::Flamsteed)?;
                let star = self.star(i, false);
                Some(Notable { position: star.pos(), abs_mag: star.abs_mag, is_official: best == Rank::Official, star: i })
            };
            (0..self.records.len()).filter_map(of).collect()
        });
        *notable = Some((changes, now.clone()));
        now
    }

    pub fn name_and_star(&self, notable: &Notable, without_dust: bool) -> (String, Star3D) {
        (self.known(notable.star, lang()).name, self.star(notable.star, without_dust))
    }
}

/// A star that the search has found.
#[derive(Debug, Clone)]
pub struct Match {
    pub star: Star3D,
    pub known: Known,
    /// The name that fits what was typed, if it is another one.
    pub found_as: Option<String>,
    /// Whether all of a name was typed.
    pub is_whole: bool,
}

/// How well what was typed fits a name. Less is better.
pub fn fit(typed: &[String], name: &str) -> Option<u8> {
    let mut name = name.split(' ');
    let (mut is_whole, mut skipped) = (true, false);
    for (i, t) in typed.iter().enumerate() {
        // Only the last word can be incomplete, but `alpha` also stands for `alpha1`, and constellations may be cut.
        let word = loop {
            let word = name.next()?;
            if word.starts_with(t.as_str()) {
                break word;
            }
            if i > 0 {
                return None;
            }
            skipped = true;
        };
        // A number has to end where the typed one does, unless more may follow.
        let is_cut = word.len() > t.len();
        if is_cut && i + 1 < typed.len() && t.ends_with(|c: char| c.is_ascii_digit()) {
            return None;
        }
        is_whole &= !is_cut;
    }
    let is_whole = is_whole && name.next().is_none();
    Some(if skipped { 2 } else if is_whole { 0 } else { 1 })
}

/// The same for all that was typed may mean.
pub fn best_fit(readings: &[Reading], name: &str) -> Option<u8> {
    readings.iter().filter_map(|r| fit(&r.words, name).map(|f| f.max(r.is_cut as u8))).min()
}

/// The star of a planet: `TRAPPIST-1` for `TRAPPIST-1 e` or `trappist-1e`.
fn host(typed: &str) -> Option<&str> {
    let typed = typed.trim_end();
    let (star, letter) = typed.split_at(typed.char_indices().next_back()?.0);
    let is_planet = matches!(letter.as_bytes(), [b'b'..=b'j']) && star.ends_with(|c: char| c == ' ' || c.is_ascii_digit());
    (is_planet && !star.trim().is_empty()).then(|| star.trim_end())
}

/// Stars by any of their names or numbers, or by a planet, the best ones first.
pub fn search(typed: &str, most: usize, without_dust: bool) -> Vec<Match> {
    let found = search_stars(typed, most, without_dust);
    // `61 Cyg B` is a star, but nothing is called `51 Peg b`.
    match host(typed).filter(|_| !found.iter().any(|m| m.is_whole)) {
        Some(star) => {
            let hosts = search_stars(star, most, without_dust).into_iter().filter(|m| m.is_whole);
            hosts.chain(found).take(most).collect()
        }
        None => found,
    }
}

fn search_stars(typed: &str, most: usize, without_dust: bool) -> Vec<Match> {
    let files = loaded();
    let readings = names::readings(typed);
    let typed_words = &readings[0].words;
    if typed_words.is_empty() {
        return Vec::new();
    }
    let digits = |w: &String| w.parse::<u64>().ok();
    let number = typed_words.last().and_then(digits);
    let catalog = match typed_words.first().map(String::as_str) {
        Some("hd") => Some(0),
        Some("hip") => Some(1),
        Some("hr") => Some(2),
        _ => None,
    };
    // How well it fits, the rank of the name, and `G`.
    let mut found: Vec<((u8, Rank, i32), usize, usize, Option<String>)> = Vec::new();
    for (f, names) in files.iter().enumerate().filter_map(|(f, n)| Some((f, n.as_ref()?))) {
        let mag = |i: usize| (names.star(i, false).g_mag * 1000.0) as i32;
        for (name, i, rank) in names.all_words() {
            if let Some(fit) = best_fit(&readings, name) {
                found.push(((fit, *rank, mag(*i as usize)), f, *i as usize, None));
            }
        }
        let Some(number) = number.filter(|_| typed_words.len() <= 3) else { continue };
        if number >= FIRST_GAIA {
            // Also after `Gaia DR4`, but not if it is of another release.
            let is_dr4 = typed_words.len() == 1 || typed_words[..typed_words.len() - 1] == ["gaia", "dr4"];
            if let Some(i) = names.records.binary_search_by_key(&number, id_of).ok().filter(|_| is_dr4) {
                found.push(((0, Rank::Official, mag(i)), f, i, None));
            }
        } else if number > 0 && typed_words.len() == 1 + catalog.is_some() as usize {
            for i in 0..names.records.len() {
                let is_it = |c: &usize| names.numbers(i)[*c] as u64 == number;
                if let Some(c) = (0..3).filter(|c| catalog.is_none_or(|only| only == *c)).find(is_it) {
                    let name = format!("{} {number}", ["HD", "HIP", "HR"][c]);
                    found.push(((0, Rank::Catalog, mag(i)), f, i, Some(name)));
                }
            }
        }
    }
    found.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
    let mut seen = std::collections::HashSet::new();
    found.retain(|(_, f, i, _)| seen.insert((*f, *i)));
    let to_match = |((fit_of_name, rank, _), f, i, number): ((u8, Rank, i32), usize, usize, Option<String>)| {
        let names = files[f].as_ref().unwrap();
        let known = names.known(i, lang());
        let found_as = number.or_else(|| {
            let mut all = names.names(i).filter(|n| n.0 == rank).flat_map(|(rank, n)| spellings(rank, n));
            all.find(|n| best_fit(&readings, &words(n).join(" ")).is_some())
        });
        let is_shown = |n: &String| *n == known.name || in_words(lang(), rank, n) == known.name || known.others.contains(n);
        Match { star: names.star(i, without_dust), found_as: found_as.filter(|n| !is_shown(n)), known, is_whole: fit_of_name == 0 }
    };
    found.into_iter().take(most).map(to_match).collect()
}

desktop! {
use crate::dr4_packed::{Folder, Packed};
use crate::dr4_source::Dr4Source;
use crate::wcs::{icrs_to_galactic, radec_deg_to_vec};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

/// Years from the places in SIMBAD to those in Gaia DR4.
const YEARS: f64 = 17.5;
/// Stars as bright as this can be found by their place. It is a bit more than `build.py` asks for.
const BRIGHT: f32 = 11.5;
/// How far they may be from it, and how different their magnitudes, because those in SIMBAD are not `G`. Stars up to
/// magnitude 7 may be farther away, because Gaia can lack the brighter one of a pair, and no others are near.
const NEAR_ARCSEC: [f64; 2] = [6.0, 3.0];
const MAX_DIFFERENCE: f32 = 1.5;

/// Names and numbers of a star while the files are made.
#[derive(Default)]
struct Entry {
    names: BTreeMap<String, char>,
    numbers: [u32; 3],
}

impl Entry {
    fn add(&mut self, names: &str, numbers: [u32; 3]) {
        for name in names.split('|').filter(|n| n.len() > 1) {
            let (rank, name) = name.split_at(1);
            let rank = rank.chars().next().unwrap();
            let known = self.names.entry(name.to_string()).or_insert(rank);
            *known = rank.min(*known);
        }
        for (mine, new) in self.numbers.iter_mut().zip(numbers) {
            if *mine == 0 {
                *mine = new;
            }
        }
    }
}

struct Place {
    direction: Vec3,
    mag: f32,
    line: usize,
}

type Record = [u8; RECORD];

/// Write both of [`FILES`] to `out`, for the names that `tools/star-names/build.py` has collected in `list`.
pub fn export(dir: &Path, list: &Path, out: &Path) -> Result<()> {
    let text = std::fs::read_to_string(list).with_context(|| format!("cannot read {}", list.display()))?;
    let lines: Vec<Vec<&str>> = text.lines().map(|l| l.split('\t').collect()).collect();
    ensure!(lines.iter().all(|l| l.len() == 5), "{} is damaged", list.display());
    let (mut entries, mut places): (HashMap<u64, Entry>, Vec<Place>) = Default::default();
    let numbers = |line: &[&str]| -> [u32; 3] { std::array::from_fn(|i| line[2 + i].parse().unwrap_or(0)) };
    for (i, line) in lines.iter().enumerate() {
        let (kind, key) = line[0].split_at(1);
        if kind == "P" {
            let v: Vec<f64> = key.split(' ').map(str::parse).collect::<std::result::Result<_, _>>()?;
            let &[ra, dec, pmra, pmdec, mag] = &v[..] else { anyhow::bail!("{} is damaged", list.display()) };
            let year = YEARS / 3.6e6;
            let (ra, dec) = (ra + pmra * year / dec.to_radians().cos().max(1e-6), dec + pmdec * year);
            places.push(Place { direction: icrs_to_galactic(radec_deg_to_vec(ra, dec)), mag: mag as f32, line: i });
        } else {
            entries.entry(key.parse()?).or_default().add(line[1], numbers(line));
        }
    }

    let source = Dr4Source::Folder(dir.to_path_buf());
    let folder = source.folder_for(false).context("no folder")?;
    let (folder, contents, Some(index)) = Folder::open(&folder)? else {
        anyhow::bail!("{} has no chunk files", folder.display());
    };
    let (packed, start) = (Packed::new(Arc::new(contents), Box::new(folder)), std::time::Instant::now());
    let (mut records, mut bright) = scan(&packed, index.num_chunks(), &entries)?;
    println!("looked at all stars in {:.0} s, found {} of {} by their ID", start.elapsed().as_secs_f64(), records.len(), entries.len());

    // The map shows these with every version of the files, so all of them can have names. Some files lack a few.
    bright.retain(|b| !bright_stars::replaces(id_of(&b.2)));
    for s in bright_stars::stars(false) {
        let record = record_of(s);
        bright.push((s.pos().normalize(), s.g_mag, record));
        records.insert(s.catalog_id, record);
    }
    // In rings of this height, because most of the sky can be left out then.
    let ring = |p: Vec3| ((p.z + 1.0) * 5_000.0) as i32;
    let mut rings: HashMap<i32, Vec<usize>> = HashMap::new();
    bright.iter().enumerate().for_each(|(i, b)| rings.entry(ring(b.0)).or_default().push(i));
    let mut placed = 0;
    for place in &places {
        let near = (-1..=1).filter_map(|d| rings.get(&(ring(place.direction) + d))).flatten();
        let arcsec = |i: usize| bright[i].0.sub(place.direction).norm().to_degrees() * 3600.0;
        let fits = near.copied().filter(|&i| {
            arcsec(i) < NEAR_ARCSEC[(place.mag > 7.0) as usize] && (bright[i].1 - place.mag).abs() < MAX_DIFFERENCE
        });
        let badness = |i: usize| arcsec(i) + (bright[i].1 - place.mag).abs() as f64;
        if let Some(i) = fits.min_by(|&a, &b| badness(a).total_cmp(&badness(b))) {
            let (record, line) = (bright[i].2, &lines[place.line]);
            entries.entry(id_of(&record)).or_default().add(line[1], numbers(line));
            records.insert(id_of(&record), record);
            placed += 1;
        } else if place.mag < 6.0 {
            println!("not on the map: {}", lines[place.line].join(" "));
        }
    }
    println!("found {placed} of {} by their place", places.len());

    // SIMBAD lacks the number of some of these. In a pair, the brighter star gets it.
    let mut numbered: HashSet<u32> = entries.values().map(|e| e.numbers[1]).collect();
    let mut listed: Vec<_> = science::bright::stars().iter().zip(bright_stars::stars(false)).filter(|(s, _)| s.hip > 0).collect();
    listed.sort_by(|a, b| a.1.g_mag.total_cmp(&b.1.g_mag));
    for (s, star) in listed {
        let number = &mut entries.entry(star.catalog_id).or_default().numbers[1];
        if *number == 0 && numbered.insert(s.hip) {
            *number = s.hip;
        }
    }

    let mut files: [Vec<(Record, String)>; 2] = Default::default();
    for (id, mut record) in records {
        let Some(entry) = entries.remove(&id) else { continue };
        let mut names: Vec<(char, String)> = entry.names.into_iter().map(|(name, rank)| (rank, name)).collect();
        names.sort_by_key(|(rank, name)| (*rank, name.chars().count(), name.clone()));
        let [hd, hip, hr] = entry.numbers;
        record[30..34].copy_from_slice(&hd.to_le_bytes());
        record[34..38].copy_from_slice(&hip.to_le_bytes());
        record[38..40].copy_from_slice(&(hr as u16).to_le_bytes());
        let names: Vec<String> = names.into_iter().map(|(rank, name)| format!("{rank}{name}")).collect();
        files[names.is_empty() as usize].push((record, names.join("|")));
    }
    for (name, mut stars) in FILES.iter().zip(files) {
        stars.sort_by_key(|s| id_of(&s.0));
        let packed = write(&stars)?;
        println!("{name}: {} stars, {} KB", stars.len(), packed.len() / 1000);
        std::fs::write(out.join(name), packed)?;
    }
    Ok(())
}

/// Write one of [`PLACES`]: where the star files in `dir` have the stars of [`FILES`] in `web`, if not at the same place.
pub fn export_places(dir: &Path, web: &Path, out: &Path) -> Result<()> {
    let mut known: HashMap<u64, Record> = HashMap::new();
    for file in FILES {
        let names = Names::read(&std::fs::read(web.join(file))?)?;
        known.extend(names.records.iter().filter(|r| !bright_stars::replaces(id_of(r))).map(|r| (id_of(r), *r)));
    }
    let folder = Dr4Source::Folder(dir.to_path_buf()).folder_for(false).context("no folder")?;
    let (folder, contents, Some(index)) = Folder::open(&folder)? else {
        anyhow::bail!("{} has no chunk files", folder.display());
    };
    let packed = Packed::new(Arc::new(contents), Box::new(folder));
    let entries = known.keys().map(|&id| (id, Entry::default())).collect();
    let (found, _) = scan(&packed, index.num_chunks(), &entries)?;
    let mut others: Vec<(Record, String)> = Vec::new();
    for (id, mut record) in found.iter().map(|(id, r)| (*id, *r)) {
        // The names and numbers are in the other files.
        record[30..].fill(0);
        if record[..30] != known[&id][..30] {
            others.push((record, String::new()));
        }
    }
    others.sort_by_key(|s| id_of(&s.0));
    let packed = write(&others)?;
    println!("{} of {} stars are at another place or look different, {} are missing, {} KB", others.len(), known.len(), known.len() - found.len(), packed.len() / 1000);
    Ok(std::fs::write(out, packed)?)
}

fn write(stars: &[(Record, String)]) -> Result<Vec<u8>> {
    let mut data = MAGIC.to_vec();
    data.extend((stars.len() as u32).to_le_bytes());
    (0..RECORD).for_each(|b| data.extend(stars.iter().map(|s| s.0[b])));
    stars.iter().for_each(|s| data.extend(format!("{}\n", s.1).bytes()));
    let mut out = (data.len() as u32).to_le_bytes().to_vec();
    out.extend(zstd::bulk::compress(&data, 19)?);
    Ok(out)
}

fn record_of(s: &Star3D) -> Record {
    let mut r = [0; RECORD];
    r[..8].copy_from_slice(&s.catalog_id.to_le_bytes());
    (0..3).for_each(|i| r[8 + 4 * i..12 + 4 * i].copy_from_slice(&[s.x, s.y, s.z][i].to_le_bytes()));
    r[20..22].copy_from_slice(&(((s.abs_mag + 20.0) * 1000.0).round() as u16).to_le_bytes());
    // The color, a distance from a parallax, and no estimate of the dust.
    r[22..26].copy_from_slice(&[((s.bp_rp + 1.0) * 36.0).round().clamp(1.0, 255.0) as u8, 1 << 6, 255, 255]);
    r[26..28].copy_from_slice(&((s.plx_err_mas * 1000.0).round() as u16).to_le_bytes());
    r[28..30].copy_from_slice(&(((s.g_mag + BRIGHTEST) * 1000.0).round() as u16).to_le_bytes());
    r
}

type Found = (HashMap<u64, Record>, Vec<(Vec3, f32, Record)>);

/// The records of the stars with an entry, and of all bright ones with their direction and `G`.
fn scan(packed: &Packed, chunks: usize, entries: &HashMap<u64, Entry>) -> Result<Found> {
    use rayon::prelude::*;
    const AT_ONCE: usize = 256;
    let starts: Vec<usize> = (0..chunks).step_by(AT_ONCE).collect();
    let look = |&start: &usize| -> Result<Found> {
        let (mut found, mut bright): Found = Default::default();
        let is_wanted = |detail: &[u8; 12]| {
            u16_at(detail, 10) as f32 <= BRIGHT * 1000.0 || entries.contains_key(&u64::from_le_bytes(detail[..8].try_into().unwrap()))
        };
        let has_any = |details: &[u8], stars: usize| {
            (0..stars).any(|i| is_wanted(&crate::dr4_chunks::detail_of(details, stars, i)))
        };
        packed.each_chunk_with_details(start..(start + AT_ONCE).min(chunks), has_any, |stars, details| {
            stars.each(|i, s| {
                let detail = crate::dr4_chunks::detail_of(details, stars.stars, i);
                let id = u64::from_le_bytes(detail[..8].try_into().unwrap());
                let g = u16_at(&detail, 10) as f32 / 1000.0;
                let is_named = entries.contains_key(&id);
                if !is_named && g > BRIGHT {
                    return;
                }
                let p = stars.position(&s);
                let mut r = [0; RECORD];
                r[..8].copy_from_slice(&detail[..8]);
                for (to, v) in r[8..20].chunks_exact_mut(4).zip([p.x, p.y, p.z]) {
                    to.copy_from_slice(&(v as f32).to_le_bytes());
                }
                r[20..22].copy_from_slice(&s.mag.to_le_bytes());
                r[22..26].copy_from_slice(&[s.color, s.quality, s.dust[0], s.dust[1]]);
                r[26..30].copy_from_slice(&detail[8..]);
                if is_named {
                    found.insert(id, r);
                }
                if g <= BRIGHT {
                    bright.push((p.normalize(), g, r));
                }
            });
        })?;
        Ok((found, bright))
    };
    // Half of the processor, so that the computer stays usable.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2));
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build()?;
    pool.install(|| {
        starts.par_iter().map(look).try_reduce(Default::default, |mut a, b| {
            a.0.extend(b.0);
            a.1.extend(b.1);
            Ok(a)
        })
    })
}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gaia3d::NAMED;
    use crate::wcs::icrs_to_galactic;

    fn first(typed: &str) -> Match {
        load_built_in();
        assert_eq!(problem(), None);
        search(typed, 8, false).into_iter().next().unwrap_or_else(|| panic!("{typed} was not found"))
    }

    #[test]
    fn test_a_star_is_found_by_all_ways_to_write_its_names() {
        const DELTA_CEPHEI: u64 = 2200153454733285248;
        for typed in [
            "δ Cephei", "δ Cep", "delta cephei", "Delta Cep", "del Cep", "DELTA CEPHEUS", "delta ceph", "27 Cep", "HD 213306",
            "hd213306", "213306", "HIP 110991", "HR 8571", "Gaia DR4 2200153454733285248", "2200153454733285248",
        ] {
            let found = first(typed);
            assert_eq!(found.star.catalog_id, DELTA_CEPHEI, "{typed}: {found:?}");
            assert_eq!(found.known.name, "δ Cephei");
        }
        let star = first("δ Cephei").star;
        assert!((star.g_mag - 3.768).abs() < 0.01 && (250.0..320.0).contains(&star.dist_pc), "{star:?}");
        assert_eq!(
            star.identity_and_copy_text(),
            (
                "δ Cephei (27 Cep • HR 8571 • Gaia DR4 2200153454733285248)".to_string(),
                "δ Cephei (Gaia DR4 2200153454733285248)".to_string(),
            )
        );
        // The same number means nothing in another release.
        assert!(search("Gaia DR3 2200153454733285248", 8, false).is_empty());
    }

    #[test]
    fn test_named_stars_are_where_each_version_of_the_star_files_has_them() {
        let read = |file: &[u8]| Names::read(file).unwrap();
        let names = read(include_bytes!("../web/star-names.bin"));
        let [gaia, model] = [&include_bytes!("../web/star-places-gaia.bin")[..], include_bytes!("../web/star-places-model.bin")].map(read);
        // S Doradus is in the Large Magellanic Cloud, 49,500 pc away.
        let id = search_id(&names, "S Dor");
        let distance = |places| names.star_with(id, false, places).dist_pc;
        assert!((40_000.0..60_000.0).contains(&distance(None)), "{}", distance(None));
        assert!(distance(Some(&model)) < 30_000.0, "{}", distance(Some(&model)));
        assert!((distance(Some(&gaia)) / distance(None) - 1.0).abs() > 0.01, "{}", distance(Some(&gaia)));
        // It is always in the same direction.
        for i in (0..names.records.len()).step_by(97) {
            let place = |places| names.star_with(i, false, places).pos().normalize();
            for places in [&gaia, &model] {
                assert!(place(Some(places)).sub(place(None)).norm() < 1e-4, "{:?}", names.star(i, false));
            }
        }
        assert!(gaia.records.len() > 100_000 && (100..20_000).contains(&model.records.len()));
        assert_eq!([("with-members", ""), ("x", "kinegeo-members")].map(|(id, recipe)| places_of(id, recipe)), [None; 2]);
        assert_eq!([("milky-way-model", ""), ("current", ""), ("", "")].map(|(id, recipe)| places_of(id, recipe)), [Some(1), Some(0), Some(0)]);
    }

    fn search_id(names: &Names, name: &str) -> usize {
        (0..names.records.len()).find(|&i| names.names(i).any(|n| n.1 == name)).unwrap_or_else(|| panic!("no {name}"))
    }

    /// Lines of constellations, and landmarks for stars, against all stars of the names files in each version.
    #[test]
    fn test_lines_end_at_the_stars_of_each_version() {
        use crate::constellations::{all_constellations, follow_stars};
        let read = |file: &[u8]| Names::read(file).unwrap();
        let names = read(include_bytes!("../web/star-names.bin"));
        let others = [read(include_bytes!("../web/star-places-gaia.bin")), read(include_bytes!("../web/star-places-model.bin"))];
        for places in [None, Some(&others[0]), Some(&others[1])] {
            let named = (0..names.records.len()).map(|i| names.star_with(i, false, places));
            let stars: Vec<Star3D> = named.chain(bright_stars::stars(false).iter().copied()).collect();
            let (mut figures, mut landmarks) = (all_constellations(), crate::gaia3d::all_3d_landmarks());
            let typed = (figures.clone(), landmarks.clone());
            follow_stars(&mut figures, &mut landmarks, stars.iter().map(|s| (s.pos(), s.g_mag)));
            let mut alone = Vec::new();
            for (c, typed) in figures.iter().zip(&typed.0) {
                for (at, typed) in c.places.iter().zip(&typed.places) {
                    let star = stars.iter().filter(|s| s.pos().sub(*at).norm() < 1e-9).min_by(|a, b| a.g_mag.total_cmp(&b.g_mag));
                    if star.is_none_or(|s| s.g_mag > 7.0) {
                        alone.push((c.name, star.map(|s| s.g_mag), at.norm()));
                    }
                    // What is used until the names are loaded is for the usual version.
                    let is_same = (at.norm() / typed.norm() - 1.0).abs() < 5e-3;
                    assert!(places.is_some() || is_same, "{}: {} instead of {}", c.name, typed.norm(), at.norm());
                }
            }
            // Gaia DR4 lacks Mira, and HR 8485 is only in the second file.
            assert_eq!(alone.iter().map(|a| a.0).collect::<Vec<_>>(), ["Cetus", "Lacerta"], "{alone:?}");
            let mut wrong = Vec::new();
            for (l, typed) in landmarks.iter().zip(&typed.1).filter(|(l, _)| l.kind == crate::gaia3d::Landmark3DKind::Star) {
                assert!(stars.iter().any(|s| (s.pos().norm() - l.dist_pc).abs() < 1e-9), "{}", l.name);
                if places.is_none() && (typed.dist_pc / l.dist_pc - 1.0).abs() > 5e-3 {
                    wrong.push((l.id, typed.dist_pc, l.dist_pc));
                }
            }
            assert!(wrong.is_empty(), "{wrong:?}");
        }
        let orion = |figures: &[crate::constellations::Constellation]| figures.iter().find(|c| c.abbr == "Ori").unwrap().places[0].norm();
        assert!((orion(&all_constellations()) - 152.67).abs() < 0.1, "Betelgeuse");
    }

    #[test]
    fn test_famous_stars_come_first() {
        for (typed, name) in [
            ("vega", "Vega"), ("sirius", "Sirius"), ("betelg", "Betelgeuse"), ("alpha uma", "Dubhe"), ("α Ursae Majoris", "Dubhe"),
            ("barnard's star", "Barnard's Star"), ("barnards", "Barnard's Star"), ("proxima", "Proxima Centauri"),
            ("alpha canis majoris", "Sirius"), ("trappist-1", "TRAPPIST-1"), ("wasp-19", "Wattle"), ("61 cyg", "61 Cygni A"),
        ] {
            let found = first(typed);
            assert_eq!(found.known.name, name, "{typed}: {found:?}");
        }
        assert!(search("", 8, false).is_empty() && search("  ", 8, false).is_empty());
        assert!(search("no such star", 8, false).is_empty());
    }

    #[test]
    fn test_stars_are_found_and_named_in_other_languages() {
        for (typed, latin) in [
            ("дельта Цефея", "δ Cep"), ("дельта цеф", "δ Cep"), ("δ Цефея", "δ Cep"), ("仙王座δ", "δ Cep"), ("delta de cefeo", "δ Cep"),
            ("альфа большой медведицы", "Dubhe"), ("Антарес", "Antares"), ("антар", "Antares"), ("心宿二", "Antares"), ("бетельг", "Betelgeuse"),
            ("Алголь", "Algol"), ("альфа центавра", "alpha cen"), ("полярная звезда", "Polaris"), ("Полярна зоря", "Polaris"),
            ("звезда барнарда", "Barnard's Star"), ("61 лебедя", "61 Cyg"), ("天鹅座61", "61 Cyg"), ("Régulus", "Regulus"), ("51 пегаса b", "51 Peg"),
        ] {
            assert_eq!(first(typed).star.catalog_id, first(latin).star.catalog_id, "{typed}: {:?}", first(typed).known);
        }
        assert_eq!(first("антарес").found_as.as_deref(), Some("Антарес"), "what fits is shown");

        let names = for_labels().unwrap();
        for (star, l, name, others) in [
            ("δ Cep", Lang::Ru, "δ Цефея", ["27 Cep", "HR 8571"]), ("δ Cep", Lang::Zh, "仙王座δ", ["27 Cep", "HR 8571"]),
            ("δ Cep", Lang::Fr, "δ Cephei", ["27 Cep", "HR 8571"]), ("Antares", Lang::Uk, "Антарес", ["α Sco", "21 Sco"]),
            ("Antares", Lang::Zh, "心宿二", ["Antares", "α Sco"]), ("Barnard's Star", Lang::Ru, "Звезда Барнарда", ["Barnard Star", "V2500 Oph"]),
        ] {
            let i = names.find(&first(star).star).unwrap();
            assert_eq!(names.known(i, l), Known { name: name.into(), others: others.map(String::from).into() });
        }
    }

    #[test]
    fn test_planets_lead_to_their_stars() {
        for (typed, star) in [
            ("51 Peg b", "51 Peg"), ("trappist-1e", "TRAPPIST-1"), ("TRAPPIST-1 e", "TRAPPIST-1"), ("HD 209458 b", "HD 209458"),
            ("Kepler-22b", "Kepler-22"), ("CoRoT-1 b", "CoRoT-1"), ("TrES-2", "TrES-2"), ("KELT-9b", "KELT-9"), ("HATS-10", "HATS-10"),
            ("XO-1b", "XO-1"), ("Qatar-1b", "Qatar-1"), ("NGTS-1", "NGTS-1"), ("proxima cen b", "Proxima Cen"), ("55 cnc e", "55 Cnc"),
        ] {
            assert_eq!(first(typed).star.catalog_id, first(star).star.catalog_id, "{typed}");
            assert!(first(star).is_whole, "{star}: {:?}", first(star));
        }
        // The letters of double stars still mean stars.
        assert_ne!(first("61 Cyg B").star.catalog_id, first("61 Cyg A").star.catalog_id);
    }

    #[test]
    fn test_all_stars_of_the_older_table_have_names_at_their_places() {
        load_built_in();
        let mut wrong = Vec::new();
        for &(ra, dec, max_mag, name, bayer) in NAMED {
            let place = icrs_to_galactic(radec_deg_to_vec(ra, dec));
            let typed = if bayer.is_empty() { name } else { bayer };
            // Components of double stars are listed one by one. Gaia only has the fainter one of Algieba, of 3.29 mag.
            let is_there = |m: &Match| m.star.pos().normalize().sub(place).norm().to_degrees() < 0.05 && m.star.g_mag <= max_mag + 0.1;
            let found = search(typed, 8, false);
            if !found.iter().any(is_there) {
                let found: Vec<_> = found.iter().take(3).map(|m| (&m.known.name, m.star.g_mag)).collect();
                wrong.push(format!("{name} ({typed}): {found:?}"));
            }
        }
        assert!(wrong.is_empty(), "{} are missing:\n{}", wrong.len(), wrong.join("\n"));
    }

    #[test]
    fn test_listed_bright_stars_are_named_and_equal_those_on_the_map() {
        load_built_in();
        let (mut unnamed, mut others_of_pairs) = (Vec::new(), 0);
        for (listed, s) in science::bright::stars().iter().zip(bright_stars::stars(false)).filter(|(listed, _)| listed.hip > 0) {
            let found = search(&format!("HIP {}", listed.hip), 5, false);
            match found.first() {
                Some(found) if found.star.catalog_id == s.catalog_id => {
                    assert_eq!(found.star, *s);
                    // Those that Gaia lacks already have it as their designation.
                    let others = known(&found.star).unwrap().others;
                    assert!(s.layer != LAYER_CURATED || !others.iter().any(|o| o.starts_with("HIP")), "{others:?}");
                }
                // The two stars of a pair can share a number, and one of them has it.
                Some(found) if found.star.pos().normalize().sub(s.pos().normalize()).norm().to_degrees() < 0.02 => others_of_pairs += 1,
                _ => unnamed.push((listed.hip, s.g_mag)),
            }
        }
        assert!(unnamed.is_empty() && others_of_pairs < 150, "{others_of_pairs}, and {} have no name: {unnamed:?}", unnamed.len());
    }

    #[test]
    fn test_damaged_files_are_refused() {
        let file = write(&[([0; RECORD], "aVega".to_string())]).unwrap();
        assert!(Names::read(&file).is_ok());
        assert!(Names::read(&[]).is_err() && Names::read(&file[..file.len() - 3]).is_err());
        // One star, but two lines.
        assert!(Names::read(&write(&[([0; RECORD], "aVega\n".to_string())]).unwrap()).is_err());
    }
}
