//! Connects the map with the 2D sky of [`crate::sky`]: what switches between them, and the part of the panel about photos.

use super::state::Gaia3DState;
use crate::gaia3d::{ErrorBarMode, Landmark3DKind, EARTH_VIEW_PC};
use crate::i18n::{t, tf1, tf3};
use crate::panel::{choice, heading, Section, CHANGED, DIM, TEXT};
use crate::sky::draw::{Detail, Tiles};
use crate::sky::layers::{is_merged, number_of, roman_outline, roman_photo, Hidden, Layer, PHOTOS, ROMAN, SURVEYS};
use crate::sky::{direction, read_stack, stack_text, usual_stack, Looks, Sky};
use crate::wcs::{format_angle, format_dec_dms, format_ra_hms, galactic_to_icrs, vec_to_radec_deg};
use egui::collapsing_header::{paint_default_icon, CollapsingState};
use egui::{RichText, Ui};

/// Opens and closes the list of pictures of a telescope.
fn list_arrow(ui: &mut Ui, list: &mut CollapsingState, telescope: &str, has_hidden: bool) {
    let (rect, arrow) = ui.allocate_exact_size(egui::vec2(12.0, ui.spacing().interact_size.y), egui::Sense::click());
    let help = t(if has_hidden { "Single pictures. Some are switched off" } else { "Single pictures" });
    arrow.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::CollapsingHeader, true, list.is_open(), format!("{telescope}: {help}")));
    let icon = arrow.clone().with_new_rect(egui::Rect::from_center_size(rect.center(), egui::vec2(9.0, 9.0)));
    let usual = ui.visuals().widgets.inactive.fg_stroke.color;
    if has_hidden {
        ui.visuals_mut().widgets.inactive.fg_stroke.color = CHANGED;
    }
    paint_default_icon(ui, list.openness(ui.ctx()), &icon);
    ui.visuals_mut().widgets.inactive.fg_stroke.color = usual;
    if arrow.on_hover_text(help).clicked() {
        list.toggle(ui);
    }
}

/// The single pictures of a telescope, each with a checkbox: those in view, and the others too if somebody wants them.
fn list_pictures(ui: &mut Ui, sky: &mut Sky, layer: usize, knows_view: bool, is_on: bool) {
    let id = ui.id().with("all");
    let mut with_others = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let is_in_view = |i: &usize| knows_view && sky.seen.pictures.binary_search(i).is_ok();
    let (mut listed, others): (Vec<usize>, Vec<usize>) = (0..sky.outlines.len()).filter(|i| sky.outlines[*i].layer == layer).partition(is_in_view);
    let in_view = listed.len();
    egui::Frame::NONE.inner_margin(egui::Margin { left: 17, right: 0, top: 0, bottom: 4 }).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            let buttons = [("All", false), ("None", true)].map(|(label, hides)| {
                ui.add_enabled(is_on, egui::Button::new(t(label)).small()).on_hover_text(t("All pictures in this list")).clicked().then_some(hides)
            });
            let button = egui::Button::new(tf1("Out of view: {0}", others.len())).small().selected(with_others);
            if ui.add(button).on_hover_text(t("Also list the pictures that are not in this view")).clicked() {
                with_others = !with_others;
                ui.data_mut(|d| d.insert_temp(id, with_others));
            }
            if with_others {
                listed.extend(others);
            }
            if let Some(hides) = buttons.into_iter().flatten().next() {
                listed.iter().map(|i| &sky.outlines[*i]).for_each(|o| sky.hidden.set(layer, o.id, hides));
            }
        });
        if listed.is_empty() {
            let text = if knows_view || sky.active { "No pictures in this view" } else { "Press [V] for the 2D sky" };
            ui.label(RichText::new(t(text)).size(11.0).color(DIM));
            return;
        }
        let height = ui.spacing().interact_size.y;
        let area = egui::ScrollArea::vertical().max_height(9.0 * height).auto_shrink([false, true]);
        ui.spacing_mut().item_spacing.y = 0.0;
        area.show_rows(ui, height, listed.len(), |ui, rows| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            for k in rows {
                let picture = &sky.outlines[listed[k]];
                let mut is_chosen = sky.is_chosen(picture);
                let text = RichText::new(t(picture.title)).size(11.5).color(if k < in_view { TEXT } else { DIM });
                let about = if picture.title == picture.id { picture.id.to_string() } else { format!("{} ({})", t(picture.title), picture.id) };
                let row = ui.add_enabled(is_on, egui::Checkbox::new(&mut is_chosen, text)).on_hover_text(about);
                if row.changed() {
                    sky.hidden.set(layer, picture.id, !is_chosen);
                }
            }
        });
    });
}

