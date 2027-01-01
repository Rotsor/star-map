/// Marks items that only the desktop app has. The web version (see [`web`]) is made from the same files.
/// What is inside is not indented, so that code can move in and out without changing every line.
macro_rules! desktop {
    ($($item:item)*) => { $( #[cfg(not(target_arch = "wasm32"))] $item )* };
}

// Shared with the web version, which does not need all of it.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod constellations;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod catalog;
mod controls;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod data_end;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod dr4_catalog;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod dr4_chunks;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod dr4_packed;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod dr4_store;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod eye_pattern;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod gaia3d;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod gaia3d_ui;
mod game;
mod haze;
mod i18n;
// This reads the files of the haze, and `prototypes/dr4-store` writes them.
#[cfg_attr(not(test), allow(dead_code))]
mod haze_tree;
mod bright_stars;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod night_sky;
mod panel;
// Only the web version has this 2D sky so far. The 2D map of the desktop app is in `renderer.rs`.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod sky;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod star_files;
mod places;
mod star_names;
mod star_search;
mod strain;
mod visits;
mod zoom_path;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod wcs;
mod whole_frame;
mod web;

#[cfg(target_arch = "wasm32")]
fn main() {
    web::main();
}

desktop! {
mod all_stars;
mod app;
mod bench3d;
mod desktop_gpu;
mod dr4_server;
mod dr4_source;
mod esa_tap;
mod gaia_box_jobs;
mod gaia_boxes;
mod gaia_hpx;
mod hips;
mod landmarks;
mod pace;
mod perfect_view;
mod renderer;
mod roman_tiles;
mod star_bricks;
mod star_render;
mod star_verify;
mod tap_probe;

use anyhow::Result;
use catalog::{all_sky_surveys, all_wcs_targets};
use hips::{fetch_hips_tile_image, healpix_cell_dxdy_to_icrs};
use image::{Rgba, RgbaImage};
use roman_tiles::{apply_border_black_transparency, download_and_build_pyramid_sync};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use wcs::{vec_to_radec_rad, Projection, SkyCamera};

fn resolve_data_root(args: &[String]) -> PathBuf {
    if let Some(pos) = args.iter().position(|a| a == "--data") {
        if let Some(path) = args.get(pos + 1) {
            return PathBuf::from(path);
        }
    }
    // Prefer the canonical project-root `data/` when launched from `target/release` or `target/debug`
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent().and_then(|p| p.parent()).and_then(|p| p.parent()) {
            let repo_data = parent.join("data");
            if repo_data.join("roman").exists() {
                return repo_data;
            }
        }
    }
    let cwd_data = PathBuf::from("data");
    // A downloaded app can be anywhere, and the current folder too, so it has one for the user.
    let exe = std::env::current_exe().unwrap_or_default();
    let is_in_repo = exe.ancestors().any(|dir| dir.join("Cargo.toml").is_file());
    if is_in_repo || cwd_data.is_dir() { cwd_data } else { user_data_root().unwrap_or(cwd_data) }
}

/// The usual place for files of an app that can be downloaded again.
fn user_data_root() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute());
    if cfg!(windows) {
        Some(var("LOCALAPPDATA")?.join("Star Map Explorer"))
    } else if cfg!(target_os = "macos") {
        Some(var("HOME")?.join("Library/Application Support/Star Map Explorer"))
    } else {
        let data = var("XDG_DATA_HOME").or_else(|| Some(var("HOME")?.join(".local/share")))?;
        Some(data.join("star-map-explorer"))
    }
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let data_root = resolve_data_root(&args);

    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return Ok(());
    }

    if let Some(pos) = args.iter().position(|a| a == "--download") {
        let filter = args.get(pos + 1).map(|s| s.as_str()).unwrap_or("all");
        let tier = args
            .iter()
            .position(|a| a == "--tier")
            .and_then(|i| args.get(i + 1))
            .map(|s| s.as_str())
            .unwrap_or("highres");
        return run_cli_download(&data_root, filter, tier);
    }

    if args.iter().any(|a| a == "--download-gaia3d") {
        return gaia3d::download_default_gaia3d_sync(&data_root);
    }

    if let Some(pos) = args.iter().position(|a| a == "--probe-esa") {
        let file = args.get(pos + 1).ok_or_else(|| anyhow::anyhow!("--probe-esa needs a file"))?;
        return tap_probe::run(std::path::Path::new(file));
    }

    if args.iter().any(|a| a == "--check-dr4") {
        let against = args.iter().position(|a| a == "--against").and_then(|i| args.get(i + 1));
        let against = against.and_then(|text| dr4_source::Dr4Source::parse(text));
        let source = dr4_source::Dr4Source::chosen(&data_root);
        return dr4_source::run_check(&source, against.as_ref(), &data_root.join("gaia3d"));
    }
    if let Some(i) = args.iter().position(|a| a == "--index-dr4") {
        let dir = args.get(i + 1).ok_or_else(|| anyhow::anyhow!("--index-dr4 needs a folder"))?;
        return dr4_packed::write_octree(std::path::Path::new(dir), &data_root.join("gaia3d"));
    }
    if let Some(i) = args.iter().position(|a| a == "--export-star-names") {
        let (Some(dir), Some(list), Some(out)) = (args.get(i + 1), args.get(i + 2), args.get(i + 3)) else {
            anyhow::bail!("--export-star-names needs the folder with the DR4 files, a list of names, and a folder to write to");
        };
        return star_names::export(Path::new(dir), Path::new(list), Path::new(out));
    }
    if let Some(i) = args.iter().position(|a| a == "--export-star-places") {
        let [Some(dir), Some(web), Some(out)] = [1, 2, 3].map(|n| args.get(i + n)) else {
            anyhow::bail!("--export-star-places needs a folder with DR4 files, the folder with the names, and a file to write");
        };
        return star_names::export_places(Path::new(dir), Path::new(web), Path::new(out));
    }
    if let Some(i) = args.iter().position(|a| a == "--perfect-view") {
        let (Some(view), Some(out)) = (args.get(i + 1), args.get(i + 2)) else {
            anyhow::bail!("--perfect-view needs the text of Copy View in quotes, and a file to write");
        };
        return perfect_view::run(&data_root, view, Path::new(out));
    }
    if let Some(i) = args.iter().position(|a| a == "--perfect-views") {
        let (Some(list), Some(out)) = (args.get(i + 1), args.get(i + 2)) else {
            anyhow::bail!("--perfect-views needs a list of views, and a folder to write to");
        };
        let against = args.iter().position(|a| a == "--against").and_then(|i| args.get(i + 1));
        return perfect_view::run_list(&data_root, Path::new(list), Path::new(out), against.map(Path::new));
    }
    if let Some(i) = args.iter().position(|a| a == "--haze-light") {
        let list: Vec<&String> = args[i + 1..].iter().take_while(|a| !a.starts_with("--")).collect();
        let views: Vec<(&str, &Path)> = list.chunks_exact(2).map(|v| (v[0].as_str(), Path::new(v[1]))).collect();
        anyhow::ensure!(
            !views.is_empty() && list.len() % 2 == 0,
            "--haze-light needs the text of Copy View in quotes and a file to write, for each view"
        );
        return haze::check::write_light(&data_root, &views);
    }
    if args.iter().any(|a| a == "--measure-dr4") {
        return bench3d::measure_dr4(&data_root);
    }
    if let Some(i) = args.iter().position(|a| a == "--verify-boxes") {
        let only = args.get(i + 1).filter(|a| !a.starts_with("--"));
        return gaia_box_jobs::run_live_check(&data_root, only.map(String::as_str));
    }
    if args.iter().any(|a| a == "--download-views") {
        return star_verify::download_views(&data_root);
    }

    if let Some(i) = args.iter().position(|a| a == "--verify-gpu-stars") {
        let backend = args.get(i + 1).and_then(|a| gaia3d::CacheBackend3D::from_cli_name(a));
        return star_verify::run(&data_root, backend.unwrap_or(gaia3d::CacheBackend3D::Dr3));
    }

    if args.iter().any(|a| a == "--verify-alignment") {
        let target_id = args
            .iter()
            .position(|a| a == "--verify-alignment")
            .and_then(|i| args.get(i + 1))
            .map(|s| s.as_str())
            .unwrap_or("fornax_a");
        return run_verify_alignment(&data_root, target_id);
    }

    if args.iter().any(|a| a == "--bench-mblur") {
        let view = args
            .iter()
            .position(|a| a == "--bench-mblur")
            .and_then(|i| args.get(i + 1))
            .filter(|a| !a.starts_with("--"))
            .map(String::as_str);
        return bench3d::run_mblur_bench(&data_root, view);
    }

    for (flag, run) in [
        ("--bench-3d", bench3d::run_headless as fn(&std::path::Path, &str) -> _),
        ("--bench-3d-window", bench3d::run_in_window),
        ("--bench-3d-switch", bench3d::run_switch),
        ("--bench-populate", bench3d::run_populate),
    ] {
        if let Some(pos) = args.iter().position(|a| a == flag) {
            let backend = args.get(pos + 1).map(|s| s.as_str()).filter(|s| !s.starts_with("--"));
            return run(&data_root, backend.unwrap_or("dr3"));
        }
    }

    let cpu_stars = cpu_stars_requested();
    let initial_view = args
        .iter()
        .position(|a| a == "--view")
        .and_then(|i| args.get(i + 1))
        .cloned();
    // The 3D night sky comes first, unless a view or the 2D map is asked for.
    let has_flag = |flag: &str| args.iter().any(|a| a == flag);
    let start_3d = has_flag("--3d") || (initial_view.is_none() && !has_flag("--2d"));

    // Launch interactive GPU desktop Star Map Explorer (pure wgpu: DX12 / Vulkan / Metal)
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Star Map Explorer")
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([860.0, 560.0]),
        dithering: false,
        wgpu_options: wgpu_options(pace::DRIVER_WAITS),
        ..Default::default()
    };

    eframe::run_native(
        "Star Map Explorer",
        native_options,
        Box::new(move |cc| {
            let mut app = app::StarMapApp::new(cc, data_root, initial_view);
            if cpu_stars {
                app.project_stars_on_cpu();
            }
            if start_3d {
                app.enter_3d_mode();
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow::anyhow!("The map cannot start. It needs a graphics driver for DirectX 12, Vulkan or Metal. ({e})"))
}

/// Shared `wgpu` configuration for desktop windows (requests limits needed for 24M stars and haze).
pub fn wgpu_options(vsync: bool) -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};
    let setup = WgpuSetupCreateNew {
        instance_descriptor: wgpu::InstanceDescriptor {
            backends: wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY),
            flags: wgpu::InstanceFlags::empty(),
            ..Default::default()
        },
        power_preference: wgpu::PowerPreference::HighPerformance,
        device_descriptor: std::sync::Arc::new(crate::web::gpu::device_descriptor),
        ..Default::default()
    };
    WgpuConfiguration {
        present_mode: if vsync { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync },
        wgpu_setup: WgpuSetup::CreateNew(setup),
        ..Default::default()
    }
}

