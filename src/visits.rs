//! Places worth a visit, with a flight that shows where they are and a short story about each. The camera pulls back
//! until the place it leaves and the one it goes to are both in view, and turns slowly around that one.

use crate::gaia3d::{Camera3DAnimation, Gaia3DState, Landmark3D, Landmark3DKind};
use crate::i18n::t;
use crate::panel::{BUSY, DIM, TEXT};
use crate::wcs::Vec3;
use egui::{Align2, Color32, RichText};

pub struct Stop {
    /// Of the landmark.
    id: &'static str,
    /// In English.
    pub story: &'static str,
    /// Distance of the camera in parsecs, unless the usual one for such a landmark is good.
    from: Option<f64>,
}

/// From near to far.
pub const STOPS: &[Stop] = &[
    Stop { id: "alpha_cen", from: Some(6.0), story: "Our nearest neighbors. Their light needs 4 years to us. Voyager 1 would need 75,000" },
    Stop { id: "hyades", from: None, story: "The nearest star cluster. Its stars were born together 650 million years ago, and still travel together" },
    Stop { id: "pleiades", from: None, story: "Young stars: when they lit up, dinosaurs were already walking on Earth" },
    Stop { id: "Ori", from: Some(750.0), story: "Orion from the side. Its stars only look like neighbors from Earth: some are several times as far away as others" },
    Stop { id: "m7", from: Some(420.0), story: "Two clusters that are side by side in our sky, M7 and M6. From here you can see that M6 is much farther away" },
    Stop { id: "orion_m42", from: None, story: "The nearest place where many massive stars are born. The map has only stars, so you see the newborn ones without their glowing gas" },
    Stop { id: "double_cluster", from: None, story: "Two clusters that really are side by side. They are only 14 million years old, and many of their stars will explode" },
    Stop { id: "carina_ngc3372", from: None, story: "Home of Eta Carinae, one of the heaviest stars known. In 1843 it was the second brightest star in our sky" },
    Stop { id: "solar_system", from: Some(6000.0), story: "Back home, from far away. This cloud of stars is not the whole Milky Way: it ends where Gaia can no longer measure distances" },
];

/// Exposure for a view of all stars from outside, which is dim.
const OUTSIDE_EV: f32 = 6.0;
/// Seconds at each place before the flight to the next one.
const STAY_S: f64 = 11.0;
/// Radians per second.
const TURN: f64 = 0.045;

pub struct Visit {
    pub stop: usize,
    /// Whether to go on to the next place after a while.
    goes_on: bool,
    /// The camera turns until the user moves it.
    turns: bool,
    /// Exposure at the start and at the end of the flight, and what the user had before.
    exposure: [f32; 3],
    /// When its flight began. Another one ends the visit.
    began: f64,
    arrived: Option<f64>,
    last: f64,
}

impl Stop {
    pub fn landmark<'a>(&self, all: &'a [Landmark3D]) -> Option<(usize, &'a Landmark3D)> {
        all.iter().enumerate().find(|(_, l)| l.id == self.id)
    }
}

/// The middle of the stars of a constellation.
fn middle_of(points: &[Vec3]) -> Vec3 {
    points.iter().fold(Vec3::new(0.0, 0.0, 0.0), |sum, p| sum.add(*p)).scale(1.0 / points.len().max(1) as f64)
}

/// Fly to a place of [`STOPS`], and to the next ones after it if `goes_on`.
pub fn start(state: &mut Gaia3DState, stop: usize, goes_on: bool, now: f64) {
    let Some((index, landmark)) = STOPS[stop].landmark(&state.landmarks) else { return };
    let place = if landmark.kind == Landmark3DKind::Constellation {
        middle_of(&crate::places::facts()[index].figure)
    } else {
        landmark.pos_pc()
    };
    let distance = STOPS[stop].from.unwrap_or_else(|| landmark.ideal_cam_distance());
    // From the side, so that it is clear how far away it is.
    let yaw = if place.norm() < 1.0 { -0.78 } else { place.y.atan2(place.x) - 1.1 };
    let mut flight = Camera3DAnimation::with_context(&state.camera, place, distance, yaw, 0.38, now);
    flight.duration *= 1.6;
    state.animation = Some(flight);
    state.selected_star = None;
    state.selected_landmark = Some(index);
    // They would hide what is on the way.
    (state.settings.use_dist_cutoff, state.settings.use_focus_cutoff) = (false, false);
    let ev = state.settings.exposure_ev;
    // Unless the user has changed it since.
    let usual = state.visit.as_ref().map(|v| v.exposure).filter(|e| e[1] == ev).map_or(ev, |e| e[2]);
    let is_outside = distance > 3_000.0;
    let exposure = [ev, if is_outside { usual.max(OUTSIDE_EV) } else { usual }, usual];
    state.visit = Some(Visit { stop, goes_on, turns: true, exposure, began: now, arrived: None, last: now });
}