impl Gaia3DState {
    fn looks(&self) -> Looks {
        (self.settings.realistic_photometry, self.settings.use_focus_cutoff)
    }

    /// The 2D sky shows stars as they look, and all of them.
    fn use_sky_looks(&mut self) {
        (self.settings.realistic_photometry, self.settings.use_focus_cutoff) = (true, false);
        self.animation = None;
        self.visit = None;
    }

    fn restore(&mut self, looks: Option<Looks>) {
        if let Some((night, focus)) = looks {
            (self.settings.realistic_photometry, self.settings.use_focus_cutoff) = (night, focus);
        }
    }

    /// Fly from 3D to the 2D sky or back.
    pub fn switch_sky(&mut self, now: f64) {
        if self.sky.is_flying() {
            return;
        }
        if self.sky.active {
            let looks = self.sky.leave(&self.camera, now);
            self.restore(looks);
        } else {
            let looks = self.looks();
            self.use_sky_looks();
            self.sky.enter(&self.camera, looks, now);
        }
    }

    pub fn show_photo(&mut self, photo: usize, now: f64) {
        if self.sky.is_flying() {
            return;
        }
        let looks = self.looks();
        self.use_sky_looks();
        self.sky.show_photo(&self.camera, photo, looks, now);
    }

    /// Back to the 3D map without a flight, for a film or a link that brings its own view.
    pub fn stop_sky(&mut self) {
        self.sky.stop(&mut self.camera);
        self.settings.lens_ev = 0.0;
    }

    /// The game draws the stars with a camera of its own, without photos. [`crate::sky::Sky::resume`] goes on afterwards.
    pub fn pause_sky(&mut self) {
        self.sky.pause(&mut self.camera);
        self.settings.lens_ev = 0.0;
    }

    /// Move the camera if it flies to or from the 2D sky. To be called before anything else moves it in a frame.
    pub fn begin_sky(&mut self, ctx: &egui::Context, now: f64) {
        if self.sky.active && self.animation.is_some() {
            // Somebody has asked for a place in 3D.
            let looks = self.sky.give_up(&self.camera, now);
            if let Some(animation) = &mut self.animation {
                animation.start_time += self.sky.wait(now);
            }
            if looks.is_some_and(|(night, _)| !night) && self.visit.is_none() {
                self.restore(looks);
            }
        }
        if self.sky.step(&mut self.camera, now) {
            let cap = self.settings.fps_cap() as f64;
            let wait = if cap > 0.0 { self.frame_gate_wait(now) } else { 0.0 };
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
        }
        self.settings.lens_ev = self.sky.stops(&self.camera);
        self.controls.is_flat = self.sky.active;
        self.pictures.begin(now);
        if !self.offline_mode {
            self.pictures.ask_for(ROMAN, "roman.json");
            // Its list is long.
            if let Some(eso) = number_of("eso").filter(|eso| self.sky.is_shown() && self.sky.opacity(*eso) > 0.0) {
                self.pictures.ask_for(eso, "eso.json");
            }
        }
        let images = self.pictures.new_roman();
        self.sky.photos.extend(images.iter().map(|(wcs, _, name, distance)| roman_photo(wcs, name, *distance)));
        self.sky.outlines.extend(images.iter().map(|(wcs, id, name, _)| roman_outline(wcs, id, name)));
    }

    /// To be called when the map was drawn, but before the light spills over it.
    pub fn end_sky(&mut self) {
        self.settings.lens_ev = self.sky.stops(&self.camera);
        self.pictures.end(!self.offline_mode);
        self.gpu.interface.pictures = self.pictures.textures();
    }

    /// Where the 2D sky looks.
    pub fn sky_text(&self) -> String {
        let (ra, dec) = vec_to_radec_deg(galactic_to_icrs(direction(&self.camera)));
        tf3("2D SKY  •  {0}  {1}  •  Field {2}", format_ra_hms(ra), format_dec_dms(dec), format_angle(self.camera.fov_deg))
    }

    /// Whether zooming in would show more of the photos in the middle, once they are there.
    pub fn photo_text(&self) -> Option<String> {
        if !self.sky.active || self.sky.is_moving() {
            return None;
        }
        if let Some(problem) = &self.pictures.problem {
            return Some(tf1("Some photos did not load: {0}", problem));
        }
        match self.sky.seen.middle {
            _ if self.pictures.is_waiting() => None,
            Detail::Nothing => None,
            Detail::More => Some(t("Photos: zoom in for more detail").to_string()),
            Detail::Full => Some(t("Photos: full resolution").to_string()),
        }
    }

