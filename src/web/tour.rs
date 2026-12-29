//! Interactive `#tour` mode: plays the 3-minute Milky Way film camera script live in the browser
//! with a chapter navigation pane, timeline scrubber, pause-to-explore, and 3D overlays.

use crate::gaia3d::{Camera3D, ErrorBarMode, Gaia3DSettings, Gaia3DState, MissingDataVizMode};
use crate::night_sky::StarGlow;
use crate::wcs::Vec3;
use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Stroke, Vec2};
use std::f64::consts::PI;

pub const LENGTH: f64 = 180.0;
const LY: f64 = 3.26156;
const DEG: f64 = PI / 180.0;

#[derive(Debug, Clone, Copy)]
pub struct Chapter {
    pub slug: &'static str,
    pub label: &'static str,
    pub from: f64,
    pub to: f64,
    /// Where clicking the chapter jumps to (past the fade-from-black so it appears immediately).
    pub jump: f64,
}

pub const CHAPTERS: &[Chapter] = &[
    Chapter { slug: "earth", label: "Night Sky from Earth", from: 0.0, to: 15.0, jump: 0.0 },
    Chapter { slug: "orion", label: "Orion & Nebula", from: 15.0, to: 41.0, jump: 16.0 },
    Chapter { slug: "pleiades", label: "Hyades & Pleiades", from: 41.0, to: 68.0, jump: 42.0 },
    Chapter { slug: "m7", label: "Ptolemy's Cluster (M7)", from: 68.0, to: 88.0, jump: 69.0 },
    Chapter { slug: "double", label: "The Double Cluster", from: 88.0, to: 108.0, jump: 89.0 },
    Chapter { slug: "omega", label: "Omega Centauri", from: 108.0, to: 134.0, jump: 109.0 },
    Chapter { slug: "dust", label: "Behind the Dust", from: 134.0, to: 151.0, jump: 135.0 },
    Chapter { slug: "galaxy", label: "Out of the Milky Way", from: 151.0, to: LENGTH, jump: 151.5 },
];

/// Camera & visual state for one instant `t` of the film.
#[derive(Debug, Clone, Copy)]
pub struct TourShot {
    pub eye: Vec3,
    pub look: Vec3,
    pub fov: f64,
    pub ev: f64,
    /// `0.0` = with dust, `1.0` = without dust (sweeps `0..1` during `t = 141..146`).
    pub nodust: f64,
    /// Fade brightness (`0.0` = black, `1.0` = full).
    pub light: f64,
}

impl TourShot {
    pub fn apply_to_camera(&self, cam: &mut Camera3D) {
        let back = self.eye.sub(self.look);
        let d = back.norm().max(1e-6);
        let pitch = (back.z / d).clamp(-1.0, 1.0).asin();
        let yaw = (-back.y).atan2(-back.x);
        cam.target = self.look;
        cam.distance = d;
        cam.yaw = yaw;
        cam.pitch = pitch;
        cam.fov_deg = self.fov.clamp(15.0, 110.0);
    }
}

fn from_galactic(l_deg: f64, b_deg: f64, d: f64) -> Vec3 {
    let (l, b) = (l_deg * DEG, b_deg * DEG);
    Vec3::new(d * b.cos() * l.cos(), d * b.cos() * l.sin(), d * b.sin())
}

fn from_sky(ra_deg: f64, dec_deg: f64, d: f64) -> Vec3 {
    let (ra, dec) = (ra_deg * DEG, dec_deg * DEG);
    let v = [dec.cos() * ra.cos(), dec.cos() * ra.sin(), dec.sin()];
    const M: [[f64; 3]; 3] = [
        [-0.0548755604, -0.8734370902, -0.4838350155],
        [0.4941094279, -0.4448296300, 0.7469822445],
        [-0.8676661490, -0.1980763734, 0.4559837762],
    ];
    let row = |r: [f64; 3]| d * (r[0] * v[0] + r[1] * v[1] + r[2] * v[2]);
    Vec3::new(row(M[0]), row(M[1]), row(M[2]))
}

