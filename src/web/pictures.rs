//! Downloads the cells of photos and surveys for the 2D sky and keeps them in video memory. [`crate::sky::draw`] says which
//! ones a view needs. The browser unpacks them, and its cache keeps the files.

use super::loader::error_text;
use crate::sky::draw::{Bend, Found, Pyramid, Source, Tile, Tiles};
use crate::sky::layers::{number_of, PHOTOS, ROMAN};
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

/// `roman.json` and `eso.json`, which `tools/photos/roman.py` and `tools/photos/eso.py` write.
#[derive(Deserialize)]
struct Packed {
    format: String,
    images: Vec<PackedImage>,
}

#[derive(Deserialize)]
struct PackedImage {
    id: String,
    name: String,
    credit: String,
    credit_url: String,
    /// If it is known and our stars reach that far.
    #[serde(default)]
    distance_pc: Option<f64>,
    /// Where it was published to be.
    wcs: TanWcs,
    /// Where it is by the stars of Gaia.
    #[serde(default)]
    aligned: Option<TanWcs>,
    #[serde(default)]
    bend: Option<Bend>,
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
    /// For each level, the lengths at the start of its only block, or none if they have to be read there.
    #[serde(default)]
    lengths: Vec<Vec<u32>>,
}

/// Cells along the side of a block. A block begins with the lengths of its cells in bytes, each as u32.
const BLOCK: u32 = 32;

type Lengths = Rc<Vec<u32>>;

/// Our own images.
#[derive(Default)]
struct Own {
    /// Each has its place here as its number. They come with their layer.
    images: Vec<(usize, Pyramid, PackedImage)>,
    /// Images of Roman that nobody has taken note of yet.
    new_roman: Vec<usize>,
    /// Layers whose list cannot be read.
    failed: Vec<usize>,
    /// The lengths of the cells in blocks that were used, by image, file and offset.
    lengths: HashMap<(u16, u32, u64), Lengths>,
}

enum State {
    Ready { id: TextureId, texture: wgpu::Texture, bytes: u64, used: u64, has_gaps: bool },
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
    own: Rc<RefCell<Own>>,
    /// Layers whose lists were asked for.
    asked_for: Vec<usize>,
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
            own: Default::default(),
            asked_for: Vec::new(),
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
        picture.close();
        let view = texture.create_view(&Default::default());
        let id = self.state.renderer.write().register_native_texture(device, &view, wgpu::FilterMode::Linear);
        let bytes = 4 * size.width as u64 * size.height as u64;
        self.bytes += bytes;
        let has_gaps = js_sys::Reflect::get(picture, &"hasGaps".into()).is_ok_and(|v| v.is_truthy());
        State::Ready { id, texture, bytes, used: self.frame, has_gaps }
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
            let (arrived, own, ctx) = (self.arrived.clone(), self.own.clone(), self.ctx.clone());
            wasm_bindgen_futures::spawn_local(async move {
                let picture = load(tile, &own).await.map_err(|e| e.to_string());
                arrived.borrow_mut().push((tile, picture));
                ctx.request_repaint();
            });
        }
    }

    /// Find out which images a layer has in our own storage.
    pub fn ask_for(&mut self, layer: usize, file: &'static str) {
        if self.asked_for.contains(&layer) {
            return;
        }
        self.asked_for.push(layer);
        let (own, ctx) = (self.own.clone(), self.ctx.clone());
        wasm_bindgen_futures::spawn_local(async move {
            let found = read_packed(file).await;
            let mut own = own.borrow_mut();
            match found {
                Ok(images) => {
                    let first = own.images.len();
                    own.images.extend(images.into_iter().map(|(pyramid, image)| (layer, pyramid, image)));
                    if layer == ROMAN {
                        own.new_roman = (first..own.images.len()).collect();
                    }
                }
                Err(e) => {
                    web_sys::console::warn_1(&format!("{file}: {e}").into());
                    own.failed.push(layer);
                }
            }
            ctx.request_repaint();
        });
    }

    /// Places, names and distances of the images of Roman, once when they are known.
    pub fn new_roman(&self) -> Vec<(TanWcs, &'static str, &'static str, Option<f64>)> {
        let new = std::mem::take(&mut self.own.borrow_mut().new_roman);
        let own = self.own.borrow();
        // Names are translated, and so they have to stay. This happens once.
        new.into_iter().map(|i| &own.images[i].2).map(|image| (image.wcs, &*image.id.clone().leak(), &*image.name.clone().leak(), image.distance_pc)).collect()
    }

    /// Whom to thank for some of our own images, with a link, each once.
    pub fn credits(&self, images: &[u16]) -> Vec<(String, String)> {
        let own = self.own.borrow();
        let mut credits: Vec<(String, String)> = Vec::new();
        for (layer, _, image) in images.iter().filter_map(|i| own.images.get(*i as usize)) {
            let text = format!("{}: {}", PHOTOS.get(*layer).map_or("Roman", |l| l.name), image.credit);
            if credits.iter().all(|(t, _)| *t != text) {
                credits.push((text, image.credit_url.clone()));
            }
        }
        credits
    }

    /// The numbers of all images of Roman.
    pub fn all_of_roman(&self) -> Vec<u16> {
        self.packed().into_iter().filter(|(_, layer, _)| *layer == ROMAN).map(|(number, ..)| number).collect()
    }

    pub fn has_roman(&self) -> bool {
        self.own.borrow().images.iter().any(|(layer, ..)| *layer == ROMAN)
    }
}

