//! The export of a region: a time range and a band, what will be written, and the export in the
//! background (issue #18). The region is also on the plots, to drag.
use egui::{Button, Color32, Context, Key, Modal, PointerButton, ProgressBar, Rect, Stroke, TextEdit, Ui, Window};
use wvt_common::num::fmt_si;
use wvt_common::{log_error, log_info, os};
use wvt_dsp::extract::{default_path, plan, ExtractConfig, ExtractJob, ExtractPlan, Outcome, Status};
use wvt_dsp::suppress::{RenderReq, FULL_DB};
use wvt_io::container::{BlueLayout, FileContainer};

use super::fields::{container_rows, row, si_field, weak, width, ERROR, GOOD, LINE};
use super::windows::wide_button;
use crate::axis::View;
use crate::dialogs;
use crate::plot::{em, Plot};
use crate::viewer::{Defaults, Viewer};

const REGION: Color32 = Color32::from_rgb(242, 242, 77);

/// Where a region comes from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fill {
    View,
    Channel,
    Markers,
}

pub struct Export {
    pub open: bool,
    /// Seconds, and absolute Hz; in any order.
    pub time: [f64; 2],
    pub band: [f64; 2],
    pub full_band: bool,
    /// Without the signals that the Suppression window chose.
    pub suppress: bool,
    ci16: bool,
    container: FileContainer,
    blue: BlueLayout,
    in_samples: bool,
    center_width: bool,
    pub path: String,
    /// The name follows the region until it is edited.
    auto_path: bool,
    /// What it would write: for which settings, and when it was looked up.
    plan: Option<(ExtractConfig, f64, Result<ExtractPlan, String>)>,
    job: Option<ExtractJob>,
    status: Status,
    /// And whether it is a problem.
    pub message: Option<(String, bool)>,
    /// The file exists: ask.
    ask: bool,
    /// The next drag on the waterfall is the region.
    pub selecting: bool,
    /// Frequency and time where that drag began.
    from: Option<(f64, f64)>,
    /// The file that the region is of (`Viewer::opened`).
    file: u32,
}

/// The width of the fields, in characters.
const FIELD: f32 = 41.0;

fn ends(v: [f64; 2]) -> View {
    View::new(v[0].min(v[1]), v[0].max(v[1]))
}
fn into(v: f64, limits: View) -> f64 {
    v.max(limits.min).min(limits.max)
}
fn wrapped(ui: &mut Ui, text: &str, color: Color32) {
    ui.add(egui::Label::new(egui::RichText::new(text).color(color)).wrap());
}

