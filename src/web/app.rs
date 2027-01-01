//! The window of the page: the map, and the same panel and status bar as in the desktop app.

use super::cursor;
use super::gpu::{self, StarGpu};
use super::keys::Keys;
use super::pictures::Pictures;
use super::state::Gaia3DState;
use super::timers::{Timers, STEPS};
use super::tour::{self, TourPlayer};
use crate::gaia3d::Camera3D;
use crate::gaia3d_ui;
use crate::game;
use crate::panel::{self, notice, row_from_right, Section, BAD, DIM, WARN};
use crate::haze::stars::palette;
use crate::i18n::{self, t, tf1, tf2};
use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};
use egui::{Color32, RichText};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use wasm_bindgen::prelude::*;

const MEMORY_HELP: &str = "Memory of the graphics card that is set aside for stars and for the haze of the Milky Way. Parts that a view does not need stay until there is no room for others. If the haze needs more than fits, it gets a bit blurrier";
/// The panel starts closed on screens narrower than this, in points.
const NARROW: f32 = 760.0;
/// The shortest time between two changes of the page's address while the view moves. Browsers ignore changes
/// or report errors if there are too many, such as 200 in 30 s.
const ADDRESS_PACE_S: f64 = 0.5;
const GITHUB: &str = "https://github.com/Rotsor/star-map";

/// Say on the page itself that something is wrong, since the map cannot be drawn any more. `index.html` does
/// the same for trouble with the graphics card.
fn report_trouble(text: &str) {
    let Some(document) = web_sys::window().and_then(|w| w.document()) else { return };
    if let Some(e) = document.get_element_by_id("trouble-text") {
        e.set_text_content(Some(text));
    }
    if let Some(e) = document.get_element_by_id("trouble") {
        let _ = e.remove_attribute("hidden");
    }
}

pub fn main() {
    i18n::init_web();
    std::panic::set_hook(Box::new(|info| {
        console_error_panic_hook::hook(info);
        // The view is in the address, so a reload leads back to it.
        report_trouble(t("The star map has stopped because of an error in the program."));
    }));
    // Web workers run this too, but only need the functions in `worker.rs`.
    let Some(window) = web_sys::window() else { return };
    let document = window.document().expect("a page");
    let message = document.get_element_by_id("message");
    let canvas = document.get_element_by_id("map").and_then(|c| c.dyn_into().ok());
    let canvas: web_sys::HtmlCanvasElement = canvas.expect("a canvas with the id 'map'");
    let setup = WgpuSetupCreateNew {
        instance_descriptor: wgpu::InstanceDescriptor {
            backends: wgpu::Backends::BROWSER_WEBGPU,
            ..Default::default()
        },
        power_preference: wgpu::PowerPreference::HighPerformance,
        device_descriptor: Arc::new(gpu::device_descriptor),
        ..Default::default()
    };
    let options = eframe::WebOptions {
        wgpu_options: WgpuConfiguration { wgpu_setup: WgpuSetup::CreateNew(setup), ..Default::default() },
        ..Default::default()
    };
    wasm_bindgen_futures::spawn_local(async move {
        let create: eframe::AppCreator<'static> = Box::new(|cc| Ok(Box::new(App::new(cc)?)));
        let result = eframe::WebRunner::new().start(canvas, options, create).await;
        let Some(message) = message else { return };
        match result {
            Ok(()) => message.remove(),
            Err(e) => message.set_text_content(Some(&tf1(
                "The star map could not start WebGPU on this device. {0}",
                super::loader::error_text(&e),
            ))),
        }
    });
}

struct App {
    gaia3d: Gaia3DState,
    sidebar_open: bool,
    toast: Option<(String, f64)>,
    pasted: String,
    viewport: egui::Vec2,
    link: Link,
    keys: Keys,
    /// Whether to tell scripts on the page how the map is doing, with `?stats` in the address.
    stats: bool,
    /// Show only the map, and let a script move the camera, with `?film` in the address.
    film: bool,
    /// How many views the script has set.
    film_views: u32,
    /// Optional previous-frame camera for deterministic motion blur in `?film` mode.
    film_prev_camera: Option<Camera3D>,
    /// Interactive `#tour` film player with chapter navigation.
    tour: TourPlayer,
    last_frame_time: Option<f64>,
    whole_frames: crate::whole_frame::WholeFrames,
    fps_ema: f32,
    custom_cursor: bool,
    game: Option<game::Game>,
    game_listener: game::Listener,
}

/// The view in the page's address, so that a link, a bookmark or a reload leads back to it.
struct Link {
    /// What the address says. Without a view in the address, this is the one that the page has started with.
    written: String,
    /// When the map has last changed the address.
    written_at: f64,
    /// The user has changed the address.
    changed: Rc<Cell<bool>>,
}

