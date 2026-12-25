//! A picture of levels in dB. The graphics card holds the levels and makes the colors, so that a
//! change of the range or of the colormap costs nothing.
use std::collections::HashMap;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use eframe::egui_wgpu::{self, wgpu, CallbackResources, CallbackTrait, ScreenDescriptor};
use egui::{Color32, Rect};
use half::f16;

use crate::colormap::Colormap;

/// Row 0 is the first one in memory.
#[derive(Clone)]
pub struct LevelImage(Arc<Levels>);
struct Levels {
    id: u64,
    cols: u32,
    rows: u32,
    /// Row 0 follows the last one.
    ring: bool,
    data: Mutex<Data>,
}
struct Data {
    levels: Vec<f16>,
    /// The rows (first and number) that the graphics card does not have yet.
    new: Vec<(usize, usize)>,
}
impl Levels {
    fn data(&self) -> MutexGuard<'_, Data> {
        self.data.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
impl LevelImage {
    /// `None` when there are no pixels.
    pub fn new(cols: usize, rows: usize, db: &[f32]) -> Option<LevelImage> {
        assert_eq!(db.len(), cols * rows);
        let levels = db.iter().map(|v| f16::from_f32(*v)).collect();
        (!db.is_empty()).then(|| Self::with(cols, rows, false, levels))
    }
    /// Rows to write one after the other, from the first again after the last. Only new rows go
    /// to the graphics card, and a part of the image can go over the end of the ring.
    pub fn ring(cols: usize, rows: usize) -> LevelImage {
        Self::with(cols.max(1), rows.max(1), true, vec![f16::from_f32(-200.0); cols.max(1) * rows.max(1)])
    }
    fn with(cols: usize, rows: usize, ring: bool, levels: Vec<f16>) -> LevelImage {
        static IDS: AtomicU64 = AtomicU64::new(1);
        let id = IDS.fetch_add(1, Relaxed);
        let data = Mutex::new(Data { levels, new: Vec::new() });
        LevelImage(Arc::new(Levels { id, cols: cols as u32, rows: rows as u32, ring, data }))
    }
    /// Whole rows, which end before the end of the ring.
    pub fn write(&self, first: usize, db: &[f32]) {
        let (cols, mut data) = (self.0.cols as usize, self.0.data());
        let to = &mut data.levels[first * cols..][..db.len()];
        to.iter_mut().zip(db).for_each(|(to, v)| *to = f16::from_f32(*v));
        data.new.push((first, db.len() / cols));
        // An image that no plot shows does not collect them for ever: then it is new as a whole.
        if data.new.len() > 256 {
            data.new = vec![(0, self.0.rows as usize)];
        }
    }
    /// The part `uv` (0 to 1, row 0 at 0) over `rect`.
    pub fn shape(&self, rect: Rect, uv: Rect, db: (f32, f32), colors: &Colormap) -> egui::Shape {
        let paint = Paint { image: self.clone(), uv, db, colors: colors.table() };
        egui_wgpu::Callback::new_paint_callback(rect, paint).into()
    }
}

struct Paint {
    image: LevelImage,
    uv: Rect,
    db: (f32, f32),
    colors: [Color32; 256],
}

/// The uniform buffer: the part of the image, the range, whether the target wants linear light,
/// and the colors.
const UNIFORM_FLOATS: usize = 8 + 256 * 4;
const SHADER: &str = "
struct Settings { uv: vec4<f32>, lo: f32, hi: f32, linear_target: f32, unused: f32, colors: array<vec4<f32>, 256> };
@group(0) @binding(0) var<uniform> s: Settings;
@group(0) @binding(1) var levels: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
struct Corner { @builtin(position) at: vec4<f32>, @location(0) uv: vec2<f32> };
@vertex fn corner(@builtin(vertex_index) i: u32) -> Corner {
    let p = vec2<f32>(f32(i & 1u), f32(i >> 1u));
    return Corner(vec4<f32>(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0), mix(s.uv.xy, s.uv.zw, p));
}
@fragment fn color(c: Corner) -> @location(0) vec4<f32> {
    let level = textureSample(levels, samp, c.uv).r;
    let k = clamp((level - s.lo) * 255.0 / max(s.hi - s.lo, 0.001), 0.0, 255.0);
    let rgb = s.colors[u32(k)].rgb;
    let light = select(pow((rgb + 0.055) / 1.055, vec3<f32>(2.4)), rgb / 12.92, rgb <= vec3<f32>(0.04045));
    return vec4<f32>(select(rgb, light, s.linear_target > 0.5), 1.0);
}
";

/// What stays on the graphics card between frames.
struct Pipeline {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    ring_sampler: wgpu::Sampler,
    linear_target: bool,
    images: HashMap<u64, Uploaded>,
}
struct Uploaded {
    texture: wgpu::Texture,
    uniform: wgpu::Buffer,
    group: wgpu::BindGroup,
    used: bool,
}

/// Before the first frame.
pub fn install(state: &mut egui_wgpu::Renderer, device: &wgpu::Device, target: wgpu::TextureFormat) {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("levels"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None };
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("levels"),
        entries: &[
            entry(
                0,
                wgpu::ShaderStages::VERTEX_FRAGMENT,
                wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: NonZeroU64::new(UNIFORM_FLOATS as u64 * 4),
                },
            ),
            entry(
                1,
                wgpu::ShaderStages::FRAGMENT,
                wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
            ),
            entry(2, wgpu::ShaderStages::FRAGMENT, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
        ],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("levels"),
        bind_group_layouts: &[Some(&layout)],
        ..Default::default()
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("levels"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("corner"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("color"),
            compilation_options: Default::default(),
            targets: &[Some(target.into())],
        }),
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    });
    // As in the C++ window: smooth when a pixel covers more levels, sharp when it covers less.
    let sampler = |rows| {
        device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("levels"),
            address_mode_v: rows,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        })
    };
    let (sampler, ring_sampler) = (sampler(wgpu::AddressMode::ClampToEdge), sampler(wgpu::AddressMode::Repeat));
    let linear_target = target.is_srgb();
    let images = HashMap::new();
    state.callback_resources.insert(Pipeline { pipeline, layout, sampler, ring_sampler, linear_target, images });
}