    /// How far from the Sun the middle of the 3D map will be on the way back, unless that is at home.
    pub fn sky_distance_text(&self) -> Option<String> {
        let distance = self.sky.way_back(self.sky.goal(&self.camera)).target.norm();
        (self.sky.active && distance > 1.0).then(|| tf1("In 3D: {0} from the Sun", self.settings.format_dist(distance)))
    }

    /// What a link has about the 2D sky. Its angles need more digits than those of the 3D map, and come first, because
    /// older versions of the page take the last ones.
    pub fn sky_link(&self) -> String {
        if !self.sky.active {
            return String::new();
        }
        let c = self.sky.goal(&self.camera);
        let layers = stack_text(&self.sky.stack);
        let layers = if layers.is_empty() { layers } else { format!("layers={layers} ") };
        let survey = self.sky.survey.map_or(String::new(), |i| format!("survey={} ", SURVEYS[i].id));
        let align = if self.sky.is_aligned { "" } else { "align=0 " };
        let hide = if self.sky.hidden.is_empty() { String::new() } else { format!("hide={} ", self.sky.hidden.text(&self.sky.outlines)) };
        format!("sky={:.8},{:.8},{:.6},{:.3} {layers}{survey}{align}{hide}", c.yaw, c.pitch, c.fov_deg, c.distance.max(EARTH_VIEW_PC))
    }

    /// Show the 2D sky if a link asks for it.
    pub fn open_sky(&mut self, link: &str) -> bool {
        let value = |name: &str| link.split_whitespace().find_map(|part| part.strip_prefix(name)?.strip_prefix('='));
        let numbers: Option<Vec<f64>> = value("sky").and_then(|v| v.split(',').map(|n| n.parse().ok().filter(|n: &f64| n.is_finite())).collect());
        let Some(&[yaw, pitch, field, distance]) = numbers.as_deref() else {
            self.settings.lens_ev = 0.0;
            return false;
        };
        self.use_sky_looks();
        (self.camera.yaw, self.camera.pitch, self.camera.fov_deg) = (yaw, pitch, field);
        self.camera.distance = distance.clamp(EARTH_VIEW_PC, 1e7);
        self.sky.open(&mut self.camera);
        self.sky.stack = read_stack(value("layers"));
        self.sky.hidden = Hidden::read(value("hide").unwrap_or_default(), &self.sky.outlines);
        self.sky.is_aligned = value("align") != Some("0");
        self.sky.survey = value("survey").and_then(|v| SURVEYS.iter().position(|s| s.id == v));
        true
    }