fn location() -> Option<web_sys::Location> {
    Some(web_sys::window()?.location())
}

fn read_fragment() -> String {
    let hash = location().and_then(|l| l.hash().ok()).unwrap_or_default();
    hash.trim_start_matches('#').to_owned()
}

impl Link {
    /// Change the address without adding a step for the browser's back button. Chrome would list each address
    /// from `history.replaceState` in its history. After `location.replace`, it only lists the last one.
    fn write(&mut self, fragment: String, now: f64) {
        if let Some(location) = location() {
            let _ = location.replace(&format!("#{fragment}"));
        }
        self.written = fragment;
        self.written_at = now;
    }
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Result<Self, String> {
        let ctx = &cc.egui_ctx;
        i18n::install_fonts(ctx);
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::from_rgb(11, 14, 23);
        visuals.window_fill = Color32::from_rgb(13, 17, 28);
        visuals.extreme_bg_color = Color32::from_rgb(6, 8, 14);
        visuals.faint_bg_color = Color32::from_rgb(18, 23, 36);
        ctx.set_theme(egui::Theme::Dark);
        ctx.set_visuals_of(egui::Theme::Dark, visuals.clone());
        ctx.set_visuals_of(egui::Theme::Light, visuals);

        let render_state = cc.wgpu_render_state.as_ref().ok_or("There is no WebGPU")?;
        let gpu = StarGpu::new(render_state, ctx.clone(), u32::MAX, &palette());
        let pictures = Pictures::new(render_state, ctx.clone());
        let fragment = read_fragment();
        let release = fragment.split('&').find_map(|o| o.strip_prefix("cat="));
        let mut gaia3d = Gaia3DState::new(ctx.clone(), gpu, pictures, release);
        gaia3d.start_on_earth();
        let search = location().and_then(|l| l.search().ok()).unwrap_or_default();
        let film = search.trim_start_matches('?').split('&').any(|o| o == "film" || o.starts_with("film="));
        gaia3d.settings.show_hud = !film;

        let changed = Rc::new(Cell::new(true));
        let (flag, repaint) = (changed.clone(), ctx.clone());
        let listener = Closure::<dyn FnMut()>::new(move || {
            flag.set(true);
            repaint.request_repaint();
        });
        if let Some(window) = web_sys::window() {
            let listener = listener.as_ref().unchecked_ref();
            let _ = window.add_event_listener_with_callback("hashchange", listener);
        }
        // It lives as long as the page.
        listener.forget();
        // egui does not know the size of the window before the first frame.
        let width = web_sys::window().and_then(|w| w.inner_width().ok()).and_then(|w| w.as_f64());
        let touch = web_sys::window().and_then(|w| w.match_media("(pointer: coarse)").ok().flatten());
        gaia3d.controls.is_touch = touch.is_some_and(|m| m.matches());
        // For tests: draw the haze this often in each frame, to measure it on a busy graphics card.
        let repeats = search.trim_start_matches('?').split('&').find_map(|o| o.strip_prefix("haze-repeats="));
        gaia3d.gpu.haze_repeats = repeats.and_then(|r| r.parse().ok()).unwrap_or(1);
        let (device, queue) = gaia3d.gpu.device();
        gaia3d.gpu.timers = Timers::new(device, queue);
        Ok(Self {
            gaia3d,
            sidebar_open: width.is_none_or(|w| w as f32 >= NARROW),
            toast: None,
            pasted: String::new(),
            viewport: egui::Vec2::ZERO,
            link: Link { written: String::new(), written_at: f64::NEG_INFINITY, changed },
            keys: Keys::listen(ctx),
            stats: film || search.contains("stats"),
            film,
            film_views: 0,
            film_prev_camera: None,
            tour: TourPlayer::default(),
            last_frame_time: None,
            whole_frames: crate::whole_frame::WholeFrames::new(&render_state.device, &render_state.queue),
            fps_ema: 0.0,
            custom_cursor: false,
            game: None,
            game_listener: Default::default(),
        })
    }

    fn toast(&mut self, text: &str, now: f64) {
        self.toast = Some((text.to_string(), now + 2.5));
    }

    fn view_text(&self) -> String {
        gaia3d_ui::format_view(&self.gaia3d, self.gaia3d.offline_mode, self.viewport, 1.0)
    }

    /// The current view for the address of the page.
    fn fragment(&self) -> String {
        let text = self.view_text();
        // What belongs to this window rather than to the view.
        let own = ["mode=", "cache=", "offline=", "size=", "dpi="];
        let shared = text.split_whitespace().filter(|t| !own.iter().any(|o| t.starts_with(o)));
        shared.collect::<Vec<_>>().join("&")
    }

