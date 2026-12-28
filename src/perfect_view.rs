//! Perfect views: pictures with the light of every single star, which takes about a minute instead of a frame.
//! See `docs/dr4/perfect-frames.md`.
//!
//! The light is added up in double precision and saved as an OpenEXR file, before exposure and tone. A JPEG shows
//! the same light like the map does, with exposure, glow and tone.

use crate::dr4_chunks::ChunkIndex;
use crate::dr4_packed::{Folder, Packed};
use crate::dr4_source::Dr4Source;
use crate::dr4_store::{abs_mag, bp_rp, Dr4Distances};
use crate::gaia3d::{bp_rp_to_rgb, Camera3D, Gaia3DSettings, Gaia3DState, View3D};
use crate::night_sky::{self, unit_luminance_color, Optics, PointLight, FLUX_ONE_MAG};
use crate::wcs::Vec3;
use crate::web::hipparcos::HipparcosStar;
use anyhow::{bail, ensure, Context, Result};
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

/// What the numbers in the EXR files mean. A change of that needs another name.
const FORMAT: &str = "perfect-view-1";
const MEANING: &str = "Each pixel has the sum of the light of all stars whose centers are in it, as seen from the eye \
    of the view. 1 is the light of a star of apparent magnitude 2.5. There is no exposure, tone curve, glow, dot shape or \
    sky. Channels are linear, with the primaries of sRGB. The color of each star is from the palette of Star Map Explorer \
    for its BP - RP, scaled to a luminance (0.2126 R + 0.7152 G + 0.0722 B) of 1.";
/// Stars closer than this count as if they were this far away, and those less far in front of the eye are not in
/// the view. As in the map.
const NEAREST_PC: f64 = 0.05;
/// Exposed stars with at least this flux are drawn at their exact place in a JPEG, and others in the middle of
/// their pixel. Dots of these have less than a hundredth of the light of a white pixel.
const EXACT_FLUX: f32 = 0.01;
const JPEG_QUALITY: u8 = 95;

/// Stars that Gaia lacks, the same as in the web version.
fn hipparcos() -> Vec<HipparcosStar> {
    serde_json::from_str(include_str!("../web/hipparcos.json")).expect("web/hipparcos.json is damaged")
}

#[derive(Clone)]
pub struct Shot {
    pub camera: Camera3D,
    pub settings: Gaia3DSettings,
    /// In points.
    pub size: egui::Vec2,
    pub px_per_point: f32,
    pub distances: Dr4Distances,
    pub without_dust: bool,
    /// The view as text, to find it again.
    pub text: String,
}

impl Shot {
    /// From the text of `Copy View` or the part of a link after `#`.
    pub fn parse(state: &mut Gaia3DState, text: &str) -> Result<Self> {
        let text = text.rsplit('#').next().unwrap_or_default().replace('&', " ");
        (state.settings, state.camera) = Default::default();
        state.set_dr4_distances(Dr4Distances::Spectrum);
        ensure!(crate::gaia3d_ui::apply_view(state, &text).0, "this is no 3D view: {text}");
        let value = |name: &str| text.split_whitespace().find_map(|t| t.strip_prefix(name)?.strip_prefix('='));
        let size = value("size").and_then(|v| v.split_once('x')).and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
        let (width, height) = size.unwrap_or((1440.0, 900.0));
        Ok(Self {
            camera: state.camera.clone(),
            settings: state.settings.clone(),
            size: egui::vec2(width, height),
            px_per_point: value("dpi").and_then(|v| v.parse().ok()).unwrap_or(1.0),
            distances: state.dr4.distances,
            // The state only knows about dust once files are open.
            without_dust: value("nodust") == Some("1"),
            text,
        })
    }

    /// In pixels.
    fn pixels(&self) -> [usize; 2] {
        [self.size.x, self.size.y].map(|v| (v * self.px_per_point).round().max(1.0) as usize)
    }
}

/// How far the work is, for another thread.
#[derive(Default)]
pub struct Progress {
    done: AtomicUsize,
    total: AtomicUsize,
    cancelled: AtomicBool,
}

impl Progress {
    /// From 0 to 1.
    pub fn share(&self) -> f32 {
        self.done.load(Relaxed) as f32 / self.total.load(Relaxed).max(1) as f32
    }
}

