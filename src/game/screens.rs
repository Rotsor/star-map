//! The screens that are not the cockpit or the chart: the title, the station, messages, and the end.

use super::economy::{self, Good, Upgrade};
use super::galaxy::Galaxy;
use super::player::Player;
use super::story::{self, Ending, Stage};
use super::{facts, missions, Command, Note, Tone};
use crate::gaia3d::PC_TO_LY;
use crate::i18n::number;
use egui::{pos2, vec2, Align, Align2, Color32, FontId, Key, Layout, Rect, Response, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2};

pub const GREEN: Color32 = Color32::from_rgb(125, 255, 170);
/// For what is chosen, and for money.
pub const AMBER: Color32 = Color32::from_rgb(255, 200, 90);
pub const RED: Color32 = Color32::from_rgb(255, 95, 80);
/// Only for what was really measured.
pub const CYAN: Color32 = Color32::from_rgb(110, 215, 255);
pub const TEXT: Color32 = Color32::from_rgb(205, 232, 214);
pub const DIM: Color32 = Color32::from_rgb(120, 158, 136);
/// Names of fonts and sizes are the same everywhere in the game.
pub const SMALL: f32 = 11.0;
pub const NORMAL: f32 = 13.0;
pub const LARGE: f32 = 18.0;
pub const HUGE: f32 = 34.0;
/// Windows that are narrower get one column and buttons for fingers.
const NARROW: f32 = 760.0;
/// So long a message ignores keys and clicks. They can be meant for what was there before.
const PATIENCE_S: f64 = 0.35;

/// What the screens remember, but not the saved game.
#[derive(Default)]
pub struct Screens {
    pub tab: Tab,
    good: usize,
    /// "New game" was clicked although there is a saved one.
    asks_new: bool,
    /// The mission that the player may want to drop, by its number.
    asks_drop: Option<u64>,
    asks_end: Option<Ending>,
    /// Title of the message on the screen, and since when.
    noted: Option<(String, f64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Market,
    Ship,
    Jobs,
    /// Facts about the star, and all that were found before.
    Star,
    Search,
}

const TABS: [(Tab, &str); 5] =
    [(Tab::Market, "MARKET"), (Tab::Ship, "SHIP"), (Tab::Jobs, "JOBS"), (Tab::Star, "STAR"), (Tab::Search, "SEARCH")];

pub fn is_narrow(width: f32) -> bool {
    width < NARROW
}

pub fn faint(color: Color32, share: f32) -> Color32 {
    color.gamma_multiply(share)
}

fn border() -> Stroke {
    Stroke::new(1.0_f32, faint(GREEN, 0.4))
}

pub fn background() -> Color32 {
    Color32::from_rgba_unmultiplied(6, 10, 14, 246)
}

pub fn write(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).monospace().size(size).color(color)
}

/// Look of all screens. Called each frame before anything of the game is drawn.
pub fn style(ui: &mut Ui) {
    let style = ui.style_mut();
    for (kind, size) in [
        (egui::TextStyle::Small, SMALL), (egui::TextStyle::Body, NORMAL), (egui::TextStyle::Monospace, NORMAL),
        (egui::TextStyle::Button, NORMAL), (egui::TextStyle::Heading, LARGE),
    ] {
        style.text_styles.insert(kind, FontId::monospace(size));
    }
    style.spacing.item_spacing = vec2(8.0, 6.0);
    style.spacing.scroll = egui::style::ScrollStyle::thin();
    style.interaction.selectable_labels = false;
    let v = &mut style.visuals;
    v.override_text_color = None;
    v.hyperlink_color = CYAN;
    v.extreme_bg_color = Color32::from_rgb(3, 6, 8);
    v.selection.bg_fill = faint(AMBER, 0.35);
    v.selection.stroke = Stroke::new(1.0_f32, AMBER);
    v.text_cursor.stroke = Stroke::new(2.0_f32, AMBER);
    for (w, share) in [
        (&mut v.widgets.noninteractive, 0.25), (&mut v.widgets.inactive, 0.4), (&mut v.widgets.hovered, 0.8),
        (&mut v.widgets.active, 1.0), (&mut v.widgets.open, 0.8),
    ] {
        w.corner_radius = egui::CornerRadius::ZERO;
        w.bg_stroke = Stroke::new(1.0_f32, faint(GREEN, share));
        w.fg_stroke = Stroke::new(1.0_f32, TEXT);
        w.bg_fill = faint(GREEN, 0.2 * share);
        w.weak_bg_fill = faint(GREEN, 0.1 * share);
    }
}

/// Text in one line that never gets wider than this: smaller first, and then cut.
pub fn line(p: &egui::Painter, at: egui::Pos2, align: Align2, text: &str, size: f32, color: Color32, width: f32) -> Rect {
    let layout = |text: String, size: f32| p.layout_no_wrap(text, FontId::monospace(size), color);
    let mut galley = layout(text.to_string(), size);
    if galley.size().x > width {
        let smaller = (size * width / galley.size().x).max((size * 0.75).max(9.0)).min(size);
        galley = layout(text.to_string(), smaller);
        if galley.size().x > width {
            let count = text.chars().count();
            let fits = (count as f32 * width / galley.size().x) as usize;
            let short: String = text.chars().take(fits.saturating_sub(1)).collect();
            galley = layout(format!("{}…", short.trim_end()), smaller);
        }
    }
    let rect = align.anchor_size(at, galley.size());
    p.galley(rect.min, galley, color);
    rect
}

/// A button in a given place.
pub fn button_in(ui: &mut Ui, rect: Rect, text: &str, color: Color32, enabled: bool) -> Response {
    // Its label can appear twice, but not its place.
    let id = ui.id().with(("button", rect.min.x as i32, rect.min.y as i32));
    let response = ui.interact(rect, id, if enabled { Sense::click() } else { Sense::hover() });
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, text));
    let (fill, edge, ink) = if !enabled {
        (0.04, faint(DIM, 0.35), faint(DIM, 0.7))
    } else if response.is_pointer_button_down_on() {
        (0.5, color, color)
    } else if response.hovered() || response.has_focus() {
        (0.3, color, color)
    } else {
        (0.13, faint(color, 0.6), color)
    };
    let rect = rect.shrink(0.5);
    ui.painter().rect(rect, 0.0, faint(color, fill), Stroke::new(1.0_f32, edge), StrokeKind::Middle);
    let size = if rect.height() >= 48.0 { 15.0 } else { NORMAL };
    line(ui.painter(), rect.center(), Align2::CENTER_CENTER, text, size, ink, rect.width() - 4.0);
    response
}

/// A button where the layout goes on.
pub fn button(ui: &mut Ui, size: Vec2, text: &str, color: Color32, enabled: bool) -> Response {
    let (_, rect) = ui.allocate_space(size);
    button_in(ui, rect, text, color, enabled)
}

/// An empty panel with a border, which keeps clicks from what is behind.
pub fn panel_in<R>(ui: &mut Ui, rect: Rect, margin: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.interact(rect, ui.id().with(("panel", rect.min.x as i32, rect.min.y as i32)), Sense::click_and_drag());
    ui.painter().rect(rect, 0.0, background(), border(), StrokeKind::Inside);
    let inner = rect.shrink(margin);
    let clip = ui.clip_rect().intersect(rect);
    let mut child = ui.new_child(UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::LEFT)));
    child.set_clip_rect(clip);
    add(&mut child)
}

