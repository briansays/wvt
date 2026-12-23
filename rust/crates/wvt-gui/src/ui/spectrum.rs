//! The left side: the spectrum of the view over the waterfall.
use egui::{pos2, vec2, Align2, Color32, Rect, Sense, Stroke, TextStyle, Tooltip, Ui};
use wvt_common::num::fmt_si;
use wvt_dsp::filter::WindowType;
use wvt_io::marker::MeasPlot;
use wvt_io::snapshot::SnapPlot;

use super::export::Fill;
use super::fields::{choose, item, label, number, options, room, row, weak, width, WARN};
use super::{App, HOVER, TIME_MARKER};
use crate::axis::{Format, View};
use crate::colormap;
use crate::plot::{em, plot, text_width, Axis, Options, Plot};
use crate::viewer::Viewer;

pub(super) const AVG: Color32 = Color32::from_rgb(153, 217, 255);
pub(super) const PEAK: Color32 = Color32::from_rgba_premultiplied(138, 61, 46, 153);
const CHANNEL: Color32 = Color32::from_rgb(51, 230, 230);
const FREQ_MARKER: Color32 = Color32::from_rgb(255, 153, 230);

impl App {
    pub(super) fn spectrum_side(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| waterfall_row(ui, &mut self.viewer));
        let size = ui.available_size();
        let bar = color_bar_width(ui);
        let top = (size.y * self.viewer.spec_frac).max(em(ui) * 7.0);
        let plots = size.x - bar - 6.0;
        ui.horizontal(|ui| {
            self.spectrum(ui, vec2(plots, top));
            key(ui, "Spectrum\nof view", self.viewer.show_peak);
        });