fn smooth(a: f64, b: f64, t: f64) -> f64 {
    let x = ((t - a) / (b - a)).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn during(a: f64, b: f64, t: f64, soft: f64) -> f64 {
    smooth(a, a + soft, t) * (1.0 - smooth(b - soft, b, t))
}

fn mix_f64(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn mix_v3(a: Vec3, b: Vec3, t: f64) -> Vec3 {
    Vec3::new(mix_f64(a.x, b.x, t), mix_f64(a.y, b.y, t), mix_f64(a.z, b.z, t))
}

fn curve1(keys: &[(f64, f64)], t: f64) -> f64 {
    let n = keys.len();
    let t = t.clamp(keys[0].0, keys[n - 1].0);
    let mut i = 0;
    while i < n - 2 && t > keys[i + 1].0 {
        i += 1;
    }
    let slope = |j: usize| {
        if j == 0 {
            (keys[1].1 - keys[0].1) / (keys[1].0 - keys[0].0)
        } else if j == n - 1 {
            (keys[j].1 - keys[j - 1].1) / (keys[j].0 - keys[j - 1].0)
        } else {
            (keys[j + 1].1 - keys[j - 1].1) / (keys[j + 1].0 - keys[j - 1].0)
        }
    };
    let h = keys[i + 1].0 - keys[i].0;
    let x = (t - keys[i].0) / h;
    let (x2, x3) = (x * x, x * x * x);
    (2.0 * x3 - 3.0 * x2 + 1.0) * keys[i].1
        + (x3 - 2.0 * x2 + x) * h * slope(i)
        + (3.0 * x2 - 2.0 * x3) * keys[i + 1].1
        + (x3 - x2) * h * slope(i + 1)
}

fn curve3(keys: &[(f64, [f64; 3])], t: f64) -> [f64; 3] {
    let mut out = [0.0; 3];
    for c in 0..3 {
        let k1: Vec<(f64, f64)> = keys.iter().map(|&(ti, v)| (ti, v[c])).collect();
        out[c] = curve1(&k1, t);
    }
    out
}

fn around(place: Vec3, keys: &[(f64, f64, f64, f64)], t: f64) -> (Vec3, Vec3) {
    let log_keys: Vec<(f64, [f64; 3])> =
        keys.iter().map(|&(ti, d, s, u)| (ti, [d.ln(), s, u])).collect();
    let [ln_d, side, up] = curve3(&log_keys, t);
    let u = place.normalize();
    let l = u.y.atan2(u.x) / DEG + side;
    let b = u.z.clamp(-1.0, 1.0).asin() / DEG + up;
    let eye = place.sub(from_galactic(l, b, ln_d.exp()));
    (eye, place)
}

fn seen_from(place: Vec3, eye: Vec3) -> (f64, f64, f64) {
    let u = place.normalize();
    let v = place.sub(eye);
    let d = v.norm();
    let side = (v.y.atan2(v.x) - u.y.atan2(u.x)) / DEG;
    let up = ((v.z / d).clamp(-1.0, 1.0).asin() - u.z.clamp(-1.0, 1.0).asin()) / DEG;
    (d, side, up)
}

fn origin() -> Vec3 { Vec3::new(0.0, 0.0, 0.0) }
fn center() -> Vec3 { from_galactic(0.0, 0.0, 8122.0) }
fn hyades() -> Vec3 { from_sky(66.79, 16.78, 46.4) }
fn pleiades() -> Vec3 { from_sky(56.75, 24.12, 135.3) }
fn nebula() -> Vec3 { from_sky(83.822, -5.391, 390.0) }
fn m7() -> Vec3 { from_sky(268.45, -34.8, 276.2) }
fn double_cluster() -> Vec3 { from_sky(35.13, 57.14, 2258.0) }
fn omega_centauri() -> Vec3 { from_sky(201.697, -47.48, 5430.0) }

/// Exact port of `tools/film/scenes.mjs::at(t)`.
pub fn shot_at(t: f64) -> TourShot {
    let t = t.clamp(0.0, LENGTH);
    let fade = |soft: f64, x: f64| if soft <= 0.0 { 1.0 } else { smooth(0.0, soft, x) };

    if t < 15.0 {
        let l = curve1(&[(0.0, 32.0), (15.0, -4.0)], t);
        let b = curve1(&[(0.0, 9.0), (15.0, 3.0)], t);
        TourShot {
            eye: origin(),
            look: from_galactic(l, b, 100.0),
            fov: curve1(&[(0.0, 72.0), (15.0, 62.0)], t),
            ev: curve1(&[(0.0, 4.0), (6.0, 5.0), (15.0, 5.4)], t),
            nodust: 0.0,
            light: fade(2.5, t) * fade(0.7, 15.0 - t),
        }
    } else if t < 41.0 {
        let neb = nebula();
        let end_dir = Vec3::new(-215.0, 20.0, -20.0).sub(neb).normalize();
        let end_eye = neb.add(end_dir.scale(24.0));
        let p = curve3(
            &[
                (18.0, [0.0, 0.0, 0.0]),
                (28.0, [-85.0, 95.0, 40.0]),
                (34.0, [-215.0, 20.0, -20.0]),
                (41.0, [end_eye.x, end_eye.y, end_eye.z]),
            ],
            t,
        );
        let eye = Vec3::new(p[0], p[1], p[2]).scale(smooth(18.0, 22.0, t));
        let look = mix_v3(Vec3::new(-200.0, -88.0, -66.0), neb, smooth(25.0, 36.0, t));
        TourShot {
            eye,
            look,
            fov: curve1(&[(15.0, 40.0), (21.0, 38.0), (28.0, 52.0), (41.0, 46.0)], t),
            ev: curve1(&[(15.0, 4.6), (28.0, 4.8), (41.0, 5.0)], t),
            nodust: 0.0,
            light: fade(0.7, t - 15.0) * fade(0.7, 41.0 - t),
        }
    } else if t < 68.0 {
        let hya = hyades();
        let ple = pleiades();
        let u = hya.normalize();
        let side = u.cross(Vec3::new(0.0, 0.0, 1.0)).normalize();
        let start = seen_from(ple, hya.sub(u.scale(34.0)));
        let pass = seen_from(ple, hya.sub(u.scale(5.0)).add(side.scale(3.0)));
        let (eye, _) = around(
            ple,
            &[
                (41.0, start.0, start.1, start.2),
                (50.0, pass.0, pass.1, pass.2),
                (58.0, 27.0, 4.0, 2.0),
                (63.0, 13.0, 16.0, 7.0),
                (68.0, 9.0, 36.0, 14.0),
            ],
            t,
        );
        let look = mix_v3(hya.add(ple.sub(hya).normalize().scale(12.0)), ple, smooth(44.0, 54.0, t));
        TourShot {
            eye,
            look,
            fov: 50.0,
            ev: curve1(&[(41.0, 5.0), (51.0, 5.2), (68.0, 5.2)], t),
            nodust: 0.0,
            light: fade(0.7, t - 41.0) * fade(0.7, 68.0 - t),
        }
    } else if t < 88.0 {
        let (eye, look) = around(
            m7(),
            &[(68.0, 90.0, -6.0, 4.0), (78.0, 24.0, 6.0, -4.0), (88.0, 13.0, 42.0, -16.0)],
            t,
        );
        TourShot {
            eye,
            look,
            fov: 52.0,
            ev: curve1(&[(68.0, 5.3), (88.0, 5.3)], t),
            nodust: 0.0,
            light: fade(0.7, t - 68.0) * fade(0.7, 88.0 - t),
        }
    } else if t < 108.0 {
        let (eye, look) = around(
            double_cluster(),
            &[(88.0, 1500.0, 1.0, 0.0), (98.0, 420.0, 0.0, 0.0), (108.0, 120.0, -5.0, 3.0)],
            t,
        );
        TourShot {
            eye,
            look,
            fov: 42.0,
            ev: curve1(&[(88.0, 7.4), (98.0, 7.0), (108.0, 6.0)], t),
            nodust: 0.0,
            light: fade(0.7, t - 88.0) * fade(0.7, 108.0 - t),
        }
    } else if t < 134.0 {
        let (eye, look) = around(
            omega_centauri(),
            &[(108.0, 4300.0, 0.0, 0.0), (120.0, 1100.0, 0.0, 0.0), (134.0, 230.0, 0.0, 0.0)],
            t,
        );
        TourShot {
            eye,
            look,
            fov: 40.0,
            ev: curve1(&[(108.0, 8.0), (120.0, 8.0), (134.0, 7.0)], t),
            nodust: 0.0,
            light: fade(0.7, t - 108.0) * fade(0.7, 134.0 - t),
        }
    } else if t < 151.0 {
        let s = 1.0 - smooth(127.0, 151.0, t);
        let nodust = if t < 141.0 {
            0.0
        } else if t > 146.0 {
            1.0
        } else {
            smooth(141.0, 146.0, t)
        };
        TourShot {
            eye: origin(),
            look: from_galactic(7.0 * s, 2.0 * s, 100.0),
            fov: curve1(&[(134.0, 72.0), (151.0, 60.0)], t),
            ev: 4.8,
            nodust,
            light: fade(0.7, t - 134.0),
        }
    } else {
        let x = smooth(151.0, 170.0, t) * 0.97 + 0.03 * smooth(164.0, 184.0, t);
        let h = mix_f64(4.0_f64.ln(), 14000.0_f64.ln(), x).exp() - 4.0;
        let dir = mix_v3(Vec3::new(-0.55, 0.1, 0.8), Vec3::new(0.2, 0.0, 1.0), smooth(157.0, 172.0, t))
            .normalize();
        let eye = dir.scale(h);
        let look = mix_v3(center(), Vec3::new(3100.0, 0.0, 0.0), smooth(158.5, 172.0, t));
        TourShot {
            eye,
            look,
            fov: 60.0,
            ev: curve1(&[(151.0, 4.8), (159.0, 5.0), (166.0, 6.4), (170.0, 6.8), (180.0, 6.8)], t),
            nodust: 1.0,
            light: fade(2.0, LENGTH - t),
        }
    }
}

pub fn chapter_index_at(t: f64) -> usize {
    CHAPTERS.iter().position(|c| t < c.to).unwrap_or(CHAPTERS.len() - 1)
}

/// Parse `#tour`, `#tour=<slug>`, or `#tour=<seconds>` into a starting timestamp.
pub fn parse_tour_fragment(fragment: &str) -> Option<f64> {
    let f = fragment.trim().trim_start_matches('#');
    if f.eq_ignore_ascii_case("tour") {
        return Some(0.0);
    }
    let val = f.strip_prefix("tour=").or_else(|| f.strip_prefix("TOUR="))?;
    let val = val.split('&').next().unwrap_or(val).trim();
    if val.is_empty() {
        return Some(0.0);
    }
    if let Some(sec) = val.parse::<f64>().ok().filter(|sec| sec.is_finite()) {
        return Some(sec.clamp(0.0, LENGTH));
    }
    let low = val.to_ascii_lowercase();
    match low.as_str() {
        "hyades" => Some(42.0),
        "pleiades" => Some(53.0),
        "nebula" | "orion-nebula" => Some(33.0),
        "omega-centauri" => Some(109.0),
        "nodust" | "no-dust" => Some(142.5),
        "overview" => Some(162.0),
        _ => CHAPTERS.iter().find(|c| c.slug == low).map(|c| c.jump),
    }
}

/// What the user had before the tour.
struct Saved {
    settings: Gaia3DSettings,
    without_dust: bool,
    sidebar_open: bool,
}

/// Show stars as the film does. Limits that hide stars, or lines and labels for exploring, would spoil it.
fn film_look(s: &mut Gaia3DSettings) {
    s.realistic_photometry = true;
    s.night_mag_limit = None;
    s.night_fade = false;
    s.night_glow = StarGlow::Round;
    s.night_glow_strength = 0.6;
    s.missing_viz_mode = MissingDataVizMode::Off;
    s.error_bar_mode = ErrorBarMode::Off;
    s.use_dist_cutoff = false;
    s.use_focus_cutoff = false;
    // No limit.
    s.max_plx_rel_err_pct = 20.0;
    s.transverse_jitter_experiment = false;
    s.show_data_end = false;
    s.show_landmarks = false;
    s.show_constellations = false;
    s.show_galactic_grid = false;
    s.show_cutoff_rings = false;
    s.show_m7_guide = false;
    s.show_hud = false;
}

/// Give back what [`film_look`] has changed. Whatever else the user has changed during the tour stays, and so does the
/// exposure, because the camera stays where the tour has left it.
fn undo_film_look(s: &mut Gaia3DSettings, before: &Gaia3DSettings) {
    let mut looks = before.clone();
    film_look(&mut looks);
    macro_rules! give_back {
        ($($field:ident),*) => { $(if s.$field == looks.$field { s.$field = before.$field; })* };
    }
    give_back!(
        realistic_photometry, night_mag_limit, night_fade, night_glow, night_glow_strength, missing_viz_mode,
        error_bar_mode, use_dist_cutoff, use_focus_cutoff, max_plx_rel_err_pct, transverse_jitter_experiment,
        show_data_end, show_landmarks, show_constellations, show_galactic_grid, show_cutoff_rings, show_m7_guide,
        show_hud
    );
}

pub struct TourPlayer {
    pub active: bool,
    pub playing: bool,
    pub t: f64,
    pub show_captions: bool,
    pub pane_open: bool,
    pub user_paused: bool,
    last_now: Option<f64>,
    last_chapter: Option<usize>,
    saved: Option<Saved>,
}

impl Default for TourPlayer {
    fn default() -> Self {
        Self {
            active: false,
            playing: false,
            t: 0.0,
            show_captions: true,
            pane_open: true,
            user_paused: false,
            last_now: None,
            last_chapter: None,
            saved: None,
        }
    }
}

impl TourPlayer {
    /// `is_narrow` is for screens where the list of chapters would cover most of the map.
    pub fn start(&mut self, t: f64, state: &mut Gaia3DState, sidebar_open: &mut bool, is_narrow: bool) {
        if !self.active {
            self.saved = Some(Saved {
                settings: state.settings.clone(),
                without_dust: state.dr4.wants_no_dust(),
                sidebar_open: *sidebar_open,
            });
            film_look(&mut state.settings);
            *sidebar_open = false;
        }
        self.active = true;
        self.pane_open = !is_narrow;
        self.seek(t, true);
    }

    pub fn stop(&mut self, state: &mut Gaia3DState, sidebar_open: &mut bool) {
        self.active = false;
        self.playing = false;
        self.user_paused = false;
        self.last_now = None;
        self.last_chapter = None;
        if let Some(saved) = self.saved.take() {
            undo_film_look(&mut state.settings, &saved.settings);
            state.set_without_dust(saved.without_dust);
            *sidebar_open = saved.sidebar_open;
        }
    }

    /// The user has taken over the camera.
    pub fn explore(&mut self) {
        self.playing = false;
        self.user_paused = true;
        self.last_now = None;
    }

    /// Stop or go on, or play it again from the end. Returns whether the camera has to jump.
    pub fn toggle(&mut self) -> bool {
        if self.t >= LENGTH - 0.1 {
            self.seek(0.0, true);
            return true;
        }
        self.playing = !self.playing;
        self.user_paused = false;
        self.last_now = None;
        // The user can have moved the camera, and then it jumps back.
        self.last_chapter = None;
        false
    }

    pub fn seek(&mut self, t: f64, play: bool) {
        self.t = t.clamp(0.0, LENGTH);
        self.playing = play;
        self.user_paused = false;
        self.last_now = None;
        self.last_chapter = None;
    }

    /// Advance the clock (if playing and stars are open) and return `(shot, jumped_cut)`.
    pub fn step(&mut self, now: f64, stars_ready: bool) -> (TourShot, bool) {
        if self.playing && stars_ready {
            if let Some(prev) = self.last_now {
                // Enough for the lowest frame rate that the user can choose. After longer pauses, it goes on where it was.
                let dt = (now - prev).clamp(0.0, 0.5);
                self.t += dt;
                if self.t >= LENGTH {
                    self.t = LENGTH;
                    self.playing = false;
                }
            }
            self.last_now = Some(now);
        } else {
            self.last_now = None;
        }
        let ch = chapter_index_at(self.t);
        // Only t=151 (chapter 6 -> 7) has a continuous camera; every other chapter jump is a hard cut.
        let jumped = match self.last_chapter {
            None => true,
            Some(prev) => prev != ch && !(prev == 6 && ch == 7),
        };
        self.last_chapter = Some(ch);
        (shot_at(self.t), jumped)
    }

    pub fn current_hash(&self) -> String {
        if self.t < 1.0 {
            "tour".to_string()
        } else {
            format!("tour={}", CHAPTERS[chapter_index_at(self.t)].slug)
        }
    }
}

/// Actions requested from the chapter navigation pane.
#[derive(Default)]
pub struct TourUiActions {
    pub exit: bool,
    pub copy_tour_link: bool,
    pub sought: bool,
}

fn format_mmss(sec: f64) -> String {
    let s = sec.round().max(0.0) as u32;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Right-side chapter navigation & playback pane.
pub fn chapter_pane(
    ctx: &egui::Context,
    tour: &mut TourPlayer,
    stars_ready: bool,
    loading_chunks: usize,
) -> TourUiActions {
    let mut actions = TourUiActions::default();
    if !tour.active || !tour.pane_open {
        return actions;
    }

    let cur_ch = chapter_index_at(tour.t);
    let gold = Color32::from_rgb(255, 212, 112);
    let dim = Color32::from_rgb(155, 175, 200);
    let active_bg = Color32::from_rgba_unmultiplied(255, 208, 105, 36);
    let active_stroke = Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 212, 112, 150));

    use crate::i18n::t;
    egui::SidePanel::right("tour_chapters")
        .resizable(false)
        .default_width(236.0)
        .min_width(210.0)
        .max_width(260.0)
        .show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(t("★ FILM TOUR")).size(14.0).strong().color(gold));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("×").on_hover_text(t("Exit Film Tour")).clicked() {
                        actions.exit = true;
                    }
                    if ui.small_button(t("Hide")).on_hover_text(t("Collapse chapter pane")).clicked() {
                        tour.pane_open = false;
                    }
                });
            });
            ui.separator();
            ui.add_space(4.0);

            // Transport controls: Prev / Play-Pause / Next
            ui.horizontal(|ui| {
                if ui.button("⏮").on_hover_text(t("Previous chapter")).clicked() {
                    let target = if cur_ch > 0 { CHAPTERS[cur_ch - 1].jump } else { 0.0 };
                    tour.seek(target, true);
                    actions.sought = true;
                }
                let play_label = if tour.playing {
                    t("⏸ Pause")
                } else if tour.t >= LENGTH - 0.1 {
                    t("↺ Replay")
                } else {
                    t("▶ Play")
                };
                if ui.button(RichText::new(play_label).strong()).clicked() {
                    actions.sought |= tour.toggle();
                }
                if ui.button("⏭").on_hover_text(t("Next chapter")).clicked() {
                    let next = (cur_ch + 1).min(CHAPTERS.len() - 1);
                    tour.seek(CHAPTERS[next].jump, true);
                    actions.sought = true;
                }
            });

            ui.add_space(4.0);
            // Timeline scrubber
            let mut t_slider = tour.t;
            let slider = egui::Slider::new(&mut t_slider, 0.0..=LENGTH)
                .show_value(false)
                .trailing_fill(true);
            let resp = ui.add_sized([ui.available_width(), 18.0], slider);
            if resp.changed() {
                tour.seek(t_slider, tour.playing);
                actions.sought = true;
            }
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{} / {}", format_mmss(tour.t), format_mmss(LENGTH)))
                        .monospace()
                        .size(11.0)
                        .color(dim),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let status = if !stars_ready {
                        (t("Loading stars…"), Color32::from_rgb(120, 225, 255))
                    } else if tour.user_paused {
                        (t("Exploring (paused)"), gold)
                    } else if !tour.playing {
                        (t("Paused"), dim)
                    } else if loading_chunks > 0 {
                        (t("Streaming…"), Color32::from_rgb(120, 225, 255))
                    } else {
                        (t("Playing"), Color32::from_rgb(135, 195, 165))
                    };
                    ui.label(RichText::new(status.0).size(10.5).color(status.1));
                });
            });

            ui.add_space(6.0);
            ui.label(RichText::new(t("CHAPTERS")).size(10.5).strong().color(dim));
            ui.add_space(2.0);

            egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
                ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
                    for (idx, ch) in CHAPTERS.iter().enumerate() {
                        let is_active = idx == cur_ch;
                        let text = format!("{}  {}", format_mmss(ch.from), t(ch.label));
                        let rt = RichText::new(text)
                            .size(12.5)
                            .color(if is_active { Color32::WHITE } else { Color32::from_rgb(205, 218, 235) });
                        let btn = egui::Button::new(rt)
                            .min_size(Vec2::new(ui.available_width(), 28.0))
                            .fill(if is_active { active_bg } else { Color32::TRANSPARENT })
                            .stroke(if is_active { active_stroke } else { Stroke::NONE });
                        if ui.add(btn).clicked() {
                            tour.seek(ch.jump, true);
                            actions.sought = true;
                        }
                    }
                });
            });

            ui.separator();
            ui.horizontal(|ui| {
                ui.checkbox(&mut tour.show_captions, RichText::new(t("Captions")).size(11.5));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button(t("Copy Chapter Link"))
                        .on_hover_text(t("Copy a link that opens the tour at this chapter"))
                        .clicked()
                    {
                        actions.copy_tour_link = true;
                    }
                });
            });
            ui.label(
                RichText::new(t("Tip: drag or scroll anywhere to pause and explore freely in 3D."))
                    .size(10.5)
                    .color(dim),
            );
        });

    actions
}

