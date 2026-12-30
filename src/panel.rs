//! The parts that the side panels of both maps are made of. What most people need is always visible at the top.
//! Everything else is in [`Section`]s that start closed, and whose headers say what is set inside.

use crate::i18n::t;
use egui::{pos2, vec2, Align, Color32, FontId, Layout, Pos2, Response, RichText, Sense, Ui};

pub const TEXT: Color32 = Color32::from_rgb(205, 215, 230);
pub const DIM: Color32 = Color32::from_rgb(155, 172, 198);
/// Something is not as usual, and changes what the map shows.
pub const CHANGED: Color32 = Color32::from_rgb(255, 206, 110);
pub const WARN: Color32 = Color32::from_rgb(255, 196, 102);
pub const BAD: Color32 = Color32::from_rgb(255, 145, 125);
pub const BUSY: Color32 = Color32::from_rgb(120, 225, 255);
pub const GOOD: Color32 = Color32::from_rgb(135, 195, 165);

/// The part of a row that its label takes, so that all controls begin at the same place.
const LABEL_SHARE: f32 = 0.38;
/// Room for the number next to a slider.
const NUMBER: f32 = 46.0;
pub const BUTTON_HEIGHT: f32 = 25.0;

/// A group of settings under a header that opens and closes it.
pub struct Section {
    title: &'static str,
    state: String,
    color: Color32,
    can_reset: bool,
}

impl Section {
    /// `title` is in English.
    pub fn new(title: &'static str) -> Self {
        Self { title, state: String::new(), color: DIM, can_reset: false }
    }

    /// What the header says about the settings inside.
    pub fn state(mut self, state: impl Into<String>, color: Color32) -> Self {
        (self.state, self.color) = (state.into(), color);
        self
    }

    /// Like [`Section::state`], and offer to go back to the usual settings if they are `changed`.
    pub fn settings(mut self, state: impl Into<String>, changed: bool) -> Self {
        self.can_reset = changed;
        self.state(state, if changed { CHANGED } else { DIM })
    }

    /// Returns whether the user wants the usual settings back.
    pub fn show(self, ui: &mut Ui, contents: impl FnOnce(&mut Ui)) -> bool {
        let id = section_id(self.title);
        let mut open = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
        let is_open = open.is_open();
        let mut resets = false;
        let frame = egui::Frame::NONE
            .fill(Color32::from_rgb(17, 22, 36))
            .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(38, 48, 70)))
            .corner_radius(6.0)
            .inner_margin(egui::Margin::symmetric(8, 0));
        frame.show(ui, |ui| {
            let (rect, header) = ui.allocate_exact_size(vec2(ui.available_width(), 27.0), Sense::click());
            if ui.data_mut(|d| d.remove_temp::<bool>(id.with("scroll"))).is_some() {
                ui.scroll_to_rect(rect, Some(Align::TOP));
            }
            let title = t(self.title);
            header.widget_info(|| {
                egui::WidgetInfo::selected(egui::WidgetType::CollapsingHeader, true, is_open, format!("{title} {}", self.state))
            });
            let is_lit = header.hovered() || header.has_focus();
            let icon = header.clone().with_new_rect(egui::Rect::from_center_size(
                pos2(rect.left() + 5.0, rect.center().y),
                vec2(10.0, 10.0),
            ));
            egui::collapsing_header::paint_default_icon(ui, open.openness(ui.ctx()), &icon);
            let color = if is_lit { Color32::WHITE } else { TEXT };
            let painter = ui.painter().clone();
            let title = painter.layout_no_wrap(title.to_string(), FontId::proportional(13.0), color);
            let end = rect.left() + 17.0 + title.size().x;
            painter.galley(pos2(rect.left() + 17.0, rect.center().y - title.size().y / 2.0), title, color);

            // The button comes with the first change. Widgets are named by how many come
            // before them, and with another name, the slider for that change would lose the pointer.
            let has_button = is_open && self.can_reset;
            if !has_button {
                ui.skip_ahead_auto_ids(1);
            }
            if has_button {
                let text = RichText::new(t("Reset")).size(11.0);
                let place = egui::Rect::from_min_max(pos2(end + 8.0, rect.top()), rect.max);
                let layout = Layout::right_to_left(Align::Center);
                let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(place).layout(layout));
                resets = ui.small_button(text).on_hover_text(t("Back to the usual settings of this section")).clicked();
            } else if !self.state.is_empty() {
                let room = (rect.right() - end - 12.0).max(0.0);
                let mut text = egui::text::LayoutJob::simple(self.state, FontId::proportional(11.0), self.color, room);
                text.wrap = egui::text::TextWrapping::truncate_at_width(room);
                let text = painter.layout_job(text);
                let corner = pos2(rect.right() - text.size().x, rect.center().y - text.size().y / 2.0);
                painter.galley(corner, text, self.color);
            }
            if header.clicked() {
                open.toggle(ui);
            }
            open.show_body_unindented(ui, |ui| {
                ui.set_min_width(ui.available_width());
                contents(ui);
                ui.add_space(8.0);
            });
        });
        ui.add_space(1.0);
        resets
    }
}

