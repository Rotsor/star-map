//! The panel's search for stars and other places by name. [`crate::star_names`] and [`crate::places`] know the names.

use crate::gaia3d::{Camera3DAnimation, Gaia3DState, Landmark3DKind, Star3D, DISTANCE_GUESSED};
use crate::panel::row_from_right;
use crate::i18n::{lang, t, tf1, Lang};
use crate::places;
use crate::star_names::{self, Match};
use egui::{Color32, Key, RichText};

const MOST_STARS: usize = 8;
const MOST_PLACES: usize = 5;
const ACCENT: Color32 = Color32::from_rgb(255, 212, 112);
const DIM: Color32 = Color32::from_rgb(155, 175, 200);

enum Found {
    Star(Box<Match>),
    /// The index of a landmark.
    Place(usize),
}

/// What was typed, and what it has found.
#[derive(Default)]
pub struct Search {
    typed: String,
    found: Vec<Found>,
    /// What `found` is for: the text, whether without dust, how many files with names there were,
    /// and the language.
    is_for: Option<(String, bool, (usize, usize), Lang)>,
    /// The result that Enter goes to.
    chosen: usize,
    wants_focus: bool,
    /// Whether the search was ever used. The web version then loads the names of less known stars.
    pub is_used: bool,
}

impl Search {
    /// Let the user type.
    pub fn open(&mut self) {
        self.wants_focus = true;
    }

    pub fn is_opening(&self) -> bool {
        self.wants_focus
    }

    fn update(&mut self, landmarks: &[crate::gaia3d::Landmark3D], without_dust: bool) {
        let files = (star_names::num_loaded(), star_names::places_changed());
        let key = (self.typed.trim().to_string(), without_dust, files, lang());
        if self.is_for.as_ref() == Some(&key) {
            return;
        }
        if self.is_for.as_ref().is_none_or(|k| k.0 != key.0) {
            self.chosen = 0;
        }
        let stars = star_names::search(&key.0, MOST_STARS, without_dust);
        let stars = stars.into_iter().map(|m| (m.is_whole, Found::Star(Box::new(m))));
        let places = places::search(&key.0, landmarks, MOST_PLACES);
        let mut found: Vec<(bool, Found)> = places.into_iter().map(|(i, is_whole)| (is_whole, Found::Place(i))).collect();
        found.extend(stars);
        // What was typed as a whole comes first, and places before stars, because there are fewer.
        found.sort_by_key(|(is_whole, _)| !is_whole);
        self.found = found.into_iter().map(|f| f.1).collect();
        self.is_for = Some(key);
    }
}

/// Whether the camera is in the Solar System, so that turning it is enough to see any star.
fn is_at_home(state: &Gaia3DState) -> bool {
    #[cfg(target_arch = "wasm32")]
    if state.sky.active {
        return true;
    }
    state.camera.target.norm() < 1.0 && state.camera.distance < 1.0
}

/// Pin a star and show it: from Earth, by looking there, and else by flying there.
pub fn show_star(state: &mut Gaia3DState, star: Star3D, flies: bool, now: f64) {
    state.selected_star = Some(star);
    state.selected_landmark = None;
    let place = star.pos();
    #[cfg(target_arch = "wasm32")]
    if state.sky.active && !flies {
        state.sky.look_at(&state.camera, place, Some(star.dist_pc as f64), None, now);
        return;
    }
    if !flies && is_at_home(state) {
        state.look_from(state.camera.eye(), place.sub(state.camera.eye()).normalize(), now);
        return;
    }
    // Like landmarks: from the side of the Sun, a bit from above.
    let distance = (star.dist_pc as f64 * 0.35).clamp(12.0, 90.0);
    let yaw = place.y.atan2(place.x) - 0.55;
    state.animation = Some(Camera3DAnimation::with_context(&state.camera, place, distance, yaw, 0.38, now));
}

/// The field to type in, and what it has found.
pub fn show(ui: &mut egui::Ui, state: &mut Gaia3DState, now: f64) {
    // Taken out, so that results can change the rest of the state.
    let mut search = std::mem::take(&mut state.search);
    contents(ui, state, &mut search, now);
    state.search = search;
}