fn head(ui: &mut Ui, text: &str) {
    ui.add_space(4.0);
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), 16.0));
    let done = line(ui.painter(), rect.left_center(), Align2::LEFT_CENTER, text, SMALL, DIM, rect.width());
    let y = rect.center().y;
    ui.painter().hline(done.right() + 10.0..=rect.right(), y, Stroke::new(1.0_f32, faint(GREEN, 0.18)));
    ui.add_space(2.0);
}

/// How full something is.
fn bar(p: &egui::Painter, rect: Rect, share: f32, color: Color32) {
    p.rect_filled(rect, 0.0, faint(color, 0.16));
    p.rect_filled(Rect::from_min_size(rect.min, vec2(rect.width() * share.clamp(0.0, 1.0), rect.height())), 0.0, color);
}

pub fn credits(value: i64) -> String {
    format!("{} cr", number(value as f64, 0))
}

pub fn far(pc: f64) -> String {
    let ly = pc * PC_TO_LY;
    format!("{} ly ({} pc)", number(ly, if ly < 100.0 { 1 } else { 0 }), number(pc, if pc < 100.0 { 1 } else { 0 }))
}

/// One measured number, what it is, and what it means. The numbers of a real star are all cyan.
fn datum(ui: &mut Ui, name: &str, value: &str, means: &str) {
    let wide = ui.available_width() > 560.0;
    let name = write(name, NORMAL, DIM);
    let value = write(value, NORMAL, CYAN);
    let means = |ui: &mut Ui| ui.add(egui::Label::new(write(means, SMALL, TEXT)).wrap());
    if wide {
        ui.horizontal_top(|ui| {
            ui.allocate_ui(vec2(120.0, 18.0), |ui| { ui.set_min_width(120.0); ui.label(name) });
            ui.allocate_ui(vec2(190.0, 18.0), |ui| { ui.set_min_width(190.0); ui.label(value) });
            means(ui);
        });
    } else {
        ui.horizontal_wrapped(|ui| { ui.label(name); ui.label(value) });
        means(ui);
        ui.add_space(4.0);
    }
}

/// A distance in light-years, with as many digits as are known.
pub fn uncertain(pc: f64, error_pc: f64) -> String {
    let error = error_pc * PC_TO_LY;
    let digits = if error < 0.01 { 3 } else if error < 0.1 { 2 } else if error < 10.0 { 1 } else { 0 };
    format!("{} ± {} ly", number(pc * PC_TO_LY, digits), number(error, digits))
}

/// A number with few digits, whatever its size.
pub fn rough(value: f64) -> String {
    number(value, if value < 0.1 { 3 } else if value < 1.0 { 2 } else if value < 20.0 { 1 } else { 0 })
}

fn go_or_enter(ui: &Ui) -> bool {
    ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space))
}

/// A card in the middle, on top of everything. `add` gets the most height that text can have, if the rest needs some.
/// Returns whether somebody clicked beside it, too.
fn card<R>(ui: &mut Ui, name: &str, width: f32, color: Color32, add: impl FnOnce(&mut Ui, f32) -> R) -> (R, bool) {
    let (ctx, screen) = (ui.ctx().clone(), ui.ctx().screen_rect());
    let id = egui::Id::new(("game card", name));
    let area = egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(screen.min).constrain(false).fade_in(false);
    let shown = area.show(&ctx, |ui| {
        style(ui);
        ui.set_clip_rect(screen);
        let behind = ui.allocate_rect(screen, Sense::click());
        ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(140));
        // Its height is only known afterwards, so the first frame shows nothing.
        let height: Option<f32> = ctx.data(|d| d.get_temp(id));
        let size = vec2(width.min(screen.width() - 20.0), height.unwrap_or(300.0));
        let rect = Rect::from_center_size(screen.center(), size);
        if height.is_none() {
            ui.set_opacity(0.0);
        }
        ui.painter().rect(rect, 0.0, background(), border(), StrokeKind::Inside);
        ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(rect.width(), 3.0)), 0.0, color);
        let margin = if is_narrow(screen.width()) { 16.0 } else { 24.0 };
        let inner = Rect::from_min_size(rect.min + Vec2::splat(margin), vec2(size.x - 2.0 * margin, 4000.0));
        let mut child = ui.new_child(UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::LEFT)));
        let result = add(&mut child, screen.height() - 2.0 * margin - 180.0);
        ctx.data_mut(|d| d.insert_temp(id, child.min_rect().height() + 2.0 * margin));
        (result, behind.clicked())
    });
    shown.inner
}

/// What a new pilot reads first.
pub fn prologue() -> Vec<Note> {
    vec![
        Note::new(Tone::Story, "The year 2200", &[
            "People hop between the stars now, a few parsecs at a time, but light still has to go the long way, and radio with it. Whatever \
             you see of a star is years out of date by the time it reaches you.",
            "The survey ship Cassandra went missing long ago, yet she still broadcasts the date, over and over, to anyone who cares to listen. \
             Nobody has ever gone to look for her. You have a small ship, and an old receiver on board.",
        ]),
        Note::new(Tone::Story, "How to find her", &[
            "Radio covers one light-year in a year, no more and no less. Pick up a date that is thirty years old, and the ship that sent it \
             must be thirty light-years from where you are sitting.",
            "A single date puts her somewhere on a sphere around that star, which is an awful lot of sky. Add the spheres from two more stars, \
             and there is hardly anywhere left for her to be. So trade to keep the tank full, listen wherever you go, and watch the spheres \
             close in on the chart.",
        ]),
    ]
}

const KEYS: [(&str, &str); 14] = [
    ("Mouse", "steer (arrow keys also steer)"),
    ("A D, Q E", "roll, yaw"),
    ("W S", "throttle up / down"),
    ("Shift", "boost"),
    ("Click, Space", "fire laser"),
    ("T", "cycle target"),
    ("M", "launch missile"),
    ("C", "engage docking computer"),
    ("J", "open star chart"),
    ("Hold F", "approach local star"),
    ("", "A fuel scoop refuels you there."),
    ("", "Release before hull overheats."),
    ("V", "toggle mouse steering"),
    ("Esc", "pause and controls"),
];
const BUTTONS: [(&str, &str); 6] = [
    ("Stick", "steer"),
    ("+ -", "throttle"),
    ("FIRE, BOOST", "hold to engage"),
    ("Hold STAR", "approach local star (a fuel scoop refuels you there)"),
    ("DOCK", "engage docking computer"),
    ("CHART", "open star chart"),
];

fn show_controls(ui: &mut Ui, is_touch: bool) {
    ui.with_layout(Layout::top_down(Align::LEFT), |ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.label(write("CONTROLS", SMALL, AMBER));
        let all: &[(&str, &str)] = if is_touch { &BUTTONS } else { &KEYS };
        for (key, what) in all {
            ui.horizontal_top(|ui| {
                let (_, place) = ui.allocate_space(vec2(92.0, 13.0));
                line(ui.painter(), place.left_center(), Align2::LEFT_CENTER, key, SMALL, AMBER, 92.0);
                ui.add(egui::Label::new(write(*what, SMALL, TEXT)).wrap());
            });
        }
    });
}