    /// Go to a view from a link or from the desktop app. This ends the tour, which would move on from there.
    fn apply(&mut self, text: &str) -> bool {
        let view = text.rsplit('#').next().unwrap_or_default().replace('&', " ");
        if !gaia3d_ui::is_3d_view_config(&view) {
            return false;
        }
        self.stop_game();
        if self.tour.active {
            // First, because the view brings settings of its own.
            self.tour.stop(&mut self.gaia3d, &mut self.sidebar_open);
        }
        let (applied, _) = gaia3d_ui::apply_view(&mut self.gaia3d, &view);
        applied
    }

    /// Go to the view that a script has put into `window.starMapView`, with optional `window.starMapPrevView`
    /// for deterministic motion blur across frames.
    fn follow_script(&mut self) {
        let Some(window) = web_sys::window() else { return };
        let name = JsValue::from_str("starMapView");
        let Some(view) = js_sys::Reflect::get(&window, &name).ok().and_then(|v| v.as_string()) else { return };
        let _ = js_sys::Reflect::set(&window, &name, &JsValue::NULL);
        let prev_name = JsValue::from_str("starMapPrevView");
        let prev_text = js_sys::Reflect::get(&window, &prev_name).ok().and_then(|v| v.as_string());
        let _ = js_sys::Reflect::set(&window, &prev_name, &JsValue::NULL);
        self.gaia3d.settings.show_constellations = view.contains("lines=1");
        self.apply(&view);
        let base_cam = self.gaia3d.camera.clone();
        self.film_prev_camera = prev_text.and_then(|txt| {
            let mut cam = base_cam;
            let mut any = false;
            for token in txt.rsplit('#').next().unwrap_or_default().replace('&', " ").split_whitespace() {
                if let Some((k, v)) = token.split_once('=') {
                    match k {
                        "tx" => if let Ok(x) = v.parse() { cam.target.x = x; any = true; },
                        "ty" => if let Ok(x) = v.parse() { cam.target.y = x; any = true; },
                        "tz" => if let Ok(x) = v.parse() { cam.target.z = x; any = true; },
                        "dist" => if let Ok(x) = v.parse() { cam.distance = x; any = true; },
                        "yaw" => if let Ok(x) = v.parse() { cam.yaw = x; any = true; },
                        "pitch" => if let Ok(x) = v.parse() { cam.pitch = x; any = true; },
                        "fov" => if let Ok(x) = v.parse::<f64>() { cam.fov_deg = x.clamp(15.0, 110.0); any = true; },
                        _ => {}
                    }
                }
            }
            any.then_some(cam)
        });
        self.film_views += 1;
    }

    fn start_game(&mut self, now: f64) {
        if self.tour.active {
            self.tour.stop(&mut self.gaia3d, &mut self.sidebar_open);
        }
        if self.game.is_none() {
            self.gaia3d.pause_sky();
            self.game = Some(game::Game::start(game::Store::new(), &mut self.gaia3d, &mut self.sidebar_open, now));
        }
    }

    fn stop_game(&mut self) {
        if let Some(game) = self.game.take() {
            game.stop(&mut self.gaia3d, &mut self.sidebar_open);
            self.gaia3d.sky.resume();
        }
    }

    fn start_tour(&mut self, t: f64) {
        self.stop_game();
        // egui does not know the size of the window before the first frame.
        let width = web_sys::window().and_then(|w| w.inner_width().ok()).and_then(|w| w.as_f64());
        let is_narrow = width.is_some_and(|w| (w as f32) < NARROW);
        self.gaia3d.stop_sky();
        self.tour.start(t, &mut self.gaia3d, &mut self.sidebar_open, is_narrow);
        self.apply_tour_shot(&tour::shot_at(t), true);
    }

    fn apply_tour_shot(&mut self, shot: &tour::TourShot, clear_prev: bool) {
        shot.apply_to_camera(&mut self.gaia3d.camera);
        self.gaia3d.settings.exposure_ev = shot.ev as f32;
        // The film can fade between both. Here, the change comes with the caption that announces it.
        self.gaia3d.set_without_dust(shot.nodust > 0.1);
        self.gaia3d.animation = None;
        if clear_prev {
            self.gaia3d.prev_view = None;
        }
    }

    fn follow_address(&mut self) {
        if self.link.changed.take() {
            let fragment = read_fragment();
            if fragment != self.link.written {
                if let Some(t) = tour::parse_tour_fragment(&fragment) {
                    self.start_tour(t);
                } else {
                    self.apply(&fragment);
                }
                self.link.written = fragment;
            }
        }
    }