/// The light of all stars in a view.
struct Light {
    /// Linear red, green and blue of each pixel, without exposure.
    sum: Vec<[f64; 3]>,
    /// The part of it that is from stars which are not in `sharp`.
    faint: Vec<[f64; 3]>,
    /// Exposed stars with at least [`EXACT_FLUX`], also outside the picture if their glow reaches into it.
    sharp: Vec<PointLight>,
    /// How many stars are in the picture.
    stars: u64,
}

/// A star on the way into the picture.
struct Seen {
    /// `None` outside.
    pixel: Option<usize>,
    light: [f64; 3],
    sharp: Option<PointLight>,
}

struct Frame<'a> {
    shot: &'a Shot,
    view: View3D,
    size: [usize; 2],
    optics: Optics,
    /// Exposed flux from which on stars are drawn exactly.
    exact_flux: f32,
    exposure: f64,
    /// Around the picture, in points: where dots reach into it, and where glows do.
    margins: [f32; 2],
    glow_mag: f64,
    light: Mutex<Light>,
}

impl<'a> Frame<'a> {
    fn new(shot: &'a Shot) -> Self {
        let size = shot.pixels();
        let ppp = shot.px_per_point;
        let optics = Optics::new(&shot.settings, ppp);
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size[0] as f32, size[1] as f32) / ppp);
        let black = vec![[0.0; 3]; size[0] * size[1]];
        Self {
            view: shot.camera.build_view(rect),
            exact_flux: EXACT_FLUX.min(optics.glow_flux()),
            exposure: 2f64.powf(shot.settings.exposure_ev as f64),
            margins: [(optics.dot.max_reach + 1) as f32 / ppp, optics.max_glow_points()],
            glow_mag: optics.glow_mag(&shot.settings) as f64,
            light: Mutex::new(Light { sum: black.clone(), faint: black, sharp: Vec::new(), stars: 0 }),
            shot,
            size,
            optics,
        }
    }

    /// Whether stars in this box can matter, the brightest of which has this absolute magnitude.
    fn needs(&self, bounds: crate::dr4_store::Aabb, brightest: f64) -> bool {
        let touches = |margin: f32| self.view.frustum_of(self.view.rect.expand(margin)).touches(bounds);
        if touches(self.margins[0]) {
            return true;
        }
        let ((x0, x1), (y0, y1), (z0, z1)) = bounds;
        let eye = self.view.eye;
        let nearest = Vec3::new(eye.x.clamp(x0, x1), eye.y.clamp(y0, y1), eye.z.clamp(z0, z1)).sub(eye).norm();
        brightest + 5.0 * nearest.max(NEAREST_PC).log10() - 5.0 < self.glow_mag && touches(self.margins[1])
    }

    /// `light` is that of the star at 1 pc.
    fn see(&self, p: Vec3, light: f64, color: [f32; 3]) -> Option<Seen> {
        let (view, ppp) = (&self.view, self.shot.px_per_point as f64);
        let rel = p.sub(view.eye);
        let z = rel.dot(view.forward);
        if z <= NEAREST_PC {
            return None;
        }
        let scale = view.focal_px * ppp / z;
        let x = 0.5 * self.size[0] as f64 + rel.dot(view.right) * scale;
        let y = 0.5 * self.size[1] as f64 - rel.dot(view.up) * scale;
        let light = light / rel.dot(rel).max(NEAREST_PC * NEAREST_PC);
        let flux = (light * self.exposure) as f32;
        let is_inside = x >= 0.0 && y >= 0.0 && x < self.size[0] as f64 && y < self.size[1] as f64;
        let sharp = (flux >= self.exact_flux).then(|| PointLight { x: x as f32, y: y as f32, flux, rgb: color });
        if !is_inside {
            let reach = self.optics.glow_radius_px(flux).max(self.optics.dot.max_reach as f32) as f64 + 1.0;
            let is_near = x > -reach && y > -reach && x < self.size[0] as f64 + reach && y < self.size[1] as f64 + reach;
            return sharp.filter(|_| is_near).map(|star| Seen { pixel: None, light: [0.0; 3], sharp: Some(star) });
        }
        let pixel = y as usize * self.size[0] + x as usize;
        Some(Seen { pixel: Some(pixel), light: color.map(|c| c as f64 * light), sharp })
    }

    fn add(&self, stars: Vec<Seen>) {
        let mut light = self.light.lock().unwrap();
        for star in stars {
            if let Some(pixel) = star.pixel {
                light.stars += 1;
                (0..3).for_each(|c| light.sum[pixel][c] += star.light[c]);
                if star.sharp.is_none() {
                    (0..3).for_each(|c| light.faint[pixel][c] += star.light[c]);
                }
            }
            light.sharp.extend(star.sharp);
        }
    }
}