        split(ui, size, &mut self.viewer.spec_frac);
        let height = ui.available_height().max(80.0);
        ui.horizontal(|ui| {
            self.waterfall(ui, vec2(plots, height));
            let bar = color_bar(ui, height, &self.viewer);
            self.snapshots.extend(SnapPlot::Waterfall, bar);
        });
    }

    pub(super) fn freq_format(&self) -> Format {
        Format::Si { unit: "Hz", offset: if self.viewer.rel_freq { self.viewer.fc } else { 0.0 } }
    }
    /// What both plots have on their frequency axis.
    pub(super) fn on_freqs(&mut self, p: &mut Plot) {
        let v = &mut self.viewer;
        channel(p, v);
        self.audio.channel(p, v);
        if v.show_freq_markers {
            for (f, name) in v.freq_markers.iter_mut().zip(["F1", "F2"]) {
                p.drag_x(name, f, FREQ_MARKER, 1.0);
                p.tag_x(*f, FREQ_MARKER, name);
            }
        }
        if let Some((f, _, _)) = p.clicked.filter(|c| c.2.command || c.2.ctrl) {
            v.demod.chan_on = true;
            v.demod.chan.offset = f - v.fc;
        }
        if let Some((f, _)) = p.pointer {
            self.next_hover.freq = Some(f);
        }
        if let Some(f) = self.hover.freq {
            p.vline(f, HOVER);
        }
    }

    fn spectrum(&mut self, ui: &mut Ui, size: egui::Vec2) {
        let v = &self.viewer;
        let (mut freq, mut level) = (v.freq, v.level);
        let limits = View::new(v.fc - v.fs, v.fc + v.fs);
        let w = v.waterfall.as_ref();
        let peaks = w.filter(|_| v.show_peak).map_or(&[][..], |w| &w.spec_peak);
        let fit = w.and_then(|w| View::fit(w.spec_avg.iter().chain(peaks).copied()));
        let x = Axis {
            view: &mut freq,
            limits,
            min_span: v.fs * 1e-9,
            fit: Some(v.band()),
            format: self.freq_format(),
            label: "",
        };
        let y = Axis {
            view: &mut level,
            limits: View::new(-1000.0, 1000.0),
            min_span: 1e-3,
            fit,
            format: Format::Plain,
            label: "dBFS",
        };
        plot(ui, "spectrum", Options { size, ..Default::default() }, x, y, |p| {
            if let Some(w) = &self.viewer.waterfall {
                if self.viewer.show_peak {
                    p.line(&w.spec_f, &w.spec_peak, PEAK);
                }
                p.line(&w.spec_f, &w.spec_avg, AVG);
            }
            self.on_freqs(p);
            self.points(p, MeasPlot::Spectrum);
            self.snapshots.note_plot(SnapPlot::Spectrum, p, None);
        });
        (self.viewer.freq, self.viewer.level) = (freq, level);
    }

    fn waterfall(&mut self, ui: &mut Ui, size: egui::Vec2) {
        let v = &self.viewer;
        let (mut freq, mut time) = (v.freq, v.time);
        let x = Axis {
            view: &mut freq,
            limits: View::new(v.fc - v.fs, v.fc + v.fs),
            min_span: v.fs * 1e-9,
            fit: Some(v.band()),
            format: self.freq_format(),
            label: "",
        };
        let y = Axis {
            view: &mut time,
            limits: v.time_limits(),
            min_span: 4.0 / v.fs.max(1.0),
            fit: v.waterfall.as_ref().map(|w| View::new(w.t0, w.t1)),
            format: Format::Si { unit: "s", offset: 0.0 },
            label: "",
        };
        let locked = self.export.selecting;
        plot(ui, "waterfall", Options { size, inverted: true, locked, ..Default::default() }, x, y, |p| {
            let v = &self.viewer;
            if let (Some(w), Some(image)) = (&v.waterfall, &v.image) {
                if let Some((rect, uv)) = p.visible(View::new(w.f0, w.f1), View::new(w.t0, w.t1)) {
                    p.add(image.shape(rect, uv, v.db, &colormap::ALL[v.colormap]));
                }
            }
            annotations(p, v);
            self.suppression.highlight(p);
            self.on_freqs(p);
            if self.viewer.show_time_markers {
                for (t, name) in self.viewer.time_markers.iter_mut().zip(["T1", "T2"]) {
                    p.drag_y(name, t, TIME_MARKER, 1.0);
                    p.tag_y(*t, TIME_MARKER, name);
                }
            }
            self.export.region(p, &self.viewer);
            self.audio.head(p, &self.viewer, false);
            if let Some((_, t, _)) = p.clicked.filter(|c| c.2.shift) {
                self.audio.play_from(t, &mut self.viewer);
            }
            self.points(p, MeasPlot::Waterfall);
            if let Some((_, t)) = p.pointer {
                self.next_hover.time = Some(t);
            }
            if let Some(t) = self.hover.time {
                p.hline(t, HOVER);
            }
            self.export.select(p, &self.viewer);
            if !locked {
                egui::Popup::context_menu(&p.response).show(|ui| self.waterfall_menu(ui));
            }
            self.snapshots.note_plot(SnapPlot::Waterfall, p, None);
        });
        // The menu can show everything.
        if !std::mem::take(&mut self.view_set) {
            (self.viewer.freq, self.viewer.time) = (freq, time);
        }
    }

    fn waterfall_menu(&mut self, ui: &mut Ui) {
        let free = !self.export.busy();
        if item(ui, free, "Select a region to export...", "", "Drag a box on the waterfall (Esc cancels)") {
            self.export.selecting = true;
        }
        if item(ui, free, "Export this view...", "", "") {
            self.export.fill(Fill::View, &self.viewer);
        }
        if item(ui, free && self.viewer.demod.chan_on, "Export the channel...", "", "") {
            self.export.fill(Fill::Channel, &self.viewer);
        }
        ui.separator();
        if item(ui, true, "Show everything", "A", "") {
            self.viewer.show_all();
            self.view_set = true;
        }
        if item(ui, self.viewer.points.any(), "Clear point markers", "Shift+M", "") {
            self.viewer.points.clear();
        }
    }
}

