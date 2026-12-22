//! The history of the live rows, as a ring in a texture: only new rows go to the GPU.
use egui::{Color32, ColorImage, Context, TextureFilter, TextureHandle, TextureOptions};

/// The colors of ImPlot's Viridis, between which it makes the others.
const VIRIDIS: [u32; 11] = [
    0xff540144, 0xff752448, 0xff874441, 0xff8d5f35, 0xff8e782a, 0xff8c9121, 0xff84a822, 0xff70bf44, 0xff51d17a,
    0xff26dfbd, 0xff25e7fd,
];

pub fn colors() -> [Color32; 256] {
    std::array::from_fn(|i| {
        let t = i as f32 / 255.0 * 10.0;
        let k = (t as usize).min(9);
        let part = |c: u32, s: u32| (c >> s & 255) as f32;
        let mix = |s| {
            let (a, b) = (part(VIRIDIS[k], s), part(VIRIDIS[k + 1], s));
            (a + (b - a) * (t - k as f32)).round() as u8
        };
        Color32::from_rgb(mix(0), mix(8), mix(16))
    })
}

pub struct Waterfall {
    pub cols: usize,
    pub rows: usize,
    /// The next row to write.
    pub head: usize,
    pub filled: usize,
    pub range: (f32, f32),
    db: Vec<f32>,
    lut: [Color32; 256],
    texture: TextureHandle,
}
const OPTIONS: TextureOptions = TextureOptions {
    magnification: TextureFilter::Nearest,
    minification: TextureFilter::Linear,
    ..TextureOptions::NEAREST
};

impl Waterfall {
    pub fn new(ctx: &Context, cols: usize, rows: usize, range: (f32, f32)) -> Waterfall {
        let image = ColorImage::filled([cols, rows], Color32::BLACK);
        let texture = ctx.load_texture("waterfall", image, OPTIONS);
        Waterfall { cols, rows, head: 0, filled: 0, range, db: vec![-200.0; cols * rows], lut: colors(), texture }
    }
    pub fn texture(&self) -> egui::TextureId {
        self.texture.id()
    }
    fn upload(&mut self, row: usize, n: usize) {
        let scale = 255.0 / (self.range.1 - self.range.0).max(1e-3);
        let color = |v: &f32| self.lut[((v - self.range.0) * scale).clamp(0.0, 255.0) as usize];
        let pixels = self.db[row * self.cols..(row + n) * self.cols].iter().map(color).collect();
        self.texture.set_partial([0, row], ColorImage::new([self.cols, n], pixels), OPTIONS);
    }
    /// Whole rows of linear power, the oldest first.
    pub fn push(&mut self, mut lin: &[f32]) {
        let skip = (lin.len() / self.cols).saturating_sub(self.rows);
        lin = &lin[skip * self.cols..];
        while !lin.is_empty() {
            let n = (lin.len() / self.cols).min(self.rows - self.head);
            let (now, rest) = lin.split_at(n * self.cols);
            let to = &mut self.db[self.head * self.cols..][..now.len()];
            to.iter_mut().zip(now).for_each(|(d, p)| *d = 10.0 * (p + 1e-20).log10());
            self.upload(self.head, n);
            self.head = (self.head + n) % self.rows;
            self.filled = (self.filled + n).min(self.rows);
            lin = rest;
        }
    }
    pub fn set_range(&mut self, range: (f32, f32)) {
        self.range = range;
        if self.filled > 0 {
            self.upload(0, self.filled);
        }
    }
    /// The 5 % and 99.9 % levels, with a margin.
    pub fn auto_range(&self) -> Option<(f32, f32)> {
        let all = &self.db[..self.filled * self.cols];
        let mut s: Vec<f32> = all.iter().step_by((all.len() / 100_000).max(1)).copied().collect();
        let last = s.len().checked_sub(1)?;
        let mut at = |p: f64| *s.select_nth_unstable_by((p * last as f64) as usize, f32::total_cmp).1;
        let lo = (at(0.05) - 3.0).floor();
        Some((lo, (at(0.999) + 3.0).max(lo + 20.0).ceil()))
    }
    /// The level `ago` rows before the newest.
    pub fn at(&self, ago: f64, col: f64) -> Option<f32> {
        let inside = ago >= 0.0 && ago < self.filled as f64 && col >= 0.0 && col < self.cols as f64;
        let row = |a: usize| (self.head + self.rows - 1 - a) % self.rows;
        inside.then(|| self.db[row(ago as usize) * self.cols + col as usize])
    }
}
