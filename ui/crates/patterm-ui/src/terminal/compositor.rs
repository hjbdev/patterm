//! Cross-backend GPU terminal compositor rendering v3 cells through a shelf-packed `fontdue` atlas.

use std::collections::HashMap;
use std::mem::size_of;

use bytemuck::{Pod, Zeroable};
use rune::compose::{Compositor, DeviceKey, Frame};
use rune::render::EffectSite;
use rune::wgpu;

use super::TerminalProvider;
use super::protocol::{
    FLAG_DIM, FLAG_HIDDEN, FLAG_INVERSE, FLAG_LEADING_WIDE_SPACER, FLAG_UNDERLINE,
    FLAG_WIDE_SPACER, TermCursorShape, TerminalGrid, dim_rgb, rgb_to_srgb_vec4,
};
use crate::comet::{COMET_SLOT, CometPainter};
use crate::fonts::terminal_faces;

/// `El::effect` slot mark reserving the terminal canvas rectangle.
pub const TERM_SLOT: u32 = 1;

const ATLAS_SIDE: u32 = 1024;

pub fn cell_metrics_pt(font_pt: f32) -> (f32, f32) {
    let faces = terminal_faces();
    let font = faces.primary();
    let advance = font.metrics('M', font_pt).advance_width;
    let w = if advance > 1.0 {
        advance
    } else {
        font_pt * 0.6
    };
    let h = font
        .horizontal_line_metrics(font_pt)
        .map(|m| m.new_line_size.max(font_pt * 1.38))
        .unwrap_or(font_pt * 1.4)
        .ceil();
    (w, h)
}

/// Mixes `b` into `a` by `amount` (0..=1), per channel.
fn blend_rgb(a: u32, b: u32, amount: f32) -> u32 {
    let mix = |sa: u32, sb: u32| {
        let av = (sa & 0xff) as f32;
        let bv = (sb & 0xff) as f32;
        (av + (bv - av) * amount).round().clamp(0.0, 255.0) as u32
    };
    (mix(a >> 16, b >> 16) << 16) | (mix(a >> 8, b >> 8) << 8) | mix(a, b)
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    /// `(target_width_px, target_height_px, origin_x_px, origin_y_px)`
    viewport: [f32; 4],
    /// `(srgb_blend (1.0 or 0.0), atlas_size_px, opacity, 0.0)`
    params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CellInstance {
    /// Pass-pixel rectangle `(x, y, w, h)`
    cell_rect: [f32; 4],
    /// Pass-pixel glyph quad `(x, y, w, h)`
    glyph_rect: [f32; 4],
    /// Normalized atlas UVs `(u0, v0, u1, v1)`
    uv: [f32; 4],
    /// Foreground sRGB `[r, g, b, a]`
    fg: [f32; 4],
    /// Background sRGB `[r, g, b, a]`
    bg: [f32; 4],
    /// `[has_glyph (0/1), underline (0/1), cursor_mode (0=none,1=block,2=beam,3=underline), 0.0]`
    style: [f32; 4],
}

#[derive(Clone, Copy)]
struct AtlasGlyph {
    uv: [f32; 4],
    xmin: f32,
    ymin: f32,
    width: f32,
    height: f32,
}

struct GlyphAtlas {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    font_px_key: u32,
    face_epoch: u64,
    shelf_x: u32,
    shelf_y: u32,
    shelf_h: u32,
    glyphs: HashMap<char, AtlasGlyph>,
}

impl GlyphAtlas {
    fn new(device: &wgpu::Device) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("patterm-term-atlas"),
            size: wgpu::Extent3d {
                width: ATLAS_SIDE,
                height: ATLAS_SIDE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        Self {
            texture,
            view,
            font_px_key: 0,
            face_epoch: 0,
            shelf_x: 1,
            shelf_y: 1,
            shelf_h: 0,
            glyphs: HashMap::new(),
        }
    }

    fn reset(&mut self, queue: &wgpu::Queue, font_px_key: u32) {
        self.font_px_key = font_px_key;
        self.shelf_x = 1;
        self.shelf_y = 1;
        self.shelf_h = 0;
        self.glyphs.clear();
        let zeros = vec![0u8; (ATLAS_SIDE * ATLAS_SIDE) as usize];
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &zeros,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(ATLAS_SIDE),
                rows_per_image: Some(ATLAS_SIDE),
            },
            wgpu::Extent3d {
                width: ATLAS_SIDE,
                height: ATLAS_SIDE,
                depth_or_array_layers: 1,
            },
        );
    }

    fn get_or_insert(&mut self, queue: &wgpu::Queue, ch: char, font_px: f32) -> Option<AtlasGlyph> {
        let key = font_px.round().max(6.0) as u32;
        let faces = terminal_faces();
        if self.font_px_key != key || self.face_epoch != faces.epoch {
            self.face_epoch = faces.epoch;
            self.reset(queue, key);
        }
        if let Some(entry) = self.glyphs.get(&ch) {
            return Some(*entry);
        }

        let (metrics, bitmap) = faces.rasterize(ch, key as f32);
        let gw = metrics.width as u32;
        let gh = metrics.height as u32;
        if gw == 0 || gh == 0 {
            let empty = AtlasGlyph {
                uv: [0.0; 4],
                xmin: metrics.xmin as f32,
                ymin: metrics.ymin as f32,
                width: 0.0,
                height: 0.0,
            };
            self.glyphs.insert(ch, empty);
            return Some(empty);
        }
        if gw + 2 > ATLAS_SIDE || gh + 2 > ATLAS_SIDE {
            return None;
        }

        if self.shelf_x + gw + 1 > ATLAS_SIDE {
            self.shelf_x = 1;
            self.shelf_y += self.shelf_h + 1;
            self.shelf_h = 0;
        }
        if self.shelf_y + gh + 1 > ATLAS_SIDE {
            self.reset(queue, key);
        }

        let x = self.shelf_x;
        let y = self.shelf_y;
        self.shelf_x += gw + 1;
        self.shelf_h = self.shelf_h.max(gh);

        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            &bitmap,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(gw),
                rows_per_image: Some(gh),
            },
            wgpu::Extent3d {
                width: gw,
                height: gh,
                depth_or_array_layers: 1,
            },
        );

        let inv = 1.0 / ATLAS_SIDE as f32;
        let entry = AtlasGlyph {
            uv: [
                x as f32 * inv,
                y as f32 * inv,
                (x + gw) as f32 * inv,
                (y + gh) as f32 * inv,
            ],
            xmin: metrics.xmin as f32,
            ymin: metrics.ymin as f32,
            width: gw as f32,
            height: gh as f32,
        };
        self.glyphs.insert(ch, entry);
        Some(entry)
    }
}