async fn read_packed(file: &str) -> Result<Vec<(Pyramid, PackedImage)>> {
    let packed: Packed = serde_json::from_slice(&read(file, 0, 0).await?)?;
    anyhow::ensure!(packed.format == "photos-2", "unknown format {}", packed.format);
    let images = packed.images.into_iter().filter_map(|image| {
        let last = image.first_level + (image.blocks.len() as u8).checked_sub(1)?;
        let pyramid = Pyramid {
            wcs: image.wcs,
            aligned: image.aligned,
            bend: image.bend,
            width: image.width,
            height: image.height,
            cell: image.cell,
            border: image.border,
            full_level: image.full_level,
            levels: (image.first_level, last),
        };
        Some((pyramid, image))
    });
    Ok(images.collect())
}

async fn read(name: &str, offset: u64, bytes: usize) -> Result<Vec<u8>> {
    let file = JsFuture::from(load_photo_file(name, offset as f64, bytes as f64)).await;
    let file = file.map_err(|e| anyhow!("{}", error_text(&e)))?;
    Ok(js_sys::Uint8Array::new(&file).to_vec())
}

/// Download a cell. `None` if there is none.
async fn load(tile: Tile, own: &RefCell<Own>) -> Result<Option<web_sys::ImageBitmap>> {
    let (url, offset, bytes) = match tile.of {
        Source::Packed(number) => {
            let Some((name, offset, bytes)) = place_of(tile, number, own).await? else { return Ok(None) };
            (photo_url(&name), offset, bytes)
        }
        of => {
            let layer = of.layer().ok_or_else(|| anyhow!("no such layer"))?;
            let folder = tile.number / 10_000 * 10_000;
            let hips = if layer.is_ours() { photo_url(layer.url) } else { layer.url.to_string() };
            (format!("{hips}/Norder{}/Dir{folder}/Npix{}.{}", tile.level, tile.number, layer.extension), 0, 0)
        }
    };
    let picture = JsFuture::from(load_picture(&url, offset as f64, bytes as f64)).await;
    let picture = picture.map_err(|e| anyhow!("{}", error_text(&e)))?;
    Ok(picture.dyn_into::<web_sys::ImageBitmap>().ok())
}

/// In which file a cell of one of our own images is, and where.
async fn place_of(tile: Tile, number: u16, own: &RefCell<Own>) -> Result<Option<(String, u64, u32)>> {
    let (column, row) = (tile.number as u32, (tile.number >> 32) as u32);
    let (place, name, size, listed) = {
        let own = own.borrow();
        let Some((_, pyramid, image)) = own.images.get(number as usize) else { return Ok(None) };
        let [columns, rows] = pyramid.cells(tile.level);
        let level = tile.level.checked_sub(image.first_level).and_then(|l| image.blocks.get(l as usize));
        let block = row / BLOCK * columns.div_ceil(BLOCK) + column / BLOCK;
        let Some(&place) = level.and_then(|blocks| blocks.get(block as usize)) else { return Ok(None) };
        let size = [columns, rows].into_iter().zip([column, row]).map(|(all, at)| (all - at / BLOCK * BLOCK).min(BLOCK) as usize);
        let listed = image.lengths.get((tile.level - image.first_level) as usize).filter(|l| !l.is_empty()).cloned();
        (place, format!("{}/{}.bin", image.folder, place.0), size.collect::<Vec<_>>(), listed)
    };
    let key = (number, place.0, place.1);
    let known = listed.map(Rc::new).or_else(|| own.borrow().lengths.get(&key).cloned());
    let lengths = match known {
        Some(lengths) => lengths,
        None => {
            let head = read(&name, place.1, 4 * size[0] * size[1]).await?;
            let lengths: Vec<u32> = head.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
            let lengths = Rc::new(lengths);
            own.borrow_mut().lengths.insert(key, lengths.clone());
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

    fn has_gaps(&self, tile: Tile) -> bool {
        matches!(self.tiles.get(&tile), Some(State::Ready { has_gaps: true, .. }))
    }

    fn packed(&self) -> Vec<(u16, usize, Pyramid)> {
        self.own.borrow().images.iter().zip(0..).map(|((layer, pyramid, _), number)| (number, *layer, *pyramid)).collect()
    }

    fn id(&self, number: u16) -> String {
        self.own.borrow().images.get(number as usize).map_or(String::new(), |(_, _, image)| image.id.clone())
    }

    fn is_packed(&self, layer: usize) -> bool {
        // Without our list, the pictures of CDS are better than none.
        layer == ROMAN || Some(layer) == number_of("eso") && !self.own.borrow().failed.contains(&layer)
    }
}
