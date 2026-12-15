//! The comet that runs round the composer's border while an agent works.
//!
//! One draw of eight small rectangles covers only the border, inside Rune's own render pass, and
//! the fade is worked out for each pixel. Nothing is rebuilt, laid out or drawn offscreen to move
//! it: each frame reads the clock and writes one small uniform block.

use std::collections::HashMap;
use std::mem::size_of;

use bytemuck::{Pod, Zeroable};
use rune::compose::DeviceKey;
use rune::render::EffectSite;
use rune::{Color, El, wgpu};

/// `El::effect` slot mark for the working comet. The slot's box is the border box to follow.
pub const COMET_SLOT: u32 = 2;

/// One clockwise lap, in seconds, whatever the border's length.
const LAP: f64 = 3.6;
/// The 1px trail: its share of the lap, and its opacity at the head.
const TRAIL: [f32; 2] = [0.18, 0.95];
/// The 3px glow at the head: its share of the lap, and its opacity at the head.
const GLOW: [f32; 2] = [0.03, 0.25];
/// How far past its box the glow reaches, in points, with room for its soft edge.
const BLEED: f32 = 3.0;
/// Uniform blocks sit this far apart, the largest offset alignment WebGPU and WebGL2 ask for.
const STRIDE: u64 = 256;
/// Comets drawn in one frame: a page sliding out can still show its own beside the next one's.
const MAX_COMETS: u32 = 4;

/// Makes `el` the slot a comet in `color` runs round. A painter without a GPU draws the still
/// border instead.
pub fn slot(el: El, color: Color, still: Color) -> El {
    el.effect(COMET_SLOT)
        .effect_bleed(BLEED)
        .effect_data([color.r, color.g, color.b, color.a])
        .effect_fallback_border(1.0, still)
}

/// How far round its lap the comet is at `clock` seconds, `0..1`. Taken in `f64`, so it stays
/// smooth in a window that has been open for weeks.
fn lap_phase(clock: f64) -> f32 {
    (clock / LAP).rem_euclid(1.0) as f32
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    /// `(target_width_px, target_height_px, origin_x_px, origin_y_px)`
    viewport: [f32; 4],
    /// The border box, in device pixels.
    rect: [f32; 4],
    /// Colour as the target blends it, and opacity.
    color: [f32; 4],
    /// `(corner radius px, border width px, lap phase 0..1, device px per point)`
    shape: [f32; 4],
    /// `(trail share, trail peak, glow share, glow peak)`
    fade: [f32; 4],
}

struct Gpu {
    device_key: DeviceKey,
    shader: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    uniforms: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

#[derive(Default)]
pub struct CometPainter {
    gpu: Option<Gpu>,
    phase: f32,
    shown: bool,
    drawn: u32,
}

impl CometPainter {
    /// Starts a frame at `clock` seconds. `shown` is whether it holds a comet slot.
    pub fn begin(&mut self, device: &wgpu::Device, key: DeviceKey, clock: f64, shown: bool) {
        self.drawn = 0;
        self.shown = shown;
        self.phase = lap_phase(clock);
        if shown && self.gpu.as_ref().is_none_or(|gpu| gpu.device_key != key) {
            self.gpu = Some(Gpu::new(device, key));
        }
    }

    /// Whether the last frame held a comet, so the next one has to move it.
    pub fn shown(&self) -> bool {
        self.shown
    }

    pub fn release_gpu(&mut self) {
        self.gpu = None;
    }

