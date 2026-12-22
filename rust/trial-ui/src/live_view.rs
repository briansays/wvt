//! The live view: a spectrum over a waterfall, linked in frequency and in their crosshair.
use std::time::Instant;

use egui::{vec2, Color32, Sense, Ui};
use wvt_common::num::fmt_si;
use wvt_live::live::{LiveEngine, Stats};

use crate::plot::{plot, Axis, View};
use crate::waterfall::Waterfall;

const AVG: Color32 = Color32::from_rgb(153, 217, 255);
const PEAK: Color32 = Color32::from_rgb(200, 90, 70);
const HOVER: Color32 = Color32::from_rgba_premultiplied(110, 110, 110, 110);
const MARKER: Color32 = Color32::from_rgb(120, 255, 120);

pub struct LiveView {
    pub live: LiveEngine,
    rows: usize,
    stats: Stats,
    band: View,
    gen: Option<u64>,
    pub waterfall: Option<Waterfall>,
    avg: Vec<f64>,
    peak: Vec<f64>,
    avg_db: Vec<f64>,
    peak_db: Vec<f64>,
    pub freq: View,
    level: View,
    ago: View,
    spectrum_part: f32,
    /// The crosshair: a frequency, and seconds ago.
    pub hover: (Option<f64>, Option<f64>),
    markers: [f64; 2],
    pub channel: Option<f64>,
    ranged: Instant,
    pub frames: u32,
    second: (Instant, u32, u32),
}

fn hz(v: f64, step: f64) -> String {
    let digits = (v.abs().max(step).log10().floor() - step.log10().floor()) as i32 + 1;
    fmt_si(v, "Hz", digits.clamp(3, 12) as _)
}
fn plain(v: f64, _: f64) -> String {
    format!("{v}")
}
fn seconds(v: f64, _: f64) -> String {
    fmt_si(v, "s", 4)
}
fn db(lin: &[f64]) -> Vec<f64> {
    lin.iter().map(|p| 10.0 * (p + 1e-20).log10()).collect()
}

impl LiveView {
    pub fn new(live: LiveEngine, rows: usize) -> LiveView {
        let none = View::new(0.0, 1.0);
        let now = Instant::now();
        LiveView {
            live,
            rows,
            stats: Stats::default(),
            band: none,
            gen: None,
            waterfall: None,
            avg: Vec::new(),
            peak: Vec::new(),
            avg_db: Vec::new(),
            peak_db: Vec::new(),
            freq: none,
            level: none,
            ago: none,
            spectrum_part: 0.3,
            hover: (None, None),
            markers: [0.0; 2],
            channel: None,
            ranged: now,
            frames: 0,
            second: (now, 0, 0),
        }
    }