fn waterfall_row(ui: &mut Ui, v: &mut Viewer) {
    ui.label("FFT");
    let tip = format!("FFT size: frequency resolution = Fs / N = {}", fmt_si(v.fs / v.nfft as f64, "Hz", 4));
    ui.scope(|ui| choose(ui, "nfft", &mut v.nfft, 7.0, (6..=16).map(|k| (1 << k, (1 << k).to_string()))))
        .response
        .on_hover_text(tip);
    label(ui, "Window", width(ui, 14.0));
    choose(ui, "window", &mut v.window, 14.0, WindowType::ALL.map(|w| (w, w.name().into())));

    if db_fields(ui, v, "Auto-range the color scale to the data in view") {
        v.set_auto_db();
    }
    options(ui, "Overlap, averaging, image size, colormap and peak hold", false, |ui| {
        let tip = "FFT overlap. When the view holds more rows than 'Rows', each row averages\n\
                   several FFTs at this spacing, so no sample falls between FFTs.";
        row(ui, "Overlap %", tip, |ui| number(ui, &mut v.overlap_pct, 0.0..=95.0, 0.5));
        let mut tip = "Minimum FFTs averaged per waterfall row (smooths noise).\n\
                       Zoomed out, each row averages enough FFTs to cover its whole time slice."
            .to_string();
        if let Some(n) = v.waterfall.as_ref().map(|w| w.ffts_per_row).filter(|n| *n > v.avg) {
            tip += &format!("\nNow {n} per row");
        }
        row(ui, "Avg", &tip, |ui| number(ui, &mut v.avg, 1..=64, 0.1));
        let tip = "Maximum waterfall rows (time resolution of the image)";
        row(ui, "Rows", tip, |ui| number(ui, &mut v.max_rows, 16..=8192, 8.0));
        let tip = "Maximum image columns; FFT bins beyond this are max-pooled";
        row(ui, "Cols", tip, |ui| number(ui, &mut v.max_cols, 64..=8192, 8.0));
        row(ui, "Colormap", "", |ui| {
            let names = colormap::ALL.iter().enumerate().map(|(k, m)| (k, m.name.to_string()));
            choose(ui, "colormap", &mut v.colormap, 14.0, names)
        });
        row(ui, "Peak hold", "Show the peak-hold trace in the spectrum", |ui| ui.checkbox(&mut v.show_peak, ""));
    });
    if let Some(part) = v.waterfall.as_ref().map(|w| w.coverage).filter(|c| *c < 0.999) {
        let text = format!("FFT sees {:.0}%", 100.0 * part);
        room(ui, text_width(ui, &text));
        ui.colored_label(WARN, text).on_hover_text(
            "The view is too wide to FFT every sample, so each row samples its time slice.\n\
             Short bursts can show in some rows and not others. Zoom in for full coverage.",
        );
    }
}

/// The range of the colors. True when the automatic one was switched on; `tip` is about it.
pub(super) fn db_fields(ui: &mut Ui, v: &mut Viewer, tip: &str) -> bool {
    label(ui, "dB", width(ui, 5.0) * 2.0 + em(ui) * 8.0);
    let (mut lo, mut hi) = v.db;
    let field = |ui: &mut Ui, v: &mut f32, tip: &str| {
        let r = ui.scope(|ui| number(ui, v, -1000.0..=1000.0, 0.5));
        r.response.on_hover_text(tip);
        r.inner
    };
    let changed =
        field(ui, &mut lo, "Bottom of the colour scale (dB)") | field(ui, &mut hi, "Top of the colour scale (dB)");
    if changed {
        (v.db, v.auto_db) = ((lo, hi), false);
    }
    let auto = ui.checkbox(&mut v.auto_db, "Auto").on_hover_text(tip);
    auto.changed() && v.auto_db
}