impl Screens {
    pub fn title(&mut self, ui: &mut Ui, saved: Option<&Player>, now: f64) -> Option<Command> {
        let window = ui.max_rect();
        let narrow = is_narrow(window.width());
        let mut command = None;
        let p = ui.painter().clone();
        let width = (window.width() - 32.0).min(760.0);
        let left = window.center().x - width / 2.0;
        // What is below the name needs about this much.
        let below = if narrow { 640.0 } else { 440.0 };
        let big = (width / 5.6).min(108.0).min((window.height() - below) * 0.5).max(HUGE);
        let top = window.top() + ((window.height() - below - big * 1.5) / 2.0).max(8.0);
        // As if the light were already leaving the letters.
        let font = FontId::monospace(big);
        for (i, alpha) in [0.05, 0.08, 0.13].into_iter().enumerate() {
            let push = (3 - i) as f32 * big * 0.055;
            p.text(pos2(left + push, top), Align2::LEFT_TOP, "OLD LIGHT", font.clone(), faint(GREEN, alpha));
        }
        p.text(pos2(left, top), Align2::LEFT_TOP, "OLD LIGHT", font, GREEN);
        let rest = Rect::from_min_max(pos2(left, top + big * 1.2), pos2(left + width, window.bottom() - 6.0));
        let mut child = ui.new_child(UiBuilder::new().max_rect(rest).layout(Layout::top_down(Align::LEFT)));
        ScrollArea::vertical().id_salt("title").auto_shrink(false).show(&mut child, |ui| {
            ui.label(write("Everything you see in the sky is old news. Somewhere among it all, a ship that was lost long ago is still giving out the date.", 14.0, TEXT));
            ui.add_space(10.0);
            let size = |n: f32| vec2(if narrow { width } else { (width - 8.0 * (n - 1.0)) / n }, 44.0);
            let keys = |ui: &mut Ui, all: &[(&str, Color32, Option<Command>)]| {
                let mut clicked = None;
                let mut add = |ui: &mut Ui| {
                    for (i, (text, color, _)) in all.iter().enumerate() {
                        if button(ui, size(all.len() as f32), text, *color, true).clicked() {
                            clicked = Some(i);
                        }
                    }
                };
                if narrow { add(ui) } else { ui.horizontal(add); }
                clicked
            };
            if let Some(saved) = saved.filter(|_| !self.asks_new) {
                let text = format!(
                    "Saved: {} • {} jumps • {} systems visited", credits(saved.cash), saved.jumps, saved.visited.len(),
                );
                match keys(ui, &[("CONTINUE", AMBER, None), ("NEW GAME", GREEN, None), ("EXIT", DIM, None)]) {
                    Some(0) => command = Some(Command::Continue),
                    Some(1) => self.asks_new = true,
                    Some(_) => command = Some(Command::Leave),
                    None if go_or_enter(ui) => command = Some(Command::Continue),
                    None => {}
                }
                ui.label(write(text, SMALL, DIM));
            } else if saved.is_some() {
                ui.label(write("Starting a new game will overwrite your current save.", NORMAL, RED));
                match keys(ui, &[("OVERWRITE", RED, None), ("CANCEL", GREEN, None)]) {
                    Some(0) => command = Some(Command::NewGame),
                    Some(_) => self.asks_new = false,
                    None => {}
                }
            } else {
                match keys(ui, &[("NEW GAME", AMBER, None), ("EXIT", DIM, None)]) {
                    Some(0) => command = Some(Command::NewGame),
                    Some(_) => command = Some(Command::Leave),
                    None if go_or_enter(ui) => command = Some(Command::NewGame),
                    None => {}
                }
            }
            ui.add_space(8.0);
            let about = |ui: &mut Ui, title: &str, color: Color32, lines: &[&str]| {
                egui::Frame::NONE.fill(background()).stroke(Stroke::new(1.0_f32, faint(color, 0.35))).inner_margin(12.0).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    // Columns would stretch the lines.
                    ui.with_layout(Layout::top_down(Align::LEFT), |ui| {
                        ui.label(write(title, SMALL, color));
                        for text in lines {
                            ui.label(write(*text, SMALL, TEXT));
                        }
                    });
                });
            };
            let real = |ui: &mut Ui| about(ui, "REAL ASTRONOMY", CYAN, &[
                "The stars, with their positions, distances, colors and names, and the time light takes to travel between them. Measured numbers are always in this blue.",
            ]);
            let made_up = |ui: &mut Ui| about(ui, "FICTION", GREEN, &["The stations and everything they trade, the pirates, the jumps, and the Cassandra herself."]);
            let is_touch = ui.input(|i| i.any_touches()) || narrow;
            let controls = |ui: &mut Ui| {
                egui::Frame::NONE.fill(background()).stroke(Stroke::new(1.0_f32, faint(AMBER, 0.35))).inner_margin(12.0).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    show_controls(ui, is_touch);
                });
            };
            if narrow {
                real(ui);
                made_up(ui);
                controls(ui);
            } else {
                ui.columns(2, |c| {
                    real(&mut c[0]);
                    made_up(&mut c[0]);
                    controls(&mut c[1]);
                });
            }
        });
        let _ = now;
        command
    }

    pub fn station(&mut self, ui: &mut Ui, galaxy: &Galaxy, player: &mut Player, _now: f64) -> Option<Command> {
        let window = ui.max_rect();
        let narrow = is_narrow(window.width());
        let gap = if narrow { 4.0 } else { 14.0 };
        let size = vec2((window.width() - 2.0 * gap).min(1060.0), (window.height() - 2.0 * gap).min(780.0));
        let rect = Rect::from_center_size(window.center(), size);
        let mut command = None;
        ui.input(|i| {
            for (key, (tab, _)) in [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5].into_iter().zip(TABS) {
                if i.key_pressed(key) {
                    self.tab = tab;
                }
            }
        });
        panel_in(ui, rect, if narrow { 10.0 } else { 16.0 }, |ui| {
            let area = ui.max_rect();
            let strip = Rect::from_min_size(area.min, vec2(area.width(), if narrow { 78.0 } else { 46.0 }));
            ship_strip(ui, strip, galaxy, player, narrow);

            let tabs = Rect::from_min_size(pos2(area.left(), strip.bottom() + 8.0), vec2(area.width(), if narrow { 40.0 } else { 32.0 }));
            self.tabs(ui, tabs, player, narrow);

            let low = if narrow { 48.0 } else { 44.0 };
            let bottom = Rect::from_min_max(pos2(area.left(), area.bottom() - low), area.max);
            let mut body = Rect::from_min_max(pos2(area.left(), tabs.bottom() + 8.0), pos2(area.right(), bottom.top() - 8.0));
            if economy::is_stranded(galaxy, player) {
                let help = Rect::from_min_max(pos2(body.left(), body.bottom() - 44.0), body.max);
                body.max.y -= 50.0;
                if button_in(ui, help, "STRANDED: REQUEST EMERGENCY FUEL", RED, true).clicked() {
                    economy::call_for_help(player);
                    command = Some(Command::Save);
                }
            }
            let mut inside = ui.new_child(UiBuilder::new().max_rect(body).layout(Layout::top_down(Align::LEFT)));
            ScrollArea::vertical().id_salt(self.tab as u8).auto_shrink(false).show(&mut inside, |ui| {
                // Room for the scroll bar.
                ui.set_width(body.width() - 10.0);
                let asked = match self.tab {
                    Tab::Market => self.market(ui, galaxy, player, narrow),
                    Tab::Ship => ship(ui, player, narrow),
                    Tab::Jobs => self.jobs(ui, galaxy, player),
                    Tab::Star => {
                        star(ui, galaxy, player);
                        None
                    }
                    Tab::Search => self.search(ui, galaxy, player),
                };
                command = command.or(asked);
            });
            let (left, right) = bottom.split_left_right_at_fraction(0.5);
            if button_in(ui, left.with_max_x(left.right() - 4.0), if narrow { "LAUNCH" } else { "LAUNCH: FREE FLIGHT [L]" }, GREEN, true).clicked()
                || ui.input(|i| i.key_pressed(Key::L))
            {
                command = Some(Command::Launch);
            }
            if button_in(ui, right.with_min_x(right.left() + 4.0), if narrow { "CHART" } else { "STAR CHART [J]" }, AMBER, true).clicked()
                || ui.input(|i| i.key_pressed(Key::J))
            {
                command = Some(Command::OpenChart);
            }
        });
        command
    }

    fn tabs(&mut self, ui: &mut Ui, rect: Rect, player: &Player, narrow: bool) {
        let width = rect.width() / TABS.len() as f32;
        ui.painter().hline(rect.x_range(), rect.bottom(), border());
        for (i, (tab, name)) in TABS.into_iter().enumerate() {
            let place = Rect::from_min_size(rect.min + vec2(i as f32 * width, 0.0), vec2(width, rect.height()));
            let response = ui.interact(place, ui.id().with(name), Sense::click());
            response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, self.tab == tab, name));
            if response.clicked() {
                self.tab = tab;
                self.asks_drop = None;
            }
            let color = if self.tab == tab { AMBER } else if response.hovered() { GREEN } else { DIM };
            if self.tab == tab {
                ui.painter().rect_filled(place, 0.0, faint(AMBER, 0.1));
                ui.painter().hline(place.x_range(), place.bottom(), Stroke::new(2.0_f32, AMBER));
            }
            let count = if tab == Tab::Jobs { player.missions.len() } else { 0 };
            let text = if count > 0 { format!("{name} {count}") } else { name.to_string() };
            let text = if narrow { text } else { format!("{} {text}", i + 1) };
            line(ui.painter(), place.center(), Align2::CENTER_CENTER, &text, NORMAL, color, width - 6.0);
        }
    }

    fn market(&mut self, ui: &mut Ui, galaxy: &Galaxy, player: &mut Player, narrow: bool) -> Option<Command> {
        let at = galaxy.find(player.at).unwrap_or(0);
        let hold = economy::fit(player).hold;
        let mut deal: Option<(Good, bool, bool)> = None;
        ui.input(|i| {
            if i.key_pressed(Key::ArrowDown) {
                self.good = (self.good + 1).min(Good::ALL.len() - 1);
            }
            if i.key_pressed(Key::ArrowUp) {
                self.good = self.good.saturating_sub(1);
            }
            let good = Good::ALL[self.good];
            if i.key_pressed(Key::ArrowRight) {
                deal = Some((good, true, i.modifiers.shift));
            }
            if i.key_pressed(Key::ArrowLeft) {
                deal = Some((good, false, i.modifiers.shift));
            }
        });
        let full = ui.available_width();
        // Where the columns begin, as shares of the width.
        const NAME: f32 = 0.012;
        let columns = [(0.15, "LOW   •   HIGH"), (0.355, "BUY"), (0.43, "SELL"), (0.51, "HOLD"), (0.595, "AVG/t"), (0.675, "NET/t")];
        if !narrow {
            let (_, top) = ui.allocate_space(vec2(full, 14.0));
            line(ui.painter(), top.left_center() + vec2(NAME * full, 0.0), Align2::LEFT_CENTER, "MARKET (CR)", SMALL, DIM, full);
            for (i, (x, name)) in columns.into_iter().enumerate() {
                let align = if i == 0 { Align2::LEFT_CENTER } else { Align2::RIGHT_CENTER };
                line(ui.painter(), top.left_center() + vec2(x * full, 0.0), align, name, SMALL, DIM, 0.17 * full);
            }
        }
        let used: u32 = player.cargo.iter().sum();
        let mut shown = self.good;
        for (i, good) in Good::ALL.into_iter().enumerate() {
            let price = economy::price(galaxy, player, at, good);
            let is_chosen = i == self.good;
            let why = (narrow && is_chosen)
                .then(|| ui.painter().layout(price.reason.to_string(), FontId::monospace(SMALL), DIM, full - 16.0));
            let height = why.as_ref().map_or(if narrow { 44.0 } else { 35.0 }, |why| 114.0 + why.size().y);
            let (_, row) = ui.allocate_space(vec2(full, height));
            let response = ui.interact(row, ui.id().with(("good", i)), Sense::click());
            if response.clicked() {
                self.good = i;
            }
            if response.contains_pointer() && !narrow {
                shown = i;
            }
            let p = ui.painter().clone();
            if is_chosen || response.contains_pointer() {
                p.rect_filled(row, 0.0, faint(if is_chosen { AMBER } else { GREEN }, 0.07));
            }
            if is_chosen {
                p.rect_filled(Rect::from_min_size(row.min, vec2(2.0, row.height())), 0.0, AMBER);
            }
            let aboard = player.cargo[i];
            let average = if aboard > 0 { player.paid[i] as f64 / aboard as f64 } else { 0.0 };
            let gain = (price.sell as f64 - average).round() as i64;
            let gain_color = if gain > 0 { GREEN } else if gain < 0 { RED } else { DIM };
            let gain = format!("{gain:+}");
            let (can_buy, can_sell) = (used < hold && player.cash >= price.buy, aboard > 0);
            if narrow {
                let y = row.top() + 22.0;
                line(&p, pos2(row.left() + 10.0, y), Align2::LEFT_CENTER, good.label(), NORMAL, if is_chosen { AMBER } else { TEXT }, 0.36 * full);
                level_bar(&p, Rect::from_center_size(pos2(row.left() + 0.5 * full, y), vec2(0.2 * full, 8.0)), price.level);
                line(&p, pos2(row.right() - 6.0, y), Align2::RIGHT_CENTER, &credits(price.buy), NORMAL, AMBER, 0.2 * full);
                if aboard > 0 {
                    line(&p, pos2(row.right() - 0.23 * full, y), Align2::RIGHT_CENTER, &format!("{aboard} t"), SMALL, GREEN, 0.13 * full);
                }
                if let Some(why) = why {
                    let text = if aboard > 0 {
                        format!("sells {} • avg {average:.0} • net {gain}/t", price.sell)
                    } else {
                        format!("sells for {} cr", price.sell)
                    };
                    line(&p, pos2(row.left() + 10.0, y + 22.0), Align2::LEFT_CENTER, &text, SMALL, if aboard > 0 { gain_color } else { DIM }, full - 16.0);
                    p.galley(pos2(row.left() + 10.0, y + 33.0), why, DIM);
                }
            } else {
                let y = row.center().y;
                line(&p, pos2(row.left() + NAME * full, y), Align2::LEFT_CENTER, good.label(), NORMAL, if is_chosen { AMBER } else { TEXT }, 0.13 * full);
                level_bar(&p, Rect::from_center_size(pos2(row.left() + 0.215 * full, y), vec2(0.13 * full, 8.0)), price.level);
                let cells = [
                    (price.buy.to_string(), AMBER), (price.sell.to_string(), AMBER),
                    (if aboard > 0 { format!("{aboard} t") } else { "·".into() }, if aboard > 0 { TEXT } else { DIM }),
                    (if aboard > 0 { format!("{average:.0}") } else { String::new() }, DIM),
                    (if aboard > 0 { gain } else { String::new() }, gain_color),
                ];
                for ((x, _), (text, color)) in columns[1..].iter().zip(cells) {
                    line(&p, pos2(row.left() + x * full, y), Align2::RIGHT_CENTER, &text, NORMAL, color, 0.08 * full);
                }
            }
            if !narrow || is_chosen {
                let (from, y, height) = if narrow { (0.02, row.bottom() - 44.0, 40.0) } else { (0.69, row.top() + 4.0, 27.0) };
                let width = (1.0 - from - 0.005) * full / 4.0;
                let labels = [("BUY 1", true, false), ("MAX", true, true), ("SELL 1", false, false), ("ALL", false, true)];
                for (k, (text, buys, all)) in labels.into_iter().enumerate() {
                    let place = Rect::from_min_size(pos2(row.left() + from * full + k as f32 * width, y), vec2(width - 3.0, height));
                    let color = if buys { AMBER } else { GREEN };
                    if button_in(ui, place, text, color, if buys { can_buy } else { can_sell }).clicked() {
                        self.good = i;
                        deal = Some((good, buys, all));
                    }
                }
            }
            ui.add_space(-4.0);
        }
        ui.add_space(6.0);
        if !narrow {
            let good = Good::ALL[shown];
            let reason = economy::price(galaxy, player, at, good).reason;
            if !reason.is_empty() {
                ui.label(write(format!("{}: {reason}", good.label()), NORMAL, TEXT));
            }
            ui.label(write("Up/Down selects • Right buys • Left sells • Hold Shift for max/all. Prices follow from the real star.", SMALL, DIM));
        }
        let (good, buys, all) = deal?;
        let tons = if all { hold.max(used) } else { 1 };
        let done = if buys { economy::buy(galaxy, player, good, tons) } else { economy::sell(galaxy, player, good, tons) };
        (done > 0).then_some(Command::Save)
    }

    fn jobs(&mut self, ui: &mut Ui, galaxy: &Galaxy, player: &mut Player) -> Option<Command> {
        let mut command = None;
        if !player.missions.is_empty() {
            head(ui, "ACTIVE CONTRACTS");
        }
        let mut dropped = None;
        for (i, m) in player.missions.iter().enumerate() {
            let is_asked = self.asks_drop == Some(m.number);
            let label = if is_asked { "CONFIRM DROP" } else { "DROP" };
            if job(ui, galaxy, player, m, label, if is_asked { RED } else { DIM }) {
                if is_asked { dropped = Some(i) } else { self.asks_drop = Some(m.number) }
            }
        }
        if let Some(i) = dropped {
            missions::drop(player, i);
            self.asks_drop = None;
            command = Some(Command::Save);
        }
        head(ui, "AVAILABLE CONTRACTS");
        let offers = missions::offers(galaxy, player);
        if offers.is_empty() {
            ui.label(write("No contracts posted at this station. Check back after a few jumps.", NORMAL, DIM));
        }
        let mut taken = None;
        for m in offers {
            if job(ui, galaxy, player, &m, "ACCEPT", GREEN) {
                taken = Some(m);
            }
        }
        if let Some(m) = taken {
            missions::accept(player, m);
            command = Some(Command::Save);
        }
        command
    }

    fn search(&mut self, ui: &mut Ui, galaxy: &Galaxy, player: &Player) -> Option<Command> {
        let s = &player.story;
        head(ui, "CURRENT OBJECTIVE");
        let objective = story::objective(galaxy, player);
        ui.label(write(objective, 14.0, AMBER));
        let mut command = None;
        match s.stage {
            Stage::Choice => {
                let (text, color) = (
                    "There are people who would pay handsomely to keep these plans a secret. Or you could send them to everybody, for free.", TEXT,
                );
                ui.label(write(text, NORMAL, color));
                let width = ui.available_width();
                for (ending, label, color) in [(Ending::Broadcast, "BROADCAST IT", GREEN), (Ending::Sell, "SELL IT", AMBER)] {
                    let is_asked = self.asks_end == Some(ending);
                    let label = if is_asked { format!("{label}: CONFIRM?") } else { label.to_string() };
                    if button(ui, vec2(width.min(420.0), 44.0), &label, color, true).clicked() {
                        if is_asked { command = Some(Command::End(ending)) } else { self.asks_end = Some(ending) }
                    }
                }
            }
            Stage::Done(ending) => {
                let text = match ending {
                    Ending::Sell => "You sold what she knew, and it went no further.",
                    Ending::Broadcast => "Her story is on its way at last, one light-year per year.",
                };
                ui.label(write(text, NORMAL, TEXT));
            }
            _ => {}
        }
        head(ui, "CASSANDRA SIGNAL LOG");
        if s.readings.is_empty() {
            ui.label(write("No signals logged yet. Your receiver scans automatically in every system you visit.", NORMAL, DIM));
        }
        for (i, r) in s.readings.iter().enumerate() {
            let place = galaxy.find(r.at).map_or("?", |k| &galaxy.systems[k].name);
            let (_, row) = ui.allocate_space(vec2(ui.available_width(), 38.0));
            let p = ui.painter();
            p.rect_filled(row, 0.0, faint(GREEN, 0.035));
            p.rect_filled(Rect::from_min_size(row.min, vec2(4.0, row.height())), 0.0, super::chart::hue(i));
            let x = row.left() + 14.0;
            line(p, pos2(x, row.top() + 11.0), Align2::LEFT_CENTER, &format!("At {place}"), NORMAL, TEXT, row.width() * 0.6);
            let (heard, means) = match (r.year, story::radius_pc(r)) {
                (Some(y), Some(pc)) => (format!("{y:.1}"), format!("puts her {} away", far(pc))),
                _ => ("silence".into(), "her first signal is still on its way: over 150 ly".into()),
            };
            line(p, pos2(row.right() - 8.0, row.top() + 11.0), Align2::RIGHT_CENTER, &heard, NORMAL, AMBER, row.width() * 0.35);
            line(p, pos2(x, row.bottom() - 9.0), Align2::LEFT_CENTER, &means, SMALL, DIM, row.width() - 24.0);
            ui.add_space(-2.0);
        }
        if !s.readings.is_empty() && matches!(s.stage, Stage::Search) {
            ui.add_space(4.0);
            ui.label(write("Each date draws a sphere on the star chart, and she is where they all meet.", SMALL, DIM));
        }
        command
    }

    /// One message on top of whatever is behind it. `Command::NextNote` closes it.
    pub fn note(&mut self, ui: &mut Ui, _galaxy: &Galaxy, _player: &Player, note: &Note, now: f64) -> Option<Command> {
        let since = match &self.noted {
            Some((title, since)) if *title == note.title && now >= *since => *since,
            _ => {
                self.noted = Some((note.title.clone(), now));
                now
            }
        };
        let (color, tag) = match note.tone {
            Tone::Story => (GREEN, "STORY"),
            Tone::Work => (AMBER, "OPS"),
            Tone::Fact => (CYAN, "FACT"),
        };
        let is_late = now - since > PATIENCE_S;
        let (clicked, beside) = card(ui, "note", 600.0, color, |ui, most| {
            let width = ui.available_width();
            let (_, top) = ui.allocate_space(vec2(width, 20.0));
            let p = ui.painter();
            let galley = p.layout_no_wrap(tag.to_string(), FontId::monospace(SMALL), Color32::from_rgb(6, 10, 14));
            let label = Rect::from_min_size(top.min, galley.size() + vec2(12.0, 5.0));
            p.rect_filled(label, 0.0, color);
            p.galley(label.min + vec2(6.0, 2.5), galley, color);
            ui.label(write(&note.title, LARGE, color));
            ScrollArea::vertical().id_salt("note").max_height(most).show(ui, |ui| {
                ui.set_width(width);
                for text in &note.paragraphs {
                    ui.label(write(text, 14.0, TEXT));
                    ui.add_space(4.0);
                }
            });
            if let Some((name, url)) = note.source {
                ui.horizontal_wrapped(|ui| {
                    ui.label(write("Source:", SMALL, DIM));
                    ui.add(egui::Hyperlink::from_label_and_url(write(name, SMALL, CYAN), url).open_in_new_tab(true));
                });
            }
            ui.add_space(4.0);
            button(ui, vec2(width, 42.0), "CONTINUE", color, true).clicked()
        });
        let is_done = is_late && (clicked || beside || go_or_enter(ui));
        if is_done {
            self.noted = None;
        }
        is_done.then_some(Command::NextNote)
    }

    pub fn pause(&mut self, ui: &mut Ui, player: &mut Player) -> Option<Command> {
        let is_wide = ui.ctx().screen_rect().width() > 760.0;
        let is_touch = ui.input(|i| i.any_touches()) || is_narrow(ui.ctx().screen_rect().width());
        let mut menu = |ui: &mut Ui| {
            let mut command = None;
            let size = vec2(ui.available_width(), 42.0);
            if button(ui, size, "RESUME", AMBER, true).clicked() || go_or_enter(ui) {
                command = Some(Command::Back);
            }
            ui.add_space(6.0);
            for (value, name, means) in [
                (&mut player.inverted, "Invert pitch", "Up pitches the nose down, like an aircraft stick."),
                (&mut player.calm, "Reduced motion", "Calmer camera and flash effects during jumps."),
            ] {
                let text = format!("{} {name}: {}", if *value { "■" } else { "□" }, if *value { "on" } else { "off" });
                if button(ui, size, &text, if *value { GREEN } else { DIM }, true).clicked() {
                    *value = !*value;
                    command = Some(Command::Save);
                }
                ui.label(write(means, SMALL, DIM));
            }
            ui.add_space(6.0);
            if button(ui, size, "EXIT TO MAP", RED, true).clicked() {
                command = Some(Command::Leave);
            }
            ui.label(write("Progress saves automatically on docking and after every jump.", SMALL, DIM));
            command
        };
        let (command, _) = card(ui, "pause", if is_wide { 740.0 } else { 440.0 }, GREEN, |ui, _| {
            ui.label(write("PAUSED", LARGE, GREEN));
            if is_wide {
                ui.columns(2, |c| {
                    show_controls(&mut c[1], is_touch);
                    menu(&mut c[0])
                })
            } else {
                let command = menu(ui);
                ui.add_space(6.0);
                show_controls(ui, is_touch);
                command
            }
        });
        command
    }

    pub fn dead(&mut self, ui: &mut Ui, player: &Player) -> Option<Command> {
        let (command, _) = card(ui, "dead", 520.0, RED, |ui, _| {
            ui.label(write("HULL LOST", LARGE, RED));
            ui.label(write(
                "The capsule got you out in time. Another trader picked up its call and hauled you back to the last station where you docked.",
                14.0, TEXT,
            ));
            ui.label(write(format!("You have a ship again, and {} to your name.", credits(player.cash)), NORMAL, AMBER));
            ui.add_space(6.0);
            let clicked = button(ui, vec2(ui.available_width(), 44.0), "CONTINUE", GREEN, true).clicked();
            // Not Space, which the pilot can still hold down to fire.
            (clicked || ui.input(|i| i.key_pressed(Key::Enter))).then_some(Command::WakeUp)
        });
        command
    }
}