/// The light at 1 pc of a star with this absolute magnitude.
fn light_at_1_pc(abs_mag: f64) -> f64 {
    10f64.powf(-0.4 * (abs_mag - 5.0 - FLUX_ONE_MAG as f64))
}

/// Go through all stars once, for all of these views. They all have to be with dust, or all without.
fn collect(files: &Packed, index: &ChunkIndex, shots: &[Shot], progress: &Progress) -> Result<Vec<Light>> {
    let frames: Vec<Frame> = shots.iter().map(Frame::new).collect();
    let without_dust = shots.first().is_some_and(|s| s.without_dust);
    debug_assert!(shots.iter().all(|s| s.without_dust == without_dust));
    let colors: Vec<[f32; 3]> = (0..=255).map(|c| unit_luminance_color(bp_rp_to_rgb(bp_rp(c)))).collect();
    let lights: Vec<f64> = (0..=u16::MAX).map(|m| light_at_1_pc(abs_mag(m))).collect();
    let work = |page: usize| -> Result<()> {
        let kind = index.pages[page].kind;
        // The chunks that are needed, and for which views.
        let mut wanted: Vec<(usize, Vec<usize>)> = Vec::new();
        for (chunk, bounds, brightest) in index.chunks_of(page) {
            let brightest = abs_mag(brightest[without_dust as usize]);
            let needs = |f: &usize| kind <= shots[*f].distances as u8 && frames[*f].needs(bounds, brightest);
            let views: Vec<usize> = (0..frames.len()).filter(needs).collect();
            if !views.is_empty() {
                wanted.push((chunk, views));
            }
        }
        let mut found: Vec<Vec<Seen>> = frames.iter().map(|_| Vec::new()).collect();
        for run in wanted.chunk_by(|a, b| a.0 + 1 == b.0) {
            let mut views = run.iter().map(|(_, views)| views);
            files.each_chunk(run[0].0..run[run.len() - 1].0 + 1, |stars| {
                let views = views.next().unwrap();
                stars.each(|_, star| {
                    let star = if without_dust { star.without_dust() } else { star };
                    let (p, light) = (stars.position(&star), lights[star.mag as usize]);
                    for &f in views {
                        found[f].extend(frames[f].see(p, light, colors[star.color as usize]));
                    }
                });
            })?;
        }
        frames.iter().zip(found).for_each(|(f, stars)| f.add(stars));
        Ok(())
    };
    // Half of the processor, so that the computer stays usable.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2));
    let next = AtomicUsize::new(0);
    progress.total.store(index.pages.len(), Relaxed);
    std::thread::scope(|s| {
        let run = || -> Result<()> {
            loop {
                ensure!(!progress.cancelled.load(Relaxed), "cancelled");
                let page = next.fetch_add(1, Relaxed);
                if page >= index.pages.len() {
                    return Ok(());
                }
                work(page).inspect_err(|_| next.store(index.pages.len(), Relaxed))?;
                progress.done.fetch_add(1, Relaxed);
            }
        };
        let threads: Vec<_> = (0..threads).map(|_| s.spawn(run)).collect();
        threads.into_iter().try_for_each(|t| t.join().expect("a thread that reads stars has crashed"))
    })?;
    for star in hipparcos() {
        let [x, y, z] = star.position.map(|v| v as f64);
        let p = Vec3::new(x, y, z);
        // Absolute, like the stars of Gaia, and with a color that they can have.
        let light = light_at_1_pc(star.g_mag as f64 - 5.0 * p.norm().log10() + 5.0);
        let color = colors[((star.bp_rp + 1.0) * 36.0).clamp(1.0, 255.0) as usize];
        frames.iter().for_each(|f| f.add(f.see(p, light, color).into_iter().collect()));
    }
    let light = |f: Frame| {
        let mut light = f.light.into_inner().unwrap();
        // The same picture every time, whichever thread was first.
        light.sharp.sort_unstable_by(|a, b| {
            let key = |s: &PointLight| [s.y, s.x, s.flux].map(f32::to_bits);
            key(a).cmp(&key(b))
        });
        light
    };
    Ok(frames.into_iter().map(light).collect())
}