/// The channel filter: a band with its center and its edges to drag.
fn channel(p: &mut Plot, v: &mut Viewer) {
    if !v.demod.chan_on {
        return;
    }
    let mut center = v.fc + v.demod.chan.offset;
    let half = v.demod.chan.bw / 2.0;
    let (mut lo, mut hi) = (center - half, center + half);
    let band = p.area(View::new(lo, hi), p.y_view());
    p.painter().rect_filled(band, 0.0, Color32::from_rgba_unmultiplied(50, 230, 230, 40));
    let edge = CHANNEL.gamma_multiply(0.6);
    // The center is over the edges of a narrow channel.
    if p.drag_x("low", &mut lo, edge, 1.0) {
        v.set_channel_bw(2.0 * (center - lo));
    }
    if p.drag_x("high", &mut hi, edge, 1.0) {
        v.set_channel_bw(2.0 * (hi - center));
    }
    if p.drag_x("center", &mut center, CHANNEL, 1.5) {
        v.demod.chan.offset = center - v.fc;
    }
}

/// The SigMF annotations in the view: a box over the band of each one, or across the plot
/// without a band; a line for a point in time. The one under the pointer has a tooltip.
fn annotations(p: &Plot, v: &Viewer) {
    if !v.show_annotations || v.annotations.is_empty() || v.fs <= 0.0 {
        return;
    }
    /// A view of more is only a texture of boxes.
    const MOST: usize = 2000;
    let edge = Color32::from_rgb(255, 170, 40).gamma_multiply(0.82);
    let (fill, ink) = (Color32::from_rgba_unmultiplied(255, 170, 40, 28), Color32::from_rgb(255, 210, 140));
    let (seen, em) = (p.y_view(), em(p.ui));
    // From the first one that can reach into the view.
    let from = (seen.min * v.fs).floor() as i64 - v.longest_annotation;
    let first = v.annotations.partition_point(|a| a.start < from);
    let last = v.annotations.partition_point(|a| (a.start as f64) <= seen.max * v.fs);
    let time = |a: &wvt_io::meta::SigmfAnnotation| {
        let end = a.start + a.count.unwrap_or(0).max(0);
        View::new(a.start as f64 / v.fs, end as f64 / v.fs)
    };
    let pointer = p.pointer.map(|(f, t)| p.at(f, t));
    let mut hit: Option<(f32, &wvt_io::meta::SigmfAnnotation)> = None;
    let shown = v.annotations[first..last.max(first)].iter().filter(|a| time(a).max >= seen.min);
    for a in shown.take(MOST) {
        let freqs = a.band.map_or(p.x_view(), |(lo, hi)| View::new(lo, hi));
        let mut area = p.area(freqs, time(a));
        if a.count.unwrap_or(0) <= 0 {
            p.painter().hline(area.x_range(), area.top(), Stroke::new(1.5, edge));
            area = area.expand2(vec2(0.0, 3.0));
        } else {
            area.max = area.max.max(area.min + vec2(1.0, 1.0));
            p.painter().rect_filled(area, 0.0, fill);
            p.painter().rect_stroke(area, 0.0, Stroke::new(1.0, edge), egui::StrokeKind::Inside);
            if !a.label.is_empty() && area.height() > em + 2.0 && area.width() > 2.0 * em {
                let font = TextStyle::Body.resolve(p.ui.style());
                let clip = p.painter().with_clip_rect(area.intersect(p.painter().clip_rect()));
                clip.text(area.min + vec2(3.0, 1.0), Align2::LEFT_TOP, a.label.to_string(), font, ink);
            }
        }
        let size = area.area();
        if pointer.is_some_and(|at| area.contains(at)) && hit.is_none_or(|h| size < h.0) {
            hit = Some((size, a));
        }
    }
    let Some((_, a)) = hit else { return };
    Tooltip::always_open(
        p.ui.ctx().clone(),
        p.ui.layer_id(),
        p.ui.scope_id().with("annotation"),
        egui::PopupAnchor::Pointer,
    )
    .show(|ui| {
        ui.label(if a.label.is_empty() { "Annotation".into() } else { a.label.to_string() });
        let (t, s) = (time(a), |v: f64, digits| fmt_si(v, "s", digits));
        ui.label(match a.count {
            Some(n) if n > 0 => format!("{} to {} ({})", s(t.min, 6), s(t.max, 6), s(t.span(), 4)),
            _ => format!("at {}", s(t.min, 6)),
        });
        if let Some((lo, hi)) = a.band {
            let hz = |v: f64, digits| fmt_si(v, "Hz", digits);
            ui.label(format!("{} to {} ({})", hz(lo, 9), hz(hi, 9), hz(hi - lo, 4)));
        }
        if !a.comment.is_empty() {
            ui.label(a.comment.to_string());
        }
        if !a.generator.is_empty() {
            ui.label(weak(format!("from {}", a.generator)));
        }
    });
}