    pub fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::RenderPass<'_>,
        site: &EffectSite<'_>,
    ) {
        let Some(gpu) = self.gpu.as_mut().filter(|_| self.drawn < MAX_COMETS) else {
            return;
        };
        let [r, g, b, a] = site.data;
        let encode = |v: f32| if site.srgb_blend { srgb_encode(v) } else { v };
        let uniforms = Uniforms {
            viewport: [
                site.size[0].max(1) as f32,
                site.size[1].max(1) as f32,
                site.origin[0],
                site.origin[1],
            ],
            rect: site.instance.rect,
            color: [encode(r), encode(g), encode(b), a * site.opacity],
            shape: [
                site.instance.radii[0].abs(),
                // Rune floors a border to whole device pixels, and the trail lies on the card's.
                (site.scale + 1.0 / 64.0).floor().max(1.0),
                self.phase,
                site.scale,
            ],
            fade: [TRAIL[0], TRAIL[1], GLOW[0], GLOW[1]],
        };
        let offset = u64::from(self.drawn) * STRIDE;
        queue.write_buffer(&gpu.uniforms, offset, bytemuck::bytes_of(&uniforms));
        pass.set_scissor_rect(
            site.scissor[0],
            site.scissor[1],
            site.scissor[2],
            site.scissor[3],
        );
        pass.set_pipeline(gpu.pipeline(device, site.format));
        pass.set_bind_group(0, &gpu.bind_group, &[offset as u32]);
        pass.draw(0..4, 0..8);
        self.drawn += 1;
    }
}

impl Gpu {
    fn new(device: &wgpu::Device, device_key: DeviceKey) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("patterm-comet-shader"),
            source: wgpu::ShaderSource::Wgsl(COMET_WGSL.into()),
        });
        let size = wgpu::BufferSize::new(size_of::<Uniforms>() as u64);
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("patterm-comet-bind-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: size,
                },
                count: None,
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("patterm-comet-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("patterm-comet-uniforms"),
            size: STRIDE * u64::from(MAX_COMETS),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("patterm-comet-bind-group"),
            layout: &bind_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &uniforms,
                    offset: 0,
                    size,
                }),
            }],
        });
        Self {
            device_key,
            shader,
            layout,
            pipelines: HashMap::new(),
            uniforms,
            bind_group,
        }
    }

    fn pipeline(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> &wgpu::RenderPipeline {
        self.pipelines.entry(format).or_insert_with(|| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("patterm-comet-pipeline"),
                layout: Some(&self.layout),
                vertex: wgpu::VertexState {
                    module: &self.shader,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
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
            })
        })
    }
}

