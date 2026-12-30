//! Names of stars and places in other languages, and what somebody may type for them.
//!
//! `names.tsv` has names in words. `tools/star-names/translate.py` makes it from Wikidata. Names of a letter or a number
//! and a constellation, such as δ Cephei, are made here.

use super::{lookup_map, t_in, Lang};
use crate::star_names::{plain_words, words, CONSTELLATIONS};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

/// Each line has the English name and those in all of [`Lang::ALL`] after it, empty where there is none.
pub(super) const LIST: &str = include_str!("names.tsv");

/// The genitive of the constellations in Russian and Ukrainian, in the order of [`CONSTELLATIONS`].
const GENITIVES: [[&str; 2]; 88] = [
    ["Андромеды", "Андромеди"], ["Насоса", "Насоса"], ["Райской Птицы", "Райського Птаха"], ["Орла", "Орла"],
    ["Водолея", "Водолія"], ["Жертвенника", "Жертовника"], ["Овна", "Овна"], ["Возничего", "Візничого"],
    ["Волопаса", "Волопаса"], ["Большого Пса", "Великого Пса"], ["Малого Пса", "Малого Пса"],
    ["Гончих Псов", "Гончих Псів"], ["Резца", "Різця"], ["Жирафа", "Жирафа"], ["Козерога", "Козорога"],
    ["Киля", "Кіля"], ["Кассиопеи", "Кассіопеї"], ["Центавра", "Центавра"], ["Цефея", "Цефея"], ["Кита", "Кита"],
    ["Хамелеона", "Хамелеона"], ["Циркуля", "Циркуля"], ["Рака", "Рака"], ["Голубя", "Голуба"],
    ["Волос Вероники", "Волосся Вероніки"], ["Южной Короны", "Південної Корони"],
    ["Северной Короны", "Північної Корони"], ["Чаши", "Чаші"], ["Южного Креста", "Південного Хреста"],
    ["Ворона", "Ворона"], ["Лебедя", "Лебедя"], ["Дельфина", "Дельфіна"], ["Золотой Рыбы", "Золотої Риби"],
    ["Дракона", "Дракона"], ["Малого Коня", "Малого Лошати"], ["Эридана", "Ерідана"], ["Печи", "Печі"],
    ["Близнецов", "Близнят"], ["Журавля", "Журавля"], ["Геркулеса", "Геркулеса"], ["Часов", "Годинника"],
    ["Гидры", "Гідри"], ["Южной Гидры", "Південної Гідри"], ["Индейца", "Індіанця"], ["Малого Льва", "Малого Лева"],
    ["Ящерицы", "Ящірки"], ["Льва", "Лева"], ["Зайца", "Зайця"], ["Весов", "Терезів"], ["Волка", "Вовка"],
    ["Рыси", "Рисі"], ["Лиры", "Ліри"], ["Столовой Горы", "Столової Гори"], ["Микроскопа", "Мікроскопа"],
    ["Единорога", "Єдинорога"], ["Мухи", "Мухи"], ["Наугольника", "Косинця"], ["Октанта", "Октанта"],
    ["Змееносца", "Змієносця"], ["Ориона", "Оріона"], ["Павлина", "Павича"], ["Пегаса", "Пегаса"],
    ["Персея", "Персея"], ["Феникса", "Фенікса"], ["Живописца", "Живописця"], ["Южной Рыбы", "Південної Риби"],
    ["Рыб", "Риб"], ["Кормы", "Корми"], ["Компаса", "Компаса"], ["Сетки", "Сітки"], ["Скульптора", "Скульптора"],
    ["Скорпиона", "Скорпіона"], ["Щита", "Щита"], ["Змеи", "Змії"], ["Секстанта", "Секстанта"], ["Стрелы", "Стріли"],
    ["Стрельца", "Стрільця"], ["Тельца", "Тельця"], ["Телескопа", "Телескопа"],
    ["Южного Треугольника", "Південного Трикутника"], ["Треугольника", "Трикутника"], ["Тукана", "Тукана"],
    ["Большой Медведицы", "Великої Ведмедиці"], ["Малой Медведицы", "Малої Ведмедиці"], ["Парусов", "Вітрил"],
    ["Девы", "Діви"], ["Летучей Рыбы", "Летючої Риби"], ["Лисички", "Лисички"],
];