/// `--cpu-stars`: never touch the GPU star projection, in case it crashes the graphics driver.
pub fn cpu_stars_requested() -> bool {
    std::env::args().any(|a| a == "--cpu-stars")
}

fn print_help() {
    println!(
        r#"Star Map Explorer

USAGE:
    roman-star-map                                Launch the Star Map Explorer in the 3D night sky
    roman-star-map --2d                           Launch in the 2D sky map
    roman-star-map --cpu-stars                    Project 3D stars on the CPU: slower, for graphics driver trouble
    roman-star-map --download-gaia3d              Pre-download real Gaia DR3 3D base catalogs (All-Sky, Hipparcos)
    roman-star-map --dr4-source <folder or URL>   Read Gaia DR4 from files in a folder or on a web server, or from a
                                                  SQLite store (*.db), instead of the default server
    roman-star-map --check-dr4 [--against <...>]  Check random parts of Gaia DR4, or compare them star by star with another source
    roman-star-map --index-dr4 <folder>           Write octree.bin next to packed files, which a web server needs
    roman-star-map --export-star-names <folder> <list> <out> Write the names of stars from tools/star-names/build.py to the folder <out>
                                                  (see docs/web.md)
    roman-star-map --perfect-view <view> <file>   Render a view with every star, as JPEG and OpenEXR. The stars are those that
                                                  the app downloaded for this, or of a --dr4-source folder.
                                                  <view> is the text of Copy View, or a link
    roman-star-map --perfect-views <list> <folder> [--against <frames>]  The same for the test views in a JSON file
    roman-star-map --haze-light <view> <file> ... Write the light of the dots and of the haze in one or more views,
                                                  for tools/compare-frames.mjs
    roman-star-map --measure-dr4                  How many bytes of the DR4 files the views of --bench-3d need
    roman-star-map --verify-boxes [place]         Live check: downloaded boxes vs. direct ESA queries, star by star
    roman-star-map --download-views               Download all stars that --verify-gpu-stars shows, or with --tour those of --bench-3d
    roman-star-map --bench-3d [dr3|dr4]          Headless 3D frame-time benchmark over the local cache (zero network)
    roman-star-map --bench-3d-window [dr3|dr4]   The same benchmark in a real window, including the GPU. Add --preload to wait
                                                  for all stars before each stage, and --dr4-distances <0|1|2> to choose DR4 stars. Without
                                                  --haze <0 to 5>, there is no haze. --resolution <0.25 to 1> and --stages <part of
                                                  a name> measure less
    roman-star-map --bench-3d-switch              Frame times while switching between DR3 and DR4
    roman-star-map --verify-gpu-stars [dr3|dr4]  Check that stars look the same projected on the GPU and on the CPU
    roman-star-map --probe-esa <file>             Time ESA queries for patches of sky (format: src/tap_probe.rs)
    roman-star-map --bench-populate [dr3|dr4]    Time to fill an empty cache from ESA's archive or the DR4 server for three views
    roman-star-map --download [all|pillars|hubble|<id>] [--tier preview|highres|ultrares]
                                                  Download official STScI/ESA JPEGs & build local tile pyramids
    roman-star-map --verify-alignment [<id>]      Render an offscreen WCS alignment verification composite PNG

ROMAN TARGETS (--download all):
    galactic_center  (Milky Way Core, 10.5 GP)
    orion_nebula     (Orion Nebula M42, 3.2 GP)
    carina_nebula    (Carina Nebula Complex, 1.3 GP)
    lmc              (Large Magellanic Cloud, 1.6 GP)
    fornax_a         (Fornax A NGC 1316/1317, 604 MP)
    abell_3128       (Abell 3128 Galaxy Cluster, 651 MP)

PILLARS OF CREATION 5-PACK (--download pillars):
    hst_pillars_vis      (Hubble Visible 2014, 6780x7071)
    hst_pillars_ir       (Hubble Infrared 2014, 3249x3045)
    hst_eagle_spire      (Hubble Eagle Spire, 3857x7804)
    jwst_pillars_nircam  (JWST NIRCam Pillars, 8423x14589)
    jwst_pillars_miri    (JWST MIRI Pillars, 1987x1817)
"#
    );
}