fn contents(ui: &mut egui::Ui, state: &mut Gaia3DState, search: &mut Search, now: f64) {
    let mut goes = false;
    row_from_right(ui, |ui| {
        if !search.typed.is_empty() && ui.small_button("✖").clicked() {
            search.typed.clear();
        }
        let hint = t("Find a star or a place: δ Cephei, M13, Orion... [/]");
        let edit = egui::TextEdit::singleline(&mut search.typed).hint_text(hint).desired_width(f32::INFINITY).margin(egui::vec2(6.0, 5.0));
        // Before the field takes them, because they would move its cursor.
        let id = ui.make_persistent_id("star_search");
        if ui.memory(|m| m.has_focus(id)) {
            let press = |key| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
            let last = search.found.len().saturating_sub(1);
            if press(Key::ArrowDown) {
                search.chosen = (search.chosen + 1).min(last);
            }
            if press(Key::ArrowUp) {
                search.chosen = search.chosen.saturating_sub(1);
            }
        }
        let field = ui.add(edit.id(id));
        if std::mem::take(&mut search.wants_focus) {
            field.request_focus();
        }
        search.is_used |= field.has_focus();
        goes = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    });
    search.update(&state.landmarks, state.dr4.is_without_dust());
    if search.typed.trim().is_empty() {
        return;
    }
    ui.add_space(3.0);

    let mut clicked = None;
    let at_home = is_at_home(state);
    let small = |text: String| RichText::new(text).size(9.5).color(DIM);
    for (i, found) in search.found.iter().enumerate() {
        let color = if i == search.chosen { ACCENT } else { Color32::from_rgb(225, 232, 245) };
        let (name, facts, looks) = match found {
            Found::Star(found) => (found.known.name.clone(), facts_of(found, state), at_home),
            Found::Place(i) => {
                let place = &state.landmarks[*i];
                let name = format!("{} {}", place.kind.glyph(), t(place.name));
                let mut facts: Vec<String> = places::facts()[*i].others.iter().take(2).map(|o| o.to_string()).collect();
                match place.kind {
                    Landmark3DKind::Constellation => facts.push(t("Constellation").to_string()),
                    // Farther than anything else, so that a shorter number says enough.
                    Landmark3DKind::Galaxy => facts.push(far(place.dist_pc, state.settings.use_light_years)),
                    _ => facts.push(state.settings.format_dist(place.dist_pc)),
                }
                (name, facts, place.kind.is_in_sky())
            }
        };
        row_from_right(ui, |ui| {
            if at_home && matches!(found, Found::Star(_)) && ui.small_button("▶").on_hover_text(t("Fly there")).clicked() {
                clicked = Some((i, true));
            }
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                let name = RichText::new(name).size(12.0).color(color);
                let help = if looks { t("Look there") } else { t("Fly there") };
                if ui.add(egui::Button::new(name).frame(false).truncate()).on_hover_text(help).clicked() {
                    clicked = Some((i, false));
                }
                ui.add(egui::Label::new(small(facts.join(" • "))).truncate().selectable(false));
            });
        });
    }
    let none = search.found.is_empty();
    if let Some(problem) = star_names::problem() {
        ui.label(small(tf1("The names of stars did not load: {0}", problem)));
    } else if star_names::num_loaded() < star_names::FILES.len() {
        ui.label(small(t("Loading the names of stars...").to_string()));
    } else if none {
        ui.label(small(t("Nothing found. Only stars with a name or a number in a catalog can be found").to_string()));
    }
    if goes {
        clicked = Some((search.chosen, false));
    }
    if let Some((i, flies)) = clicked {
        search.chosen = i;
        match search.found.get(i) {
            Some(Found::Star(found)) => show_star(state, found.star, flies, now),
            Some(Found::Place(landmark)) => {
                state.selected_star = None;
                state.fly_to_landmark(*landmark, now);
            }
            None => {}
        }
    }
}

fn facts_of(found: &Match, state: &Gaia3DState) -> Vec<String> {
    let star = &found.star;
    let mut facts: Vec<String> = found.found_as.iter().chain(&found.known.others).cloned().collect();
    facts.push(state.settings.format_dist(star.dist_pc as f64));
    if star.plx_err_mas == DISTANCE_GUESSED {
        facts.push(t(" (rough guess!)").trim().to_string());
    }
    facts.push(format!("G {:.1}", star.g_mag));
    facts
}

/// The distance of a galaxy, in thousands or millions of the unit.
fn far(pc: f64, in_light_years: bool) -> String {
    let (distance, unit) = if in_light_years { (pc * crate::gaia3d::PC_TO_LY, t("ly")) } else { (pc, t("pc")) };
    let (distance, letter) = if distance < 1e6 { (distance / 1e3, "k") } else { (distance / 1e6, "M") };
    let digits = if distance < 10.0 { 1 } else { 0 };
    format!("{distance:.digits$} {letter}{unit}")
}