struct GpuState {
    device_key: DeviceKey,
    shader: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    uniform_buf: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    atlas: GlyphAtlas,
    instance_buf: wgpu::Buffer,
    instance_cap: usize,
}

impl GpuState {
    fn ensure_pipeline(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) {
        if self.pipelines.contains_key(&format) {
            return;
        }
        let vertex_attrs = wgpu::vertex_attr_array![
            0 => Float32x4,
            1 => Float32x4,
            2 => Float32x4,
            3 => Float32x4,
            4 => Float32x4,
            5 => Float32x4,
        ];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("patterm-term-pipeline"),
            layout: Some(&self.pipeline_layout),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<CellInstance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &vertex_attrs,
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        self.pipelines.insert(format, pipeline);
    }
}

#[derive(Default)]
pub struct TerminalCompositor {
    gpu: Option<GpuState>,
    instances_scratch: Vec<CellInstance>,
    instance_count: u32,
    drew_terminal: bool,
    last_grid_gen: u64,
    last_ui_rev: u64,
    last_slot_rect: [i32; 4],
    last_scale_key: u32,
    last_font_pt: f32,
    last_face_epoch: u64,
    last_origin: [i32; 2],
    comet: CometPainter,
}

impl TerminalCompositor {
    pub fn new() -> Self {
        Self::default()
    }