/// Where the player is, and what the ship has.
fn ship_strip(ui: &mut Ui, rect: Rect, galaxy: &Galaxy, player: &Player, narrow: bool) {
    let system = &galaxy.systems[galaxy.find(player.at).unwrap_or(0)];
    let fit = economy::fit(player);
    let p = ui.painter();
    let (left, right) = (rect.left(), rect.right());
    let name_width = if narrow { 0.62 * rect.width() } else { 0.38 * rect.width() };
    line(p, pos2(left, rect.top() + 11.0), Align2::LEFT_CENTER, &system.name, 20.0, GREEN, name_width);
    let what = if system.is_sun() {
        "Yellow star • home".to_string()
    } else {
        format!("{} • {} ly from the Sun", system.kind.label(), rough(system.distance_pc() * PC_TO_LY))
    };
    line(p, pos2(left, rect.top() + 33.0), Align2::LEFT_CENTER, &what, SMALL, CYAN, name_width);
    let used: u32 = player.cargo.iter().sum();
    let low = |share: f64| if share < 0.3 { RED } else { GREEN };
    let cells = [
        ("FUEL", format!("{:.1} / {:.0} pc", player.fuel, fit.tank), player.fuel / fit.tank, low(player.fuel / fit.tank)),
        ("HULL", format!("{:.0} / {:.0}", player.hull, fit.hull), player.hull / fit.hull, low(player.hull / fit.hull)),
        ("CARGO", format!("{used} / {} t", fit.hold), used as f64 / fit.hold.max(1) as f64, GREEN),
    ];
    let (from, top) = if narrow { (left, rect.top() + 46.0) } else { (left + 0.55 * rect.width(), rect.top() + 2.0) };
    let cash_at = if narrow { pos2(right, rect.top() + 11.0) } else { pos2(from - 24.0, rect.top() + 13.0) };
    line(p, cash_at, Align2::RIGHT_CENTER, &credits(player.cash), LARGE, AMBER, 0.36 * rect.width());
    let width = (right - from) / 3.0;
    for (i, (name, value, share, color)) in cells.into_iter().enumerate() {
        let x = from + i as f32 * width;
        line(p, pos2(x, top), Align2::LEFT_TOP, name, SMALL, DIM, 0.4 * width);
        line(p, pos2(x + width - 14.0, top), Align2::RIGHT_TOP, &value, SMALL, TEXT, 0.62 * width);
        bar(p, Rect::from_min_size(pos2(x, top + 18.0), vec2(width - 14.0, 5.0)), share as f32, color);
    }
}