fn write_exr(path: &Path, shot: &Shot, light: &Light, stars: u64) -> Result<()> {
    use exr::prelude::*;
    let size = shot.pixels();
    let pixel = |at: Vec2<usize>| {
        let [r, g, b] = light.sum[at.y() * size[0] + at.x()].map(|v| v as f32);
        (r, g, b)
    };
    let mut attributes = LayerAttributes::named("light");
    attributes.software_name = Some("Star Map Explorer".into());
    attributes.comments = Some(MEANING.into());
    let facts = [
        ("format", FORMAT.to_string()),
        ("mapView", shot.text.clone()),
        ("starFiles", format!("{stars:016x}")),
        ("starsInView", light.stars.to_string()),
    ];
    attributes.other.extend(facts.map(|(name, value)| (name.into(), AttributeValue::Text(value.as_str().into()))));
    let layer = Layer::new((size[0], size[1]), attributes, Encoding::SMALL_LOSSLESS, SpecificChannels::rgb(pixel));
    Image::from_layer(layer).write().to_file(path).with_context(|| format!("cannot write {}", path.display()))
}

/// The picture as the map would show it if it could draw this many stars.
fn develop(shot: &Shot, light: &Light) -> Vec<egui::Color32> {
    let optics = Optics::new(&shot.settings, shot.px_per_point);
    let exposed = shot.px_per_point.powi(2) as f64 * 2f64.powf(shot.settings.exposure_ev as f64);
    let faint: Vec<[f32; 4]> =
        light.faint.iter().map(|rgb| [rgb[0], rgb[1], rgb[2], 0.0].map(|c| (c * exposed) as f32)).collect();
    let size = shot.pixels();
    let faint = optics.dot.blur(&faint, size);
    night_sky::render_with(Some(&faint), &light.sharp, size, &optics, &shot.settings.night_tone)
}

fn write_jpeg(path: &Path, [width, height]: [usize; 2], pixels: &[egui::Color32]) -> Result<()> {
    let rgb: Vec<u8> = pixels.iter().flat_map(|c| [c.r(), c.g(), c.b()]).collect();
    let file = std::fs::File::create(path).with_context(|| format!("cannot write {}", path.display()))?;
    let mut out = std::io::BufWriter::new(file);
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY);
    image::ImageEncoder::write_image(encoder, &rgb, width as u32, height as u32, image::ExtendedColorType::Rgb8)?;
    std::io::Write::flush(&mut out)?;
    Ok(())
}

/// Largest difference to the sums of `dr4-store perfect-frames`, as a share of the largest light of a cell.
fn compare(dir: &Path, name: &str, size: [usize; 2], light: &Light) -> Result<f64> {
    let head: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join(format!("{name}.json")))?)?;
    let number = |v: &serde_json::Value| v.as_u64().map(|v| v as usize).context("the test frame is damaged");
    let (cell, steps) = (number(&head["cell"])?, number(&head["steps"])?);
    let cells = size.map(|v| v / cell);
    ensure!(head["cells"] == serde_json::json!(cells), "the test frame has another size");
    let data = zstd::stream::decode_all(&std::fs::read(dir.join(format!("{name}.light.zst")))?[..])?;
    ensure!(data.len() == cells[0] * cells[1] * steps * 12, "the test frame is damaged");
    let value = |i: usize| f32::from_le_bytes(data[4 * i..4 * i + 4].try_into().unwrap()) as f64;
    let (mut worst, mut most) = (0f64, 0f64);
    for (i, c) in (0..cells[0] * cells[1]).flat_map(|i| (0..3).map(move |c| (i, c))) {
        let (x, y) = (i % cells[0] * cell, i / cells[0] * cell);
        let pixels = (0..cell * cell).map(|k| (y + k / cell) * size[0] + x + k % cell);
        let here: f64 = pixels.map(|p| light.sum[p][c]).sum();
        let there: f64 = (0..steps).map(|s| value((i * steps + s) * 3 + c)).sum();
        (worst, most) = (worst.max((here - there).abs()), most.max(there));
    }
    Ok(worst / most)
}