fn srgb_encode(v: f32) -> f32 {
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

const COMET_WGSL: &str = r#"
struct Uniforms {
    viewport: vec4<f32>,
    rect: vec4<f32>,
    color: vec4<f32>,
    shape: vec4<f32>,
    fade: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;

struct Out {
    @builtin(position) pos: vec4<f32>,
    // Device pixels from the border box's top-left corner.
    @location(0) p: vec2<f32>,
};

// The border's four corners and four sides as eight rectangles that never overlap, so the
// composer's interior costs nothing.
@vertex
fn vs(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> Out {
    let size = u.rect.zw;
    let reach = ceil(1.5 * u.shape.w) + 1.0;
    let corner = min(vec2<f32>(ceil(u.shape.x) + 1.0), size * 0.5);
    let depth = min(vec2<f32>(u.shape.y + reach), corner);
    // Clockwise from the top-left corner: even pieces are corners, odd ones sides.
    var lo: vec2<f32>;
    var hi: vec2<f32>;
    switch ii {
        case 0u: { lo = vec2<f32>(-reach); hi = corner; }
        case 1u: { lo = vec2<f32>(corner.x, -reach); hi = vec2<f32>(size.x - corner.x, depth.y); }
        case 2u: { lo = vec2<f32>(size.x - corner.x, -reach); hi = vec2<f32>(size.x + reach, corner.y); }
        case 3u: { lo = vec2<f32>(size.x - depth.x, corner.y); hi = vec2<f32>(size.x + reach, size.y - corner.y); }
        case 4u: { lo = size - corner; hi = size + vec2<f32>(reach); }
        case 5u: { lo = vec2<f32>(corner.x, size.y - depth.y); hi = vec2<f32>(size.x - corner.x, size.y + reach); }
        case 6u: { lo = vec2<f32>(-reach, size.y - corner.y); hi = vec2<f32>(corner.x, size.y + reach); }
        default: { lo = vec2<f32>(-reach, corner.y); hi = vec2<f32>(depth.x, size.y - corner.y); }
    }
    let p = mix(lo, hi, vec2<f32>(f32(vi & 1u), f32(vi >> 1u)));
    let at = (u.rect.xy + p - u.viewport.zw) / u.viewport.xy;
    var o: Out;
    o.pos = vec4<f32>(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, 0.0, 1.0);
    o.p = p;
    return o;
}

// Distance clockwise along the border's centre line to the point nearest `p`, from where the top
// side leaves the top-left corner, and the whole line's length. Corners count along their arcs,
// so equal times cover equal distances everywhere.
fn along(p: vec2<f32>, size: vec2<f32>, r: f32, rc: f32) -> vec2<f32> {
    let side = size - vec2<f32>(2.0 * r);
    let arc = rc * 1.5707964;
    let total = 2.0 * (side.x + side.y) + 4.0 * arc;
    let far = size - vec2<f32>(r);
    let left = p.x < r;
    let right = p.x > far.x;
    let top = p.y < r;
    let bottom = p.y > far.y;
    if (right && top) {
        return vec2<f32>(side.x + atan2(p.x - far.x, r - p.y) * rc, total);
    }
    if (right && bottom) {
        return vec2<f32>(side.x + arc + side.y + atan2(p.y - far.y, p.x - far.x) * rc, total);
    }
    if (left && bottom) {
        return vec2<f32>(2.0 * side.x + 2.0 * arc + side.y + atan2(r - p.x, p.y - far.y) * rc, total);
    }
    if (left && top) {
        return vec2<f32>(2.0 * (side.x + side.y) + 3.0 * arc + atan2(r - p.y, r - p.x) * rc, total);
    }
    let gap = min(p, size - p);
    if (gap.y <= gap.x) {
        if (p.y < size.y * 0.5) { return vec2<f32>(p.x - r, total); }
        return vec2<f32>(side.x + 2.0 * arc + side.y + far.x - p.x, total);
    }
    if (p.x > size.x * 0.5) { return vec2<f32>(side.x + arc + p.y - r, total); }
    return vec2<f32>(2.0 * side.x + 3.0 * arc + side.y + far.y - p.y, total);
}

// A quadratic fade from the head back, with a soft pixel in front so the head glides between
// device pixels.
fn fade(behind: f32, total: f32, share: f32) -> f32 {
    let x = clamp(1.0 - behind / (share * total), 0.0, 1.0);
    return max(x * x, clamp(1.0 - (total - behind), 0.0, 1.0));
}

@fragment
fn fs(i: Out) -> @location(0) vec4<f32> {
    let size = u.rect.zw;
    let bw = u.shape.y;
    let r = clamp(u.shape.x, bw * 0.5, min(size.x, size.y) * 0.5);
    let q = abs(i.p - size * 0.5) - size * 0.5 + vec2<f32>(r);
    let d = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
    // The card's own border coverage, and a 3pt band on the same centre line.
    let line = clamp(0.5 - d, 0.0, 1.0) - clamp(0.5 - (d + bw), 0.0, 1.0);
    let halo = clamp(1.5 * u.shape.w + 0.5 - abs(d + bw * 0.5), 0.0, 1.0);
    let s = along(i.p, size, r, r - bw * 0.5);
    let behind = fract(u.shape.z - s.x / s.y) * s.y;
    let trail = u.fade.y * fade(behind, s.y, u.fade.x) * line;
    let glow = u.fade.w * fade(behind, s.y, u.fade.z) * halo;
    let a = (1.0 - (1.0 - trail) * (1.0 - glow)) * u.color.a;
    return vec4<f32>(u.color.rgb * a, a);
}
"#;