/// How the letters α to ω are called in Chinese, Spanish, French, Portuguese, Russian (and Kyrgyz), and Ukrainian, where
/// it is not as in English. Without accents, because [`plain_words`] takes them off.
const GREEK: [(&str, &str); 24] = [
    ("alpha", "阿尔法 阿爾法 alfa альфа"), ("beta", "贝塔 貝塔 бета"), ("gamma", "伽马 伽玛 伽瑪 gama гамма"),
    ("delta", "德尔塔 德爾塔 дельта"), ("epsilon", "艾普西隆 epsilo эпсилон епсилон"), ("zeta", "泽塔 澤塔 dseta dzeta дзета зета"),
    ("eta", "伊塔 эта ета"), ("theta", "西塔 teta zita тета"), ("iota", "约塔 約塔 yota jota йота иота"),
    ("kappa", "卡帕 kapa cappa capa каппа"), ("lambda", "兰布达 兰姆达 蘭布達 lamda лямбда ламбда"), ("mu", "缪 my mi мю"),
    ("nu", "纽 ny ni ню"), ("xi", "克西 ksi csi кси ксі"), ("omicron", "奥密克戎 奧密克戎 омикрон омікрон"), ("pi", "派 пи пі"),
    ("rho", "柔 ro ро"), ("sigma", "西格马 西格瑪 сигма"), ("tau", "陶 тау"), ("upsilon", "宇普西隆 ypsilon ipsilon ипсилон іпсилон"),
    ("phi", "斐 fi фи фі"), ("chi", "希 khi ji qui хи хі"), ("psi", "普西 пси псі"), ("omega", "欧米伽 欧米茄 歐米伽 омега"),
];

fn list() -> &'static HashMap<&'static str, [&'static str; 7]> {
    static MADE: OnceLock<HashMap<&'static str, [&'static str; 7]>> = OnceLock::new();
    MADE.get_or_init(|| {
        let row = |line: &'static str| {
            let mut fields = line.split('\t');
            (fields.next().unwrap_or_default(), std::array::from_fn(|_| fields.next().unwrap_or_default()))
        };
        LIST.lines().map(row).collect()
    })
}

/// A name in words, if it has a translation. Those in the code come first, because people have looked at them.
pub(super) fn translated(l: Lang, en: &str) -> Option<&'static str> {
    if l == Lang::En {
        return None;
    }
    let i = l as usize - 1;
    lookup_map().get(en).map(|row| row[i]).or_else(|| list().get(en).map(|row| row[i])).filter(|n| !n.is_empty())
}

/// A name of a star in words. Those of double stars can end with a letter: `Algol B`.
pub fn star(l: Lang, en: &str) -> Option<String> {
    let whole = || translated(l, en).map(str::to_string);
    whole().or_else(|| {
        let (star, letter) = en.rsplit_once(' ')?;
        let is_one = letter.len() == 1 && letter.starts_with(|c: char| c.is_ascii_uppercase());
        translated(l, star).filter(|_| is_one).map(|name| format!("{name} {letter}"))
    })
}

/// A name in all languages that have another one for it, for the search.
pub fn all(en: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    // The list can have another name than the code.
    let more = list().get(en).into_iter().flatten().filter(|n| !n.is_empty()).map(|n| n.to_string());
    let names = Lang::ALL.iter().filter_map(|l| star(*l, en)).chain(more);
    names.filter(|n| n != en && seen.insert(n.clone())).collect()
}

/// `δ Cephei` for `δ Cep`, as it is usual in a language. Other Latin alphabets and Kyrgyz keep the Latin genitive.
pub fn designation(l: Lang, short: &str) -> String {
    let mut parts = short.splitn(3, ' ');
    let (first, second, rest) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default(), parts.next());
    let Some(i) = CONSTELLATIONS.iter().position(|c| c.0 == second) else { return short.to_string() };
    let rest = rest.map(|r| format!(" {r}")).unwrap_or_default();
    match l {
        Lang::Zh => format!("{}{first}{rest}", in_table(l, i)),
        Lang::Ru => format!("{first} {}{rest}", GENITIVES[i][0]),
        Lang::Uk => format!("{first} {}{rest}", GENITIVES[i][1]),
        _ => format!("{first} {}{rest}", CONSTELLATIONS[i].2),
    }
}