    /// Let the address follow the view, also while it moves. The last view always gets there, because a change
    /// that comes too early asks for another frame.
    fn update_address(&mut self, ctx: &egui::Context, now: f64) {
        let fragment = if self.tour.active && !self.tour.user_paused {
            self.tour.current_hash()
        } else {
            self.fragment()
        };
        if self.link.written.is_empty() {
            self.link.written = fragment;
        } else if self.link.written != fragment {
            let rest = self.link.written_at + ADDRESS_PACE_S - now;
            if rest > 0.0 {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(rest + 0.01));
            } else {
                self.link.write(fragment, now);
            }
        }
    }

    fn copy_view(&mut self, ctx: &egui::Context, now: f64) {
        let fragment = self.fragment();
        self.link.write(fragment, now);
        ctx.copy_text(location().and_then(|l| l.href().ok()).unwrap_or_default());
        self.toast(t("Copied a link to this view!"), now);
    }

    fn sidebar(&mut self, ctx: &egui::Context, now: f64) {
        let width = ctx.screen_rect().width();
        egui::SidePanel::left("sidebar")
            .resizable(true)
            .default_width(336.0_f32.min(width * 0.9))
            .width_range(285.0_f32.min(width * 0.9)..=460.0_f32.min(width * 0.9).max(286.0))
            .show(ctx, |ui| {
                // Only the user may resize it, not content that is too wide.
                let area = ui.max_rect();
                ui.expand_to_include_rect(area);
                let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(area));
                ui.add_space(5.0);
                row_from_right(ui, |ui| {
                    let label = RichText::new("GitHub").size(11.0);
                    ui.add(egui::Hyperlink::from_label_and_url(label, GITHUB).open_in_new_tab(true))
                        .on_hover_text(t("The source code of this map, and its desktop version, on GitHub"));
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let title = RichText::new(t("★ STAR MAP EXPLORER")).size(16.0).strong();
                        let title = egui::Label::new(title.color(Color32::from_rgb(255, 212, 112)));
                        if ui.add(title.selectable(false).sense(egui::Sense::click())).clicked() && self.game_listener.knock(now) {
                            self.start_game(now);
                        }
                    });
                });
                ui.separator();
                panel::scroll_above_notices(ui, self, Self::notices, |app, ui| {
                    gaia3d_ui::basics(ui, &mut app.gaia3d, now);
                    app.gaia3d.photos_section(ui);
                    gaia3d_ui::sections(ui, &mut app.gaia3d, now);
                    app.data_section(ui);
                    app.share_section(ui, now);
                    credits(ui, &app.gaia3d);
                });
            });
    }

    /// Trouble that the user should see even if all sections are closed.
    fn notices(&mut self, ui: &mut egui::Ui) {
        let g = &self.gaia3d;
        let quality = g.settings.night_haze_quality;
        if let Some(fits) = g.gpu.haze().filter(|_| g.shows_haze()).and_then(|h| h.quality_that_fits(quality)) {
            let text = tf2(
                "This view needs more haze than fits on the graphics card. Shown at quality {0} instead of {1}",
                format!("{fits:.1}"),
                format!("{quality:.1}"),
            );
            notice(ui, text, WARN);
        }
        if g.is_full {
            notice(ui, t("This view has more stars than fit on the graphics card. Zoom in, or show fewer"), BAD);
        }
        if let Some(problem) = g.dr4.problem() {
            notice(ui, problem, BAD);
        }
        if let Some(problem) = self.gaia3d.pictures.problem.as_ref().filter(|_| self.gaia3d.sky.active) {
            notice(ui, tf1("Some photos did not load: {0}", problem), WARN);
        }
        gaia3d_ui::trouble_notice(ui, &mut self.gaia3d);
    }

    /// Where the stars are from, and how far loading them is.
    fn data_section(&mut self, ui: &mut egui::Ui) {
        let offline = self.gaia3d.offline_mode;
        gaia3d_ui::data_section(&self.gaia3d, offline).show(ui, |ui| {
            if gaia3d_ui::pause_button(ui, offline) {
                self.gaia3d.set_offline_mode(!offline);
            }
            gaia3d_ui::catalog_row(ui, &mut self.gaia3d);
            gaia3d_ui::distances_row(ui, &mut self.gaia3d);
            gaia3d_ui::missing_rows(ui, &mut self.gaia3d.settings);

            ui.add_space(4.0);
            let g = &self.gaia3d;
            let fact = |text: String| RichText::new(text).size(11.0).color(DIM);
            let millions = g.loaded_star_count() as f64 / 1e6;
            let megabytes = g.downloaded as f64 / 1e6;
            ui.label(fact(tf2(
                "{0} M stars loaded • {1} MB downloaded",
                format!("{millions:.2}"),
                format!("{megabytes:.0}"),
            )));
            let haze: u64 = g.gpu.hazes.iter().flatten().map(|h| h.bytes()).sum();
            let [stars, haze] = [g.gpu.star_bytes(), haze].map(|b| b as f64 / 1e6);
            let mut memory = tf1("GPU memory: {0} MB stars", format!("{stars:.0}"));
            if let Some(shown) = g.gpu.haze().filter(|_| haze > 0.0) {
                let used = 100.0 * shown.need().min(1.0);
                memory += &tf2(" • {0} MB haze, {1}% in use", format!("{haze:.0}"), format!("{used:.0}"));
            }
            ui.label(fact(memory)).on_hover_text(t(MEMORY_HELP));
        });
    }

    /// Links to views.
    fn share_section(&mut self, ui: &mut egui::Ui, now: f64) {
        Section::new("Share This View").show(ui, |ui| {
            if ui.button(t("Copy a link to this view")).clicked() {
                self.copy_view(ui.ctx(), now);
            }
            row_from_right(ui, |ui| {
                let apply = ui.small_button(t("Apply")).clicked();
                let edit = egui::TextEdit::singleline(&mut self.pasted);
                ui.add(edit.hint_text(t("Paste a 3D view or link...")).desired_width(f32::INFINITY));
                if apply {
                    let text = std::mem::take(&mut self.pasted);
                    let applied = self.apply(&text);
                    self.toast(t(if applied { "Applied the pasted view!" } else { "That is no 3D view" }), now);
                }
            });
        });
    }

    /// How the map is doing, for test scripts.
    fn publish_stats(&self, now: f64) {
        let g = &self.gaia3d;
        let window = web_sys::window();
        let flag = |name: &str| window.as_ref().and_then(|w| js_sys::Reflect::get(w, &name.into()).ok());
        if let Some(timers) = &g.gpu.timers {
            // Test scripts set this to begin a new measurement.
            if flag("starMapReset").is_some_and(|f| f.is_truthy()) {
                timers.reset();
                let _ = js_sys::Reflect::set(window.as_ref().unwrap(), &"starMapReset".into(), &false.into());
            }
        }
        // And these to get the light of the dots and of the haze.
        for (which, (ask, answer)) in [("starMapReadDots", "starMapDots"), ("starMapReadHaze", "starMapHaze")].into_iter().enumerate() {
            if flag(ask).is_some_and(|f| f.is_truthy()) {
                let _ = js_sys::Reflect::set(window.as_ref().unwrap(), &ask.into(), &false.into());
                g.gpu.read_image(which, move |width, row, data| {
                    let image = js_sys::Array::of3(&width.into(), &row.into(), &js_sys::Uint8Array::from(&data[..]));
                    let _ = js_sys::Reflect::set(&js_sys::global(), &answer.into(), &image);
                });
            }
        }
        let times = g.gpu.timers.as_ref().map(|t| t.times()).unwrap_or_default();
        let per_frame = |sum: f64| sum / times.frames.max(1) as f64;
        let steps: serde_json::Map<_, _> =
            STEPS.iter().zip(times.sums).map(|(s, t)| (s.to_string(), per_frame(t).into())).collect();
        let marks = g.sky.marks.iter().map(|(i, r)| (g.sky.photos[*i].name, [r.center().x, r.center().y]));
        let sky = serde_json::json!({
            "shown": g.sky.active,
            "photos": g.photo_text(),
            "in_view": g.sky.seen.in_view.iter().map(|l| crate::sky::layers::id_of(*l)).collect::<Vec<_>>(),
            "missing": [g.sky.seen.waiting.iter().filter(|w| w.is_loading).count(), g.sky.seen.waiting.iter().filter(|w| !w.is_loading).count()],
            "flying": g.sky.is_shown() && (!g.sky.active || g.sky.is_flying()),
            "eye_pc": g.camera.eye().norm(),
            "field": g.camera.fov_deg,
            "loading": g.pictures.is_loading(),
            "loaded": g.pictures.loaded(),
            "marks": marks.collect::<Vec<_>>(),
        });
        let stats = serde_json::json!({
            "gpu_ms": steps,
            "gpu_total_ms": per_frame(times.total),
            "gpu_worst_ms": times.worst,
            "gpu_frames": times.frames,
            "haze_pieces": g.gpu.haze().map(|h| h.loaded_pieces()),
            "haze_unloaded": g.gpu.haze().map(|h| h.unloaded_pieces()),
            "haze_bytes": g.gpu.haze().map(|h| [h.bytes(), h.bytes_in_use()]),
            "haze_quality": g.settings.night_haze_quality,
            "haze_need": g.gpu.haze().map(|h| h.need()),
            "haze_fits": g.gpu.haze().and_then(|h| h.quality_that_fits(g.settings.night_haze_quality)),
            "haze_visited": times.visited,
            "haze_blobs": times.blobs,
            "time": now,
            // Not while the stars of another version are shown.
            "open": g.dr4.open.is_some() && !g.is_changing_release(),
            "release": g.dr4.release(),
            "without_dust": g.dr4.is_without_dust(),
            "shows_dust_free": g.shows_dust_free,
            "dust_free_files": g.dr4.open.as_ref().is_some_and(|open| open.dust_free),
            "drawn": g.last_stats.stars_drawn,
            "loaded": g.loaded_star_count(),
            "cubes": g.disk_cached_cells_count(),
            "index_pages": g.loaded_pages(),
            "queue": g.active_queue_len(),
            "jobs": g.active_tiered_jobs_count(),
            "missing": g.active_unloaded_count(),
            "downloaded": g.downloaded,
            "frames": g.gpu.frames,
            "fps": g.frame_perf.avg_fps,
            "worst_frame_ms": g.frame_perf.worst_ms,
            "film_views": self.film_views,
            "star_bytes": g.gpu.star_bytes(),
            "viewport": [self.viewport.x, self.viewport.y],
            "hovered": g.last_stats.hovered_star.map(|s| s.identity_and_copy_text().0),
            "pinned": g.selected_star.map(|s| s.identity_and_copy_text().0),
            "problem": g.dr4.problem(),
            "sky": sky,
        });
        if let Some(window) = web_sys::window() {
            let _ = js_sys::Reflect::set(&window, &"starMapStats".into(), &stats.to_string().into());
        }
    }
}