struct Caption {
    from: f64,
    to: f64,
    small: &'static str,
    title: Option<&'static str>,
    lines: &'static [&'static str],
}

const CAPTIONS: &[Caption] = &[
    Caption {
        from: 8.6, to: 14.4,
        small: "THE NIGHT SKY FROM EARTH",
        title: None,
        lines: &["Every star in this film is real. ESA's Gaia satellite", "has mapped almost two billion of them."],
    },
    Caption {
        from: 16.0, to: 24.0,
        small: "CONSTELLATION",
        title: Some("Orion"),
        lines: &["From Earth, its stars seem to hang side by side.", "Let's step out of the Solar System…"],
    },
    Caption {
        from: 24.4, to: 31.8,
        small: "CONSTELLATION",
        title: Some("Orion"),
        lines: &["…and the Hunter falls apart. His stars are hundreds of light-years", "behind one another. They only line up as seen from Earth."],
    },
    Caption {
        from: 33.0, to: 40.4,
        small: "STELLAR NURSERY  ·  ABOUT 1,300 LIGHT-YEARS",
        title: Some("Orion Nebula Cluster"),
        lines: &["Its stars are only a few million years old. The map shows", "just the stars: the glowing gas around them is left out."],
    },
    Caption {
        from: 42.0, to: 50.4,
        small: "STAR CLUSTER  ·  150 LIGHT-YEARS",
        title: Some("The Hyades"),
        lines: &["The nearest open cluster to the Sun: hundreds of stars", "born together, about 650 million years ago."],
    },
    Caption {
        from: 53.0, to: 67.4,
        small: "STAR CLUSTER  ·  440 LIGHT-YEARS",
        title: Some("The Pleiades"),
        lines: &["The Seven Sisters are really more than a thousand.", "Hot blue stars that lit up when dinosaurs walked the Earth."],
    },
    Caption {
        from: 69.2, to: 87.4,
        small: "STAR CLUSTER  ·  900 LIGHT-YEARS",
        title: Some("Ptolemy's Cluster (M7)"),
        lines: &["Ptolemy described it almost 1,900 years ago. Behind it, thousands", "of light-years away, glows the center of the Milky Way."],
    },
    Caption {
        from: 89.2, to: 107.4,
        small: "TWIN STAR CLUSTERS  ·  7,500 LIGHT-YEARS",
        title: Some("The Double Cluster"),
        lines: &["Two clusters side by side, only about 14 million years old.", "Many of their blue-white giants outshine the Sun thousands of times."],
    },
    Caption {
        from: 109.4, to: 120.4,
        small: "GLOBULAR CLUSTER  ·  17,700 LIGHT-YEARS",
        title: Some("Omega Centauri"),
        lines: &["The most massive globular cluster of the Milky Way:", "about 10 million stars, most of them some 12 billion years old."],
    },
    Caption {
        from: 121.2, to: 133.4,
        small: "GLOBULAR CLUSTER  ·  17,700 LIGHT-YEARS",
        title: Some("Omega Centauri"),
        lines: &["It may be the heart of a small galaxy", "that the Milky Way swallowed long ago."],
    },
    Caption {
        from: 135.4, to: 142.0,
        small: "BACK HOME, LOOKING AT THE GALACTIC CENTER",
        title: Some("Behind the dust"),
        lines: &["Clouds of dust hide most of our galaxy from us.", "What if we could sweep them away?"],
    },
    Caption {
        from: 142.6, to: 151.4,
        small: "THE SAME VIEW, WITHOUT DUST",
        title: Some("Behind the dust"),
        lines: &["Gaia estimated how much each star is dimmed. Undo that, and the", "galaxy's bright heart appears. Dark patches: too dim even for Gaia."],
    },
    Caption {
        from: 152.6, to: 160.6,
        small: "LEAVING HOME",
        title: Some("Out of the Milky Way"),
        lines: &["The Sun sits inside a thin disk of stars.", "Let's rise above it, thousands of light-years up."],
    },
    Caption {
        from: 161.4, to: 171.4,
        small: "THE BIG PICTURE",
        title: Some("Our map of the galaxy"),
        lines: &["The rays that point at the Sun are not real. The farther away a star is,", "the less sure we are of its distance, so the map smears outwards."],
    },
];

