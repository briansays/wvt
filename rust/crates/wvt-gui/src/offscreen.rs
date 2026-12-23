//! Frames without a window: for --headless and for tests. Pictures need a graphics driver, which
//! can be one in software (Mesa); the frames alone need none.
use std::time::Instant;

use eframe::egui_wgpu;
use eframe::egui_wgpu::wgpu;
use egui::{Context, Event, RawInput, Rect, Ui, ViewportId};
use wvt_io::snapshot::RgbImage;

use crate::level_image;

pub struct Offscreen {
    pub ctx: Context,
    /// Pixels.
    size: [u32; 2],
    scale: f32,
    start: Instant,
    gpu: Option<Gpu>,
}
struct Gpu {
    name: String,
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: egui_wgpu::Renderer,
    target: wgpu::Texture,
}
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

impl Gpu {
    fn new(size: [u32; 2]) -> Result<Gpu, String> {
        // OpenGL only when there is nothing else: a driver of it can crash without a desktop (that
        // of VMware on Windows did), and an instance starts the drivers of all its backends.
        let adapter = |backends| {
            let mut wanted = wgpu::InstanceDescriptor::new_without_display_handle();
            wanted.backends = backends;
            let instance = wgpu::Instance::new(wanted);
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
        };
        let adapter =
            adapter(wgpu::Backends::PRIMARY).or_else(|_| adapter(wgpu::Backends::GL)).map_err(|e| e.to_string())?;
        let wanted = wgpu::DeviceDescriptor { required_limits: adapter.limits(), ..Default::default() };
        let (device, queue) = pollster::block_on(adapter.request_device(&wanted)).map_err(|e| e.to_string())?;
        let most = device.limits().max_texture_dimension_2d;
        if size.iter().any(|s| *s == 0 || *s > most) {
            return Err(format!("a picture has 1 to {most} pixels in each direction"));
        }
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
        let mut renderer = egui_wgpu::Renderer::new(&device, FORMAT, egui_wgpu::RendererOptions::default());
        level_image::install(&mut renderer, &device, FORMAT);
        Ok(Gpu { name: adapter.get_info().name, device, queue, renderer, target })
    }
    fn draw(&mut self, out: &egui::FullOutput, jobs: &[egui::ClippedPrimitive], size: [u32; 2]) {
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: size, pixels_per_point: out.pixels_per_point };
        for (id, deltas) in &out.textures_delta.set {
            for delta in deltas {
                self.renderer.update_texture(&self.device, &self.queue, *id, delta);
            }
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let more = self.renderer.update_buffers(&self.device, &self.queue, &mut encoder, jobs, &screen);
        let view = self.target.create_view(&Default::default());
        {
            let ops = wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store };
            let to = wgpu::RenderPassColorAttachment { view: &view, depth_slice: None, resolve_target: None, ops };
            let pass = wgpu::RenderPassDescriptor { color_attachments: &[Some(to)], ..Default::default() };
            let mut pass = encoder.begin_render_pass(&pass).forget_lifetime();
            self.renderer.render(&mut pass, jobs, &screen);
        }
        self.queue.submit(more.into_iter().chain([encoder.finish()]));
        self.wait();
        for id in &out.textures_delta.free {
            self.renderer.free_texture(id);
        }
    }
    fn wait(&self) {
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }
    fn read(&self) -> Result<RgbImage, String> {
        let (w, h) = (self.target.width(), self.target.height());
        let row = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row) * u64::from(h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None };
        let to = wgpu::TexelCopyBufferInfo { buffer: &buffer, layout };
        encoder.copy_texture_to_buffer(self.target.as_image_copy(), to, self.target.size());
        self.queue.submit([encoder.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |_| ());
        self.wait();
        let data = buffer.slice(..).get_mapped_range().map_err(|e| e.to_string())?;
        let (w, h) = (w as usize, h as usize);
        let rows = data.chunks(row as usize).take(h);
        let px = rows.flat_map(|r| r[..w * 4].chunks_exact(4)).flat_map(|p| [p[0], p[1], p[2]]).collect();
        Ok(RgbImage { w, h, px })
    }
}

impl Offscreen {
    pub fn new(size: [u32; 2], scale: f32, pictures: bool) -> Result<Offscreen, String> {
        let gpu = if pictures { Some(Gpu::new(size)?) } else { None };
        Ok(Offscreen { ctx: Context::default(), size, scale, start: Instant::now(), gpu })
    }
    /// Of the graphics driver.
    pub fn renderer(&self) -> &str {
        self.gpu.as_ref().map_or("none", |g| &g.name)
    }
    pub fn frame(&mut self, events: Vec<Event>, ui: impl FnMut(&mut Ui)) {
        let points = egui::vec2(self.size[0] as f32, self.size[1] as f32) / self.scale;
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, points)),
            time: Some(self.start.elapsed().as_secs_f64()),
            max_texture_side: self.gpu.as_ref().map(|g| g.device.limits().max_texture_dimension_2d as usize),
            events,
            ..Default::default()
        };
        if let Some(v) = input.viewports.get_mut(&ViewportId::ROOT) {
            v.native_pixels_per_point = Some(self.scale);
        }
        let mut out = self.ctx.run_ui(input, ui);
        if let Some(gpu) = &mut self.gpu {
            let jobs = self.ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
            gpu.draw(&out, &jobs, self.size);
        }
        out.textures_delta.clear();
    }
    /// The last frame.
    pub fn picture(&self) -> Result<RgbImage, String> {
        self.gpu.as_ref().ok_or("no graphics driver")?.read()
    }
}