fn section_id(title: &'static str) -> egui::Id {
    egui::Id::new(("section", title))
}

/// Open the section with this title in English, and scroll to it.
pub fn open_section(ctx: &egui::Context, title: &'static str) {
    let mut open = egui::collapsing_header::CollapsingState::load_with_default_open(ctx, section_id(title), false);
    open.set_open(true);
    open.store(ctx);
    ctx.data_mut(|d| d.insert_temp(section_id(title).with("scroll"), true));
    ctx.request_repaint();
}

/// A title for some of the rows of a section.
pub fn heading(ui: &mut Ui, title: &'static str) -> Response {
    ui.add_space(6.0);
    ui.label(RichText::new(t(title)).size(11.5).strong().color(Color32::from_rgb(140, 200, 240)))
}

/// A row with a label at the left, and controls that start at the same place in every row.
pub fn row<R>(ui: &mut Ui, label: &'static str, tip: &'static str, controls: impl FnOnce(&mut Ui) -> R) -> R {
    let width = ui.available_width();
    let label_width = (width * LABEL_SHARE).floor();
    ui.horizontal_top(|ui| {
        let size = vec2(label_width, ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
            ui.set_min_size(size);
            let text = RichText::new(t(label).trim_end_matches([':', '：', ' ', '\u{a0}'])).size(12.0).color(DIM);
            let label = ui.add(egui::Label::new(text).truncate());
            if !tip.is_empty() {
                label.on_hover_text(t(tip));
            }
        });
        let rest = vec2(ui.available_width(), size.y);
        let layout = Layout::left_to_right(Align::Center).with_main_wrap(true);
        ui.allocate_ui_with_layout(rest, layout, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            controls(ui)
        })
        .inner
    })
    .inner
}

/// A slider as wide as the panel allows.
pub fn slider(ui: &mut Ui, label: &'static str, tip: &'static str, slider: egui::Slider<'_>) -> Response {
    slider_with_cost(ui, label, tip, slider, None)
}

/// A [`slider`] whose track is marked from this share of its range on, because that is probably too much.
pub fn slider_with_cost(
    ui: &mut Ui,
    label: &'static str,
    tip: &'static str,
    slider: egui::Slider<'_>,
    costly_from: Option<f32>,
) -> Response {
    row(ui, label, tip, |ui| {
        let width = (ui.available_width() - NUMBER - 6.0).max(40.0);
        ui.spacing_mut().slider_width = width;
        let slider = ui.add(slider);
        if let Some(from) = costly_from.filter(|from| *from < 1.0) {
            let track = slider.rect.with_max_x(slider.rect.left() + width);
            // Like egui, whose handle stays inside at both ends.
            let handles = track.x_range().shrink(track.height() / 2.5);
            let from = if from <= 0.0 { track.left() } else { egui::lerp(handles.min..=handles.max, from) };
            let y = track.center().y + ui.spacing().slider_rail_height / 2.0 + 1.5;
            ui.painter().hline(from..=track.right(), y, egui::Stroke::new(2.0_f32, WARN.gamma_multiply(0.8)));
        }
        if tip.is_empty() { slider } else { slider.on_hover_text(t(tip)) }
    })
}