    fn ensure_gpu(
        &mut self,
        device: &wgpu::Device,
        device_key: DeviceKey,
        format: wgpu::TextureFormat,
    ) {
        if let Some(gpu) = self.gpu.as_mut() {
            if gpu.device_key == device_key {
                gpu.ensure_pipeline(device, format);
                return;
            }
        }

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("patterm-term-shader"),
            source: wgpu::ShaderSource::Wgsl(TERM_WGSL.into()),
        });

        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("patterm-term-bind-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("patterm-term-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });

        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("patterm-term-uniforms"),
            size: size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("patterm-term-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        let atlas = GlyphAtlas::new(device);

        let initial_cap = 2048usize;
        let instance_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("patterm-term-instances"),
            size: (initial_cap * size_of::<CellInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("patterm-term-bind-group"),
            layout: &bind_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&atlas.view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });

        let mut gpu = GpuState {
            device_key,
            shader,
            pipeline_layout,
            pipelines: HashMap::new(),
            uniform_buf,
            bind_group,
            atlas,
            instance_buf,
            instance_cap: initial_cap,
        };
        gpu.ensure_pipeline(device, format);
        self.gpu = Some(gpu);
        self.last_grid_gen = 0;
    }

    fn prepare_terminal(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        device_key: DeviceKey,
        format: wgpu::TextureFormat,
        grid: &TerminalGrid,
        font_pt: f32,
        slot_rect: [f32; 4],
        scale: f32,
        origin: [f32; 2],
    ) {
        self.ensure_gpu(device, device_key, format);
        let scale_key = (scale * 100.0).round() as u32;
        let rect_key = [
            slot_rect[0].round() as i32,
            slot_rect[1].round() as i32,
            slot_rect[2].round() as i32,
            slot_rect[3].round() as i32,
        ];
        let origin_key = [origin[0].round() as i32, origin[1].round() as i32];
        let face_epoch = terminal_faces().epoch;

        if self.last_grid_gen == grid.generation
            && self.last_ui_rev == grid.ui.revision()
            && self.last_slot_rect == rect_key
            && self.last_scale_key == scale_key
            && self.last_font_pt == font_pt
            && self.last_face_epoch == face_epoch
            && self.last_origin == origin_key
        {
            return;
        }

        let gpu = self.gpu.as_mut().expect("gpu initialized");
        let font_px = (font_pt * scale).max(8.0);
        let (cell_w_pt, cell_h_pt) = cell_metrics_pt(font_pt);
        let cell_w = (cell_w_pt * scale).max(2.0);
        let cell_h = (cell_h_pt * scale).max(4.0);

        let line_metrics =
            terminal_faces().primary().horizontal_line_metrics(font_px.round().max(6.0));
        let (ascent, descent) = line_metrics
            .map(|m| (m.ascent, m.descent))
            .unwrap_or((font_px * 0.78, -font_px * 0.22));
        let top_pad = ((cell_h - (ascent - descent)) * 0.5).max(0.0);

        let pad_x = (10.0 * scale).round();
        let pad_y = (8.0 * scale).round();
        let base_x = (slot_rect[0] - origin[0]) + pad_x;
        let base_y = (slot_rect[1] - origin[1]) + pad_y;
        let max_cols = ((slot_rect[2] - pad_x * 2.0) / cell_w).floor().max(1.0) as u16;
        let max_rows = ((slot_rect[3] - pad_y * 2.0) / cell_h).floor().max(1.0) as u16;
        let draw_cols = grid.cols.min(max_cols);
        let draw_rows = grid.rows.min(max_rows);

        self.instances_scratch.clear();
        for r in 0..draw_rows {
            for c in 0..draw_cols {
                let Some(cell) = grid.cell(c, r) else {
                    continue;
                };
                if cell.flags & (FLAG_WIDE_SPACER | FLAG_LEADING_WIDE_SPACER) != 0 {
                    continue;
                }

                let mut fg_rgb = cell.fg;
                let mut bg_rgb = cell.bg;
                if cell.flags & FLAG_INVERSE != 0 {
                    std::mem::swap(&mut fg_rgb, &mut bg_rgb);
                }
                if cell.flags & FLAG_DIM != 0 {
                    fg_rgb = dim_rgb(fg_rgb);
                }

                // In-view search marks come first; a mouse selection paints over them, and
                // a block cursor over both, so each stays legible.
                if let Some(active) = grid.search_hit(r, c) {
                    bg_rgb = blend_rgb(
                        bg_rgb,
                        if active { 0xfacc15 } else { 0x854d0e },
                        if active { 0.55 } else { 0.30 },
                    );
                }
                if grid.ui.selection.is_some_and(|selection| selection.contains(r, c)) {
                    bg_rgb = blend_rgb(bg_rgb, 0x3b82f6, 0.45);
                }

                let is_cursor = grid.cursor.visible
                    && grid.cursor.row == r
                    && grid.cursor.col == c
                    && grid.cursor.shape != TermCursorShape::Hidden;

                let cursor_mode = if is_cursor {
                    match grid.cursor.shape {
                        TermCursorShape::Block => 1.0,
                        TermCursorShape::Beam => 2.0,
                        TermCursorShape::Underline => 3.0,
                        TermCursorShape::Hidden => 0.0,
                    }
                } else {
                    0.0
                };

                if is_cursor && grid.cursor.shape == TermCursorShape::Block {
                    bg_rgb = 0xfafafa;
                    fg_rgb = 0x151515;
                }

                let cx = base_x + f32::from(c) * cell_w;
                let cy = base_y + f32::from(r) * cell_h;
                let cw = cell_w;
                let ch = cell_h;

                let hidden = cell.flags & FLAG_HIDDEN != 0;
                let glyph_info = if !hidden && cell.ch != ' ' && !cell.ch.is_control() {
                    gpu.atlas.get_or_insert(queue, cell.ch, font_px)
                } else {
                    None
                };

                let (has_glyph, glyph_rect, uv) = match glyph_info {
                    Some(g) if g.width > 0.0 && g.height > 0.0 => {
                        let gx = (cx + g.xmin).round();
                        let gy = (cy + top_pad + ascent - (g.ymin + g.height)).round();
                        (1.0, [gx, gy, g.width, g.height], g.uv)
                    }
                    _ => (0.0, [0.0; 4], [0.0; 4]),
                };

                self.instances_scratch.push(CellInstance {
                    cell_rect: [cx, cy, cw, ch],
                    glyph_rect,
                    uv,
                    fg: rgb_to_srgb_vec4(fg_rgb, 1.0),
                    bg: rgb_to_srgb_vec4(bg_rgb, 1.0),
                    style: [
                        has_glyph,
                        if cell.flags & FLAG_UNDERLINE != 0 {
                            1.0
                        } else {
                            0.0
                        },
                        cursor_mode,
                        0.0,
                    ],
                });
            }
        }

        let needed = self.instances_scratch.len();
        self.instance_count = needed as u32;
        if needed > gpu.instance_cap {
            gpu.instance_cap = needed.next_power_of_two();
            gpu.instance_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("patterm-term-instances"),
                size: (gpu.instance_cap * size_of::<CellInstance>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        if needed > 0 {
            queue.write_buffer(&gpu.instance_buf, 0, bytemuck::cast_slice(&self.instances_scratch));
        }

        self.last_grid_gen = grid.generation;
        self.last_ui_rev = grid.ui.revision();
        self.last_slot_rect = rect_key;
        self.last_scale_key = scale_key;
        self.last_font_pt = font_pt;
        self.last_face_epoch = face_epoch;
        self.last_origin = origin_key;
    }

    fn draw_slot(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::RenderPass<'_>,
        site: &EffectSite<'_>,
    ) {
        if self.instance_count == 0 {
            return;
        }
        let Some(gpu) = self.gpu.as_mut() else {
            return;
        };
        gpu.ensure_pipeline(device, site.format);
        let Some(pipeline) = gpu.pipelines.get(&site.format) else {
            return;
        };

        let uniforms = Uniforms {
            viewport: [
                site.size[0].max(1) as f32,
                site.size[1].max(1) as f32,
                site.origin[0],
                site.origin[1],
            ],
            params: [
                if site.srgb_blend { 1.0 } else { 0.0 },
                ATLAS_SIDE as f32,
                site.opacity,
                0.0,
            ],
        };
        queue.write_buffer(&gpu.uniform_buf, 0, bytemuck::bytes_of(&uniforms));

        pass.set_scissor_rect(site.scissor[0], site.scissor[1], site.scissor[2], site.scissor[3]);
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &gpu.bind_group, &[]);
        pass.set_vertex_buffer(0, gpu.instance_buf.slice(..));
        pass.draw(0..4, 0..self.instance_count);
    }
}