    /// Which photos to show, and what to show behind them.
    pub fn photos_section(&mut self, ui: &mut Ui) {
        let sky = &mut self.sky;
        let state = sky.survey.map_or(String::new(), |i| SURVEYS[i].name.to_string());
        let is_changed = sky.survey.is_some() || !sky.is_aligned || !sky.hidden.is_empty() || sky.stack != usual_stack();
        let resets = Section::new("Photos of Telescopes").settings(state, is_changed).show(ui, |ui| {
            heading(ui, "IN THE 2D SKY");
            ui.horizontal(|ui| {
                for (label, is_on) in [("All", true), ("None", false)] {
                    if ui.small_button(t(label)).clicked() {
                        sky.stack.iter_mut().for_each(|s| s.is_on = is_on);
                    }
                }
            });
            let knows_view = sky.active && !sky.is_moving();
            // The topmost first, as they lie on each other.
            let has_roman = self.pictures.has_roman();
            let listed: Vec<usize> = (0..sky.stack.len()).rev().filter(|i| has_roman || sky.stack[*i].layer != ROMAN).collect();
            let mut raised = None;
            for (row, &i) in listed.iter().enumerate() {
                let layer = sky.stack[i].layer;
                let id = egui::Id::new(("pictures of", layer));
                let mut list = CollapsingState::load_with_default_open(ui.ctx(), id, false);
                let shown = &mut sky.stack[i];
                let about = ("Roman", "Pictures of the Nancy Grace Roman Space Telescope, in infrared light");
                let (name, help) = PHOTOS.get(shown.layer).map_or(about, |l| (l.name, l.help));
                let is_empty = knows_view && !sky.seen.in_view.contains(&shown.layer);
                let help = if is_empty { format!("{}\n{}", t(help), t("No pictures in this view")) } else { t(help).to_string() };
                ui.horizontal(|ui| {
                    if is_empty {
                        ui.set_opacity(0.4);
                    }
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if is_merged(layer) {
                        ui.add_space(12.0 + ui.spacing().item_spacing.x);
                    } else {
                        list_arrow(ui, &mut list, name, sky.hidden.any_of(layer));
                    }
                    let size = egui::vec2(88.0, ui.spacing().interact_size.y);
                    ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.set_min_size(size);
                        ui.checkbox(&mut shown.is_on, choice(name)).on_hover_text(help);
                    });
                    ui.spacing_mut().slider_width = (ui.available_width() - 40.0).clamp(40.0, 160.0);
                    let slider = egui::Slider::new(&mut shown.opacity, 0.0..=1.0).show_value(false);
                    ui.add_enabled(shown.is_on, slider).on_hover_text(t("How much these photos cover what is below them"));
                    if row > 0 && ui.small_button("▲").on_hover_text(t("Show these photos over all others")).clicked() {
                        raised = Some(shown.layer);
                    }
                });
                let is_on = shown.is_on;
                list.show_body_unindented(ui, |ui| {
                    ui.push_id(layer, |ui| list_pictures(ui, sky, layer, knows_view, is_on));
                });
            }
            if let Some(layer) = raised {
                sky.bring_to_front(layer);
            }
            ui.checkbox(&mut sky.is_aligned, t("Line up with Gaia"))
                .on_hover_text(t("Many photos of ESO were published a few arcseconds off. This moves them to where Gaia sees their stars, if they show enough of them"));
            heading(ui, "BEHIND THEM");
            ui.horizontal_wrapped(|ui| {
                let ours = ui.selectable_label(sky.survey.is_none(), choice(t("Gaia stars")));
                if ours.on_hover_text(t("The same stars and haze as in 3D")).clicked() {
                    sky.survey = None;
                }
                for (i, survey) in SURVEYS.iter().enumerate() {
                    if ui.selectable_label(sky.survey == Some(i), choice(survey.name)).on_hover_text(t(survey.help)).clicked() {
                        sky.survey = Some(i);
                    }
                }
            });
            if !sky.active {
                ui.label(RichText::new(t("Press [V] for the 2D sky")).size(11.0).color(DIM));
            }
        });
        if resets {
            (sky.survey, sky.stack, sky.is_aligned, sky.hidden) = (None, usual_stack(), true, Hidden::default());
        }
    }

    /// Whether anything on the screen comes from the star files.
    pub fn shows_stars(&self) -> bool {
        let hides = self.sky.active && !self.sky.is_moving() && self.sky.seen.hides_stars;
        // Some marks of stars are drawn over a survey.
        !hides || !self.settings.realistic_photometry || self.settings.error_bar_mode == ErrorBarMode::AllVisible || self.selected_star.is_some()
    }

    /// Whether clusters or constellations are marked.
    pub fn shows_places(&self) -> bool {
        let s = &self.settings;
        let is_chosen = self.selected_landmark.is_some_and(|i| self.landmarks[i].kind != Landmark3DKind::SolarSystem);
        s.show_landmarks || s.show_constellations || self.visit.is_some() || is_chosen
    }

    /// Whose photos are in view, or can be.
    pub fn photo_credits(&self, ui: &mut Ui, all: bool) {
        if !self.sky.active && !all {
            return;
        }
        let small = |text: &str| RichText::new(text).size(9.5);
        let is_shown = |layer: usize| all || self.sky.opacity(layer) > 0.0 && self.sky.seen.pictures.iter().map(|i| &self.sky.outlines[*i]).any(|o| o.layer == layer && self.sky.is_chosen(o));
        // Those in our own storage say it for each picture.
        let photos = PHOTOS.iter().enumerate().filter(|(i, _)| is_shown(*i) && (all || !self.pictures.is_packed(*i))).map(|(_, l)| l);
        let surveys = SURVEYS.iter().enumerate().filter(|(i, _)| all || self.sky.survey == Some(*i)).map(|(_, l)| l);
        let layers: Vec<&Layer> = photos.chain(surveys).collect();
        let own = self.pictures.credits(&if all { self.pictures.all_of_roman() } else { self.sky.seen.credits.clone() });
        if layers.is_empty() && own.is_empty() {
            return;
        }
        ui.label(small(t("Photos:")).color(DIM));
        for layer in &layers {
            ui.hyperlink_to(small(&format!("{}: {}", layer.name, layer.credit)), layer.credit_url);
        }
        // Wide views have dozens. The widest pictures come first.
        const MOST: usize = 10;
        for (credit, url) in own.iter().take(MOST) {
            ui.hyperlink_to(small(credit), url);
        }
        if own.len() > MOST {
            ui.hyperlink_to(small(&format!("ESO: +{}", own.len() - MOST)), "https://www.eso.org/public/images/");
        }
        if layers.iter().any(|l| !l.is_ours()) {
            ui.hyperlink_to(small("HiPS: CDS, Strasbourg"), "https://aladin.cds.unistra.fr/hips/");
            ui.hyperlink_to(small("(ODbL)"), "https://opendatacommons.org/licenses/odbl/1-0/");
        }
    }
}