/// Two bounds on one slider. The numbers are in the row of the label, and the track below takes the whole width.
/// A bound that is dragged to the other one pushes it along. The tag above the track shows what applies `now`, and
/// dragging that sets both. Returns whether the user has changed something. `tips` are for the lower bound, the upper
/// one and both.
pub fn range_slider(
    ui: &mut Ui,
    label: &'static str,
    tips: [&'static str; 3],
    range: std::ops::RangeInclusive<f32>,
    bounds: &mut [f32; 2],
    now: f32,
    text: impl Fn(usize, f32) -> String,
) -> bool {
    let before = *bounds;
    row(ui, label, tips[1], |ui| {
        ui.spacing_mut().interact_size.x = NUMBER;
        for i in 0..2 {
            if i == 1 {
                ui.label("–");
            }
            let number = egui::DragValue::new(&mut bounds[i]).range(range.clone()).speed(0.05);
            let number = ui.add(number.custom_formatter(|v, _| text(i, v as f32)));
            if number.on_hover_text(t(tips[i])).changed() {
                push(bounds, i);
            }
        }
    });

    let (rect, track) = ui.allocate_exact_size(vec2(ui.available_width(), 27.0), Sense::CLICK | Sense::DRAG);
    let radius = 6.5;
    let rail = rect.left() + radius + 1.0..=rect.right() - radius - 1.0;
    let to_x = |v: f32| egui::remap_clamp(v, range.clone(), rail.clone());
    // The tag is above the handles, so that each can be reached if they are at the same place.
    let y = rect.bottom() - 9.0;
    let nearest = |bounds: [f32; 2], pointer: Pos2| nearest(bounds.map(to_x), to_x(now), pointer - vec2(0.0, y));
    let held: Option<usize> = if track.is_pointer_button_down_on() || track.dragged() {
        let pointer = track.interact_pointer_pos().unwrap_or(rect.center());
        let held = ui.data(|d| d.get_temp::<(usize, f32)>(track.id)).or_else(|| {
            let i = nearest(*bounds, pointer)?;
            // It does not jump to the pointer when it is grabbed.
            let offset = to_x(if i == NOW { now } else { bounds[i] }) - pointer.x;
            Some((i, if offset.abs() < 10.0 { offset } else { 0.0 }))
        });
        if let Some((i, offset)) = held {
            ui.data_mut(|d| d.insert_temp(track.id, (i, offset)));
            let value = (egui::remap_clamp(pointer.x + offset, rail.clone(), range.clone()) * 10.0).round() / 10.0;
            let value = value.clamp(*range.start(), *range.end());
            let is_same = |v: f32| (value - v).abs() < 0.051;
            if i == NOW {
                if !is_same(now) {
                    *bounds = [value; 2];
                }
            } else if !is_same(bounds[i]) {
                bounds[i] = value;
                push(bounds, i);
            }
        }
        held.map(|(i, _)| i)
    } else {
        ui.data_mut(|d| d.remove::<(usize, f32)>(track.id));
        None
    };

    let now = now.max(bounds[0]).min(bounds[1]);
    let painter = ui.painter();
    let line = |from: f32, to: f32, color| {
        let bar = egui::Rect::from_min_max(pos2(from, y - 2.0), pos2(to, y + 2.0));
        painter.rect_filled(bar, 2.0, color);
    };
    let [low, high] = bounds.map(to_x);
    line(*rail.start(), *rail.end(), ui.visuals().widgets.inactive.bg_fill);
    line(low, high, ui.visuals().selection.bg_fill);
    let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|_| track.hovered());
    let lit = held.or_else(|| nearest(*bounds, pointer?));
    for (i, x) in [low, high].into_iter().enumerate() {
        let look = if lit == Some(i) { ui.visuals().widgets.hovered } else { ui.visuals().widgets.inactive };
        painter.circle(pos2(x, y), radius, look.bg_fill, egui::Stroke::new(1.0_f32, look.fg_stroke.color));
    }
    let (x, top) = (to_x(now), rect.top() + 1.0);
    let tip = pos2(x, y - radius - 1.0);
    let tag = [pos2(x - 5.0, top), pos2(x + 5.0, top), pos2(x + 5.0, tip.y - 5.0), tip, pos2(x - 5.0, tip.y - 5.0)];
    let color = if lit == Some(NOW) { Color32::WHITE } else { CHANGED };
    painter.add(egui::Shape::convex_polygon(tag.to_vec(), color, egui::Stroke::NONE));
    if track.hovered() && held.is_none() {
        track.on_hover_text(t(tips[lit.unwrap_or(1)]));
    }
    *bounds != before
}

