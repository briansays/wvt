//! Pictures of numbers on the plots.
use egui::{Color32, ColorImage, TextureHandle, TextureId, TextureOptions, Tooltip};
use wvt_common::num::{fmt_g, fmt_si};
use wvt_dsp::density::{fast_db, DensityImage};
use wvt_dsp::detect::Image;

use crate::axis::View;
use crate::colormap;
use crate::plot::Plot;
use crate::viewer::Viewer;

/// Sharp when it is large, and all its values count when it is small.
const LOOK: TextureOptions = TextureOptions {
    magnification: egui::TextureFilter::Nearest,
    minification: egui::TextureFilter::Linear,
    ..TextureOptions::NEAREST
};

pub type Look = [f64; 5];

/// A picture that is made again only when its numbers or its colors change.
#[derive(Default)]
pub struct Picture {
    texture: Option<TextureHandle>,
    /// How it was made: the colormap, the range of the colors ...
    look: Option<Look>,
}
impl Picture {
    /// The numbers are new.
    pub fn stale(&mut self) {
        self.look = None;
    }
    fn texture(&mut self, p: &Plot, look: Look, make: impl FnOnce() -> ColorImage) -> TextureId {
        if let (Some(t), true) = (&self.texture, self.look == Some(look)) {
            return t.id();
        }
        self.look = Some(look);
        let image = make();
        match &mut self.texture {
            Some(t) => {
                t.set(image, LOOK);
                t.id()
            }
            empty => empty.insert(p.ui.ctx().load_texture("picture", image, LOOK)).id(),
        }
    }
    /// How often each level occurs at each frequency.
    pub fn density(&mut self, p: &Plot, d: &DensityImage, v: &Viewer) {
        if d.levels == 0 || d.peak <= 0.0 {
            return;
        }
        let look = [v.colormap as f64, f64::from(u8::from(v.density_log)), 0.0, 0.0, 0.0];
        let place = (View::new(d.f0, d.f1), View::new(d.db0, d.db0 + d.levels as f64 * d.step));
        self.show(p, look, place, || density_image(d, v.colormap, v.density_log));
        let Some((f, db)) = p.pointer else { return };
        if let Some(part) = d.at(f, db).filter(|v| *v > 0.0) {
            let text =
                format!("{}, {db:.1} dBFS\n{} % of the FFTs", fmt_si(f, "Hz", 8), fmt_g(100.0 * f64::from(part), 3));
            pointer_note(p, "density", &text);
        }
    }
    /// Counts in rows of `cols`, the first row at the top; the colors are logarithmic.
    pub fn counts(&mut self, p: &Plot, counts: &[f32], cols: usize, (x, y): (View, View), map: usize) {
        if cols == 0 || counts.len() < cols {
            return;
        }
        self.show(p, [map as f64, 0.0, 0.0, 0.0, 0.0], (x, y), || counts_image(counts, cols, map));
    }
    /// Levels with the colors from `lo` to `hi`. `down`: the first row is at the largest y.
    pub fn levels(&mut self, p: &Plot, d: &Image, at: (View, View), down: bool, (lo, hi): (f32, f32), map: usize) {
        if d.w == 0 || d.h == 0 {
            return;
        }
        self.show(p, [map as f64, lo.into(), hi.into(), 0.0, 0.0], at, || {
            let colors = colormap::ALL[map].table();
            let color = |v: &f32| colors[((v - lo) / (hi - lo).max(1e-6) * 255.0).clamp(0.0, 255.0) as usize];
            let rows = d.px.chunks_exact(d.w);
            let pixels =
                if down { rows.flatten().map(color).collect() } else { rows.rev().flatten().map(color).collect() };
            ColorImage::new([d.w, d.h], pixels)
        });
    }
    /// Its first row is at the largest y.
    pub fn show(&mut self, p: &Plot, look: Look, (x, y): (View, View), make: impl FnOnce() -> ColorImage) {
        let texture = self.texture(p, look, make);
        p.picture(texture, x, y);
    }
}

/// The colors go up to the largest fraction; logarithmic: over 4 decades. Nothing is transparent.
fn density_image(d: &DensityImage, map: usize, log: bool) -> ColorImage {
    let colors = colormap::ALL[map].table();
    let color = |v: &f32| {
        if *v <= 0.0 {
            return Color32::TRANSPARENT;
        }
        let part = if log { 1.0 + fast_db(v / d.peak) / 40.0 } else { v / d.peak };
        colors[(part * 255.0).clamp(12.0, 255.0) as usize]
    };
    let rows = d.frac.chunks_exact(d.cols).rev();
    ColorImage::new([d.cols, d.levels], rows.flatten().map(color).collect())
}
fn counts_image(counts: &[f32], cols: usize, map: usize) -> ColorImage {
    let colors = colormap::ALL[map].table();
    let most = counts.iter().fold(1f32, |m, v| m.max(*v)).ln_1p();
    let color = |v: &f32| match *v > 0.0 {
        true => colors[((0.08 + 0.92 * v.ln_1p() / most) * 255.0).clamp(0.0, 255.0) as usize],
        false => Color32::from_rgb(12, 12, 16),
    };
    let rows = counts.len() / cols;
    ColorImage::new([cols, rows], counts[..rows * cols].iter().map(color).collect())
}

/// A text at the pointer.
pub fn pointer_note(p: &Plot, name: &str, text: &str) {
    let (ctx, layer, id) = (p.ui.ctx().clone(), p.ui.layer_id(), p.ui.scope_id().with(name));
    Tooltip::always_open(ctx, layer, id, egui::PopupAnchor::Pointer).show(|ui| ui.label(text));
}