/// Open the star files that suit these views. Only a folder has all stars at hand.
fn open(source: &Dr4Source, without_dust: bool) -> Result<(Packed, ChunkIndex, u64)> {
    let Some(dir) = source.folder_for(without_dust) else {
        bail!(
            "A perfect view needs all stars, about 18.5 GB, and {source} is no folder with them. Perfect View below the \
             map can download them, or start with --dr4-source <folder>."
        );
    };
    let (folder, contents, Some(index)) = Folder::open_to_draw(&dir)? else {
        bail!("{} has the older packed files, but perfect views need chunk files", dir.display());
    };
    let checksum = contents.checksum;
    Ok((Packed::new(Arc::new(contents), Box::new(folder)), index, checksum))
}

/// Write `<path>.exr` and `<path>.jpg` for each view.
fn save_all(
    source: &Dr4Source,
    shots: &[Shot],
    paths: &[PathBuf],
    progress: &Progress,
    mut saved: impl FnMut(usize, &Light) -> Result<()>,
) -> Result<()> {
    let without_dust = shots.first().is_some_and(|s| s.without_dust);
    let (files, index, checksum) = open(source, without_dust)?;
    let lights = collect(&files, &index, shots, progress)?;
    for (i, ((shot, path), light)) in shots.iter().zip(paths).zip(&lights).enumerate() {
        write_exr(&path.with_extension("exr"), shot, light, checksum)?;
        write_jpeg(&path.with_extension("jpg"), shot.pixels(), &develop(shot, light))?;
        saved(i, light)?;
    }
    Ok(())
}

/// A perfect view that is made while the map goes on.
pub struct Job {
    pub progress: Arc<Progress>,
    result: crossbeam_channel::Receiver<Result<PathBuf>>,
}

impl Job {
    /// `data_root` gets the files, in a folder of their own.
    pub fn start(shot: Shot, source: Dr4Source, data_root: &Path, ctx: egui::Context) -> Self {
        let progress = Arc::new(Progress::default());
        let (tx, result) = crossbeam_channel::bounded(1);
        let (its_progress, data_root) = (progress.clone(), data_root.to_path_buf());
        std::thread::spawn(move || {
            let work = || -> Result<PathBuf> {
                let dir = std::path::absolute(data_root.join("perfect-views"))?;
                std::fs::create_dir_all(&dir)?;
                let names = (1..).map(|n| dir.join(format!("view-{n:03}.jpg")));
                let path = names.into_iter().find(|p| !p.exists() && !p.with_extension("exr").exists()).unwrap();
                let paths = [path];
                save_all(&source, &[shot], &paths, &its_progress, |_, _| Ok(()))?;
                let [path] = paths;
                Ok(path)
            };
            let _ = tx.send(work());
            ctx.request_repaint();
        });
        Self { progress, result }
    }

    pub fn cancel(&self) {
        self.progress.cancelled.store(true, Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.progress.cancelled.load(Relaxed)
    }

    /// The JPEG once it is there.
    pub fn result(&self) -> Option<Result<PathBuf>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(crossbeam_channel::TryRecvError::Empty) => None,
            Err(_) => Some(Err(anyhow::anyhow!("the thread for the perfect view has crashed"))),
        }
    }
}

/// Where the command line reads all stars.
fn source(state: &Gaia3DState, data_root: &Path) -> Dr4Source {
    crate::all_stars::source(&state.dr4.source, data_root).unwrap_or_else(|| state.dr4.source.clone())
}

/// `--perfect-view <view> <file>`
pub fn run(data_root: &Path, view: &str, out: &Path) -> Result<()> {
    let mut state = Gaia3DState::new(data_root, None);
    let shot = Shot::parse(&mut state, view)?;
    run_all(&source(&state, data_root), vec![(shot, out.to_path_buf(), String::new())], None)
}