/// The handle of a [`range_slider`] for both bounds. Those for one are 0 and 1.
const NOW: usize = 2;

/// Which handle the pointer means, whose height is measured from the track. If both bounds are at the same place, that
/// depends on where it goes.
fn nearest([low, high]: [f32; 2], now: f32, pointer: Pos2) -> Option<usize> {
    let Pos2 { x: pointer, y } = pointer;
    let others = (pointer - low).abs().min((pointer - high).abs());
    if (pointer - now).abs() < 9.0 && (y < -6.0 || others > 12.0) {
        return Some(NOW);
    }
    if high - low < 2.0 {
        return ((pointer - low).abs() >= 2.0).then_some((pointer > low) as usize);
    }
    Some((pointer - low > high - pointer) as usize)
}

/// Move the other bound out of the way of this one.
fn push(bounds: &mut [f32; 2], moved: usize) {
    let other = 1 - moved;
    bounds[other] = if moved == 0 { bounds[1].max(bounds[0]) } else { bounds[0].min(bounds[1]) };
}

pub fn checkbox(ui: &mut Ui, on: &mut bool, label: &'static str, tip: &'static str) -> Response {
    let checkbox = ui.checkbox(on, RichText::new(t(label)).size(12.0));
    if tip.is_empty() { checkbox } else { checkbox.on_hover_text(t(tip)) }
}

/// The text of one of several choices in a row.
pub fn choice(text: &str) -> RichText {
    RichText::new(text).size(11.5)
}

/// Something that the user should know, also while all sections are closed.
pub fn notice(ui: &mut Ui, text: impl Into<String>, color: Color32) {
    notice_with(ui, text, color, |_| {});
}

/// A [`notice`] with something below its text.
pub fn notice_with(ui: &mut Ui, text: impl Into<String>, color: Color32, contents: impl FnOnce(&mut Ui)) {
    let frame = egui::Frame::NONE.fill(color.gamma_multiply(0.12)).corner_radius(5.0).inner_margin(6.0);
    frame.show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(RichText::new(text).size(11.0).color(color));
        contents(ui);
    });
}

/// Contents that scroll, and below them notices that come and go. Those take their room from the bottom, so nothing
/// that the user is about to click or drag ever moves.
pub fn scroll_above_notices<S>(
    ui: &mut Ui,
    state: &mut S,
    notices: impl FnOnce(&mut S, &mut Ui),
    contents: impl FnOnce(&mut S, &mut Ui),
) {
    const GAP: f32 = 5.0;
    let id = egui::Id::new("notices");
    // Now, and the most so far.
    let (height, most) = ui.data(|d| d.get_temp::<(f32, f32)>(id)).unwrap_or_default();
    let area = ui.available_rect_before_wrap();
    let top = area.bottom() - height;
    let mut above = ui.new_child(egui::UiBuilder::new().max_rect(area.with_max_y(top)));
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(&mut above, |ui| {
        ui.add_space(4.0);
        contents(state, ui);
        // At its end, it would have to move when notices go away and leave more room.
        ui.add_space(8.0 + most - height);
    });

    let mut below = ui.new_child(egui::UiBuilder::new().max_rect(area.with_min_y(top + GAP)));
    below.shrink_clip_rect(area.with_min_y(top));
    notices(state, &mut below);
    let needs = below.min_rect().height();
    let needs = if needs > 0.0 { (needs + 2.0 * GAP).min(area.height() / 2.0) } else { 0.0 };
    if (needs - height).abs() > 0.5 {
        ui.data_mut(|d| d.insert_temp(id, (needs, most.max(needs))));
        ui.ctx().request_repaint();
    }
}

/// Contents that always take this much room, even if parts of them are missing.
pub fn with_height(ui: &mut Ui, height: f32, contents: impl FnOnce(&mut Ui)) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    contents(&mut ui.new_child(egui::UiBuilder::new().max_rect(rect)));
}