/// Whose data is on the screen. Their licenses ask for this, so it is never hidden in a section. What is not on the screen is
/// only listed on demand.
fn credits(ui: &mut egui::Ui, gaia3d: &Gaia3DState) {
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        let small = |text| RichText::new(text).size(9.5).color(DIM);
        let id = egui::Id::new("all sources");
        let all: bool = ui.data(|d| d.get_temp(id)).unwrap_or(false);
        if all || gaia3d.shows_stars() {
            star_credits(ui);
        }
        if all || gaia3d.shows_places() {
            ui.label(small(t("Clusters and constellations:")));
            ui.hyperlink_to(RichText::new("Hunt & Reffert 2024").size(9.5), "https://doi.org/10.1051/0004-6361/202348662");
            ui.hyperlink_to(RichText::new("H. Baumgardt").size(9.5), "https://people.smp.uq.edu.au/HolgerBaumgardt/globular/");
            let license = "https://github.com/ofrohn/d3-celestial/blob/master/LICENSE";
            ui.hyperlink_to(RichText::new("d3-celestial, © O. Frohn").size(9.5), license);
        }
        gaia3d.photo_credits(ui, all);
        let more = if all { "Only what is in view" } else { "All sources..." };
        if ui.link(RichText::new(t(more)).size(9.5).color(DIM).underline()).clicked() {
            ui.data_mut(|d| d.insert_temp(id, !all));
        }
    });
}