const ORION_STARS: &[(&str, [f64; 3])] = &[
    ("Betelgeuse", [-121.819, -43.827, -20.409]),
    ("Bellatrix", [-68.542, -20.861, -20.481]),
    ("Meissa", [-337.151, -90.667, -74.178]),
    ("Mintaka", [-166.719, -73.726, -58.317]),
    ("Alnilam", [-355.589, -167.419, -121.977]),
    ("Alnitak", [-215.052, -106.997, -71.539]),
    ("Saiph", [-208.367, -143.284, -84.594]),
    ("Rigel", [-187.022, -104.699, -101.065]),
];

const ORION_EDGES: &[(usize, usize)] = &[
    (0, 2), (2, 1), (0, 5), (1, 3), (3, 4), (4, 5), (3, 7), (5, 6), (7, 6),
];

/// Draw Orion 3D lines, place callout markers, distance counter, fade-to-black, and captions on the map. Captions stay
/// above `bottom`, where the stick of touch screens begins.
pub fn draw_overlays(
    painter: &egui::Painter,
    rect: Rect,
    bottom: f32,
    camera: &Camera3D,
    tour: &TourPlayer,
    shot: &TourShot,
) {
    if !tour.active {
        return;
    }
    let t = tour.t;
    let view = camera.build_view(rect);
    let scale = (rect.height() / 1080.0).clamp(0.55, 1.35);

    let with_alpha = |c: Color32, a: f64| -> Color32 {
        Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (c.a() as f64 * a.clamp(0.0, 1.0)).round() as u8)
    };
    let shadow_text = |pos: Pos2, align: Align2, text: &str, size: f32, color: Color32| {
        let font = FontId::proportional(size);
        let shadow = Color32::from_rgba_unmultiplied(0, 0, 0, ((color.a() as f32) * 0.85) as u8);
        painter.text(pos + Vec2::new(1.2, 1.4), align, text, font.clone(), shadow);
        painter.text(pos, align, text, font, color);
    };
    let mark = |p: Vec3, name: &str, alpha: f64, detail: Option<String>, down: bool| {
        if alpha <= 0.01 {
            return;
        }
        let Some((q, _)) = view.project(p) else { return };
        if !rect.shrink2(Vec2::new(24.0, 40.0)).contains(q) {
            return;
        }
        let s = if down { 1.0_f32 } else { -1.0_f32 };
        let k = scale;
        let line_col = with_alpha(Color32::from_rgb(169, 196, 245), alpha * 0.75);
        let p0 = q + Vec2::new(8.0 * k, 8.0 * k * s);
        let p1 = q + Vec2::new(28.0 * k, 28.0 * k * s);
        let p2 = q + Vec2::new(42.0 * k, 28.0 * k * s);
        painter.line_segment([p0, p1], Stroke::new(1.2_f32, line_col));
        painter.line_segment([p1, p2], Stroke::new(1.2_f32, line_col));
        let txt_col = with_alpha(Color32::from_rgb(233, 238, 250), alpha);
        shadow_text(p2 + Vec2::new(6.0 * k, 0.0), Align2::LEFT_CENTER, name, 18.0 * k, txt_col);
        if let Some(d) = detail {
            let sub_col = with_alpha(Color32::from_rgb(205, 218, 240), alpha * 0.8);
            shadow_text(p2 + Vec2::new(6.0 * k, 20.0 * k), Align2::LEFT_CENTER, &d, 14.5 * k, sub_col);
        }
    };

    // 1. Orion 3D constellation lines + star distance markers
    let lines_a = during(16.0, 32.0, t, 1.5);
    if lines_a > 0.01 {
        let stroke = Stroke::new(1.5_f32, with_alpha(Color32::from_rgb(143, 180, 255), lines_a * 0.6));
        for &(i, j) in ORION_EDGES {
            let a = Vec3::new(ORION_STARS[i].1[0], ORION_STARS[i].1[1], ORION_STARS[i].1[2]);
            let b = Vec3::new(ORION_STARS[j].1[0], ORION_STARS[j].1[1], ORION_STARS[j].1[2]);
            if let (Some((pa, _)), Some((pb, _))) = (view.project(a), view.project(b)) {
                painter.line_segment([pa, pb], stroke);
            }
        }
        use crate::i18n::{number, t as tr, tf1};
        let names_a = during(18.0, 31.0, t, 1.0);
        for &(idx, down) in &[(0usize, false), (1, false), (4, false), (7, true)] {
            let (name, arr) = ORION_STARS[idx];
            let p = Vec3::new(arr[0], arr[1], arr[2]);
            let ly = (p.norm() * LY / 10.0).round() * 10.0;
            mark(p, tr(name), names_a, Some(tf1("about {0} light-years", number(ly, 0))), down);
        }
    }

    use crate::i18n::{number, t as tr, tf1};
    // 2. Landmark callouts
    mark(pleiades(), tr("Pleiades"), during(44.0, 52.0, t, 1.0), None, false);
    mark(center(), tr("Center of the Milky Way"), during(72.0, 83.0, t, 1.0), Some(tr("27,000 light-years from us").into()), false);
    mark(center(), tr("Center of the Milky Way"), during(165.0, 171.6, t, 1.0), None, false);
    mark(origin(), tr("The Sun"), during(163.0, 171.6, t, 1.0), Some(tr("You are here").into()), false);

    // 3. Smooth fade-to-black at scene ends (only while actively playing, so pausing never leaves a black screen)
    if tour.playing && shot.light < 0.995 {
        let dark = Color32::from_rgba_unmultiplied(0, 0, 0, ((1.0 - shot.light).clamp(0.0, 1.0) * 255.0) as u8);
        painter.rect_filled(rect, 0.0, dark);
    }

    if !tour.show_captions {
        return;
    }

    let gold = Color32::from_rgb(255, 217, 138);
    let light_blue = Color32::from_rgb(201, 216, 245);
    let body = Color32::from_rgb(233, 238, 250);

    // 4. Opening title card
    let title_a = during(2.0, 8.0, t, 1.2);
    if title_a > 0.01 {
        let cx = rect.center().x;
        let cy = rect.center().y;
        shadow_text(Pos2::new(cx, cy - 68.0 * scale), Align2::CENTER_CENTER, tr("A FLIGHT THROUGH"), 24.0 * scale, with_alpha(light_blue, title_a));
        shadow_text(Pos2::new(cx, cy), Align2::CENTER_CENTER, tr("THE MILKY WAY"), 74.0 * scale, with_alpha(Color32::WHITE, title_a));
        shadow_text(Pos2::new(cx, cy + 58.0 * scale), Align2::CENTER_CENTER, tr("Real stars in 3D, from ESA's Gaia DR4"), 22.0 * scale, with_alpha(gold, title_a * 0.9));
    }

    // 5. Scene captions (bottom-left)
    for c in CAPTIONS {
        let a = during(c.from, c.to, t, 0.8);
        if a <= 0.01 {
            continue;
        }
        let pad_x = (rect.width() * 0.05).clamp(20.0, 72.0);
        let left = rect.left() + pad_x;
        // Translations can be much longer, and phones much narrower.
        let width = (760.0 * scale).min(rect.right() - 30.0 - left).max(80.0);
        let mut parts = vec![(tr(c.small), 15.0, gold, 7.0)];
        parts.extend(c.title.map(|title| (tr(title), 42.0, Color32::WHITE, 6.0)));
        parts.extend(c.lines.iter().map(|line| (tr(line), 21.0, body, 4.0)));
        let parts: Vec<_> = parts
            .into_iter()
            .map(|(text, size, color, gap)| {
                let font = FontId::proportional(size * scale);
                (painter.layout(text.to_owned(), font, Color32::PLACEHOLDER, width), with_alpha(color, a), gap * scale)
            })
            .collect();
        let size = parts.iter().fold(Vec2::ZERO, |size, (text, _, gap)| {
            Vec2::new(size.x.max(text.size().x), size.y + text.size().y + gap)
        });
        let mut at = Pos2::new(left, bottom - (32.0 * scale).max(22.0) - size.y);
        let behind = Rect::from_min_size(at, size).expand2(Vec2::new(14.0, 12.0));
        painter.rect_filled(behind, 8.0, Color32::from_rgba_unmultiplied(6, 9, 16, (145.0 * a) as u8));
        for (text, color, gap) in parts {
            let shadow = Color32::from_rgba_unmultiplied(0, 0, 0, (color.a() as f32 * 0.85) as u8);
            painter.galley(at + Vec2::new(1.2, 1.4), text.clone(), shadow);
            let height = text.size().y;
            painter.galley(at, text, color);
            at.y += height + gap;
        }
    }

    // 6. Distance from the Sun counter (top-right)
    let counter_a = during(15.6, 171.6, t, 1.0) * if tour.playing { shot.light } else { 1.0 };
    if counter_a > 0.01 {
        let far = view.eye.norm() * LY;
        let num = if far < 0.1 {
            "0".to_string()
        } else {
            number(far, if far < 10.0 { 1 } else { 0 })
        };
        let rx = rect.right() - (28.0 * scale).max(16.0);
        let ty = rect.top() + (22.0 * scale).max(14.0);
        shadow_text(Pos2::new(rx, ty), Align2::RIGHT_TOP, tr("DISTANCE FROM THE SUN"), 12.5 * scale, with_alpha(gold, counter_a * 0.8));
        shadow_text(Pos2::new(rx, ty + 18.0 * scale), Align2::RIGHT_TOP, &tf1("{0} light-years", num), 24.0 * scale, with_alpha(body, counter_a * 0.95));
    }

    // 7. End card (hidden if the user paused to roam freely)
    let end_a = if tour.user_paused { 0.0 } else { smooth(171.8, 173.0, t) };
    if end_a > 0.01 {
        let cx = rect.center().x;
        let cy = rect.center().y;
        painter.rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(3, 5, 11, (150.0 * end_a) as u8));
        shadow_text(Pos2::new(cx, cy - 36.0 * scale), Align2::CENTER_CENTER, tr("Now fly anywhere yourself"), 34.0 * scale, with_alpha(light_blue, end_a));
        shadow_text(Pos2::new(cx, cy + 16.0 * scale), Align2::CENTER_CENTER, tr("Pick a chapter on the right, or drag and scroll to explore in 3D."), 22.0 * scale, with_alpha(gold, end_a));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tour_shot_matches_film_script() {
        // Compare against tools/film/scenes.mjs outputs verified earlier.
        let s80 = shot_at(80.0);
        assert!((s80.look.x - 274.628).abs() < 0.05);
        assert!((s80.look.y - (-19.928)).abs() < 0.05);
        assert!((s80.look.z - (-21.647)).abs() < 0.05);
        assert!((s80.eye.sub(s80.look).norm() - 20.289).abs() < 0.05);
        assert!((s80.ev - 5.3).abs() < 1e-6);

        let s130 = shot_at(130.0);
        assert!((s130.look.x - 3308.515).abs() < 0.5);
        assert!((s130.eye.sub(s130.look).norm() - 359.434).abs() < 0.5);

        let s148 = shot_at(148.0);
        assert!((s148.nodust - 1.0).abs() < 1e-6);

        let s171 = shot_at(171.0);
        assert!((s171.eye.sub(s171.look).norm() - 11571.588).abs() < 1.0);
    }

    #[test]
    fn test_the_film_look_is_undone_but_not_what_the_user_did() {
        let mut before = Gaia3DSettings { use_focus_cutoff: true, night_mag_limit: Some(9.0), ..Default::default() };
        before.night_glow = StarGlow::Webb;
        let mut now = before.clone();
        film_look(&mut now);
        assert!(!now.use_focus_cutoff && now.night_mag_limit.is_none());
        now.night_glow = StarGlow::Hubble;
        undo_film_look(&mut now, &before);
        assert!(now.use_focus_cutoff && now.show_cutoff_rings == before.show_cutoff_rings);
        assert_eq!((now.night_mag_limit, now.night_glow), (Some(9.0), StarGlow::Hubble));
    }

    #[test]
    fn test_the_user_can_explore_after_the_end() {
        let mut tour = TourPlayer { active: true, ..Default::default() };
        tour.seek(LENGTH - 0.2, true);
        for i in 0..5 {
            tour.step(i as f64 * 0.2, true);
        }
        assert!(!tour.playing && !tour.user_paused);
        tour.explore();
        assert!(tour.user_paused);
        assert!(tour.toggle() && tour.playing && !tour.user_paused);
    }

    #[test]
    fn tour_fragment_parsing() {
        assert_eq!(parse_tour_fragment("tour"), Some(0.0));
        assert_eq!(parse_tour_fragment("#tour"), Some(0.0));
        assert_eq!(parse_tour_fragment("tour=m7"), Some(69.0));
        assert_eq!(parse_tour_fragment("tour=omega"), Some(109.0));
        assert_eq!(parse_tour_fragment("tour=80"), Some(80.0));
        assert_eq!(parse_tour_fragment("tour=nan"), None);
        assert_eq!(parse_tour_fragment("tour=inf"), None);
        assert_eq!(parse_tour_fragment("tx=10&ty=20"), None);
    }
}