/// Let the visit go on. `is_steered` is while the user moves the camera.
pub fn step(ctx: &egui::Context, state: &mut Gaia3DState, is_steered: bool, now: f64) {
    let Some(visit) = &mut state.visit else { return };
    if is_steered {
        (visit.turns, visit.goes_on) = (false, false);
    }
    if let Some(flight) = &state.animation {
        if flight.start_time != visit.began {
            state.visit = None;
        } else if visit.exposure[0] != visit.exposure[1] {
            let part = ((now - flight.start_time) / flight.duration).clamp(0.0, 1.0) as f32;
            state.settings.exposure_ev = egui::lerp(visit.exposure[0]..=visit.exposure[1], part);
        }
        return;
    }
    let dt = (now - visit.last).clamp(0.0, 0.05);
    visit.last = now;
    if visit.arrived.is_none() && !is_steered {
        state.settings.exposure_ev = visit.exposure[1];
    }
    let arrived = *visit.arrived.get_or_insert(now);
    if visit.goes_on && now - arrived > STAY_S {
        let next = visit.stop + 1;
        if next < STOPS.len() {
            start(state, next, true, now);
            ctx.request_repaint();
            return;
        }
        visit.goes_on = false;
    }
    if visit.turns {
        state.camera.yaw += TURN * dt;
        let cap = state.settings.fps_cap();
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(if cap > 0.0 { 1.0 / cap as f64 } else { 0.0 }));
    }
}

/// The story at the bottom of the map.
pub fn card(ctx: &egui::Context, map: egui::Rect, state: &mut Gaia3DState, now: f64) {
    let Some(visit) = &state.visit else { return };
    let (stop, goes_on) = (visit.stop, visit.goes_on);
    let Some((_, landmark)) = STOPS[stop].landmark(&state.landmarks) else { return };
    let mut title = format!("{} {}", landmark.kind.glyph(), t(landmark.short_name));
    if !landmark.kind.is_in_sky() && landmark.dist_pc > 0.0 {
        title += &format!("  •  {}", state.settings.format_dist(landmark.dist_pc));
    }
    let color = landmark.kind.color();
    let (mut to, mut is_closed) = (None, false);
    let area = egui::Area::new(egui::Id::new("visit")).order(egui::Order::Middle);
    area.pivot(Align2::CENTER_BOTTOM).fixed_pos(map.center_bottom() - egui::vec2(0.0, 44.0)).show(ctx, |ui| {
        let frame = egui::Frame::NONE
            .fill(Color32::from_rgba_unmultiplied(12, 16, 28, 225))
            .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(48, 60, 86)))
            .corner_radius(8.0)
            .inner_margin(12.0);
        frame.show(ui, |ui| {
            ui.set_width((map.width() - 60.0).min(430.0));
            crate::panel::row_from_right(ui, |ui| {
                is_closed = ui.small_button("✖").clicked();
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(title).size(14.0).strong().color(color)).truncate());
                });
            });
            ui.add_space(2.0);
            ui.label(RichText::new(t(STOPS[stop].story)).size(12.5).color(TEXT));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(stop > 0, egui::Button::new("◀")).clicked() {
                    to = Some((stop - 1, false));
                }
                if ui.add_enabled(stop + 1 < STOPS.len(), egui::Button::new("▶")).clicked() {
                    to = Some((stop + 1, goes_on));
                }
                let count = RichText::new(format!("{} / {}", stop + 1, STOPS.len())).size(11.0);
                ui.label(count.color(if goes_on { BUSY } else { DIM }));
            });
        });
    });
    if is_closed {
        state.visit = None;
    } else if let Some((stop, goes_on)) = to {
        start(state, stop, goes_on, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_all_stops_exist() {
        let all = crate::gaia3d::all_3d_landmarks();
        for stop in STOPS {
            assert!(stop.landmark(&all).is_some(), "{}", stop.id);
        }
    }

    #[test]
    fn test_flights_show_both_ends_on_the_way() {
        let all = crate::gaia3d::all_3d_landmarks();
        let (_, there) = STOPS[4].landmark(&all).unwrap();
        let mut camera = crate::gaia3d::Camera3D { target: Vec3::new(0.0, 0.0, 0.0), distance: 0.1, ..Default::default() };
        let flight = Camera3DAnimation::with_context(&camera, there.pos_pc(), 60.0, 1.0, 0.4, 0.0);
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 900.0));
        let is_seen = |camera: &crate::gaia3d::Camera3D, p: Vec3| {
            camera.build_view(rect).project(p).is_some_and(|(at, _)| rect.contains(at))
        };
        let mut seen_both = 0;
        for i in 0..=100 {
            flight.apply(&mut camera, flight.duration * i as f64 / 100.0);
            let (sun, place) = (is_seen(&camera, Vec3::new(0.0, 0.0, 0.0)), is_seen(&camera, there.pos_pc()));
            assert!(sun || place || camera.target.norm() < 1.0, "lost at {i}%");
            seen_both += (sun && place) as i32;
        }
        assert!(seen_both > 20, "{seen_both}");
        assert!((camera.distance - 60.0).abs() < 1e-6 && camera.target.sub(there.pos_pc()).norm() < 1e-6);
    }
}