impl Export {
    pub fn new(d: &Defaults) -> Export {
        Export {
            open: false,
            time: [0.0; 2],
            band: [0.0; 2],
            full_band: true,
            suppress: false,
            ci16: d.band_ci16,
            container: FileContainer::default(),
            blue: d.blue,
            in_samples: false,
            center_width: false,
            path: String::new(),
            auto_path: true,
            plan: None,
            job: None,
            status: Status::default(),
            message: None,
            ask: false,
            selecting: false,
            from: None,
            file: 0,
        }
    }
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }
    /// 0 to 1 while it runs.
    pub fn progress(&self) -> Option<f64> {
        self.busy().then_some(self.status.progress)
    }

    pub fn toggle(&mut self, v: &Viewer) {
        self.open = !self.open;
        self.new_file(v);
        if self.open && self.time[1] <= self.time[0] {
            self.fill(Fill::View, v);
        }
    }
    /// The region is of another file: it starts from the view again.
    fn new_file(&mut self, v: &Viewer) {
        if self.file != v.opened {
            self.file = v.opened;
            self.time = [0.0; 2];
        }
    }
    pub fn open_for(&mut self, v: &Viewer) {
        self.fill(if v.demod.chan_on { Fill::Channel } else { Fill::View }, v);
    }

    /// All of a time range, from the Suppression window.
    pub fn open_suppressed(&mut self, time: [f64; 2], suppress: bool, v: &Viewer) {
        self.new_file(v);
        (self.time, self.full_band, self.suppress) = (time, true, suppress);
        (self.auto_path, self.plan, self.message, self.open) = (true, None, None, true);
    }

    pub fn fill(&mut self, from: Fill, v: &Viewer) {
        if v.file.is_none() {
            return;
        }
        self.new_file(v);
        self.open = true;
        self.message = None;
        let all = v.extent();
        self.time = [v.time.min.max(all.min), v.time.max.min(all.max)];
        if from == Fill::Markers && v.show_time_markers {
            let t = ends(v.time_markers);
            self.time = [into(t.min, all), into(t.max, all)];
        }
        match from {
            Fill::View => self.full_band = true,
            Fill::Channel if !v.demod.chan_on => {
                let text = "The channel filter is off: turn it on (C) to export its band.";
                self.message = Some((text.into(), true));
                return;
            }
            Fill::Channel => {
                let (center, half) = (v.fc + v.demod.chan.offset, v.demod.chan.bw / 2.0);
                self.full_band = false;
                self.band = [center - half, center + half];
            }
            Fill::Markers => {
                self.full_band = !v.show_freq_markers;
                if v.show_freq_markers {
                    let f = ends(v.freq_markers);
                    self.band = [f.min, f.max];
                } else if !v.show_time_markers {
                    let text = "The time and frequency markers are off (T, F): used the view.";
                    self.message = Some((text.into(), false));
                }
            }
        }
        let name = ["view", "channel", "markers"][from as usize];
        log_info!("app", "export region from the {name}: {}", self.text());
    }
    fn text(&self) -> String {
        let s = |t: f64| fmt_si(t, "s", 9);
        let hz = |f: f64| fmt_si(f, "Hz", 9);
        let band = match self.full_band {
            true => "full band".to_string(),
            false => format!("{} to {}", hz(self.band[0]), hz(self.band[1])),
        };
        format!("{} to {}, {band}", s(self.time[0]), s(self.time[1]))
    }

    fn config(&self, v: &Viewer, chosen: Option<&RenderReq>) -> ExtractConfig {
        let t = ends(self.time);
        let chosen = chosen.filter(|_| self.suppress);
        ExtractConfig {
            src: v.source(),
            s0: (t.min * v.fs).round() as i64,
            s1: (t.max * v.fs).round() as i64,
            limit: Some(v.seg),
            band: (!self.full_band).then_some((self.band[0], self.band[1])),
            ci16: self.ci16,
            container: self.container,
            blue: self.blue,
            path: if self.auto_path { "".into() } else { self.path.as_str().into() },
            source_start: v.file_start,
            suppress: chosen.map(|c| c.boxes.clone()).unwrap_or_default(),
            suppress_params: chosen.map(|c| c.params).unwrap_or_default(),
            ..Default::default()
        }
    }
    /// Again when the region changes, and each second: files and the free space change too.
    fn look_up(&mut self, v: &Viewer, chosen: Option<&RenderReq>, now: f64) {
        let mut c = self.config(v, chosen);
        if self.plan.as_ref().is_some_and(|(of, at, _)| *of == c && now - at < 1.0) {
            return;
        }
        let asked = c.clone();
        if self.auto_path {
            // The numbers of the output are in its name: first with another name.
            c.path = os::join(os::dir_name(v.path()), "extract");
        }
        let mut result = plan(&c);
        if let (true, Ok(p)) = (self.auto_path, &result) {
            self.path = default_path(v.path(), ends(self.time).min, p.center, p.rate).to_string();
            self.path += if c.suppress.is_empty() { "" } else { "_suppressed" };
            c.path = self.path.as_str().into();
            result = plan(&c);
        }
        self.plan = Some((asked, now, result));
    }

    fn start(&mut self, v: &Viewer, chosen: Option<&RenderReq>, overwrite: bool) {
        let c = ExtractConfig { path: self.path.as_str().into(), overwrite, ..self.config(v, chosen) };
        match ExtractJob::start(c) {
            Ok(job) => {
                self.status = job.status();
                self.job = Some(job);
                self.message = None;
            }
            Err(e) => {
                let text = format!("Export not started: {e}");
                log_error!("extract", "{text}");
                self.message = Some((text, true));
            }
        }
    }
    /// What the running export does. Its end goes to the status bar.
    pub fn poll(&mut self, v: &mut Viewer) {
        let Some(job) = &self.job else { return };
        self.status = job.status();
        let s = &self.status;
        self.message = Some(match &s.outcome {
            Outcome::Running => return,
            Outcome::Cancelled => ("Export cancelled; the partial file was deleted.".into(), false),
            Outcome::Failed(e) => {
                let text = format!("Export failed: {e}");
                log_error!("extract", "{text}");
                (text, true)
            }
            Outcome::Done => {
                let name = bstr::BStr::new(os::base_name(&job.plan().data_path));
                let (bytes, time) = (fmt_si(s.bytes as f64, "B", 4), fmt_si(s.seconds, "s", 3));
                let side = if s.gpu { ", filter on the GPU" } else { "" };
                let mut text = format!("Wrote {name} ({bytes}, {time}{side})");
                if s.suppressed > 0 {
                    text += &format!("; {} signals suppressed", s.suppressed);
                }
                if s.clipped > 0 {
                    text += &format!("; {} values clipped", s.clipped);
                }
                v.status.clone_from(&text);
                (text, s.clipped > 0)
            }
        });
        self.job = None;
        self.plan = None; // the file exists now
    }

    // --- the window ---------------------------------------------------------
    pub(super) fn window(
        &mut self,
        ctx: &Context,
        v: &mut Viewer,
        dialogs: bool,
        audio: bool,
        chosen: Option<&RenderReq>,
    ) {
        self.new_file(v);
        self.poll(v);
        if self.busy() {
            // For the progress.
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        if !self.open {
            return;
        }
        let mut open = true;
        // On the right, beside the audio window.
        let right = ctx.content_rect().right() - LINE * if audio { 62.0 } else { 31.0 };
        let window = Window::new("Export region").open(&mut open).collapsible(false).resizable(false);
        window.default_pos([right.max(0.0), LINE * 5.0]).default_width(LINE * 29.0).show(ctx, |ui| {
            ui.set_width(LINE * 29.0);
            if v.file.is_none() {
                ui.label(weak("Open a file first."));
                return;
            }
            ui.add_enabled_ui(!self.busy(), |ui| {
                self.sources(ui, v);
                egui::Grid::new("export")
                    .num_columns(2)
                    .spacing([12.0, 4.0])
                    .show(ui, |ui| self.form(ui, v, dialogs, chosen));
            });
            ui.separator();
            self.result(ui);
            self.actions(ui, v, chosen);
        });
        self.open = open;
        self.replace_question(ctx, v, chosen);
    }

    fn sources(&mut self, ui: &mut Ui, v: &Viewer) {
        ui.horizontal(|ui| {
            ui.label("Fill from");
            for (from, name, tip) in [
                (Fill::View, "View", "The time range of the view, full band"),
                (Fill::Channel, "Channel", "The channel filter's band (offset and width), over the view's time range"),
                (Fill::Markers, "Markers", "The time markers (T) and frequency markers (F), where they are on"),
            ] {
                if ui.button(name).on_hover_text(tip).clicked() {
                    self.fill(from, v);
                }
            }
            let tip = "Drag a box on the waterfall (Esc cancels)";
            self.selecting |= ui.button("Select...").on_hover_text(tip).clicked();
        });
    }

    fn form(&mut self, ui: &mut Ui, v: &Viewer, dialogs: bool, chosen: Option<&RenderReq>) {
        let tip = "Time range in seconds of file time, inside the loaded segment.";
        for (k, name) in ["Start", "End"].into_iter().enumerate() {
            let t = self.time[k];
            let new = row(ui, name, tip, |ui| match self.in_samples {
                true => si_field(ui, name, (t * v.fs).round(), "", FIELD, "").map(|s| s.round() / v.fs),
                false => si_field(ui, name, t, "s", FIELD, ""),
            });
            self.time[k] = new.unwrap_or(t);
        }
        row(ui, "", "", |ui| {
            ui.checkbox(&mut self.in_samples, "in samples");
            let length = ends(self.time).span();
            let samples = fmt_si((length * v.fs).round(), "", 6);
            ui.label(weak(format!("length {}, {samples} samples", fmt_si(length, "s", 6))));
        });

        row(ui, "Band", "", |ui| {
            let tip = "On: copy the samples unchanged (same format, rate and center frequency).\n\
                       Off: only the band below, mixed to 0 Hz, filtered and decimated.";
            ui.checkbox(&mut self.full_band, "Full band").on_hover_text(tip);
            if !self.full_band {
                ui.checkbox(&mut self.center_width, "center / width");
            }
        });
        if !self.full_band {
            let mut field = |name: &str, v: f64| row(ui, name, "", |ui| si_field(ui, name, v, "Hz", FIELD, ""));
            if self.center_width {
                let b = ends(self.band);
                let (center, width) = (field("Center", b.mid()), field("Width", b.span()));
                if center.is_some() || width.is_some() {
                    let (center, half) = (center.unwrap_or(b.mid()), width.unwrap_or(b.span()).abs() / 2.0);
                    self.band = [center - half, center + half];
                }
            } else {
                for (k, name) in ["Low", "High"].into_iter().enumerate() {
                    self.band[k] = field(name, self.band[k]).unwrap_or(self.band[k]);
                }
            }
        }

        if let Some(c) = chosen {
            let tip = "The signals that the Suppression window matched (Tools > Suppression)";
            row(ui, "Suppress", tip, |ui| {
                ui.checkbox(&mut self.suppress, format!("the {} matched signals", c.boxes.len()));
            });
            let (a, b, t) = (c.scan.s0 as f64 / v.fs, c.scan.s1 as f64 / v.fs, ends(self.time));
            if self.suppress && (t.min < a - 1e-9 || t.max > b + 1e-9) {
                let (a, b) = (fmt_si(a, "s", 6), fmt_si(b, "s", 6));
                let text = format!(
                    "Only {a} to {b} was scanned: signals outside it stay. Scan the whole segment to suppress them all."
                );
                row(ui, "", "", |ui| {
                    ui.set_max_width(width(ui, FIELD));
                    wrapped(ui, &text, ERROR);
                });
            }
        }

        row(ui, "Format", "", |ui| {
            if self.full_band {
                ui.label(weak(format!("{} (the source format)", v.fp.fmt.name())));
                return;
            }
            let tip = "ci16 is half the size; values above full scale are clipped (counted).";
            ui.radio_value(&mut self.ci16, false, "cf32").on_hover_text(tip);
            ui.radio_value(&mut self.ci16, true, "ci16").on_hover_text(tip);
        });
        let tips = [
            ".sigmf-data + .sigmf-meta with the rate, frequency and source.",
            "The samples only; the name carries the rate and frequency.",
        ];
        container_rows(ui, "File type", &mut self.container, &mut self.blue, tips);

        self.look_up(v, chosen, ui.input(|i| i.time));
        let tip = "Output path without the extension. Edit it, or use Browse..., to choose your own name.";
        row(ui, "File", tip, |ui| {
            let browse = if dialogs { em(ui) * 5.5 } else { 0.0 };
            let field = TextEdit::singleline(&mut self.path).desired_width(em(ui) * FIELD * 0.55 + 2.0 - browse);
            if ui.add(field).changed() {
                (self.auto_path, self.plan) = (false, None);
            }
            let tip = "Choose the folder and name in a file browser.\nThe extension is set by the output format.";
            if dialogs && ui.button("Browse...").on_hover_text(tip).clicked() {
                if let Some(p) = dialogs::save_file(self.path.as_bytes()) {
                    (self.path, self.auto_path, self.plan) = (p.to_string(), false, None);
                }
            }
        });
        if !self.auto_path && row(ui, "", "", |ui| ui.small_button("Default name").clicked()) {
            (self.auto_path, self.plan) = (true, None);
        }
    }

    /// What will be written.
    fn result(&self, ui: &mut Ui) {
        let (of, p) = match &self.plan {
            None => return,
            Some((_, _, Err(e))) => return wrapped(ui, e, ERROR),
            Some((of, _, Ok(p))) => (of, p),
        };
        ui.label(weak(format!(
            "{} at {}, {}, {} samples, {}",
            fmt_si(p.rate, "S/s", 6),
            fmt_si(p.center, "Hz", 9),
            p.fmt.name(),
            fmt_si(p.samples as f64, "", 6),
            fmt_si(p.bytes, "B", 4)
        )));
        ui.label(weak(if self.full_band && !of.suppress.is_empty() {
            let db = of.suppress_params.attenuation_db;
            let how = if db >= FULL_DB { "removed".into() } else { format!("{db:.0} dB") };
            format!("Copy of the samples, {} signals suppressed ({how})", of.suppress.len())
        } else if self.full_band {
            "Copy of the samples, unchanged".to_string()
        } else {
            let side = if wvt_gpu::channel_usable() { " (GPU)" } else { "" };
            format!("Mixed by {}, {} taps, decimation {}{side}", fmt_si(-p.offset, "Hz", 6), p.taps, p.decim)
        }));
        ui.label(weak(String::from_utf8_lossy(os::base_name(&p.data_path))));
        if p.exists {
            ui.colored_label(ERROR, "This file exists; Export asks before replacing it.");
        }
    }

    fn actions(&mut self, ui: &mut Ui, v: &mut Viewer, chosen: Option<&RenderReq>) {
        if self.busy() {
            ui.horizontal(|ui| {
                let part = self.status.progress;
                let bar = ProgressBar::new(part as f32).text(format!("{:.0} %", part * 100.0));
                ui.add(bar.desired_width(em(ui) * 18.0));
                if ui.button("Cancel").on_hover_text("Stop the export and delete the partial file").clicked() {
                    if let Some(job) = &mut self.job {
                        job.cancel();
                    }
                    self.poll(v);
                }
            });
        } else {
            let ready = matches!(self.plan, Some((_, _, Ok(_))));
            let button: Button = wide_button(ui, "Export");
            if ui.horizontal(|ui| ui.add_enabled(ready, button)).inner.clicked() {
                self.ask = matches!(&self.plan, Some((_, _, Ok(p))) if p.exists);
                if !self.ask {
                    self.start(v, chosen, false);
                }
            }
        }
        if let Some((text, problem)) = &self.message {
            wrapped(ui, text, if *problem { ERROR } else { GOOD });
        }
    }

    fn replace_question(&mut self, ctx: &Context, v: &Viewer, chosen: Option<&RenderReq>) {
        let Some((_, _, Ok(p))) = self.plan.as_ref().filter(|_| self.ask) else {
            self.ask = false;
            return;
        };
        let name = String::from_utf8_lossy(os::base_name(&p.data_path)).into_owned();
        let answer = Modal::new(egui::Id::unique("replace export")).show(ctx, |ui| {
            ui.label(format!("{name} exists. Replace it?"));
            ui.add_space(6.0);
            ui.horizontal(|ui| (ui.button("Replace").clicked(), ui.button("Cancel").clicked())).inner
        });
        let (replace, cancel) = answer.inner;
        self.ask = !(replace || cancel || answer.should_close());
        if replace {
            self.start(v, chosen, true);
        }
    }

    // --- on the plots -------------------------------------------------------
    /// The region on a time plot.
    pub(super) fn shade(&self, p: &Plot, v: &Viewer) {
        if self.open && v.file.is_some() && !self.selecting {
            p.painter().rect_filled(p.area(ends(self.time), p.y_view()), 0.0, REGION.gamma_multiply(0.08));
        }
    }
    /// The region on the waterfall: a box, or two lines for the full band. It stays where it is
    /// while it is written.
    pub(super) fn region(&mut self, p: &mut Plot, v: &Viewer) {
        if !self.open || v.file.is_none() || self.selecting {
            return;
        }
        let (all, band) = (v.extent(), v.band());
        if self.busy() {
            let freqs = if self.full_band { band } else { ends(self.band) };
            outline(p, p.area(freqs, ends(self.time)));
        } else if self.full_band {
            p.drag_y("export start", &mut self.time[0], REGION, 1.5);
            p.drag_y("export end", &mut self.time[1], REGION, 1.5);
        } else {
            p.drag_box("export", &mut self.band, &mut self.time, REGION);
            self.band = self.band.map(|f| into(f, band));
        }
        self.time = self.time.map(|t| into(t, all));
    }
    /// A crosshair, and a drag for the region. The plot is locked meanwhile.
    pub(super) fn select(&mut self, p: &mut Plot, v: &Viewer) {
        if !self.selecting {
            return;
        }
        let (escape, pressed, released, pointer) = p.ui.input(|i| {
            let left = PointerButton::Primary;
            let (pressed, released) = (i.pointer.button_pressed(left), i.pointer.button_released(left));
            (i.key_pressed(Key::Escape), pressed, released, i.pointer.latest_pos())
        });
        if escape {
            (self.selecting, self.from) = (false, None);
            return;
        }
        let Some(at) = pointer else { return };
        if p.pointer.is_some() {
            p.ui.set_cursor_icon(egui::CursorIcon::Crosshair);
            p.painter().hline(p.rect.x_range(), at.y, Stroke::new(1.0, REGION));
            p.painter().vline(at.x, p.rect.y_range(), Stroke::new(1.0, REGION));
            if pressed {
                self.from = Some(p.data(at));
            }
        }
        let Some(from) = self.from else { return };
        let to = p.data(at);
        let area = Rect::from_two_pos(p.at(from.0, from.1), at);
        p.painter().rect_filled(area, 0.0, REGION.gamma_multiply(0.15));
        outline(p, area);
        if !released {
            return;
        }
        (self.selecting, self.from) = (false, None);
        if to.0 == from.0 || to.1 == from.1 {
            return;
        }
        let (freqs, times) = (ends([from.0, to.0]), ends([from.1, to.1]));
        self.time = [into(times.min, v.extent()), into(times.max, v.extent())];
        self.band = [into(freqs.min, v.band()), into(freqs.max, v.band())];
        (self.full_band, self.open, self.message) = (false, true, None);
        log_info!("app", "export region selected: {}", self.text());
    }
}
fn outline(p: &Plot, area: Rect) {
    p.painter().rect_stroke(area, 0.0, Stroke::new(1.5, REGION), egui::StrokeKind::Middle);
}