    /// Fills the history with noise, for the timing of a full one.
    pub fn fill(&mut self) {
        if let Some(w) = &mut self.waterfall {
            let mut k = 1u32;
            let mut noise = || {
                k = k.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                1e-9 * (1.0 + (k >> 16) as f32 / 65536.0)
            };
            let lin: Vec<f32> = (0..w.cols * w.rows).map(|_| noise()).collect();
            w.push(&lin);
        }
    }
    /// The time to give all rows new colors.
    pub fn recolor(&mut self) -> Option<std::time::Duration> {
        let w = self.waterfall.as_mut()?;
        let from = Instant::now();
        w.set_range(w.range);
        Some(from.elapsed())
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        self.stats = self.live.stats().unwrap_or_default();
        let r = self.live.take_rows();
        if r.lin.is_empty() {
            return;
        }
        if self.gen != Some(r.gen) || self.waterfall.as_ref().is_none_or(|w| w.cols != r.cols) {
            self.gen = Some(r.gen);
            self.waterfall = Some(Waterfall::new(ctx, r.cols, self.rows, (-100.0, -20.0)));
            self.band = View::new(r.f0, r.f1);
            self.freq = self.band;
            self.markers = [0.4, 0.6].map(|p| r.f0 + p * self.band.span());
            self.level = View::new(-120.0, 0.0);
            self.ago = View::new(0.0, self.rows as f64 * self.row_time());
            self.avg.clear();
        }
        for lin in r.lin.chunks_exact(r.cols) {
            if self.avg.is_empty() {
                self.avg = lin.iter().map(|p| f64::from(*p)).collect();
                self.peak = self.avg.clone();
            }
            for ((a, k), p) in self.avg.iter_mut().zip(&mut self.peak).zip(lin) {
                let p = f64::from(*p);
                *a += (p - *a) / 10.0;
                *k = k.max(p);
            }
        }
        (self.avg_db, self.peak_db) = (db(&self.avg), db(&self.peak));
        let w = self.waterfall.as_mut().expect("made above");
        w.push(&r.lin);
        if self.ranged.elapsed().as_secs_f64() > 0.5 {
            self.ranged = Instant::now();
            let near = |(a, b): (f32, f32)| (a - w.range.0).abs() < 2.0 && (b - w.range.1).abs() < 2.0;
            if let Some(range) = w.auto_range().filter(|r| !near(*r)) {
                w.set_range(range);
                self.level = View::new(f64::from(range.0) - 5.0, f64::from(range.1) + 10.0);
            }
        }
    }
    fn row_time(&self) -> f64 {
        if self.stats.row_period > 0.0 {
            self.stats.row_period
        } else {
            1.0 / 30.0
        }
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        self.frames += 1;
        let (start, frames, fps) = self.second;
        self.second = match start.elapsed().as_secs_f32() {
            t if t >= 1.0 => (Instant::now(), 0, ((frames + 1) as f32 / t).round() as u32),
            _ => (start, frames + 1, fps),
        };
        let dt = self.row_time();
        let Some(w) = &self.waterfall else {
            ui.label("waiting for the first rows");
            return;
        };
        let (freqs, step) = (self.band, self.band.span() / w.cols as f64);
        let old = std::mem::take(&mut self.hover);
        let limits = View::new(freqs.min - freqs.span() / 2.0, freqs.max + freqs.span() / 2.0);
        let size = ui.available_size() - vec2(0.0, 26.0);
        let top = (size.y * self.spectrum_part).max(90.0);

        let x = Axis { view: &mut self.freq, fit: freqs, limits, inverted: false, format: hz };
        let fit = View::new(f64::from(w.range.0) - 5.0, f64::from(w.range.1) + 10.0);
        let y = Axis { view: &mut self.level, fit, limits: View::new(-250.0, 100.0), inverted: false, format: plain };
        plot(ui, "spectrum", vec2(size.x, top), x, y, |p| {
            p.line(freqs.min + step / 2.0, step, &self.peak_db, PEAK);
            p.line(freqs.min + step / 2.0, step, &self.avg_db, AVG);
            for (name, m) in ["m1", "m2"].into_iter().zip(&mut self.markers) {
                p.drag_x(name, m, MARKER);
            }
            if let Some(f) = old.0 {
                p.vline(f, HOVER);
            }
            self.hover.0 = p.pointer.map(|p| p.0);
            self.channel = p.ctrl_click.map(|p| p.0).or(self.channel);
        });

        let (bar, split) = ui.allocate_exact_size(vec2(size.x, 6.0), Sense::drag());
        if split.hovered() || split.dragged() {
            ui.set_cursor_icon(egui::CursorIcon::ResizeVertical);
            ui.painter().rect_filled(bar, 0.0, Color32::from_white_alpha(40));
        }
        self.spectrum_part = (self.spectrum_part + split.drag_delta().y / size.y.max(1.0)).clamp(0.08, 0.8);

        let span = w.rows as f64 * dt;
        let x = Axis { view: &mut self.freq, fit: freqs, limits, inverted: false, format: hz };
        let y = Axis {
            view: &mut self.ago,
            fit: View::new(0.0, span),
            limits: View::new(-0.02 * span, 1.02 * span),
            inverted: true,
            format: seconds,
        };
        plot(ui, "waterfall", vec2(size.x, size.y - top - 14.0), x, y, |p| {
            // The newest row is before `head`. The rows of the ring go down in time, so each part
            // is upside down in the texture.
            let (head, rows) = (w.head, w.rows);
            let at = |k: usize| k as f32 / rows as f32;
            if head > 0 {
                p.image(w.texture(), freqs, View::new(0.0, head as f64 * dt), (at(head), 0.0));
            }
            if w.filled == rows {
                p.image(w.texture(), freqs, View::new(head as f64 * dt, span), (1.0, at(head)));
            }
            if let Some(f) = self.channel {
                let half = freqs.span() / 40.0;
                p.rect(View::new(f - half, f + half), View::new(-span, 2.0 * span), Color32::from_white_alpha(30));
            }
            for (name, m) in ["m1", "m2"].into_iter().zip(&mut self.markers) {
                p.drag_x(name, m, MARKER);
            }
            if let Some(f) = old.0 {
                p.vline(f, HOVER);
            }
            if let Some(a) = old.1 {
                p.hline(a, HOVER);
            }
            if let Some((f, a)) = p.pointer {
                self.hover = (Some(f), Some(a));
            }
            self.channel = p.ctrl_click.map(|p| p.0).or(self.channel);
        });

        ui.horizontal(|ui| {
            if let Some(f) = self.hover.0 {
                ui.label(format!("f={}", fmt_si(f, "Hz", 8)));
            }
            if let (Some(f), Some(a)) = self.hover {
                ui.label(format!("{} ago", fmt_si(a, "s", 3)));
                if let Some(v) = w.at(a / dt, (f - freqs.min) / step) {
                    ui.label(format!("{v:.1} dB"));
                }
            }
            let apart = (self.markers[1] - self.markers[0]).abs();
            ui.label(format!("dF={} | {} | {} fps", fmt_si(apart, "Hz", 6), self.stats.description, self.second.2));
        });
    }
}