/// From the middle, which is the usual price, to the left if it is cheap here and to the right if it is not.
fn level_bar(p: &egui::Painter, rect: Rect, level: f64) {
    p.rect_filled(rect, 0.0, faint(GREEN, 0.07));
    let push = (level.max(0.01).log2() as f32).clamp(-1.0, 1.0) * rect.width() / 2.0;
    let (middle, color) = (rect.center().x, if push < 0.0 { GREEN } else { AMBER });
    let filled = Rect::from_x_y_ranges(middle.min(middle + push)..=middle.max(middle + push), rect.y_range());
    p.rect_filled(filled, 0.0, color);
    p.vline(middle, rect.y_range().expand(2.0), Stroke::new(1.0_f32, DIM));
}

fn ship(ui: &mut Ui, player: &mut Player, narrow: bool) -> Option<Command> {
    let mut done = false;
    let fit = economy::fit(player);
    let width = ui.available_width();
    head(ui, "SERVICES");
    let (fuel, repair) = (economy::fuel_price(player), economy::repair_price(player));
    let part = |price: i64| if price > player.cash { " (all you can afford)" } else { "" };
    let fuel_text = if player.fuel >= fit.tank - 0.05 { "FUEL FULL".into() } else { format!("REFUEL: {}{}", credits(fuel), part(fuel)) };
    let hull_text = if player.hull >= fit.hull - 0.5 { "HULL INTACT".into() } else { format!("REPAIR HULL: {}{}", credits(repair), part(repair)) };
    let size = vec2(if narrow { width } else { (width - 8.0) / 2.0 }, 42.0);
    let mut buttons = |ui: &mut Ui| {
        if button(ui, size, &fuel_text, AMBER, player.fuel < fit.tank - 0.05 && player.cash > 0).clicked() {
            economy::buy_fuel(player);
            done = true;
        }
        if button(ui, size, &hull_text, AMBER, player.hull < fit.hull - 0.5 && player.cash > 0).clicked() {
            economy::repair(player);
            done = true;
        }
    };
    if narrow { buttons(ui) } else { ui.horizontal(buttons); }
    let now = format!(
        "Specs: range {:.0} pc ({} ly) • hold {} t • laser {:.0} • shield {:.0} • missiles {}{}{}",
        fit.range, rough(fit.range * PC_TO_LY), fit.hold, fit.laser_damage, fit.shield, player.missiles,
        if player.scoop { " • scoop" } else { "" }, if player.telescope { " • telescope" } else { "" },
    );
    ui.label(write(now, SMALL, DIM));
    head(ui, "OUTFITTING");
    let offers = economy::upgrades(player);
    if offers.is_empty() {
        ui.label(write("All ship systems are fully upgraded.", NORMAL, DIM));
    }
    let mut wanted: Option<Upgrade> = None;
    let mut offer_row = |ui: &mut Ui, offer: &economy::Offer, width: f32| {
        let (_, row) = ui.allocate_space(vec2(width, if narrow { 80.0 } else { 66.0 }));
        let p = ui.painter().clone();
        p.rect_filled(row, 0.0, faint(GREEN, 0.035));
        p.rect_stroke(row, 0.0, Stroke::new(1.0_f32, faint(GREEN, 0.15)), StrokeKind::Inside);
        let can = player.cash >= offer.price;
        let room = width - 140.0;
        line(&p, row.min + vec2(10.0, 7.0), Align2::LEFT_TOP, offer.name, NORMAL, GREEN, room);
        let effect = p.layout(offer.effect.to_string(), FontId::monospace(SMALL), TEXT, room);
        p.with_clip_rect(row.intersect(p.clip_rect())).galley(row.min + vec2(10.0, 27.0), effect, TEXT);
        let place = Rect::from_min_max(pos2(row.right() - 118.0, row.top() + 12.0), pos2(row.right() - 10.0, row.bottom() - 12.0));
        if button_in(ui, place, &credits(offer.price), AMBER, can).clicked() {
            wanted = Some(offer.upgrade);
        }
    };
    if narrow {
        offers.iter().for_each(|o| offer_row(ui, o, width));
    } else {
        for pair in offers.chunks(2) {
            ui.horizontal(|ui| pair.iter().for_each(|o| offer_row(ui, o, (width - 8.0) / 2.0)));
        }
    }
    if let Some(upgrade) = wanted {
        done |= economy::install(player, upgrade);
    }
    done.then_some(Command::Save)
}

