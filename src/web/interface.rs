//! Draws labels and menus into an image of their own, because light can only spill over them once it is
//! known what they look like and how much of the sky they cover. What egui itself draws to cannot be read.

use super::gpu::{grown_buffer, Layer, Painter};
use crate::haze::stars::{Image, Old};
use eframe::egui_wgpu::RenderState;
use egui::epaint::{ClippedPrimitive, Primitive, Vertex};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use wgpu::util::DeviceExt as _;

/// Something to draw within a rectangle of whole pixels.
struct Draw {
    /// Left, top, width and height.
    clip: [u32; 4],
    what: What,
}

enum What {
    Mesh { indices: Range<u32>, first_vertex: i32, texture: usize },
    Layer(Layer),
}

/// What the interface looks like in one frame.
pub struct Drawing {
    parts: Parts,
    size: [u32; 2],
    to: wgpu::TextureView,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    screen: wgpu::BindGroup,
    textures: Vec<wgpu::BindGroup>,
    draws: Vec<Draw>,
    painter: Rc<Painter>,
}

#[derive(Clone)]
struct Parts {
    shapes: wgpu::RenderPipeline,
    sky: wgpu::RenderPipeline,
}

pub struct Interface {
    state: RenderState,
    parts: Parts,
    screen_layout: wgpu::BindGroupLayout,
    texture_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    /// As large as the screen. Alpha is how much of the sky is covered.
    pub image: Option<Image>,
    /// Textures that egui cannot give back, because they are ours.
    pub pictures: HashMap<egui::TextureId, wgpu::Texture>,
}

impl Interface {
    pub fn new(state: &RenderState) -> Self {
        let device = &state.device;
        let source = wgpu::ShaderSource::Wgsl(include_str!("interface.wgsl").into());
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source });
        let layout = |entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries })
        };
        let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None };
        let screen_layout = layout(&[entry(0, wgpu::ShaderStages::VERTEX, wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        })]);
        let texture_layout = layout(&[
            entry(0, wgpu::ShaderStages::FRAGMENT, wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            }),
            entry(1, wgpu::ShaderStages::FRAGMENT, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
        ]);
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[&screen_layout, &texture_layout],
            push_constant_ranges: &[],
        });
        let empty_layout = device.create_pipeline_layout(&Default::default());
        let pipeline = |layout: &wgpu::PipelineLayout, [vertex, fragment]: [&str; 2], buffers: &[_], blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(vertex),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex),
                    compilation_options: Default::default(),
                    buffers,
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: state.target_format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview: None,
                cache: None,
            })
        };
        let attributes = wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Unorm8x4];
        let vertex = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &attributes,
        };
        let over = Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING);
        let parts = Parts {
            shapes: pipeline(&pipeline_layout, ["shape", "shape_fragment"], &[vertex], over),
            sky: pipeline(&empty_layout, ["whole", "sky_fragment"], &[], None),
        };
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("labels and menus"),
                size: 1 << 18,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        Self {
            parts,
            screen_layout,
            texture_layout,
            sampler,
            vertices: buffer(wgpu::BufferUsages::VERTEX),
            indices: buffer(wgpu::BufferUsages::INDEX),
            image: None,
            pictures: HashMap::new(),
            state: state.clone(),
        }
    }

    /// Make the image as large as the screen. Returns whether it is a new one.
    pub fn resize(&mut self, [width, height]: [u32; 2], old: &mut Vec<Old>) -> bool {
        let size = wgpu::Extent3d { width: width.max(1), height: height.max(1), depth_or_array_layers: 1 };
        if self.image.as_ref().is_some_and(|image| image.texture.size() == size) {
            return false;
        }
        let texture = self.state.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("labels and menus"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.state.target_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        old.extend(self.image.replace(Image::new(texture)).map(Old::Image));
        true
    }

    /// Get ready to draw everything that egui has to paint so far. `layers` are our own callbacks.
    pub fn prepare(
        &mut self,
        ctx: &egui::Context,
        layers: &[(*const (), Layer)],
        painter: Rc<Painter>,
        old: &mut Vec<Old>,
    ) -> Option<Drawing> {
        let image = self.image.as_ref()?;
        let size = image.texture.size();
        let size = [size.width, size.height];
        let ppp = ctx.pixels_per_point();
        let primitives = ctx.tessellate(shapes_in_order(ctx), ppp);

        let (mut vertices, mut indices) = (Vec::<Vertex>::new(), Vec::<u32>::new());
        let (mut draws, mut textures, mut ids) = (Vec::new(), Vec::new(), Vec::new());
        let renderer = self.state.renderer.read();
        for ClippedPrimitive { clip_rect, primitive } in &primitives {
            let edge = |v: f32, most: u32| ((v * ppp).round().max(0.0) as u32).min(most);
            let [left, right] = [clip_rect.min.x, clip_rect.max.x].map(|x| edge(x, size[0]));
            let [top, bottom] = [clip_rect.min.y, clip_rect.max.y].map(|y| edge(y, size[1]));
            if left >= right || top >= bottom {
                continue;
            }
            let what = match primitive {
                Primitive::Mesh(mesh) => {
                    let texture = match ids.iter().position(|id| *id == mesh.texture_id) {
                        Some(i) => i,
                        None => {
                            let egui_has = || renderer.texture(&mesh.texture_id).and_then(|t| t.texture.as_ref());
                            let known = self.pictures.get(&mesh.texture_id).or_else(egui_has);
                            let Some(texture) = known else {
                                // It is uploaded with this frame.
                                ctx.request_repaint();
                                continue;
                            };
                            ids.push(mesh.texture_id);
                            textures.push(self.texture_group(texture));
                            ids.len() - 1
                        }
                    };
                    let first = indices.len() as u32;
                    let first_vertex = vertices.len() as i32;
                    vertices.extend_from_slice(&mesh.vertices);
                    indices.extend_from_slice(&mesh.indices);
                    What::Mesh { indices: first..indices.len() as u32, first_vertex, texture }
                }
                Primitive::Callback(callback) => {
                    let ours = std::sync::Arc::as_ptr(&callback.callback) as *const ();
                    match layers.iter().find(|(known, _)| *known == ours) {
                        Some((_, layer)) => What::Layer(*layer),
                        None => continue,
                    }
                }
            };
            draws.push(Draw { clip: [left, top, right - left, bottom - top], what });
        }
        // The next frame has the letters that did not fit into the texture before.
        let letters = renderer.texture(&egui::TextureId::default()).and_then(|t| t.texture.as_ref());
        if letters.map(|t| [t.width() as usize, t.height() as usize]) != Some(ctx.fonts(|f| f.font_image_size())) {
            ctx.request_repaint();
        }
        drop(renderer);

        let (device, queue) = (&self.state.device, &self.state.queue);
        for (buffer, data) in [
            (&mut self.vertices, bytemuck::cast_slice::<_, u8>(&vertices)),
            (&mut self.indices, bytemuck::cast_slice::<_, u8>(&indices)),
        ] {
            if let Some(larger) = grown_buffer(device, buffer, data.len() as u64) {
                old.push(Old::Buffer(std::mem::replace(buffer, larger)));
            }
            queue.write_buffer(buffer, 0, data);
        }
        let points = size.map(|v| v as f32 / ppp);
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&[points[0], points[1], 0.0, 0.0]),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let screen = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.screen_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() }],
        });
        old.push(Old::Buffer(uniform));
        Some(Drawing {
            parts: self.parts.clone(),
            size,
            to: image.view.clone(),
            vertices: self.vertices.clone(),
            indices: self.indices.clone(),
            screen,
            textures,
            draws,
            painter,
        })
    }

    fn texture_group(&self, texture: &wgpu::Texture) -> wgpu::BindGroup {
        let view = texture.create_view(&Default::default());
        self.state.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.texture_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        })
    }
}