/// The names of the traces, beside the plot.
pub(super) fn key(ui: &mut Ui, title: &str, peak: bool) {
    ui.vertical(|ui| {
        ui.label(weak(title));
        for (name, color) in [("average", AVG), ("peak", PEAK)].into_iter().take(1 + usize::from(peak)) {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(em(ui), em(ui)), Sense::hover());
                ui.painter().hline(r.x_range(), r.center().y, Stroke::new(2.0, color));
                ui.label(name);
            });
        }
    });
}

/// The bar between the spectrum and the waterfall. `size`: of both.
pub(super) fn split(ui: &mut Ui, size: egui::Vec2, part: &mut f32) {
    let (bar, r) = ui.allocate_exact_size(vec2(size.x, 4.0), Sense::drag());
    if r.hovered() || r.dragged() {
        ui.set_cursor_icon(egui::CursorIcon::ResizeVertical);
        ui.painter().rect_filled(bar, 0.0, Color32::from_gray(90));
    }
    *part = (*part + r.drag_delta().y / size.y.max(1.0)).clamp(0.05, 0.9);
}

pub(super) fn color_bar_width(ui: &Ui) -> f32 {
    20.0 + text_width(ui, "-888 dB") + 14.0
}
pub(super) fn color_bar(ui: &mut Ui, height: f32, v: &Viewer) -> Rect {
    let (rect, _) = ui.allocate_exact_size(vec2(color_bar_width(ui), height), Sense::hover());
    let em = em(ui);
    let bar = Rect::from_min_max(rect.min + vec2(4.0, em * 0.7), pos2(rect.left() + 24.0, rect.bottom() - em * 2.0));
    if bar.height() < 10.0 {
        return rect;
    }
    let map = &colormap::ALL[v.colormap];
    let mut mesh = egui::Mesh::default();
    for k in 0..=64u32 {
        let t = k as f32 / 64.0;
        let y = bar.bottom() - t * bar.height();
        mesh.colored_vertex(pos2(bar.left(), y), map.at(t));
        mesh.colored_vertex(pos2(bar.right(), y), map.at(t));
        if k > 0 {
            mesh.add_triangle(2 * k - 2, 2 * k - 1, 2 * k);
            mesh.add_triangle(2 * k - 1, 2 * k, 2 * k + 1);
        }
    }
    let p = ui.painter();
    p.add(mesh);
    let range = View::new(v.db.0.into(), v.db.1.into());
    let font = TextStyle::Body.resolve(ui.style());
    let ticks = crate::axis::y_ticks(range, Format::Plain, bar.height(), em);
    for db in ticks.at {
        let y = bar.bottom() - ((db - range.min) / range.span()) as f32 * bar.height();
        p.hline(bar.right() - 4.0..=bar.right(), y, Stroke::new(1.0, Color32::BLACK));
        let text = format!("{} dB", Format::Plain.text(db, range, ticks.step));
        p.text(pos2(bar.right() + 5.0, y), Align2::LEFT_CENTER, text, font.clone(), ui.visuals().text_color());
    }
    rect
}
