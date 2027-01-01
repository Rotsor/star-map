//! Downloads the cells of photos and surveys for the 2D sky and keeps them in video memory. [`crate::sky::draw`] says which
//! ones a view needs. The browser unpacks them, and its cache keeps the files.

use super::loader::error_text;
use crate::sky::draw::{Found, Pyramid, Source, Tile, Tiles};
use crate::wcs::TanWcs;
use anyhow::{anyhow, Result};
use eframe::egui_wgpu::RenderState;
use egui::TextureId;
use serde::Deserialize;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

/// Downloads at the same time. The servers of CDS are shared by all astronomers, so there are not too many.
const MOST_DOWNLOADS: usize = 10;
/// Most cells have 512 × 512 pixels, which is 1 MB.
const MOST_BYTES: u64 = 320 << 20;
/// Seconds before asking again for a cell that did not arrive.
const RETRY_S: f64 = 15.0;

#[wasm_bindgen]
extern "C" {
    /// In `web/index.html`. A cell of a picture as an `ImageBitmap`, or null if the server does not have it. With `bytes`,
    /// it is only that part of the file, from `offset` on.
    #[wasm_bindgen(js_name = loadPicture)]
    fn load_picture(url: &str, offset: f64, bytes: f64) -> js_sys::Promise;
    /// Some bytes of one of our own files with photos, or all with 0 `bytes`.
    #[wasm_bindgen(js_name = loadPhotoFile)]
    fn load_photo_file(name: &str, offset: f64, bytes: f64) -> js_sys::Promise;
    /// The address of one of them.
    #[wasm_bindgen(js_name = photoUrl)]
    fn photo_url(name: &str) -> String;
}

/// `roman.json`, which `tools/photos/roman.py` writes.
#[derive(Deserialize)]
struct Packed {
    format: String,
    images: Vec<PackedImage>,
}

#[derive(Deserialize)]
struct PackedImage {
    name: String,
    credit: String,
    credit_url: String,
    /// If it is known and our stars reach that far.
    distance_pc: Option<f64>,
    wcs: TanWcs,
    /// Folder of its files, whose name changes with their contents.
    folder: String,
    width: u32,
    height: u32,
    cell: u32,
    border: u32,
    full_level: u8,
    first_level: u8,
    /// For each level from there on, where its blocks are: number of the file, and offset in it.
    blocks: Vec<Vec<(u32, u64)>>,
}

/// Cells along the side of a block. A block begins with the lengths of its cells in bytes, each as u32.
const BLOCK: u32 = 32;

type Lengths = Rc<Vec<u32>>;

#[derive(Default)]
struct Roman {
    /// Each has its place here as its number.
    images: Vec<(Pyramid, PackedImage)>,
    /// Whether nobody has taken note of them yet.
    are_new: bool,
    /// The lengths of the cells in blocks that were used, by file and offset.
    lengths: HashMap<(u32, u64), Lengths>,
}

enum State {
    /// `blurred` has a bit for each of 4 × 4 blocks, row by row, see `blurredBlocks` in `web/index.html`.
    Ready { id: TextureId, texture: wgpu::Texture, bytes: u64, used: u64, blurred: u16 },
    Loading,
    Missing,
    /// Until this time.
    Failed(f64),
}

/// What arrived: a cell, none if the server has none, or an error.
type Arrived = (Tile, Result<Option<web_sys::ImageBitmap>, String>);

pub struct Pictures {
    state: RenderState,
    ctx: egui::Context,
    tiles: HashMap<Tile, State>,
    /// What this frame needs and does not have, the most important at the end.
    wanted: Vec<Tile>,
    arrived: Rc<RefCell<Vec<Arrived>>>,
    downloads: usize,
    roman: Rc<RefCell<Roman>>,
    asked_for_roman: bool,
    frame: u64,
    now: f64,
    bytes: u64,
    /// Whether the last download failed.
    pub problem: Option<String>,
}