/// The name of a constellation.
fn in_table(l: Lang, i: usize) -> &'static str {
    let name = CONSTELLATIONS[i].1;
    t_in(l, if name == "Bootes" { "Boötes" } else { name })
}

/// The names and genitives of constellations in words, and which one it is.
fn forms() -> &'static [(Vec<String>, usize)] {
    static MADE: OnceLock<Vec<(Vec<String>, usize)>> = OnceLock::new();
    MADE.get_or_init(|| {
        let langs = [Lang::Es, Lang::Fr, Lang::Pt, Lang::Ru, Lang::Uk, Lang::Ky];
        let of = |i: usize| langs.iter().map(move |l| in_table(*l, i)).chain(GENITIVES[i]).map(move |n| (without_links(plain_words(n)), i));
        let mut all: Vec<_> = (0..CONSTELLATIONS.len()).flat_map(of).collect();
        all.sort();
        all.dedup();
        all
    })
}

/// `Alfa do Centauro` is `Alfa Centauro`.
fn without_links(mut words: Vec<String>) -> Vec<String> {
    let mut i = 0;
    words.retain(|w| {
        i += 1;
        i == 1 || !["de", "del", "du", "des", "la", "le", "do", "da", "dos", "das", "l", "d"].contains(&w.as_str())
    });
    words
}

/// `delta` for `дельта`, and `delta2` for `дельта2`.
fn letter(word: &str) -> Option<String> {
    let name = word.trim_end_matches(|c: char| c.is_ascii_digit());
    let is_it = |g: &&(&str, &str)| g.0 == name || g.1.split(' ').any(|n| n == name);
    GREEK.iter().find(is_it).map(|g| format!("{}{}", g.0, &word[name.len()..]))
}

/// What was typed for a star, in the words of its Latin name.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub words: Vec<String>,
    /// Whether the constellation is only typed in part, so that it may be another one.
    pub is_cut: bool,
}