impl<S: TerminalProvider + 'static> Compositor<S> for TerminalCompositor {
    fn render(&mut self, f: &mut Frame<'_, S>) {
        let device = f.device;
        let queue = f.queue;
        let device_key = f.device_key();
        let slot_info = f.effect_slot(TERM_SLOT).map(|s| (s.rect, s.scale));

        let mut active = false;
        if let Some((rect, scale)) = slot_info {
            if let Some(grid) = f.rt.state.terminal_grid_for_compositor() {
                if rect[2] > 1.0 && rect[3] > 1.0 {
                    self.prepare_terminal(
                        device,
                        queue,
                        device_key,
                        f.format,
                        grid,
                        f.rt.state.terminal_font_pt(f.size.0 as f32 / scale < 640.0),
                        rect,
                        scale,
                        [0.0, 0.0],
                    );
                    active = true;
                }
            }
        }
        self.drew_terminal = active;
        let comet = f.effect_slot(COMET_SLOT).is_some();
        let clock = f.paint_frame().clock();
        self.comet.begin(device, device_key, clock, comet);

        let clear = f.rt.clear_color();
        f.ui.set_fade_stops(f.rt.fade_stops());
        f.ui.prepare(device, queue, &mut f.rt.text.atlas, &f.rt.instances, f.size);
        f.ui.draw_with(f.encoder, f.target, clear, &mut |pass, site| {
            if active && site.mark == TERM_SLOT {
                self.draw_slot(device, queue, pass, site);
            } else if site.mark == COMET_SLOT {
                self.comet.draw(device, queue, pass, site);
            }
        });
    }

    fn release_gpu(&mut self) {
        self.gpu = None;
        self.last_grid_gen = 0;
        self.last_ui_rev = 0;
        self.instance_count = 0;
        self.drew_terminal = false;
        self.comet.release_gpu();
    }

    fn animating(&self) -> bool {
        self.comet.shown()
    }

    fn draws_own(&self) -> bool {
        self.drew_terminal || self.comet.shown()
    }
}

