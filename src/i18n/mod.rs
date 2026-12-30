//! Internationalization (i18n) for both the desktop app and the web version.
//!
//! Supported languages: English (default), Chinese (Simplified), Spanish, French, Portuguese,
//! Russian, Ukrainian, and Kyrgyz. Keybindings are intentionally never translated.

mod table_2d;
mod table_3d;
mod table_astro;
mod table_tour;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};

/// A single translation row: `(english, [zh, es, fr, pt, ru, uk, ky])`.
pub(crate) type Entry = (&'static str, [&'static str; 7]);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Lang {
    En = 0,
    Zh = 1,
    Es = 2,
    Fr = 3,
    Pt = 4,
    Ru = 5,
    Uk = 6,
    Ky = 7,
}

impl Lang {
    pub const ALL: [Self; 8] = [
        Self::En,
        Self::Zh,
        Self::Es,
        Self::Fr,
        Self::Pt,
        Self::Ru,
        Self::Uk,
        Self::Ky,
    ];

    pub const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Zh => "zh",
            Self::Es => "es",
            Self::Fr => "fr",
            Self::Pt => "pt",
            Self::Ru => "ru",
            Self::Uk => "uk",
            Self::Ky => "ky",
        }
    }

    /// Compact badge shown on the small language selector button.
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::En => "EN",
            Self::Zh => "中文",
            Self::Es => "ES",
            Self::Fr => "FR",
            Self::Pt => "PT",
            Self::Ru => "RU",
            Self::Uk => "UK",
            Self::Ky => "KY",
        }
    }

    /// Native language name shown in the language selector menu.
    pub const fn native_name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::Zh => "中文 (简体)",
            Self::Es => "Español",
            Self::Fr => "Français",
            Self::Pt => "Português",
            Self::Ru => "Русский",
            Self::Uk => "Українська",
            Self::Ky => "Кыргызча",
        }
    }

    pub fn from_code(raw: &str) -> Option<Self> {
        let primary = raw
            .trim()
            .split(['-', '_', '.', '@'])
            .next()?
            .to_ascii_lowercase();
        match primary.as_str() {
            "en" => Some(Self::En),
            "zh" => Some(Self::Zh),
            "es" => Some(Self::Es),
            "fr" => Some(Self::Fr),
            "pt" => Some(Self::Pt),
            "ru" => Some(Self::Ru),
            "uk" | "ua" => Some(Self::Uk),
            "ky" | "kg" => Some(Self::Ky),
            _ => None,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Zh,
            2 => Self::Es,
            3 => Self::Fr,
            4 => Self::Pt,
            5 => Self::Ru,
            6 => Self::Uk,
            7 => Self::Ky,
            _ => Self::En,
        }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(Lang::En as u8);

#[inline]
pub fn lang() -> Lang {
    Lang::from_u8(CURRENT.load(Ordering::Relaxed))
}

#[inline]
pub fn set_lang(new_lang: Lang) {
    CURRENT.store(new_lang as u8, Ordering::Relaxed);
}

const ALL_TABLES: &[&[Entry]] = &[
    table_3d::ENTRIES,
    table_tour::ENTRIES,
    table_2d::ENTRIES,
    table_astro::ENTRIES,
];

fn lookup_map() -> &'static HashMap<&'static str, &'static [&'static str; 7]> {
    static MAP: OnceLock<HashMap<&'static str, &'static [&'static str; 7]>> = OnceLock::new();
    MAP.get_or_init(|| {
        let total: usize = ALL_TABLES.iter().map(|t| t.len()).sum();
        let mut map = HashMap::with_capacity(total);
        for table in ALL_TABLES {
            for (en, translations) in *table {
                map.insert(*en, translations);
            }
        }
        map
    })
}

/// Translate an English string into the currently selected language.
#[inline]
/// A name that is not in the code. Only some of them are translated.
pub fn name(en: &str) -> &str {
    match lang() {
        Lang::En => en,
        other => lookup_map().get(en).map_or(en, |row| row[other as usize - 1]),
    }
}

pub fn t(en: &'static str) -> &'static str {
    t_in(lang(), en)
}

/// Translate an English string into a specific language.
#[inline]
pub fn t_in(l: Lang, en: &'static str) -> &'static str {
    if l == Lang::En {
        return en;
    }
    match lookup_map().get(en) {
        Some(row) => row[(l as usize) - 1],
        None => en,
    }
}

/// Format a translated template containing `{0}`.
pub fn tf1(en: &'static str, a0: impl std::fmt::Display) -> String {
    t(en).replace("{0}", &a0.to_string())
}

/// Format a translated template containing `{0}` and `{1}`.
pub fn tf2(
    en: &'static str,
    a0: impl std::fmt::Display,
    a1: impl std::fmt::Display,
) -> String {
    t(en)
        .replace("{0}", &a0.to_string())
        .replace("{1}", &a1.to_string())
}

/// Format a translated template containing `{0}`, `{1}`, and `{2}`.
pub fn tf3(
    en: &'static str,
    a0: impl std::fmt::Display,
    a1: impl std::fmt::Display,
    a2: impl std::fmt::Display,
) -> String {
    t(en)
        .replace("{0}", &a0.to_string())
        .replace("{1}", &a1.to_string())
        .replace("{2}", &a2.to_string())
}

/// Format a translated template containing `{0}`, `{1}`, `{2}`, and `{3}`.
pub fn tf4(
    en: &'static str,
    a0: impl std::fmt::Display,
    a1: impl std::fmt::Display,
    a2: impl std::fmt::Display,
    a3: impl std::fmt::Display,
) -> String {
    t(en)
        .replace("{0}", &a0.to_string())
        .replace("{1}", &a1.to_string())
        .replace("{2}", &a2.to_string())
        .replace("{3}", &a3.to_string())
}

/// Format a translated template containing `{0}`..=`{4}`.
pub fn tf5(
    en: &'static str,
    a0: impl std::fmt::Display,
    a1: impl std::fmt::Display,
    a2: impl std::fmt::Display,
    a3: impl std::fmt::Display,
    a4: impl std::fmt::Display,
) -> String {
    t(en)
        .replace("{0}", &a0.to_string())
        .replace("{1}", &a1.to_string())
        .replace("{2}", &a2.to_string())
        .replace("{3}", &a3.to_string())
        .replace("{4}", &a4.to_string())
}

/// A number for people to read, with the separators that are usual in the chosen language.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub fn number(value: f64, decimals: usize) -> String {
    number_in(lang(), value, decimals)
}

fn number_in(l: Lang, value: f64, decimals: usize) -> String {
    let (thousands, point) = match l {
        Lang::En | Lang::Zh => (",", "."),
        Lang::Es | Lang::Pt => (".", ","),
        // A space where no line can end.
        Lang::Fr | Lang::Ru | Lang::Uk | Lang::Ky => ("\u{a0}", ","),
    };
    let text = format!("{value:.decimals$}");
    let (whole, rest) = text.split_once('.').unwrap_or((&text, ""));
    let mut out = String::new();
    for (i, digit) in whole.chars().enumerate() {
        let left = whole.len() - i;
        if i > 0 && left % 3 == 0 && !out.ends_with('-') {
            out.push_str(thousands);
        }
        out.push(digit);
    }
    if !rest.is_empty() {
        out.push_str(point);
        out.push_str(rest);
    }
    out
}

/// Subsets of Noto Sans SC (SIL OFL) with all Chinese glyphs used in the UI. The second one has those that only the
/// names of constellations need.
const CJK_FONTS: [(&str, &[u8]); 2] = [
    ("noto_sc_subset", include_bytes!("../../assets/fonts/cjk_subset.ttf")),
    ("noto_sc_constellations", include_bytes!("../../assets/fonts/cjk_subset_constellations.ttf")),
];

/// Register the bundled CJK fallback font so Chinese renders identically on desktop and web.
/// egui's default Ubuntu-Light and Hack-Regular fonts already cover Latin, Spanish, French,
/// Portuguese, Russian, Ukrainian, and Kyrgyz.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    for (name, bytes) in CJK_FONTS {
        fonts.font_data.insert(name.to_owned(), Arc::new(egui::FontData::from_static(bytes)));
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push(name.to_owned());
        }
    }
    // Hack has arrows and other signs that egui's usual font lacks.
    fonts.families.entry(egui::FontFamily::Proportional).or_default().push("Hack".to_owned());
    ctx.set_fonts(fonts);
}