impl Pictures {
    pub fn new(state: &RenderState, ctx: egui::Context) -> Self {
        Self {
            state: state.clone(),
            ctx,
            tiles: HashMap::new(),
            wanted: Vec::new(),
            arrived: Default::default(),
            downloads: 0,
            roman: Default::default(),
            asked_for_roman: false,
            frame: 0,
            now: 0.0,
            bytes: 0,
            problem: None,
        }
    }

    pub fn is_loading(&self) -> bool {
        self.downloads > 0
    }

    /// Whether this frame lacks cells. To be called when it has asked for them.
    pub fn is_waiting(&self) -> bool {
        !self.wanted.is_empty()
    }

    pub fn loaded(&self) -> usize {
        self.tiles.values().filter(|t| matches!(t, State::Ready { .. })).count()
    }

    /// Our textures, which egui only knows by their numbers.
    pub fn textures(&self) -> HashMap<TextureId, wgpu::Texture> {
        let used = self.tiles.values().filter_map(|t| match t {
            State::Ready { id, texture, used, .. } if *used + 1 >= self.frame => Some((*id, texture.clone())),
            _ => None,
        });
        used.collect()
    }

    /// Take in what has arrived. To be called before a frame asks for cells.
    pub fn begin(&mut self, now: f64) {
        (self.now, self.frame) = (now, self.frame + 1);
        self.wanted.clear();
        let arrived = std::mem::take(&mut *self.arrived.borrow_mut());
        for (tile, picture) in arrived {
            self.downloads -= 1;
            let state = match picture {
                Ok(Some(picture)) => {
                    self.problem = None;
                    self.upload(&picture)
                }
                Ok(None) => State::Missing,
                Err(e) => {
                    self.problem = Some(e);
                    self.ctx.request_repaint_after(std::time::Duration::from_secs_f64(RETRY_S));
                    State::Failed(now + RETRY_S)
                }
            };
            self.tiles.insert(tile, state);
        }
    }

    fn upload(&mut self, picture: &web_sys::ImageBitmap) -> State {
        let (device, queue) = (&self.state.device, &self.state.queue);
        let size = wgpu::Extent3d { width: picture.width().max(1), height: picture.height().max(1), depth_or_array_layers: 1 };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("picture of the sky"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            // The only one that egui takes.
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        queue.copy_external_image_to_texture(
            &wgpu::CopyExternalImageSourceInfo {
                source: wgpu::ExternalImageSource::ImageBitmap(picture.clone()),
                origin: wgpu::Origin2d::ZERO,
                flip_y: false,
            },
            wgpu::CopyExternalImageDestInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
                color_space: wgpu::PredefinedColorSpace::Srgb,
                premultiplied_alpha: true,
            },
            size,
        );
        let blurred = js_sys::Reflect::get(picture, &"blurred".into()).ok().and_then(|b| b.as_f64()).unwrap_or(0.0) as u16;
        picture.close();
        let view = texture.create_view(&Default::default());
        let id = self.state.renderer.write().register_native_texture(device, &view, wgpu::FilterMode::Linear);
        let bytes = 4 * size.width as u64 * size.height as u64;
        self.bytes += bytes;
        State::Ready { id, texture, bytes, used: self.frame, blurred }
    }

