//! Frames without a window: for screenshots, tests, and to time the parts of a frame.
use std::time::{Duration, Instant};

use eframe::{egui_wgpu, wgpu};
use egui::{Context, Rect, Ui, ViewportId};

pub struct Offscreen {
    pub ctx: Context,
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: egui_wgpu::Renderer,
    target: wgpu::Texture,
    size: [u32; 2],
    scale: f32,
    start: Instant,
}
#[derive(Default, Clone, Copy)]
pub struct Times {
    pub ui: Duration,
    pub tessellate: Duration,
    /// Textures and buffers to the GPU, and the commands.
    pub submit: Duration,
    /// Until the GPU is done.
    pub gpu: Duration,
}
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

impl Offscreen {
    pub fn new(size: [u32; 2], scale: f32) -> Result<Offscreen, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .map_err(|e| e.to_string())?;
        let limits = adapter.limits();
        let wanted = wgpu::DeviceDescriptor { required_limits: limits, ..Default::default() };
        let (device, queue) = pollster::block_on(adapter.request_device(&wanted)).map_err(|e| e.to_string())?;
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let renderer = egui_wgpu::Renderer::new(&device, FORMAT, egui_wgpu::RendererOptions::default());
        println!("off-screen on {} ({:?})", adapter.get_info().name, adapter.get_info().backend);
        Ok(Offscreen { ctx: Context::default(), device, queue, renderer, target, size, scale, start: Instant::now() })
    }

    pub fn frame(&mut self, events: Vec<egui::Event>, ui: impl FnMut(&mut Ui)) -> Times {
        let mut t = Times::default();
        let points = egui::vec2(self.size[0] as f32, self.size[1] as f32) / self.scale;
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, points)),
            time: Some(self.start.elapsed().as_secs_f64()),
            max_texture_side: Some(self.device.limits().max_texture_dimension_2d as usize),
            events,
            ..Default::default()
        };
        if let Some(v) = input.viewports.get_mut(&ViewportId::ROOT) {
            v.native_pixels_per_point = Some(self.scale);
        }
        let mut from = Instant::now();
        let mut lap = || std::mem::replace(&mut from, Instant::now()).elapsed();
        let mut out = self.ctx.run_ui(input, ui);
        t.ui = lap();
        let jobs = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        t.tessellate = lap();
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: self.size, pixels_per_point: out.pixels_per_point };
        for (id, deltas) in &out.textures_delta.set {
            for delta in deltas {
                self.renderer.update_texture(&self.device, &self.queue, *id, delta);
            }
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.renderer.update_buffers(&self.device, &self.queue, &mut encoder, &jobs, &screen);
        let view = self.target.create_view(&Default::default());
        {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            self.renderer.render(&mut pass, &jobs, &screen);
        }
        self.queue.submit([encoder.finish()]);
        t.submit = lap();
        self.wait();
        t.gpu = lap();
        for id in &out.textures_delta.free {
            self.renderer.free_texture(id);
        }
        out.textures_delta.clear();
        t
    }
    fn wait(&self) {
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }

    pub fn png(&self, path: &str) -> Result<(), String> {
        let [w, h] = self.size;
        let row = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row * h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None };
        encoder.copy_texture_to_buffer(
            self.target.as_image_copy(),
            wgpu::TexelCopyBufferInfo { buffer: &buffer, layout },
            self.target.size(),
        );
        self.queue.submit([encoder.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |_| ());
        self.wait();
        let data = buffer.slice(..).get_mapped_range().map_err(|e| e.to_string())?;
        let pixels: Vec<u8> = data.chunks(row as usize).flat_map(|r| &r[..w as usize * 4]).copied().collect();
        let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
        let mut png = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        png.set_color(png::ColorType::Rgba);
        let mut png = png.write_header().map_err(|e| e.to_string())?;
        png.write_image_data(&pixels).map_err(|e| e.to_string())
    }
}