/// Compact language selector dropdown for the bottom status bar. Returns `Some(new_lang)` when changed.
pub fn language_selector(ui: &mut egui::Ui) -> Option<Lang> {
    let cur = lang();
    let mut chosen = cur;
    let resp = egui::ComboBox::from_id_salt("star_map_lang_selector")
        .width(44.0)
        .selected_text(
            egui::RichText::new(cur.short_label())
                .size(10.5)
                .color(egui::Color32::from_rgb(205, 220, 240)),
        )
        .show_ui(ui, |ui| {
            ui.set_min_width(118.0);
            for l in Lang::ALL {
                let label = format!("{}  {}", l.short_label(), l.native_name());
                ui.selectable_value(&mut chosen, l, egui::RichText::new(label).size(11.5));
            }
        });
    resp.response.on_hover_text(t("Language"));
    if chosen != cur {
        set_lang(chosen);
        Some(chosen)
    } else {
        None
    }
}

#[cfg(not(target_arch = "wasm32"))]
const DESKTOP_LANG_FILE: &str = "language.txt";

#[cfg(not(target_arch = "wasm32"))]
pub fn init_desktop(data_root: &std::path::Path) {
    let path = data_root.join(DESKTOP_LANG_FILE);
    if let Ok(text) = std::fs::read_to_string(path) {
        if let Some(l) = Lang::from_code(&text) {
            set_lang(l);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn save_desktop(data_root: &std::path::Path, l: Lang) {
    let _ = std::fs::create_dir_all(data_root);
    let _ = std::fs::write(data_root.join(DESKTOP_LANG_FILE), l.code());
}

#[cfg(target_arch = "wasm32")]
const WEB_LANG_KEY: &str = "star_map_lang";

#[cfg(target_arch = "wasm32")]
pub fn init_web() {
    let Some(window) = web_sys::window() else { return };
    // 1. Optional `?lang=xx` query parameter
    if let Ok(search) = window.location().search() {
        for part in search.trim_start_matches('?').split('&') {
            if let Some(val) = part.strip_prefix("lang=") {
                if let Some(l) = Lang::from_code(val) {
                    set_lang(l);
                    sync_web_document(l);
                    return;
                }
            }
        }
    }
    // 2. Saved localStorage preference
    if let Ok(Some(storage)) = window.local_storage() {
        if let Ok(Some(saved)) = storage.get_item(WEB_LANG_KEY) {
            if let Some(l) = Lang::from_code(&saved) {
                set_lang(l);
                sync_web_document(l);
                return;
            }
        }
    }
    // 3. Browser navigator.language fallback
    if let Some(nav_lang) = window.navigator().language() {
        if let Some(l) = Lang::from_code(&nav_lang) {
            set_lang(l);
            sync_web_document(l);
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub fn save_web(l: Lang) {
    if let Some(window) = web_sys::window() {
        if let Ok(Some(storage)) = window.local_storage() {
            let _ = storage.set_item(WEB_LANG_KEY, l.code());
        }
        forget_lang_in_address(&window);
    }
    sync_web_document(l);
}

/// `?lang=` counts more than the saved choice, so it must not bring the old language back when the page is loaded again.
#[cfg(target_arch = "wasm32")]
fn forget_lang_in_address(window: &web_sys::Window) {
    let location = window.location();
    let (Ok(path), Ok(search), Ok(hash)) = (location.pathname(), location.search(), location.hash()) else { return };
    let all = || search.trim_start_matches('?').split('&').filter(|o| !o.is_empty());
    let others: Vec<&str> = all().filter(|o| !o.starts_with("lang=")).collect();
    if others.len() == all().count() {
        return;
    }
    let search = if others.is_empty() { String::new() } else { format!("?{}", others.join("&")) };
    if let Ok(history) = window.history() {
        let url = format!("{path}{search}{hash}");
        let _ = history.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&url));
    }
}

#[cfg(target_arch = "wasm32")]
fn sync_web_document(l: Lang) {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else { return };
    if let Some(root) = doc.document_element() {
        let _ = root.set_attribute("lang", l.code());
    }
    doc.set_title(t_in(l, "Star Map Explorer"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn test_tables_complete_unique_and_preserve_placeholders() {
        let mut seen = HashSet::new();
        for table in ALL_TABLES {
            for &(en, row) in *table {
                assert!(!en.is_empty(), "empty English key");
                assert!(seen.insert(en), "duplicate translation key: {en:?}");
                for (i, tr) in row.iter().enumerate() {
                    let lang = Lang::ALL[i + 1];
                    assert!(!tr.is_empty(), "empty {:?} translation for {:?}", lang, en);
                    for ph in ["{0}", "{1}", "{2}", "{3}", "{4}", "{5}"] {
                        assert_eq!(
                            en.contains(ph),
                            tr.contains(ph),
                            "placeholder {ph} mismatch in {:?} for {:?}",
                            lang,
                            en
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn test_keybindings_never_translated() {
        const KEY_TOKENS: &[&str] = &[
            "[0]", "[M]", "[N]", "[X]", "[K]", "[L]", "[G]", "[P]", "[J]", "[C]",
            "[Shift+C]", "[Esc]", "[Tab]", "[V]", "[?]", "[Space]", "[U]", "[H]",
            "[F]", "[S]", "[R]", "[9]", "W A S D", "W  S", "A  D", "E  Q",
            "Shift + C", "F1",
        ];
        for table in ALL_TABLES {
            for &(en, row) in *table {
                for &tok in KEY_TOKENS {
                    if en.contains(tok) {
                        for (i, tr) in row.iter().enumerate() {
                            let lang = Lang::ALL[i + 1];
                            assert!(
                                tr.contains(tok),
                                "keybinding token {:?} missing in {:?} translation of {:?}: got {:?}",
                                tok,
                                lang,
                                en,
                                tr
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn test_lang_code_parsing_and_translation() {
        assert_eq!(Lang::from_code("en-US"), Some(Lang::En));
        assert_eq!(Lang::from_code("zh-CN"), Some(Lang::Zh));
        assert_eq!(Lang::from_code("es_MX"), Some(Lang::Es));
        assert_eq!(Lang::from_code("fr"), Some(Lang::Fr));
        assert_eq!(Lang::from_code("pt-BR"), Some(Lang::Pt));
        assert_eq!(Lang::from_code("ru-RU"), Some(Lang::Ru));
        assert_eq!(Lang::from_code("uk-UA"), Some(Lang::Uk));
        assert_eq!(Lang::from_code("ky-KG"), Some(Lang::Ky));
        assert_eq!(Lang::from_code("unknown"), None);

        assert_eq!(t_in(Lang::En, "Overview [0]"), "Overview [0]");
        assert_eq!(t_in(Lang::Ru, "Overview [0]"), "Обзор [0]");
        assert_eq!(t_in(Lang::Uk, "Overview [0]"), "Огляд [0]");
        assert_eq!(t_in(Lang::Ky, "Overview [0]"), "Жалпы көрүнүш [0]");
        assert_eq!(t_in(Lang::Zh, "Overview [0]"), "总览 [0]");
    }

    #[test]
    fn test_numbers_look_as_usual_in_each_language() {
        assert_eq!(number_in(Lang::En, 1340.4, 0), "1,340");
        assert_eq!(number_in(Lang::Es, 27000.0, 0), "27.000");
        assert_eq!(number_in(Lang::Ru, 1234567.0, 0), "1\u{a0}234\u{a0}567");
        assert_eq!(number_in(Lang::Ky, 9.25, 1), "9,2");
        assert_eq!(number_in(Lang::En, 430.0, 0), "430");
        assert_eq!(number_in(Lang::En, -123456.0, 0), "-123,456");
        assert_eq!(number_in(Lang::En, 0.0, 0), "0");
    }

    #[test]
    fn test_all_cjk_chars_present_in_bundled_font() {
        let is_cjk = |cp: u32| {
            matches!(
                cp,
                0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF
            )
        };
        let covered: HashSet<u32> = CJK_FONTS.iter().flat_map(|f| parse_ttf_cmap(f.1)).collect();
        let mut missing = Vec::new();
        for l in Lang::ALL {
            for ch in l.short_label().chars().chain(l.native_name().chars()) {
                if is_cjk(ch as u32) && !covered.contains(&(ch as u32)) {
                    missing.push(ch);
                }
            }
        }
        for table in ALL_TABLES {
            for &(_, row) in *table {
                for tr in row {
                    for ch in tr.chars() {
                        if is_cjk(ch as u32) && !covered.contains(&(ch as u32)) {
                            missing.push(ch);
                        }
                    }
                }
            }
        }
        missing.sort();
        missing.dedup();
        assert!(
            missing.is_empty(),
            "CJK font is missing {} characters: {:?}",
            missing.len(),
            missing.iter().collect::<String>()
        );
    }

    fn parse_ttf_cmap(data: &[u8]) -> HashSet<u32> {
        let u16_at = |o: usize| u16::from_be_bytes([data[o], data[o + 1]]);
        let u32_at = |o: usize| u32::from_be_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
        let num_tables = u16_at(4) as usize;
        let mut cmap_off = 0usize;
        for i in 0..num_tables {
            let rec = 12 + i * 16;
            if &data[rec..rec + 4] == b"cmap" {
                cmap_off = u32_at(rec + 8) as usize;
                break;
            }
        }
        assert!(cmap_off > 0, "cmap table not found in font");
        let num_sub = u16_at(cmap_off + 2) as usize;
        let mut chars = HashSet::new();
        for i in 0..num_sub {
            let sub_off = u32_at(cmap_off + 4 + i * 8 + 4) as usize;
            let o = cmap_off + sub_off;
            match u16_at(o) {
                4 => {
                    let seg2 = u16_at(o + 6) as usize;
                    let seg = seg2 / 2;
                    for s in 0..seg {
                        let end = u16_at(o + 14 + s * 2);
                        let start = u16_at(o + 16 + seg2 + s * 2);
                        if start != 0xFFFF {
                            for cp in start..=end {
                                chars.insert(cp as u32);
                            }
                        }
                    }
                }
                12 => {
                    let ng = u32_at(o + 12) as usize;
                    for g in 0..ng {
                        let start = u32_at(o + 16 + g * 12);
                        let end = u32_at(o + 16 + g * 12 + 4);
                        for cp in start..=end {
                            chars.insert(cp);
                        }
                    }
                }
                _ => {}
            }
        }
        chars
    }
}