    /// Start downloads for what the frame has asked for, and forget what was not used for longest.
    pub fn end(&mut self, online: bool) {
        if self.bytes > MOST_BYTES {
            let mut old: Vec<(u64, Tile)> = self.tiles.iter().filter_map(|(tile, state)| match state {
                // The last frame may still be on its way to the screen.
                State::Ready { used, .. } if *used + 2 < self.frame => Some((*used, *tile)),
                _ => None,
            }).collect();
            old.sort();
            for (_, tile) in old {
                if self.bytes <= MOST_BYTES * 3 / 4 {
                    break;
                }
                if let Some(State::Ready { id, bytes, .. }) = self.tiles.remove(&tile) {
                    self.state.renderer.write().free_texture(&id);
                    self.bytes -= bytes;
                }
            }
        }
        if !online {
            return;
        }
        // The coarser ones of each picture first: they are quick to show something, and say whether finer ones are there.
        let mut finest: HashMap<Source, u8> = HashMap::new();
        for tile in &self.wanted {
            let level = finest.entry(tile.of).or_default();
            *level = (*level).max(tile.level);
        }
        self.wanted.sort_by_key(|tile| finest[&tile.of] - tile.level);
        while self.downloads < MOST_DOWNLOADS {
            let Some(tile) = self.wanted.pop() else { break };
            if matches!(self.tiles.get(&tile), Some(State::Loading)) {
                continue;
            }
            self.tiles.insert(tile, State::Loading);
            self.downloads += 1;
            let (arrived, roman, ctx) = (self.arrived.clone(), self.roman.clone(), self.ctx.clone());
            wasm_bindgen_futures::spawn_local(async move {
                let picture = load(tile, &roman).await.map_err(|e| e.to_string());
                arrived.borrow_mut().push((tile, picture));
                ctx.request_repaint();
            });
        }
    }

    /// Find out which images of Roman there are. Without them, the rest works.
    pub fn ask_for_roman(&mut self) {
        if std::mem::replace(&mut self.asked_for_roman, true) {
            return;
        }
        let (roman, ctx) = (self.roman.clone(), self.ctx.clone());
        wasm_bindgen_futures::spawn_local(async move {
            match read_packed().await {
                Ok(packed) => {
                    *roman.borrow_mut() = packed;
                    ctx.request_repaint();
                }
                Err(e) => web_sys::console::warn_1(&format!("No images of Roman: {e}").into()),
            }
        });
    }

    /// Places, names and distances of the images of Roman, once when they are known.
    pub fn new_roman(&self) -> Vec<(TanWcs, &'static str, Option<f64>)> {
        if !self.roman.borrow().are_new {
            return Vec::new();
        }
        let mut roman = self.roman.borrow_mut();
        roman.are_new = false;
        // Names are translated, and so they have to stay. This happens once.
        roman.images.iter().map(|(_, image)| (image.wcs, &*image.name.clone().leak(), image.distance_pc)).collect()
    }

    /// Whom to thank for them, with a link, each once.
    pub fn roman_credits(&self) -> Vec<(String, String)> {
        let credits = self.roman.borrow().images.iter().map(|(_, i)| (i.credit.clone(), i.credit_url.clone())).collect();
        let credits: std::collections::BTreeSet<_> = credits;
        credits.into_iter().collect()
    }

    pub fn has_roman(&self) -> bool {
        !self.roman.borrow().images.is_empty()
    }
}

async fn read_packed() -> Result<Roman> {
    let file = read("roman.json", 0, 0).await?;
    let packed: Packed = serde_json::from_slice(&file)?;
    anyhow::ensure!(packed.format == "photos-2", "unknown format {}", packed.format);
    let images = packed.images.into_iter().filter_map(|image| {
        let last = image.first_level + (image.blocks.len() as u8).checked_sub(1)?;
        let pyramid = Pyramid {
            wcs: image.wcs,
            width: image.width,
            height: image.height,
            cell: image.cell,
            border: image.border,
            full_level: image.full_level,
            levels: (image.first_level, last),
        };
        Some((pyramid, image))
    });
    Ok(Roman { images: images.collect(), are_new: true, lengths: HashMap::new() })
}

async fn read(name: &str, offset: u64, bytes: usize) -> Result<Vec<u8>> {
    let file = JsFuture::from(load_photo_file(name, offset as f64, bytes as f64)).await;
    let file = file.map_err(|e| anyhow!("{}", error_text(&e)))?;
    Ok(js_sys::Uint8Array::new(&file).to_vec())
}