/// Returns whether the button was clicked.
fn job(ui: &mut Ui, galaxy: &Galaxy, player: &Player, m: &missions::Mission, label: &str, color: Color32) -> bool {
    let mut clicked = false;
    let frame = egui::Frame::NONE.fill(faint(GREEN, 0.035)).stroke(Stroke::new(1.0_f32, faint(GREEN, 0.15))).inner_margin(10.0);
    frame.show(ui, |ui| {
        let width = ui.available_width();
        let (_, top) = ui.allocate_space(vec2(width, 18.0));
        let pay = line(ui.painter(), top.right_center(), Align2::RIGHT_CENTER, &credits(m.pay), 15.0, AMBER, 0.4 * width);
        line(ui.painter(), top.left_center(), Align2::LEFT_CENTER, &m.title(galaxy), 14.0, GREEN, width - pay.width() - 12.0);
        ui.label(write(m.text(galaxy), NORMAL, TEXT));
        let (_, low) = ui.allocate_space(vec2(width, 40.0));
        if let Some(to) = m.target().and_then(|id| galaxy.find(id)) {
            let here = galaxy.find(player.at).unwrap_or(0);
            let text = format!("{} ly • marked on chart", rough(galaxy.distance(here, to) * PC_TO_LY));
            line(ui.painter(), low.left_center(), Align2::LEFT_CENTER, &text, SMALL, DIM, width - 150.0);
        }
        clicked = button_in(ui, Rect::from_min_max(pos2(low.right() - 140.0, low.top()), low.max), label, color, true).clicked();
    });
    clicked
}