fn is_pillars_target(id: &str) -> bool {
    matches!(
        id,
        "hst_pillars_vis"
            | "hst_pillars_ir"
            | "hst_eagle_spire"
            | "jwst_pillars_nircam"
            | "jwst_pillars_miri"
    )
}

fn run_cli_download(data_root: &Path, filter: &str, tier_id: &str) -> Result<()> {
    let targets = all_wcs_targets();
    let roman_dir = data_root.join("roman");
    let pyr_root = data_root.join("cache").join("roman_pyramid");

    for target in &targets {
        let selected = match filter {
            "all" | "roman" => target.observatory == "Roman",
            "pillars" => is_pillars_target(target.id),
            "hubble" | "jwst" => target.observatory != "Roman",
            "everything" => true,
            id => target.id == id,
        };
        if !selected {
            continue;
        }
        let tier = target
            .jpeg_tiers
            .iter()
            .find(|t| t.id == tier_id)
            .unwrap_or_else(|| target.default_highres_tier());

        let jpeg_path = roman_dir.join(format!("{}_{}.jpg", target.id, tier.id));
        let pyr_dir = pyr_root.join(format!("{}_{}", target.id, tier.id));

        println!(
            "==> [{} • {}] {} ({} — {:.1} MB)...",
            target.observatory, target.id, target.name, tier.label, tier.size_mb
        );
        let dl = AtomicU64::new(0);
        let tot = AtomicU64::new((tier.size_mb * 1_048_576.0) as u64);
        let meta = download_and_build_pyramid_sync(
            target.id,
            tier.id,
            tier.url,
            &jpeg_path,
            &pyr_dir,
            Some((&dl, &tot)),
            None,
            None,
        )?;
        println!(
            "    Done! {}x{} ({} pyramid levels, AVM WCS: {}, {:.1} MB downloaded)",
            meta.width,
            meta.height,
            meta.levels,
            if meta.avm_wcs.is_some() { "YES" } else { "catalog" },
            dl.load(Ordering::Relaxed) as f64 / 1_048_576.0
        );
    }
    Ok(())
}