/// All that something may mean: first as it is, then `δ Cephei` for `дельта Цефея`, `дельта цеф`, or `仙王座δ`.
pub fn readings(typed: &str) -> Vec<Reading> {
    let mut all = vec![Reading { words: words(typed), is_cut: false }];
    let mut add = |first: &str, others: &[&str], is_cut: bool| {
        let first = letter(first).unwrap_or_else(|| first.to_string());
        let words = words(&[&[&first[..]], others].concat().join(" "));
        if !all.iter().any(|r| r.words == words) {
            all.push(Reading { words, is_cut });
        }
    };
    let typed = without_links(plain_words(typed));
    let Some((first, rest)) = typed.split_first() else { return all };
    let rest: Vec<&str> = rest.iter().map(String::as_str).collect();

    // `дельта Cep`. Short ones such as `mi` can also be the start of a name.
    if letter(first).is_some_and(|l| l != *first) && (first.chars().count() > 3 || !rest.is_empty()) {
        add(first, &rest, false);
    }
    for (form, i) in forms().iter().filter(|_| !rest.is_empty()) {
        let (has, wants) = (rest.len().min(form.len()), form.len());
        let (last, before) = rest[..has].split_last().unwrap();
        let fits = before.iter().zip(form).all(|(a, b)| a == b) && form[has - 1].starts_with(last);
        let is_whole = has == wants && *last == form[has - 1];
        if fits && (is_whole || (rest.len() == has && last.len() > 1)) {
            // After the constellation, there can be the letter of a component.
            add(first, &[&[CONSTELLATIONS[*i].2], &rest[has..]].concat(), !is_whole);
        }
    }
    // Chinese has no spaces, and the constellation comes first.
    if typed.iter().any(|w| w.contains(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))) {
        for (i, constellation) in CONSTELLATIONS.iter().enumerate() {
            let name = in_table(Lang::Zh, i);
            let short = name.strip_suffix('座').filter(|s| s.chars().count() > 1).unwrap_or(name);
            for (at, word) in typed.iter().enumerate() {
                let part = |n: &str| word.strip_prefix(n).or_else(|| word.strip_suffix(n));
                let Some(part) = part(name).or_else(|| part(short)) else { continue };
                let others = typed[..at].iter().map(String::as_str).chain([part]).chain(typed[at + 1..].iter().map(String::as_str));
                let others: Vec<&str> = others.filter(|w| !w.is_empty()).collect();
                if let Some((first, more)) = others.split_first() {
                    add(first, &[&[constellation.2], more].concat(), false);
                }
                break;
            }
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_the_list_is_sound() {
        let mut seen = HashSet::new();
        for line in LIST.lines() {
            let fields: Vec<&str> = line.split('\t').collect();
            assert_eq!(fields.len(), 8, "{line}");
            assert!(seen.insert(fields[0]) && fields[1..].iter().any(|f| !f.is_empty()), "{line}");
            assert!(fields.iter().all(|f| f.trim() == *f), "{line}");
        }
        assert!(seen.len() > 300);
    }

    #[test]
    fn test_designations_are_as_usual_in_each_language() {
        for (l, short, long) in [
            (Lang::En, "δ Cep", "δ Cephei"), (Lang::Es, "δ Cep", "δ Cephei"), (Lang::Ru, "δ Cep", "δ Цефея"),
            (Lang::Uk, "61 Cyg A", "61 Лебедя A"), (Lang::Zh, "δ Cep", "仙王座δ"), (Lang::Zh, "61 Cyg A", "天鹅座61 A"),
            (Lang::Ru, "α UMa", "α Большой Медведицы"), (Lang::Zh, "β Boo", "牧夫座β"), (Lang::Ru, "V1500 Cyg", "V1500 Лебедя"),
            (Lang::Ru, "Wolf 359", "Wolf 359"), (Lang::En, "61 Cyg A", "61 Cygni A"),
        ] {
            assert_eq!(designation(l, short), long);
        }
        for (i, c) in CONSTELLATIONS.iter().enumerate() {
            assert_ne!(in_table(Lang::Ru, i), c.1, "no translation of {}", c.1);
        }
    }

    #[test]
    fn test_each_genitive_is_that_of_its_constellation() {
        // They begin like the name, so an entry in the wrong place is noticed.
        for (i, forms) in GENITIVES.iter().enumerate() {
            for (l, genitive) in [Lang::Ru, Lang::Uk].into_iter().zip(forms) {
                let start = |s: &str| s.to_lowercase().chars().next();
                assert_eq!(start(genitive), start(in_table(l, i)), "{genitive} for {}", CONSTELLATIONS[i].1);
            }
        }
    }

    #[test]
    fn test_what_is_typed_in_any_language_is_understood() {
        let has = |typed: &str, latin: &str| readings(typed).iter().any(|r| r.words == words(latin));
        for (typed, latin) in [
            ("дельта Цефея", "δ Cep"), ("дельта цефей", "δ Cep"), ("дельта цеф", "δ Cep"), ("δ Цефея", "δ Cep"), ("дельта cep", "δ Cep"),
            ("альфа большой медведицы", "α UMa"), ("альфа большой мед", "α UMa"), ("альфа1 южного креста", "α1 Cru"), ("61 лебедя а", "61 Cyg а"),
            ("бета Волопаса", "β Boo"), ("эта киля", "η Car"), ("дельта цефея B", "δ Cep B"), ("альфа Візничого", "α Aur"),
            ("іпсилон андромеди", "υ And"), ("alfa do Centauro", "α Cen"), ("alfa de la osa mayor", "α UMa"), ("mi cephei", "μ Cep"),
            ("bêta du cygne", "β Cyg"), ("oméga centauri", "ω Cen"), ("仙王座δ", "δ Cep"), ("仙王座 δ", "δ Cep"), ("仙王δ", "δ Cep"),
            ("δ仙王座", "δ Cep"), ("仙王座德尔塔", "δ Cep"), ("天鹅座61 A", "61 Cyg A"), ("天鹅座V1500", "V1500 Cyg"), ("61 Cyg", "61 Cyg"),
        ] {
            assert!(has(typed, latin), "{typed}: {:?}", readings(typed));
        }
        // A start that fits more than one means all of them.
        assert!(["β Lup", "β Boo", "β Com"].iter().all(|latin| has("бета вол", latin)));
        assert!(has("дельта ц", "δ Cep") && has("дельта ц", "δ Cen"));
        assert!(!has("бета вол", "β Cep") && readings("nihal").len() == 1 && readings("").len() == 1);
    }
}