/// `--perfect-views <list> <folder> [--against <test frames>]`
pub fn run_list(data_root: &Path, list: &Path, out: &Path, against: Option<&Path>) -> Result<()> {
    let mut state = Gaia3DState::new(data_root, None);
    let list: Vec<serde_json::Value> = serde_json::from_slice(&std::fs::read(list).context("no list of views")?)?;
    std::fs::create_dir_all(out)?;
    let parse = |view: &serde_json::Value| {
        let text = |key: &str| view[key].as_str().with_context(|| format!("a view has no {key}"));
        let name = text("name")?;
        // `with_extension` would take the end of a name with a dot.
        Ok((Shot::parse(&mut state, text("view")?)?, out.join(format!("{name}.jpg")), name.to_string()))
    };
    let shots = list.iter().map(parse).collect::<Result<Vec<_>>>()?;
    run_all(&source(&state, data_root), shots, against)
}

fn run_all(
    source: &Dr4Source,
    shots: Vec<(Shot, PathBuf, String)>,
    against: Option<&Path>,
) -> Result<()> {
    for without_dust in [false, true] {
        let these: Vec<_> = shots.iter().filter(|(s, ..)| s.without_dust == without_dust).cloned().collect();
        if these.is_empty() {
            continue;
        }
        let start = std::time::Instant::now();
        let (paths, names): (Vec<_>, Vec<_>) = these.iter().map(|(_, path, name)| (path.clone(), name)).unzip();
        let shots: Vec<Shot> = these.iter().map(|(shot, ..)| shot.clone()).collect();
        let saved = |i: usize, light: &Light| {
            println!("{}: {:.1} million stars", paths[i].display(), light.stars as f64 / 1e6);
            let Some(dir) = against else { return Ok(()) };
            let off = compare(dir, names[i], shots[i].pixels(), light)?;
            println!("    differs from the test frame by {off:.1e} of the brightest cell");
            ensure!(off < 1e-5, "{} is not the same as the test frame", names[i]);
            Ok(())
        };
        save_all(source, &shots, &paths, &Progress::default(), saved)?;
        println!("{:.0} s", start.elapsed().as_secs_f64());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dr4_source::{Dr4Map, OpenDr4};
    use std::sync::atomic::AtomicU64;

    fn shot(text: &str) -> Shot {
        let dir = std::env::temp_dir().join(format!("perfect_view_test_{}", std::process::id()));
        Shot::parse(&mut Gaia3DState::new(&dir, None), text).unwrap()
    }

    #[test]
    fn test_links_and_copied_views_mean_the_same() {
        let link = shot("https://example.org/?x#mode=3d&tx=1&ty=2&tz=3&dist=4&yaw=0.5&pitch=0.1&fov=40&ev=5&nodust=1");
        let copied = shot("mode=3d tx=1 ty=2 tz=3 dist=4 yaw=0.5 pitch=0.1 fov=40 ev=5 nodust=1 size=800x600 dpi=1.50");
        assert_eq!(link.text.replace("mode=3d ", ""), "tx=1 ty=2 tz=3 dist=4 yaw=0.5 pitch=0.1 fov=40 ev=5 nodust=1");
        assert_eq!((link.pixels(), copied.pixels()), ([1440, 900], [1200, 900]));
        assert!(link.without_dust && copied.without_dust && link.settings.exposure_ev == 5.0);
        assert_eq!(link.camera.basis().0, copied.camera.basis().0);
        assert!(Shot::parse(&mut Gaia3DState::new(&std::env::temp_dir().join("none"), None), "ra=1").is_err());
    }

    #[test]
    fn test_all_light_of_all_stars_is_in_the_picture() {
        let dir = std::env::temp_dir().join(format!("perfect_view_files_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        crate::dr4_packed::write_both_test_chunks(&dir, crate::dr4_chunks::SETS);
        let source = Dr4Source::Folder(dir.clone());
        for without_dust in [false, true] {
            let mut shot = shot("tx=0 ty=0 tz=0 dist=900 yaw=0.3 pitch=0.2 fov=60 ev=3 size=300x200 dpi=1");
            (shot.without_dust, shot.distances) = (without_dust, Dr4Distances::All);
            let (files, index, _) = open(&source, without_dust).unwrap();
            let light = &collect(&files, &index, std::slice::from_ref(&shot), &Progress::default()).unwrap()[0];
            // Every star by itself, as the app loads and projects them.
            let online = Arc::new(AtomicBool::new(true));
            let open = OpenDr4::open(&source, &dir.join("cache"), &AtomicU64::new(0), online, None).unwrap();
            let Dr4Map::Chunks(all) = &open.index else { panic!() };
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, shot.size);
            let view = shot.camera.build_view(rect);
            let (mut expected, mut stars) = (0.0, 0);
            let mut add = |abs_mag: f32, [x, y, z]: [f32; 3]| {
                let place = view.project_f32(x, y, z).filter(|&(x, y, _)| rect.contains(egui::pos2(x, y)));
                if place.is_some() {
                    expected += 10f64.powf(-0.4 * (view.app_mag(abs_mag, x, y, z) as f64 - 2.5));
                    stars += 1;
                }
            };
            for (cube, _) in all.chunks() {
                for s in open.reader.load(cube, Dr4Distances::All, without_dust).unwrap() {
                    add(s.abs_mag, [s.x, s.y, s.z]);
                }
            }
            for s in hipparcos() {
                let distance = s.position.iter().map(|v| v * v).sum::<f32>().sqrt();
                add(s.g_mag - 5.0 * distance.log10() + 5.0, s.position);
            }
            assert!(stars > 1000, "only {stars} stars");
            assert_eq!(light.stars, stars);
            let sum: f64 = light.sum.iter().map(|c| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]).sum();
            assert!((sum / expected - 1.0).abs() < 1e-4, "{sum} instead of {expected}");

            // The file has the same numbers.
            let file = dir.join("light.exr");
            write_exr(&file, &shot, light, 1).unwrap();
            let pixels = exr::prelude::read_first_rgba_layer_from_file(
                &file,
                |size, _| vec![vec![[0f32; 3]; size.width()]; size.height()],
                |rows, at, (r, g, b, _): (f32, f32, f32, f32)| rows[at.y()][at.x()] = [r, g, b],
            );
            let rows = pixels.unwrap().layer_data.channel_data.pixels;
            assert!(rows.iter().flatten().zip(&light.sum).all(|(a, b)| *a == b.map(|v| v as f32)));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_views_are_saved_in_the_background_or_cancelled() {
        let dir = std::env::temp_dir().join(format!("perfect_view_job_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        crate::dr4_packed::write_both_test_chunks(&dir, crate::dr4_chunks::SETS);
        let shot = shot("tx=0 ty=0 tz=0 dist=900 yaw=0.3 pitch=0.2 fov=60 ev=3 size=300x200 dpi=1.5");
        let run = |source: Dr4Source, cancels: bool| {
            let job = Job::start(shot.clone(), source, &dir, egui::Context::default());
            if cancels {
                job.cancel();
            }
            loop {
                if let Some(result) = job.result() {
                    return result;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let folder = Dr4Source::Folder(dir.clone());
        for name in ["view-001.jpg", "view-002.jpg"] {
            let path = run(folder.clone(), false).unwrap();
            assert!(path.ends_with(name), "{}", path.display());
            let picture = image::open(&path).unwrap().to_rgb8();
            assert_eq!(picture.dimensions(), (450, 300));
            assert!(picture.pixels().any(|p| p[0] > 200) && path.with_extension("exr").is_file());
        }
        // A server does not have all stars at hand.
        let error = run(Dr4Source::default(), false).unwrap_err().to_string();
        assert!(error.contains("needs all stars"), "{error}");
        // It can be over before it is cancelled.
        let _ = run(folder, true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_faint_stars_are_as_bright_and_wide_as_exact_ones() {
        let settings = Gaia3DSettings { night_glow_strength: 0.0, ..Default::default() };
        let optics = Optics::new(&settings, 1.0);
        let tone = night_sky::Tone { spill: 0.0, dither: false, ..night_sky::Tone::SOFT };
        let mut behind = vec![[0.0; 4]; 21 * 21];
        behind[10 * 21 + 10] = [0.5, 0.5, 0.5, 0.5];
        let behind = optics.dot.blur(&behind, [21, 21]);
        let star = PointLight { x: 10.5, y: 10.5, flux: 0.5, rgb: [1.0; 3] };
        let a = night_sky::render_with(Some(&behind), &[], [21, 21], &optics, &tone);
        let b = night_sky::render(&[star], [21, 21], &optics, &tone);
        for (a, b) in a.iter().zip(&b) {
            assert!((0..3).all(|c| a[c].abs_diff(b[c]) <= 1), "{a:?} instead of {b:?}");
        }
        assert!((behind.iter().map(|c| c[0]).sum::<f32>() - 0.5).abs() < 1e-5);
    }
}