fn star_credits(ui: &mut egui::Ui) {
    let small = |text| RichText::new(text).size(9.5).color(DIM);
    ui.label(small(t("Star data:")));
    let gaia = "https://www.cosmos.esa.int/web/gaia";
    ui.hyperlink_to(RichText::new("ESA/Gaia/DPAC").size(9.5), gaia);
    ui.label(small(t("and Hipparcos,")));
    let license = "https://creativecommons.org/licenses/by-nc/3.0/igo/";
    ui.hyperlink_to(RichText::new("CC BY-NC 3.0 IGO").size(9.5), license);
    ui.label(small(t(". Rearranged for this map, with some distances estimated.")));
    ui.label(small(t("Distances:")));
    ui.hyperlink_to(RichText::new("gdr4distvel, Bailer-Jones & Malhan").size(9.5), "https://dc.g-vo.org/tableinfo/gdr4distvel.main");
    ui.hyperlink_to(RichText::new("(CC BY 4.0)").size(9.5), "https://creativecommons.org/licenses/by/4.0/");
    ui.hyperlink_to(RichText::new("Hunt et al. 2026").size(9.5), "https://arxiv.org/abs/2612.39517");
    ui.label(small(t("Names of stars:")));
    ui.hyperlink_to(RichText::new("SIMBAD, CDS").size(9.5), "https://simbad.cds.unistra.fr/");
    ui.hyperlink_to(RichText::new("(ODbL)").size(9.5), "https://opendatacommons.org/licenses/odbl/1-0/");
    ui.hyperlink_to(RichText::new("IAU WGSN").size(9.5), "https://exopla.net/star-names/modern-iau-star-names/");
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, _: &egui::Context, input: &mut egui::RawInput) {
        self.keys.complete(input);
    }

    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let now = ctx.input(|i| i.time);
        if self.film {
            self.gaia3d.frame_gate.disabled = true;
            self.follow_script();
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                self.viewport = ui.available_size();
                let rect = ui.available_rect_before_wrap();
                self.gaia3d.prev_view = self.film_prev_camera.as_ref().map(|c| c.build_view(rect));
                gaia3d_ui::map(ui, &mut self.gaia3d, now);
            });
            self.gaia3d.gpu.light_up(ctx);
            self.publish_stats(now);
            ctx.request_repaint();
            return;
        }
        if self.gaia3d.settings.fps_cap() <= 0.0 {
            if let Some(prev) = self.last_frame_time {
                let dt = now - prev;
                self.gaia3d.motion_blur_throttle.record_frame(dt, 0.0);
                // Pauses in which nothing had to be drawn are not slow frames. They end when the address follows the
                // view, for example, or when stars arrive.
                let is_frame = !self.gaia3d.ticks.was_idle_since(prev) && dt > 1e-4 && dt < 1.0;
                let dt_ms = is_frame.then_some((dt * 1000.0) as f32);
                if !is_frame {
                    self.whole_frames.is_alone();
                }
                let lone_ms = self.gaia3d.frame_perf.note_whole(now, &self.whole_frames.take());
                // None is less than any time.
                let dt_ms = if lone_ms > dt_ms { lone_ms } else { dt_ms };
                self.gaia3d.frame_perf.record(now, dt_ms, 0.0);
                self.fps_ema = self.gaia3d.frame_perf.avg_fps;
                self.gaia3d.measured_fps = self.fps_ema;
            }
        } else {
            self.fps_ema = self.gaia3d.measured_fps;
        }
        if self.gaia3d.settings.continuous_redraw {
            self.gaia3d.gpu.draw_again();
            let fps_limit = self.gaia3d.settings.fps_cap();
            if fps_limit > 0.0 {
                let wait = self.gaia3d.frame_gate_wait(now);
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
            } else {
                ctx.request_repaint();
            }
        }
        self.last_frame_time = Some(now);
        if self.gaia3d.settings.fps_cap() <= 0.0 {
            self.whole_frames.begin();
            self.whole_frames.sent();
        }
        self.follow_address();
        if let Some(game) = &mut self.game {
            self.viewport = ctx.screen_rect().size();
            if !game.frame(ctx, &mut self.gaia3d, now) {
                self.stop_game();
            }
            self.gaia3d.gpu.light_up(ctx);
            if self.stats {
                self.publish_stats(now);
            }
            return;
        }
        self.gaia3d.begin_sky(ctx, now);
        if let Some(flight) = self.gaia3d.animation.take() {
            if flight.apply(&mut self.gaia3d.camera, now) {
                self.gaia3d.animation = Some(flight);
                let fps_limit = self.gaia3d.settings.fps_cap();
                if fps_limit > 0.0 {
                    let wait = self.gaia3d.frame_gate_wait(now);
                    ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
                } else {
                    ctx.request_repaint();
                }
            }
        }
        let mut copy_view = false;
        if self.game_listener.listen(ctx, now) {
            self.start_game(now);
        }
        if !ctx.wants_keyboard_input() {
            if self.tour.active && ctx.input(|i| i.key_pressed(egui::Key::Space)) {
                if self.tour.toggle() {
                    self.apply_tour_shot(&tour::shot_at(0.0), true);
                }
            }
            copy_view =
                gaia3d_ui::hotkeys(ctx, &mut self.gaia3d, &mut self.sidebar_open, &mut self.toast, now);
        }

        egui::TopBottomPanel::bottom("status").exact_height(26.0).show(ctx, |ui| {
            ui.horizontal_centered(|ui| {
                if ui.small_button(if self.sidebar_open { t("◀ Panel") } else { t("▶ Panel") }).clicked() {
                    self.sidebar_open = !self.sidebar_open;
                }
                if let Some(new_lang) = i18n::language_selector(ui) {
                    i18n::save_web(new_lang);
                }
                if !self.tour.active {
                    if ui
                        .small_button(RichText::new(t("▶ Film Tour")).color(Color32::from_rgb(255, 212, 112)))
                        .on_hover_text(t("Play the 3-minute Milky Way film tour with chapters"))
                        .clicked()
                    {
                        self.start_tour(0.0);
                    }
                } else if !self.tour.pane_open {
                    if ui
                        .small_button(RichText::new(t("★ Chapters")).color(Color32::from_rgb(255, 212, 112)))
                        .on_hover_text(t("Show Film Tour chapter pane"))
                        .clicked()
                    {
                        self.tour.pane_open = true;
                    }
                }
                let offline = self.gaia3d.offline_mode;
                let clicks =
                    gaia3d_ui::status_bar(ui, &mut self.gaia3d, offline, &mut self.toast, now);
                copy_view |= clicks.copy_view;
                if clicks.toggle_offline {
                    self.gaia3d.set_offline_mode(!offline);
                }
            });
        });
        if self.sidebar_open {
            self.sidebar(ctx, now);
        }
        let stars_ready = self.gaia3d.dr4.open.is_some();
        let loading_chunks = self.gaia3d.active_queue_len() + self.gaia3d.active_tiered_jobs_count();
        let tour_ui = tour::chapter_pane(ctx, &mut self.tour, stars_ready, loading_chunks);
        if tour_ui.exit {
            self.tour.stop(&mut self.gaia3d, &mut self.sidebar_open);
        }
        if tour_ui.copy_tour_link {
            let hash = self.tour.current_hash();
            self.link.write(hash, now);
            ctx.copy_text(location().and_then(|l| l.href().ok()).unwrap_or_default());
            self.toast(t("Copied Film Tour chapter link!"), now);
        }
        let tour_shot = if self.tour.active {
            if self.gaia3d.animation.is_some() {
                self.tour.explore();
            }
            let (shot, jumped) = self.tour.step(now, stars_ready);
            if self.tour.playing || tour_ui.sought {
                self.apply_tour_shot(&shot, jumped || tour_ui.sought);
            }
            if self.tour.playing {
                if self.gaia3d.settings.fps_cap() > 0.0 {
                    let wait = self.gaia3d.frame_gate_wait(now);
                    ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
                } else {
                    ctx.request_repaint();
                }
            }
            Some(shot)
        } else {
            None
        };
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
            self.viewport = ui.available_size();
            let rect = ui.available_rect_before_wrap();
            let cam_before = (
                self.gaia3d.camera.target,
                self.gaia3d.camera.distance,
                self.gaia3d.camera.yaw,
                self.gaia3d.camera.pitch,
                self.gaia3d.camera.fov_deg,
            );
            gaia3d_ui::map(ui, &mut self.gaia3d, now);
            if self.tour.active {
                let c = &self.gaia3d.camera;
                let moved = (c.target.x - cam_before.0.x).abs() > 1e-9
                    || (c.target.y - cam_before.0.y).abs() > 1e-9
                    || (c.target.z - cam_before.0.z).abs() > 1e-9
                    || (c.distance - cam_before.1).abs() > 1e-9
                    || (c.yaw - cam_before.2).abs() > 1e-9
                    || (c.pitch - cam_before.3).abs() > 1e-9
                    || (c.fov_deg - cam_before.4).abs() > 1e-9;
                if moved {
                    self.tour.explore();
                }
                if let Some(shot) = tour_shot {
                    let overlay = ui.painter().with_clip_rect(rect);
                    let bottom = self.gaia3d.controls.sticks_top(rect).unwrap_or(rect.bottom());
                    let orion = self.gaia3d.constellations.iter().find(|c| c.abbr == "Ori").map_or(&[][..], |c| &c.places);
                    tour::draw_overlays(&overlay, rect, bottom, self.gaia3d.displayed_camera(), &self.tour, &shot, orion);
                }
            }
        });
        if let Some((_, until)) = &self.toast {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64((until - now).max(0.01)));
            if now >= *until {
                self.toast = None;
            }
        }
        if copy_view {
            self.copy_view(ctx, now);
        }
        self.gaia3d.end_sky();
        self.gaia3d.gpu.light_up(ctx);
        let want_cursor = self.gaia3d.settings.realistic_photometry
            && self.gaia3d.settings.night_tone.spill > 0.0
            && self.gaia3d.settings.night_cursor_occludes
            && !self.gaia3d.controls.is_touch
            && ctx.output(|o| o.cursor_icon) == egui::CursorIcon::Default;
        if want_cursor != self.custom_cursor {
            cursor::set_custom_cursor(want_cursor);
            self.custom_cursor = want_cursor;
        }
        // The game can have started in this frame, and its looks do not belong into a link.
        if self.game.is_none() {
            self.update_address(ctx, now);
        }
        if self.stats {
            self.publish_stats(now);
        }
    }
}