/// All that has been painted in this frame, in the order that egui will show it in.
fn shapes_in_order(ctx: &egui::Context) -> Vec<egui::epaint::ClippedShape> {
    let mut layers: Vec<egui::LayerId> = ctx.memory(|m| m.layer_ids().collect());
    let background = egui::LayerId::background();
    if !layers.contains(&background) {
        layers.insert(0, background);
    }
    layers.sort_by_key(|layer| layer.order);
    ctx.graphics(|graphics| {
        let lists = layers.iter().filter_map(|layer| graphics.get(*layer));
        lists.flat_map(|list| list.all_entries().cloned()).collect()
    })
}

impl Drawing {
    pub fn draw(&self, encoder: &mut wgpu::CommandEncoder) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("labels and menus"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.to,
                resolve_target: None,
                ops: wgpu::Operations {
                    // Beside the sky, everything counts as covered.
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        })
        .forget_lifetime();
        let mut mesh_before = false;
        for Draw { clip: [x, y, width, height], what } in &self.draws {
            pass.set_scissor_rect(*x, *y, *width, *height);
            match what {
                What::Mesh { indices, first_vertex, texture } => {
                    if !mesh_before {
                        pass.set_pipeline(&self.parts.shapes);
                        pass.set_bind_group(0, &self.screen, &[]);
                        pass.set_vertex_buffer(0, self.vertices.slice(..));
                        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                    }
                    pass.set_bind_group(1, &self.textures[*texture], &[]);
                    pass.draw_indexed(indices.clone(), *first_vertex, 0..1);
                }
                What::Layer(Layer::NightSky) => {
                    pass.set_pipeline(&self.parts.sky);
                    pass.draw(0..3, 0..1);
                }
                What::Layer(layer) => {
                    pass.set_viewport(0.0, 0.0, self.size[0] as f32, self.size[1] as f32, 0.0, 1.0);
                    self.painter.paint(*layer, &mut pass);
                }
            }
            mesh_before = matches!(what, What::Mesh { .. });
        }
    }
}