const TERM_WGSL: &str = r#"
struct Uniforms {
    viewport: vec4<f32>,
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var atlas_tex: texture_2d<f32>;
@group(0) @binding(2) var atlas_samp: sampler;

struct In {
    @builtin(vertex_index) vi: u32,
    @location(0) cell_rect: vec4<f32>,
    @location(1) glyph_rect: vec4<f32>,
    @location(2) uv: vec4<f32>,
    @location(3) fg: vec4<f32>,
    @location(4) bg: vec4<f32>,
    @location(5) style: vec4<f32>,
};

struct Out {
    @builtin(position) pos: vec4<f32>,
    @location(0) p: vec2<f32>,
    @location(1) @interpolate(flat) cell_rect: vec4<f32>,
    @location(2) @interpolate(flat) glyph_rect: vec4<f32>,
    @location(3) @interpolate(flat) uv: vec4<f32>,
    @location(4) @interpolate(flat) fg: vec4<f32>,
    @location(5) @interpolate(flat) bg: vec4<f32>,
    @location(6) @interpolate(flat) style: vec4<f32>,
};

@vertex
fn vs(i: In) -> Out {
    let corner = vec2<f32>(f32(i.vi & 1u), f32(i.vi >> 1u));
    let p_win = i.cell_rect.xy + corner * i.cell_rect.zw;
    let local_pos = p_win - u.viewport.zw;
    var o: Out;
    o.pos = vec4<f32>(
        local_pos.x / u.viewport.x * 2.0 - 1.0,
        1.0 - local_pos.y / u.viewport.y * 2.0,
        0.0,
        1.0
    );
    o.p = p_win;
    o.cell_rect = i.cell_rect;
    o.glyph_rect = i.glyph_rect;
    o.uv = i.uv;
    o.fg = i.fg;
    o.bg = i.bg;
    o.style = i.style;
    return o;
}

fn srgb_decode(x: vec3<f32>) -> vec3<f32> {
    return select(pow((x + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4)), x / 12.92, x <= vec3<f32>(0.04045));
}

@fragment
fn fs(i: Out) -> @location(0) vec4<f32> {
    var rgb = i.bg.rgb;

    if i.style.x > 0.5 && i.glyph_rect.z > 0.0 && i.glyph_rect.w > 0.0 {
        let g = (i.p - i.glyph_rect.xy) / i.glyph_rect.zw;
        if g.x >= 0.0 && g.x <= 1.0 && g.y >= 0.0 && g.y <= 1.0 {
            let atlas_uv = mix(i.uv.xy, i.uv.zw, g);
            let cov = textureSampleLevel(atlas_tex, atlas_samp, atlas_uv, 0.0).r;
            rgb = mix(rgb, i.fg.rgb, cov);
        }
    }

    let local = i.p - i.cell_rect.xy;
    let cw = max(i.cell_rect.z, 1.0);
    let ch = max(i.cell_rect.w, 1.0);

    // Underline flag
    if i.style.y > 0.5 && local.y >= ch - 2.0 && local.y <= ch - 0.5 {
        rgb = i.fg.rgb;
    }

    // Beam cursor (2) or underline cursor (3)
    if i.style.z > 1.5 && i.style.z < 2.5 && local.x <= max(2.0, cw * 0.16) {
        rgb = vec3<f32>(0.98, 0.98, 0.98);
    } else if i.style.z > 2.5 && local.y >= ch - max(2.0, ch * 0.12) {
        rgb = vec3<f32>(0.98, 0.98, 0.98);
    }

    if u.params.x < 0.5 {
        rgb = srgb_decode(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)));
    }
    let op = u.params.z;
    return vec4<f32>(rgb * op, op);
}
"#;