/// Large buttons of the same width next to each other. Returns the one that was clicked.
pub fn buttons(ui: &mut Ui, buttons: &[(&str, &'static str, Color32, bool)]) -> Option<usize> {
    let mut clicked = None;
    ui.columns(buttons.len(), |columns| {
        for (i, (ui, (text, tip, color, selected))) in columns.iter_mut().zip(buttons).enumerate() {
            let button = egui::Button::new(RichText::new(*text).size(12.0).color(*color)).selected(*selected).truncate();
            if ui.add_sized([ui.available_width(), BUTTON_HEIGHT], button).on_hover_text(t(tip)).clicked() {
                clicked = Some(i);
            }
        }
    });
    clicked
}

/// A row from right to left, for buttons followed by something that takes the rest of the width.
/// Content even slightly wider than the sidebar would make the sidebar grow with every frame.
pub fn row_from_right(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), add_contents);
    });
}

/// A card for one kind of pictures in the 2D map, in its color if it is shown.
#[cfg(not(target_arch = "wasm32"))]
pub fn layer_card(
    ui: &mut Ui,
    enabled: bool,
    accent: Color32,
    add_contents: impl FnOnce(&mut Ui),
) {
    let frame = egui::Frame::NONE
        .fill(if enabled {
            Color32::from_rgb(17, 22, 36)
        } else {
            Color32::from_rgb(13, 16, 26)
        })
        .stroke(egui::Stroke::new(
            if enabled { 1.2_f32 } else { 0.9_f32 },
            if enabled {
                accent.gamma_multiply(0.75)
            } else {
                Color32::from_rgb(32, 40, 58)
            },
        ))
        .corner_radius(6.0)
        .inner_margin(7.0);
    frame.show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        add_contents(ui);
    });
    ui.add_space(4.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, PointerButton, RawInput};

    /// Draw many sliders in a panel with or without a notice. Returns where they are.
    fn draw(ctx: &egui::Context, has_notice: bool, values: &mut [f32; 20], events: Vec<Event>) -> Vec<egui::Rect> {
        let mut rects = Vec::new();
        let screen_rect = Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(300.0, 300.0)));
        let _ = ctx.run(RawInput { screen_rect, events, ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let notices = |_: &mut _, ui: &mut Ui| {
                    if has_notice {
                        notice(ui, "slow", WARN);
                    }
                };
                scroll_above_notices(ui, values, notices, |values, ui| {
                    for value in values {
                        rects.push(ui.add(egui::Slider::new(value, 0.0..=1.0).show_value(false)).rect);
                    }
                });
            });
        });
        rects
    }

    #[test]
    fn test_notices_do_not_move_anything_or_end_a_drag() {
        let button = |pos, pressed| {
            Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Default::default() }
        };
        for (had_notice, scrolled) in [(false, 0.0), (true, 0.0), (false, -1000.0), (true, -1000.0)] {
            let (ctx, mut values) = (egui::Context::default(), [0.0; 20]);
            let wheel = Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, scrolled),
                modifiers: Default::default(),
            };
            // There was a notice before.
            draw(&ctx, true, &mut values, vec![Event::PointerMoved(pos2(100.0, 100.0))]);
            draw(&ctx, had_notice, &mut values, vec![wheel]);
            for _ in 0..60 {
                draw(&ctx, had_notice, &mut values, vec![]);
            }
            let rects = draw(&ctx, had_notice, &mut values, vec![]);
            let (i, rect) = rects.iter().enumerate().find(|(_, r)| r.top() > 60.0).unwrap();
            let at = |share: f32| pos2(egui::lerp(rect.x_range(), share), rect.center().y);
            draw(&ctx, had_notice, &mut values, vec![Event::PointerMoved(at(0.3))]);
            draw(&ctx, had_notice, &mut values, vec![button(at(0.3), true)]);
            draw(&ctx, had_notice, &mut values, vec![Event::PointerMoved(at(0.5))]);
            // It appears or goes away now.
            for share in [0.6, 0.7, 0.8] {
                assert_eq!(draw(&ctx, !had_notice, &mut values, vec![Event::PointerMoved(at(share))]), rects);
                assert!((values[i] - share).abs() < 0.08, "{} and not {share}", values[i]);
            }
            draw(&ctx, !had_notice, &mut values, vec![button(at(0.8), false)]);
            assert_eq!(draw(&ctx, !had_notice, &mut values, vec![]), rects);
        }
    }

    #[test]
    fn test_the_first_change_in_a_section_does_not_end_a_drag() {
        let (ctx, mut value) = (egui::Context::default(), 0.0);
        open_section(&ctx, "None");
        let mut frame = |events: Vec<Event>| {
            let mut rect = egui::Rect::NOTHING;
            let screen_rect = Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(300.0, 300.0)));
            let _ = ctx.run(RawInput { screen_rect, events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    Section::new("None").settings("", value > 0.0).show(ui, |ui| {
                        rect = ui.add(egui::Slider::new(&mut value, 0.0..=1.0).show_value(false)).rect;
                    });
                });
            });
            (rect, value)
        };
        for _ in 0..30 {
            frame(vec![]);
        }
        let (rect, _) = frame(vec![]);
        let at = |share: f32| pos2(egui::lerp(rect.x_range(), share), rect.center().y);
        frame(vec![Event::PointerMoved(at(0.3))]);
        let modifiers = Default::default();
        frame(vec![Event::PointerButton { pos: at(0.3), button: PointerButton::Primary, pressed: true, modifiers }]);
        for share in [0.4, 0.6, 0.8] {
            let (_, value) = frame(vec![Event::PointerMoved(at(share))]);
            assert!((value - share).abs() < 0.08, "{value}, not {share}");
        }
    }

    #[test]
    fn test_both_ends_of_a_range_can_be_dragged() {
        let ctx = egui::Context::default();
        let mut bounds = [0.0, 10.0];
        let mut frame = |events: Vec<Event>| {
            // As with an exposure for 5.
            let now = 5.0_f32.max(bounds[0]).min(bounds[1]);
            let screen_rect = Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(320.0, 300.0)));
            let _ = ctx.run(RawInput { screen_rect, events, ..Default::default() }, |ctx| {
                egui::Area::new("test".into()).fixed_pos(Pos2::ZERO).show(ctx, |ui| {
                    ui.set_width(315.0);
                    let top = ui.cursor().top();
                    range_slider(ui, "None", ["", "", ""], 0.0..=10.0, &mut bounds, now, |_, v| format!("{v:.1}"));
                    let bottom = ui.min_rect().bottom();
                    assert!(top < bottom);
                    ui.data_mut(|d| d.insert_temp("bottom".into(), bottom));
                });
            });
            bounds
        };
        frame(vec![]);
        frame(vec![]);
        let y = ctx.data(|d| d.get_temp::<f32>("bottom".into())).unwrap() - 9.0;
        // The rail is 300 points long.
        let at = |v: f32| pos2(7.5 + 30.0 * v, y);
        let button = |v, pressed| {
            Event::PointerButton { pos: at(v), button: PointerButton::Primary, pressed, modifiers: Default::default() }
        };
        let mut drag = |from: f32, to: f32| {
            frame(vec![Event::PointerMoved(at(from))]);
            frame(vec![button(from, true)]);
            frame(vec![Event::PointerMoved(at((from + to) / 2.0))]);
            frame(vec![Event::PointerMoved(at(to))]);
            frame(vec![button(to, false)])
        };
        assert_eq!(drag(10.0, 7.0), [0.0, 7.0]);
        assert_eq!(drag(0.0, 3.0), [3.0, 7.0]);
        // It pushes the other one, and both can be pulled apart again.
        assert_eq!(drag(7.0, 2.0), [2.0, 2.0]);
        assert_eq!(drag(2.0, 8.0), [2.0, 8.0]);
        assert_eq!(drag(2.0, 9.0), [9.0, 9.0]);
        assert_eq!(drag(9.0, 4.0), [4.0, 9.0]);
        // What applies now is at 5, and sets both.
        assert_eq!(drag(5.0, 6.0), [6.0, 6.0]);
        assert_eq!(drag(6.0, 9.0), [6.0, 9.0]);
    }
}