/// Offscreen software-rasterized verification image showing a WCS JPEG overlaid at 55%/95% opacity
/// on top of DSS2 Color HiPS HEALPix tiles to verify exact star-to-star WCS & HEALPix UV alignment!
fn run_verify_alignment(data_root: &Path, target_id: &str) -> Result<()> {
    let targets = all_wcs_targets();
    let target = targets
        .iter()
        .find(|t| t.id == target_id)
        .ok_or_else(|| anyhow::anyhow!("Unknown target '{}'", target_id))?;

    let surveys = all_sky_surveys();
    let dss = &surveys[0]; // DSS2 Color

    // Find any local JPEG for this target (preferring highres, else preview)
    let roman_dir = data_root.join("roman");
    let jpeg_path = ["highres", "ultrares", "preview"]
        .iter()
        .map(|tier| roman_dir.join(format!("{}_{}.jpg", target.id, tier)))
        .find(|p| p.exists())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "No downloaded JPEG found for {} in {:?}; run --download first",
                target.id,
                roman_dir
            )
        })?;

    println!("Loading {:?} for alignment verification...", jpeg_path);
    let bytes = std::fs::read(&jpeg_path)?;
    let wcs = wcs::parse_avm_wcs_from_bytes(&bytes).unwrap_or(target.wcs);
    let mut roman_img = image::load_from_memory(&bytes)?.to_rgba8();
    if target.observatory == "Roman" {
        apply_border_black_transparency(&mut roman_img, 6);
    }
    let (rw, rh) = roman_img.dimensions();

    let (ra_c, dec_c) = wcs.center_radec();
    let (w_deg, h_deg) = wcs.angular_size_deg();
    let out_w = 1200u32;
    let out_h = 800u32;

    let cam = SkyCamera {
        ra_deg: ra_c,
        dec_deg: dec_c,
        fov_deg: w_deg.max(h_deg) * 1.45,
        roll_deg: 0.0,
        projection: Projection::Stereographic,
    };
    let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(out_w as f32, out_h as f32));
    let view = cam.build_view(rect, 1.0);

    let order = hips::HipsManager::choose_order(dss, &view);
    let cells = hips::HipsManager::visible_cells(dss, &view, order);
    println!(
        "Fetching {} DSS2 Color HiPS tiles at Norder{}...",
        cells.len(),
        order
    );

    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent("RomanStarMapExplorer/0.1")
        .build()?;
    let hips_cache = data_root.join("cache").join("hips");
    let mut tile_map = std::collections::HashMap::new();
    for &ipix in &cells {
        if let Some(img) = fetch_hips_tile_image(&client, dss, order, ipix, &hips_cache) {
            tile_map.insert(ipix, img);
        }
    }

    let layer = cdshealpix::nested::get(order);
    let mut out = RgbaImage::new(out_w, out_h);

    for py in 0..out_h {
        for px in 0..out_w {
            let mut bg = [6u8, 8, 14];
            if let Some(sky) = view.unproject(px as f64 + 0.5, py as f64 + 0.5) {
                // Sample DSS2 HiPS tile via exact cdshealpix hash_with_dxdy
                let (lon, lat) = vec_to_radec_rad(sky);
                let (ipix, dx, dy) = layer.hash_with_dxdy(lon, lat);
                if let Some(tile) = tile_map.get(&ipix) {
                    let (tw, th) = tile.dimensions();
                    let u = dy.clamp(0.0, 0.999999);
                    let v = dx.clamp(0.0, 0.999999);
                    let tx = (u * tw as f64) as u32;
                    let ty = (v * th as f64) as u32;
                    let p = tile.get_pixel(tx, ty);
                    bg = [p[0], p[1], p[2]];
                }

                // Overlay Roman image: left half 100% Roman, right half 55% blended with DSS2 so stars can be verified!
                if let Some((u, v)) = wcs.vec_to_uv(sky) {
                    if (0.0..1.0).contains(&u) && (0.0..1.0).contains(&v) {
                        let rx = (u * rw as f64).min((rw - 1) as f64) as u32;
                        let ry = (v * rh as f64).min((rh - 1) as f64) as u32;
                        let rp = roman_img.get_pixel(rx, ry);
                        let mask_a = rp[3] as f32 / 255.0;
                        let blend = if px < out_w / 2 { 0.95 } else { 0.55 } * mask_a;
                        for c in 0..3 {
                            bg[c] = (bg[c] as f32 * (1.0 - blend) + rp[c] as f32 * blend)
                                .round()
                                .clamp(0.0, 255.0) as u8;
                        }
                    }
                }
            }
            // Subtle center divider line
            if px == out_w / 2 {
                bg = [90, 215, 255];
            }
            out.put_pixel(px, py, Rgba([bg[0], bg[1], bg[2], 255]));
        }
    }

    // Quick sanity check that our mesh helper matches hash_with_dxdy
    let sample_ipix = cells[0];
    let v_mesh = healpix_cell_dxdy_to_icrs(order, sample_ipix, 0.25, 0.75, dss.frame);
    let (lon, lat) = vec_to_radec_rad(v_mesh);
    let (chk_ipix, chk_dx, chk_dy) = layer.hash_with_dxdy(lon, lat);
    println!(
        "HEALPix consistency check: ipix {} == {}, dx {:.4} (~0.25), dy {:.4} (~0.75)",
        sample_ipix, chk_ipix, chk_dx, chk_dy
    );

    let out_path = data_root.join(format!("verify_alignment_{}.png", target.id));
    out.save(&out_path)?;
    println!("Saved alignment verification image to {:?}", out_path);
    Ok(())
}
}