impl Pipeline {
    fn upload(&self, device: &wgpu::Device, queue: &wgpu::Queue, l: &Levels) -> Uploaded {
        let size = wgpu::Extent3d { width: l.cols, height: l.rows, depth_or_array_layers: 1 };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("levels"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        l.data().new = vec![(0, l.rows as usize)];
        write_rows(queue, &texture, l);
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("levels"),
            size: UNIFORM_FLOATS as u64 * 4,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let view = texture.create_view(&Default::default());
        let sampler = if l.ring { &self.ring_sampler } else { &self.sampler };
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("levels"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            ],
        });
        Uploaded { texture, uniform, group, used: true }
    }
}
/// The new rows.
fn write_rows(queue: &wgpu::Queue, texture: &wgpu::Texture, l: &Levels) {
    let mut data = l.data();
    for (first, n) in std::mem::take(&mut data.new) {
        let cols = l.cols as usize;
        let bytes: Vec<u8> = data.levels[first * cols..][..n * cols].iter().flat_map(|v| v.to_ne_bytes()).collect();
        let to = wgpu::TexelCopyTextureInfo {
            origin: wgpu::Origin3d { x: 0, y: first as u32, z: 0 },
            ..texture.as_image_copy()
        };
        let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(l.cols * 2), rows_per_image: None };
        let size = wgpu::Extent3d { width: l.cols, height: n as u32, depth_or_array_layers: 1 };
        queue.write_texture(to, &bytes, layout, size);
    }
}

impl CallbackTrait for Paint {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _: &ScreenDescriptor,
        _: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(p) = resources.get_mut::<Pipeline>() else { return Vec::new() };
        let l = &self.image.0;
        if !p.images.contains_key(&l.id) {
            let new = p.upload(device, queue, l);
            p.images.insert(l.id, new);
        }
        let linear = if p.linear_target { 1.0 } else { 0.0 };
        let Some(image) = p.images.get_mut(&l.id) else { return Vec::new() };
        image.used = true;
        write_rows(queue, &image.texture, l);
        let head = [self.uv.min.x, self.uv.min.y, self.uv.max.x, self.uv.max.y, self.db.0, self.db.1, linear, 0.0];
        let part = |v: u8| f32::from(v) / 255.0;
        let colors = self.colors.iter().flat_map(|c| [part(c.r()), part(c.g()), part(c.b()), 1.0]);
        let bytes: Vec<u8> = head.into_iter().chain(colors).flat_map(f32::to_ne_bytes).collect();
        queue.write_buffer(&image.uniform, 0, &bytes);
        Vec::new()
    }
    fn finish_prepare(
        &self,
        _: &wgpu::Device,
        _: &wgpu::Queue,
        _: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        // Images that no plot of this frame shows. The first of the plots does it for all.
        if let Some(p) = resources.get_mut::<Pipeline>() {
            if p.images.get(&self.image.0.id).is_some_and(|i| i.used) {
                p.images.retain(|_, i| std::mem::take(&mut i.used));
            }
        }
        Vec::new()
    }
    fn paint(&self, _: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, resources: &CallbackResources) {
        let Some(p) = resources.get::<Pipeline>() else { return };
        let Some(image) = p.images.get(&self.image.0.id) else { return };
        pass.set_pipeline(&p.pipeline);
        pass.set_bind_group(0, &image.group, &[]);
        pass.draw(0..4, 0..1);
    }
}