/// What is really known about this star, and all that was found out before.
fn star(ui: &mut Ui, galaxy: &Galaxy, player: &Player) {
    let at = galaxy.find(player.at).unwrap_or(0);
    let s = &galaxy.systems[at];
    let physics = s.physics();
    head(ui, "CATALOG DATA & DERIVED PHYSICS");
    if s.is_sun() {
        datum(ui, "Distance", "you are home", "Light from here takes 8.3 minutes to reach the Earth.");
    } else {
        let distance = uncertain(s.distance_pc(), missions::known_error(galaxy, player, at));
        let left = story::NOW - s.distance_pc() * PC_TO_LY;
        datum(ui, "From the Sun", &distance, &if left > 0.0 {
            format!("People on Earth now see this star by light that set out in the year {left:.0}.")
        } else {
            "People on Earth now see this star by light that set out before our calendar began.".into()
        });
        let seen = if s.star.g_mag < 6.0 { "Visible from Earth with the naked eye, given a dark sky." } else { "Too faint to be seen from Earth without binoculars." };
        datum(ui, "Magnitude", &format!("{:.1} from Earth", s.star.g_mag), seen);
    }
    if let Some(spectrum) = s.spectrum {
        datum(ui, "Spectrum", spectrum, "Too bright for Gaia to measure its color, so it is classified by its spectrum.");
    }
    if let Some(t) = physics.temperature {
        let means = if t > 10500.0 {
            "So hot that most of its light is ultraviolet, which no eye can see."
        } else if t > 6200.0 {
            "Hotter than the Sun, and whiter for it."
        } else if t > 5200.0 {
            "About as hot as the Sun, which manages 5,772 K."
        } else {
            "Cooler than the Sun, and therefore redder."
        };
        datum(ui, "Temperature", &format!("{} K", number((t / 50.0).round() * 50.0, 0)), means);
    }
    let years = "Bright stars have more hydrogen to burn than faint ones, and yet they run out of it sooner.";
    let means = if physics.luminosity > 1.5 { years } else if physics.luminosity > 0.6 { "Much like the Sun." } else { "Faint stars are frugal with their hydrogen, and outlive the bright ones." };
    datum(ui, "Luminosity", &format!("{} × Sun", rough(physics.luminosity)), means);
    if let Some(r) = physics.radius {
        let means = if r > 215.0 {
            "Put in the Sun's place, it would swallow the orbit of the Earth."
        } else if r > 8.0 {
            "A giant, swollen since the hydrogen in its core ran out."
        } else {
            "Worked out from temperature and luminosity, since a hotter surface needs less area to give the same light."
        };
        datum(ui, "Radius", &format!("{} × Sun", rough(r)), means);
    }
    if let Some((a, b)) = physics.habitable_au {
        let means = "How far out a planet like the Earth could keep liquid water. The Earth itself is at 1 AU.";
        datum(ui, "Habitable zone", &format!("{} to {} AU", rough(a), rough(b)), means);
    }
    if s.stars > 1 {
        datum(ui, "Companions", &format!("{} stars together", s.stars), "Company is common: almost half of all stars like the Sun have some.");
    }
    let known = |f: &facts::Fact| player.facts.contains(&f.id);
    let count = facts::FACTS.iter().filter(|f| known(f)).count();
    head(ui, &format!("STELLAR FIELD NOTES: {count} OF {}", facts::FACTS.len()));
    if count == 0 {
        ui.label(write("Dock at stations as you go. Many of them have something true to tell you about their star.", NORMAL, DIM));
    }
    // What is about this star first.
    let is_here = |f: &facts::Fact| f.star == s.name;
    for f in facts::FACTS.iter().filter(|f| known(f) && is_here(f)).chain(facts::FACTS.iter().filter(|f| known(f) && !is_here(f))) {
        ui.label(write(if f.star.is_empty() { "The galaxy" } else { f.star }, NORMAL, if is_here(f) { GREEN } else { DIM }));
        ui.label(write(f.text, NORMAL, TEXT));
        ui.add(egui::Hyperlink::from_label_and_url(write(f.source, SMALL, CYAN), f.url).open_in_new_tab(true));
        ui.add_space(6.0);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::cockpit::picture;
    use super::super::galaxy::tests::galaxy;
    use super::super::player::NUM_GOODS;
    use super::*;

    pub const SIZES: [(&str, Vec2); 3] = [("wide", vec2(1440.0, 900.0)), ("middle", vec2(860.0, 560.0)), ("phone", vec2(390.0, 800.0))];

    /// Somebody who has done a bit of everything.
    pub fn busy(galaxy: &Galaxy) -> Player {
        let mut p = Player { seed: 7, story: story::begin(galaxy, 7), cash: 4321, telescope: true, ..Player::default() };
        for name in ["Sirius", "Procyon", "Fomalhaut", "Vega"] {
            p.at = galaxy.systems[galaxy.named(name).unwrap()].id;
            p.jumps += 1;
            p.visited.push(p.at);
            story::on_arrival(galaxy, &mut p);
            p.facts.extend(facts::about(galaxy, galaxy.named(name).unwrap()).map(|(_, f)| f.id));
            for m in missions::offers(galaxy, &p).into_iter().take(1) {
                missions::accept(&mut p, m);
            }
        }
        (p.last_dock, p.fuel, p.hull) = (p.at, 13.4, 51.0);
        p.cargo = [4, 0, 3, 0, 2, 0, 0, 1];
        p.paid = [160, 0, 420, 0, 900, 0, 0, 800];
        p
    }

    fn a_note() -> Note {
        let mut note = Note::new(Tone::Fact, "Vega", &["Vega turns so fast that its equator is more than 2,000 K cooler than its poles."]);
        note.source = Some(("Aufdenberg et al. 2006", "https://doi.org/10.1086/504149"));
        note
    }

    #[test]
    #[ignore = "writes pictures to look at"]
    fn draw_the_screens() {
        let g = galaxy();
        for (size_name, size) in SIZES {
            for (tab, name) in TABS {
                let (mut s, mut p) = (Screens { tab, ..Default::default() }, busy(&g));
                picture::save_ui(&format!("station-{name}-{size_name}"), size, |ui| {
                    style(ui);
                    s.station(ui, &g, &mut p, 0.0);
                });
            }
            let saved = busy(&g);
            for (name, saved) in [("title", Some(&saved)), ("title-new", None)] {
                let mut s = Screens::default();
                picture::save_ui(&format!("{name}-{size_name}"), size, |ui| { style(ui); s.title(ui, saved, 0.0); });
            }
            let mut p = busy(&g);
            for (name, note) in [("fact", a_note()), ("story", prologue().remove(0))] {
                let mut s = Screens::default();
                picture::save_ui(&format!("note-{name}-{size_name}"), size, |ui| { style(ui); s.note(ui, &g, &p, &note, 0.0); });
            }
            picture::save_ui(&format!("pause-{size_name}"), size, |ui| { style(ui); Screens::default().pause(ui, &mut p); });
            picture::save_ui(&format!("dead-{size_name}"), size, |ui| { style(ui); Screens::default().dead(ui, &p); });
        }
    }

    /// Click at many places, one after the other. `show` draws a frame.
    pub fn click_around(size: Vec2, mut show: impl FnMut(&mut Ui, f64)) {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(egui::Pos2::ZERO, size);
        let mut now = 0.0;
        let mut frame = |events: Vec<egui::Event>| {
            now += 0.2;
            let input = egui::RawInput { screen_rect: Some(rect), events, time: Some(now), ..Default::default() };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    style(ui);
                    show(ui, now);
                });
            });
        };
        let key = |key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        for k in [Key::ArrowDown, Key::ArrowRight, Key::ArrowLeft, Key::ArrowUp, Key::Enter, Key::Num2, Key::Num5] {
            frame(vec![key(k)]);
        }
        let (columns, rows) = (11, 17);
        for i in 0..columns * rows {
            // Not in order, so that all tabs get their turn.
            let i = i * 59 % (columns * rows);
            let share = vec2((i % columns) as f32 + 0.5, (i / columns) as f32 + 0.5) / vec2(columns as f32, rows as f32);
            let pos = rect.min + size * share;
            let button = |pressed| egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Default::default() };
            frame(vec![egui::Event::PointerMoved(pos)]);
            frame(vec![button(true)]);
            frame(vec![button(false)]);
        }
    }

    use egui::PointerButton;

    #[test]
    fn test_clicking_everywhere_is_safe() {
        let g = galaxy();
        for (_, size) in SIZES {
            for player in [Player::default(), busy(&g)] {
                let (mut s, mut p) = (Screens::default(), player);
                let mut seen = std::collections::HashSet::new();
                click_around(size, |ui, now| {
                    s.station(ui, &g, &mut p, now);
                    seen.insert(s.tab as u8);
                });
                assert_eq!(seen.len(), TABS.len());
                assert!(p.cash >= 0 && p.cargo.iter().sum::<u32>() <= economy::fit(&p).hold);
                let (mut leaves, mut goes_on, mut is_closed) = (false, false, false);
                click_around(size, |ui, now| {
                    leaves |= s.title(ui, Some(&p), now) == Some(Command::Leave);
                });
                click_around(size, |ui, _| goes_on |= s.pause(ui, &mut p) == Some(Command::Back));
                click_around(size, |ui, now| is_closed |= s.note(ui, &g, &p, &a_note(), now) == Some(Command::NextNote));
                assert!(leaves && goes_on && is_closed);
                click_around(size, |ui, _| { s.dead(ui, &p); });
            }
        }
        assert_eq!(Good::ALL.len(), NUM_GOODS);
    }

    #[test]
    fn test_all_signs_are_in_the_fonts() {
        let ctx = egui::Context::default();
        crate::i18n::install_fonts(&ctx);
        let _ = ctx.run(Default::default(), |_| {});
        let sources = [
            include_str!("screens.rs"), include_str!("chart.rs"), include_str!("economy.rs"), include_str!("missions.rs"),
            include_str!("story.rs"), include_str!("facts.rs"), include_str!("cockpit.rs"), include_str!("mod.rs"), include_str!("stars.rs"),
        ];
        let signs: std::collections::BTreeSet<char> = sources.iter().flat_map(|s| s.chars()).filter(|c| !c.is_ascii()).collect();
        let missing: Vec<char> = signs.into_iter().filter(|&c| !ctx.fonts(|f| f.has_glyph(&FontId::monospace(NORMAL), c))).collect();
        assert!(missing.is_empty(), "{missing:?}");
    }
}