/// Download a cell. `None` if there is none.
async fn load(tile: Tile, roman: &RefCell<Roman>) -> Result<Option<web_sys::ImageBitmap>> {
    let (url, offset, bytes) = match tile.of {
        Source::Roman(number) => {
            let Some((name, offset, bytes)) = place_of(tile, number, roman).await? else { return Ok(None) };
            (photo_url(&name), offset, bytes)
        }
        of => {
            let layer = of.layer().ok_or_else(|| anyhow!("no such layer"))?;
            let folder = tile.number / 10_000 * 10_000;
            (format!("{}/Norder{}/Dir{folder}/Npix{}.{}", layer.url, tile.level, tile.number, layer.extension), 0, 0)
        }
    };
    let picture = JsFuture::from(load_picture(&url, offset as f64, bytes as f64)).await;
    let picture = picture.map_err(|e| anyhow!("{}", error_text(&e)))?;
    Ok(picture.dyn_into::<web_sys::ImageBitmap>().ok())
}

/// In which file a cell of an image of Roman is, and where.
async fn place_of(tile: Tile, number: u8, roman: &RefCell<Roman>) -> Result<Option<(String, u64, u32)>> {
    let (column, row) = (tile.number as u32, (tile.number >> 32) as u32);
    let (place, name, size) = {
        let roman = roman.borrow();
        let Some((pyramid, image)) = roman.images.get(number as usize) else { return Ok(None) };
        let [columns, rows] = pyramid.cells(tile.level);
        let level = tile.level.checked_sub(image.first_level).and_then(|l| image.blocks.get(l as usize));
        let block = row / BLOCK * columns.div_ceil(BLOCK) + column / BLOCK;
        let Some(&place) = level.and_then(|blocks| blocks.get(block as usize)) else { return Ok(None) };
        let size = [columns, rows].into_iter().zip([column, row]).map(|(all, at)| (all - at / BLOCK * BLOCK).min(BLOCK) as usize);
        (place, format!("{}/{}.bin", image.folder, place.0), size.collect::<Vec<_>>())
    };
    // Images can share the number of a file and an offset, but not the image.
    let key = (place.0 | (number as u32) << 24, place.1);
    let known = roman.borrow().lengths.get(&key).cloned();
    let lengths = match known {
        Some(lengths) => lengths,
        None => {
            let head = read(&name, place.1, 4 * size[0] * size[1]).await?;
            let lengths: Vec<u32> = head.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
            let lengths = Rc::new(lengths);
            roman.borrow_mut().lengths.insert(key, lengths.clone());
            lengths
        }
    };
    let at = (row % BLOCK) as usize * size[0] + (column % BLOCK) as usize;
    let Some(&bytes) = lengths.get(at).filter(|b| **b > 0) else { return Ok(None) };
    let before: u64 = lengths[..at].iter().map(|b| *b as u64).sum();
    Ok(Some((name, place.1 + 4 * lengths.len() as u64 + before, bytes)))
}

impl Tiles for Pictures {
    fn get(&mut self, tile: Tile) -> Found {
        let found = self.peek(tile);
        let is_failed = matches!(self.tiles.get(&tile), Some(State::Failed(until)) if *until > self.now);
        if matches!(found, Found::Loading | Found::Queued) && !is_failed {
            self.wanted.push(tile);
        }
        found
    }

    fn peek(&mut self, tile: Tile) -> Found {
        match self.tiles.get_mut(&tile) {
            Some(State::Ready { id, used, .. }) => {
                *used = self.frame;
                Found::Ready(*id)
            }
            Some(State::Missing) => Found::Missing,
            Some(State::Loading) => Found::Loading,
            _ => Found::Queued,
        }
    }

    fn is_blurred(&self, tile: Tile, row: usize, column: usize) -> bool {
        matches!(self.tiles.get(&tile), Some(State::Ready { blurred, .. }) if blurred >> (4 * row + column) & 1 == 1)
    }

    fn roman(&self) -> Vec<(u8, Pyramid)> {
        self.roman.borrow().images.iter().zip(0..).map(|((pyramid, _), number)| (number, *pyramid)).collect()
    }
}
