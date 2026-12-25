//! The window: the viewer of a recording, or a live stream.
mod analysis;
mod audio;
mod chain;
mod device;
mod export;
mod fields;
mod live;
mod pictures;
mod siggen;
mod spectrum;
mod stream;
mod suppress;
mod table;
#[cfg(test)]
mod tests;
mod times;
mod transmit;
mod windows;

use egui::{pos2, vec2, Button, Color32, Key, MenuBar, Panel, Rect, Sense, Stroke, TextEdit, Ui, UiBuilder};
use wvt_common::num::fmt_si;
use wvt_io::format::SampleFormat;
use wvt_io::snapshot::SnapPlot;

use crate::axis::View;
use crate::dialogs;
use crate::plot::{em, text_width};
use crate::points::interval;
use crate::viewer::{series_at, Viewer};
use analysis::Analysis;
use audio::Audio;
pub use audio::AudioStart;
use export::Export;
pub use fields::style;
use fields::{
    choose, combo, combo_form, elided_label, item, label, number, room, si_field, si_optional, toggle, weak, width,
};
use live::Live;
pub use live::{DeviceBook, LiveDefaults};
use siggen::{Generator, Wish};
use suppress::Suppression;
pub use transmit::GeneratorDefaults;
pub use windows::{rgb, Area, Snapshots};
use wvt_live::device::StreamConfig;
use wvt_siggen::bus::bus;

const HOVER: Color32 = Color32::from_rgba_premultiplied(115, 115, 115, 115);
const TIME_MARKER: Color32 = Color32::from_rgb(255, 89, 89);
const POINTS: [Color32; 2] = [Color32::WHITE, Color32::from_rgb(102, 255, 242)];

#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Hover {
    time: Option<f64>,
    freq: Option<f64>,
}

/// What the program says about itself.
#[derive(Debug, Clone, Default)]
pub struct About {
    pub build: String,
    pub renderer: String,
}

pub struct App {
    pub viewer: Viewer,
    pub live: Live,
    pub about: About,
    /// There is a desktop with file dialogs.
    pub dialogs: bool,
    pub quit: bool,
    /// The crosshair of all plots, from the frame before.
    hover: Hover,
    next_hover: Hover,
    focus_path: bool,
    help_open: bool,
    about_open: bool,
    save_session: windows::SaveSession,
    pub snapshots: Snapshots,
    pub export: Export,
    pub audio: Audio,
    pub analysis: Analysis,
    pub suppression: Suppression,
    pub siggen: Generator,
    /// A menu of a plot changed the view.
    view_set: bool,
    fps: f32,
}

impl App {
    pub fn new(viewer: Viewer, live: &LiveDefaults, generator: &GeneratorDefaults, dialogs: bool) -> App {
        let live = Live::new(live, &viewer);
        let audio = Audio::new(&viewer.defaults);
        let siggen = Generator::new(generator, &viewer);
        let analysis = Analysis::new(viewer.wake.clone());
        let suppression = Suppression::new(&viewer.wake);
        let export = Export::new(&viewer.defaults);
        let snapshots = Snapshots::new(viewer.defaults.snapshot_folder.as_ref());
        App {
            viewer,
            live,
            about: About::default(),
            dialogs,
            quit: false,
            hover: Hover::default(),
            next_hover: Hover::default(),
            focus_path: false,
            help_open: false,
            about_open: false,
            save_session: Default::default(),
            snapshots,
            export,
            audio,
            analysis,
            suppression,
            siggen,
            view_set: false,
            fps: 0.0,
        }
    }

    /// The plots or the analysis are not complete.
    pub fn busy(&self) -> bool {
        !self.live.on && (self.viewer.busy() || self.analysis.busy() || self.suppression.busy())
    }
    /// The windows get what the session that was opened says about them.
    pub fn restore(&mut self) {
        if let Some(a) = self.viewer.analysis.take() {
            self.analysis.restore(&a, &mut self.viewer);
        }
        if let Some(s) = self.viewer.suppress.take() {
            self.suppression.restore(&s);
        }
    }
    pub fn save_session(&self, path: &[u8], overwrite: bool) -> Result<(), String> {
        let windows = [self.analysis.to_json(&self.viewer), self.suppression.to_json()];
        self.viewer.save_session(path, overwrite, windows)
    }

    // --- the source ---------------------------------------------------------
    pub fn set_live(&mut self, on: bool) {
        if on == self.live.on {
            return;
        }
        self.audio.stop("");
        if on {
            self.live.enter(&mut self.viewer);
        } else {
            self.live.leave(&mut self.viewer);
        }
        self.hover = Hover::default();
    }
    /// A recording or a session in place of what is shown.
    pub fn open(&mut self, path: &[u8]) {
        self.set_live(false);
        self.viewer.open(path, &Default::default());
    }
    /// What the generator window asked for.
    fn grant(&mut self) {
        match self.siggen.wish.take() {
            None => {}
            Some(Wish::Open(path)) => self.open(&path),
            Some(Wish::Loopback) => {
                let p = &self.siggen.params;
                let (driver, args) = ("siggen".into(), String::new());
                // A gain of 30 dB is 1.
                let gain = StreamConfig { driver, args, agc: false, gain: 30.0, ..self.live.cfg.clone() };
                let cfg = StreamConfig { fc: p.fc, rate: p.rate, ..gain };
                if p.check().ok() {
                    bus().publish(p);
                }
                self.set_live(true);
                self.live.start_with(&cfg, &mut self.viewer);
            }
        }
    }
    /// The plots are those of a recording.
    fn on_file(&self) -> bool {
        !self.live.on && self.viewer.file.is_some()
    }
    /// The recording that is shown; empty for a stream.
    pub fn shown_path(&self) -> bstr::BString {
        if self.live.on {
            Default::default()
        } else {
            self.viewer.path().to_owned()
        }
    }
    pub fn title(&self) -> String {
        if self.live.on {
            self.live.title()
        } else {
            self.viewer.title()
        }
    }

    /// One frame.
    pub fn ui(&mut self, ui: &mut Ui) {
        // The results for a file wait until it is shown again.
        if self.live.on {
            self.live.poll(&mut self.viewer);
            self.live.hover_ago = (self.live.hover_ago.1, None);
            // An error of the device comes without a row.
            if self.live.running() {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
            }
        } else {
            self.viewer.poll();
        }
        self.restore();
        self.analysis.poll(&self.viewer);
        self.suppression.poll(&self.viewer);
        self.siggen.poll(&mut self.viewer);
        if self.siggen.tx.on() || self.siggen.file.active() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
        let live = self.live.on.then_some(&self.live);
        self.audio.poll(ui.ctx(), &mut self.viewer, live);
        self.snapshots.areas = Default::default();
        self.next_hover = Hover::default();
        let dt = ui.input(|i| i.unstable_dt).max(1e-4);
        self.fps += (1.0 / dt - self.fps) * 0.1;

        Panel::top("menu").show(ui, |ui| MenuBar::new().ui(ui, |ui| self.menu(ui)));
        Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        Panel::top("toolbar").show(ui, |ui| self.toolbar(ui));
        egui::CentralPanel::default().show(ui, |ui| {
            if self.live.on {
                self.live_side(ui);
            } else if self.viewer.file.is_none() {
                self.empty_state(ui);
            } else {
                self.body(ui);
            }
        });
        self.shortcuts(ui.ctx());
        self.windows(ui.ctx());
        self.hover = self.next_hover;
        if !self.live.on {
            self.viewer.submit();
        }
    }

    /// The spectrum and the waterfall on the left, the time plots on the right.
    fn body(&mut self, ui: &mut Ui) {
        const SPLIT: f32 = 6.0;
        let all = ui.available_rect_before_wrap();
        let left = (self.viewer.left_frac.clamp(0.15, 0.85) * (all.width() - SPLIT)).floor();
        let bar = Rect::from_min_size(all.min + vec2(left, 0.0), vec2(SPLIT, all.height()));
        let r = ui.interact(bar, ui.id_of("split"), Sense::drag());
        if r.hovered() || r.dragged() {
            ui.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        self.viewer.left_frac = (self.viewer.left_frac + r.drag_delta().x / all.width().max(1.0)).clamp(0.1, 0.9);
        let color = if r.dragged() { Color32::from_gray(140) } else { Color32::from_gray(70) };
        ui.painter().rect_filled(bar.shrink2(vec2(2.0, 0.0)), 0.0, color);
        let part = |rect: Rect, name: &str| UiBuilder::new().max_rect(rect).id_salt(name);
        let (a, b) = (Rect::from_min_max(all.min, bar.left_bottom()), Rect::from_min_max(bar.right_top(), all.max));
        ui.scope_builder(part(a.shrink2(vec2(2.0, 0.0)), "left"), |ui| self.spectrum_side(ui));
        ui.scope_builder(part(b.shrink2(vec2(2.0, 0.0)), "right"), |ui| self.time_side(ui));
    }

    fn empty_state(&mut self, ui: &mut Ui) {
        let how = if self.dialogs {
            "Choose an IQ recording with Open file..., or type or paste its path in the File box."
        } else {
            "Type or paste the path of an IQ recording in the File box and press Enter."
        };
        let formats = "SigMF files and gqrx names set the format and the rate; for a raw file, set them above.";
        let left = ((ui.available_width() - text_width(ui, formats)) / 2.0).max(0.0);
        ui.add_space(ui.available_height() * 0.35);
        ui.horizontal(|ui| {
            ui.add_space(left);
            ui.vertical(|ui| {
                ui.label("No recording open");
                ui.add_space(4.0);
                ui.label(weak(how));
                ui.label(weak(formats));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Open file...").clicked() {
                        self.browse();
                    }
                    let tip = "Switch the source to Device (also: Source in the menu bar)";
                    if ui.button("Stream from a device").on_hover_text(tip).clicked() {
                        self.set_live(true);
                    }
                });
            });
        });
    }

    /// A file dialog, or the cursor in the File box where there is none.
    fn browse(&mut self) {
        if !self.dialogs {
            self.focus_path = true;
            return;
        }
        let start = if self.viewer.file.is_some() {
            self.viewer.path().to_owned()
        } else {
            self.viewer.defaults.recording_folder.clone()
        };
        if let Some(path) = dialogs::open_file(&start) {
            self.viewer.open(&path, &Default::default());
        }
    }

    // --- the menu -----------------------------------------------------------
    fn menu(&mut self, ui: &mut Ui) {
        let open = self.on_file();
        let live = self.live.on;
        ui.menu_button("File", |ui| {
            let tip = if self.dialogs {
                "Choose a recording or a session file in a file browser.\nOr type or paste its path in the File box."
            } else {
                "Type or paste the path in the File box and press Enter"
            };
            if item(ui, true, "Open file...", "", tip) {
                self.set_live(false);
                self.browse();
            }
            let mut shown = self.export.open;
            ui.add_enabled_ui(open, |ui| toggle(ui, &mut shown, "Export region...", "Ctrl+E", ""));
            if shown != self.export.open {
                self.export.toggle(&self.viewer);
            }
            if item(ui, open || live, "Save plot snapshots...", "", "Save the plots as PNG files") {
                self.snapshots.open = true;
            }
            let tip = "Save the recording, the view, the plot settings and the channel in a file.\n\
                       To open it again, use Open file... or type its path in the File box.";
            if item(ui, open, "Save file session...", "", tip) {
                self.save_session.start(self.viewer.path());
            }
            ui.separator();
            if item(ui, true, "Quit", "Ctrl+Q", "") {
                self.quit = true;
            }
        });
        ui.menu_button("View", |ui| self.view_menu(ui));
        ui.menu_button("Tools", |ui| {
            toggle(
                ui,
                &mut self.audio.open,
                "Audio",
                "Ctrl+D",
                "Play a channel of the recording, or write it to a WAV file",
            );
            let tip = "Measure and take apart the signal in a part of the recording";
            ui.add_enabled_ui(!live, |ui| toggle(ui, &mut self.analysis.open, "Analysis", "Ctrl+Y", tip));
            let tip = "Find signals in the recording, choose some by their frequency, bandwidth, duration or power,\n\
                       and suppress them in an exported copy of the recording.";
            ui.add_enabled_ui(!live, |ui| toggle(ui, &mut self.suppression.open, "Suppression", "Ctrl+U", tip));
            let tip = "Make a waveform: write it to a file, show it in the live window, or transmit it";
            toggle(ui, &mut self.siggen.open, "Signal generator", "Ctrl+G", tip);
            let gpu = wvt_gpu::info();
            if gpu.available {
                ui.separator();
                let tip = format!(
                    "Compute the waterfall, the live spectrum and the channel filter on the {}.\n\
                     Off: use the CPU (to compare, or after a driver problem).",
                    gpu.model
                );
                let mut on = wvt_gpu::enabled();
                toggle(ui, &mut on, "Use the GPU", "", &tip);
                if on != wvt_gpu::enabled() {
                    wvt_gpu::set_enabled(on);
                    self.viewer.redo_waterfall();
                }
            }
        });
        ui.menu_button("Help", |ui| {
            if item(ui, true, "Keyboard and mouse", "", "") {
                self.help_open = true;
            }
            if item(ui, true, "About wvt", "", "") {
                self.about_open = true;
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            self.source_field(ui);
            if let Some(part) = self.export.progress() {
                let tip = "An export is running. Click to open the export window.";
                let text = format!("Export {:.0}%", part * 100.0);
                self.export.open |= ui.button(text).on_hover_text(tip).clicked();
            }
            if self.audio.running() {
                let tip = "Audio is playing. Click to open the audio window.";
                self.audio.open |= ui.button("Audio").on_hover_text(tip).clicked();
            }
            if self.siggen.tx.on() {
                let tip = "The signal generator is transmitting. Click to open its window.";
                self.siggen.open |= stream::red_button(ui, true, "TX ON").on_hover_text(tip).clicked();
            }
            let recorder = self.live.engine.recorder();
            if recorder.active() {
                let s = recorder.status();
                let text = format!("REC {}", fmt_si(s.seconds, "s", 3));
                ui.colored_label(stream::RECORDING, text).on_hover_text(format!("Recording to {}", s.data_path));
            }
        });
    }

    fn view_menu(&mut self, ui: &mut Ui) {
        let (v, live) = (&mut self.viewer, self.live.on);
        if !live {
            let tip = "Two draggable time cursors shown on every plot";
            toggle(ui, &mut v.show_time_markers, "Time markers", "T", tip);
            let tip = "The symbol centers of the Symbols tab (Tools > Analysis) on the time plots";
            let (ready, on) = (self.analysis.cursors_ready(), &mut self.analysis.look.viewer_cursors);
            ui.add_enabled_ui(ready, |ui| toggle(ui, on, "Symbol cursors", "", tip));
        }
        let tip = "Two draggable frequency cursors on the spectrum and waterfall";
        toggle(ui, &mut v.show_freq_markers, "Frequency markers", "F", tip);
        if !live {
            let tip = "P1 and P2: press M or Alt+click on a plot to put one at the pointer.\n\
                       The status bar shows P2 minus P1 in time, frequency and value.";
            toggle(ui, &mut v.points.shown, "Point markers", "", tip);
            let tip = "Put P1 (then P2) on the strongest peak of the spectrum in view that has no marker";
            if item(ui, v.waterfall.is_some(), "Point at the next spectrum peak", "Shift+P", tip) {
                v.place_peak_point();
            }
            if item(ui, v.points.any(), "Clear point markers", "Shift+M", "") {
                v.points.clear();
            }
        }
        let tip = "Label frequency axes relative to the center frequency";
        toggle(ui, &mut v.rel_freq, "Relative frequency", "", tip);
        toggle(ui, &mut v.show_peak, "Peak hold", "", "Show the peak-hold trace in the spectrum");
        ui.separator();
        if live {
            let tip = "Show how often each level occurs at each frequency, behind the spectrum";
            toggle(ui, &mut self.live.params.density, "Density", "", tip);
        } else {
            let tip = "The whole file's power over time, above the plots.\nHidden by itself when the window is short.";
            toggle(ui, &mut v.show_overview, "Overview strip", "", tip);
            for (on, name) in v.show.iter_mut().zip(["I / Q plot", "AM plot", "FM plot", "PM plot"]) {
                toggle(ui, on, name, "", "");
            }
            ui.separator();
            let name = format!("Annotations ({})", v.annotations.len());
            let tip = "The SigMF annotations of the recording on the waterfall: a box for a band,\n\
                       or a band across the plot for an annotation without one.";
            ui.add_enabled_ui(!v.annotations.is_empty(), |ui| toggle(ui, &mut v.show_annotations, &name, "", tip));
        }
        ui.separator();
        if item(ui, true, "Show everything", "A", "") {
            self.show_all();
        }
    }
    fn show_all(&mut self) {
        if self.live.on {
            self.viewer.freq = self.viewer.band();
        } else {
            self.viewer.show_all();
        }
    }
    fn source_field(&mut self, ui: &mut Ui) {
        let mut live = self.live.on;
        let names = [(false, "File".to_string()), (true, "Device".to_string())];
        let recording = self.live.engine.recorder().active();
        let r = ui.add_enabled_ui(!recording, |ui| choose(ui, "source", &mut live, 8.0, names));
        r.response.on_hover_text(
            "File: analyze a recording.\nDevice: stream live from an RTL-SDR, a USRP, a Signal Hound BB60 or a \
             Sidekiq,\nor receive the stream of another wvt over the network (ZMQ stream).",
        );
        if r.inner {
            self.set_live(live);
        }
        ui.label(weak("Source"));
    }

    // --- the toolbar --------------------------------------------------------
    fn toolbar(&mut self, ui: &mut Ui) {
        ui.add_space(3.0);
        if self.live.on {
            let bar = |ui: &mut Ui| self.live.device_bar(ui, &mut self.viewer, self.dialogs);
            let recording = ui.horizontal_wrapped(bar).inner;
            ui.add_space(3.0);
            if let Some(path) = recording {
                self.open(&path);
            }
            return;
        }
        ui.horizontal_wrapped(|ui| self.file_row(ui));
        ui.horizontal_wrapped(|ui| self.navigation_row(ui));
        if self.viewer.show_overview && ui.ctx().content_rect().height() >= em(ui) * 42.0 {
            self.overview(ui);
        }
        self.scroll_bar(ui);
        ui.add_space(3.0);
    }

    fn file_row(&mut self, ui: &mut Ui) {
        ui.label("File");
        let field = width(ui, 40.0).min((ui.available_width() - em(ui) * 10.0).max(em(ui) * 8.0));
        let r = ui.add(TextEdit::singleline(&mut self.viewer.path_text).id(ui.id_of("path")).desired_width(field));
        if std::mem::take(&mut self.focus_path) {
            r.request_focus();
        }
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let tip = "Open the path typed in the File box (Enter also works).\nSigMF .sigmf-meta/.sigmf-data, BLUE \
                   files, gqrx names and common extensions are auto-detected.";
        if ui.button("Open").on_hover_text(tip).clicked() || enter {
            self.viewer.open_typed();
        }
        if self.dialogs {
            let tip = "Choose a recording or a session file in a file browser";
            if ui.button("Browse...").on_hover_text(tip).clicked() {
                self.browse();
            }
        }
        let v = &mut self.viewer;
        format_field(ui, v);
        label(ui, "Sample rate", width(ui, 13.0));
        if let Some(fs) = si_field(ui, "fs", v.fs, "Sps", 13.0, "Accepts SI suffixes, e.g. 2.4M, 250k, 20e6") {
            v.set_rate(fs);
        }
        label(ui, "Center freq", width(ui, 15.0));
        if let Some(fc) = si_field(ui, "fc", v.fc, "Hz", 15.0, "") {
            v.set_center(fc);
        }
        label(ui, "Segment", width(ui, 9.0) * 2.0 + 6.0);
        let tip = "Load only this part of the file, in seconds of file time.\n\
                   Empty = the file start / end (both empty = the whole file).\n\
                   Set it before Open, or change it after; press Enter to apply.";
        let (t0, t1) = v.segment;
        let from = si_optional(ui, "seg0", t0, "s", 9.0, "start", &format!("From: {tip}"));
        let to = si_optional(ui, "seg1", t1, "s", 9.0, "end", &format!("To: {tip}"));
        if from.is_some() || to.is_some() {
            v.set_segment(from.unwrap_or(t0), to.unwrap_or(t1));
        }
        if let Some(f) = &v.file {
            let samples = v.samples as f64;
            let mut info = [
                fmt_si(samples, "S", 4),
                fmt_si(if v.fs > 0.0 { samples / v.fs } else { 0.0 }, "s", 5),
                fmt_si(f.size_bytes() as f64, "B", 4),
            ]
            .join(" | ");
            if v.segment_active() {
                info += &format!(" | segment {}", fmt_si(v.extent().span(), "s", 5));
            }
            room(ui, text_width(ui, &info));
            ui.label(weak(info));
        }
    }

    fn navigation_row(&mut self, ui: &mut Ui) {
        let v = &mut self.viewer;
        let span = v.time.span();
        let (begin, end) = (v.begin(), v.end());
        let button = |ui: &mut Ui, text: &str, tip: &str| ui.button(text).on_hover_text(tip).clicked();
        if button(ui, "|<", "Jump to start (Home)") {
            v.set_view(begin, begin + span);
        }
        for (text, part, tip) in [
            ("<<", -1.0, "Back one view (PgUp)"),
            ("<", -0.1, "Back 10% (Left)"),
            (">", 0.1, "Forward 10% (Right)"),
            (">>", 1.0, "Forward one view (PgDn)"),
        ] {
            if button(ui, text, tip) {
                v.pan(part);
            }
        }
        if button(ui, ">|", "Jump to end (End)") {
            v.set_view(end - span, end);
        }
        ui.add_space(6.0);
        if button(ui, " + ", "Zoom in 2x (+)") {
            v.zoom(0.5);
        }
        if button(ui, " - ", "Zoom out 2x (-)") {
            v.zoom(2.0);
        }
        if button(ui, "All", "Show the whole file (or segment) and full bandwidth (A)") {
            v.show_all();
        }

        label(ui, "Span", width(ui, 8.0) + width(ui, 11.0));
        let mid = v.time.mid();
        combo(ui, "spans", "preset", 8.0, |ui| {
            const SPANS: [(&str, f64); 9] = [
                ("1 us", 1e-6),
                ("10 us", 1e-5),
                ("100 us", 1e-4),
                ("1 ms", 1e-3),
                ("10 ms", 1e-2),
                ("100 ms", 0.1),
                ("1 s", 1.0),
                ("10 s", 10.0),
                ("1 min", 60.0),
            ];
            for (name, span) in SPANS {
                if ui.selectable_label(false, name).clicked() {
                    v.set_view(mid - span / 2.0, mid + span / 2.0);
                }
            }
            if ui.selectable_label(false, "All").clicked() {
                v.set_view(begin, end);
            }
        });
        if let Some(s) = si_field(ui, "span", span, "s", 11.0, "") {
            v.set_view(mid - s / 2.0, mid + s / 2.0);
        }
        label(ui, "Start", width(ui, 11.0));
        let sample = (v.time.min * v.fs).round() as i64;
        if let Some(t) = si_field(ui, "start", v.time.min, "s", 11.0, &format!("Start of the view: sample {sample}")) {
            v.set_view(t, t + span);
        }

        room(ui, width(ui, 16.0));
        let now = v.bookmark.and_then(|b| v.bookmarks.get(b)).map(|b| b.name.to_string());
        combo_form(ui, "goto", now.as_deref().unwrap_or("Go to / bookmarks"), 16.0, |ui| {
            ui.horizontal(|ui| {
                ui.label("Sample");
                let mut s = sample;
                if number(ui, &mut s, 0..=v.samples.max(0), 1.0) {
                    v.set_view(s as f64 / v.fs, s as f64 / v.fs + span);
                }
            });
            ui.separator();
            if ui.selectable_label(false, "Add bookmark (B)").on_hover_text("Save the current time view").clicked() {
                v.add_bookmark();
                ui.close();
            }
            let mut go = None;
            for (k, b) in v.bookmarks.iter().enumerate() {
                if ui.selectable_label(v.bookmark == Some(k), b.name.to_string()).clicked() {
                    go = Some((k, b.t0, b.t1));
                }
            }
            if let Some((k, t0, t1)) = go {
                v.bookmark = Some(k);
                v.set_view(t0, t1);
                ui.close();
            }
        });
    }

    /// The power of the whole file, with a box over the part in view.
    fn overview(&mut self, ui: &mut Ui) {
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), em(ui) * 3.2), Sense::click_and_drag());
        self.snapshots.note(SnapPlot::Overview, rect, ui.clip_rect());
        let v = &mut self.viewer;
        let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        p.rect_filled(rect, 0.0, Color32::from_rgb(13, 13, 15));
        let all = View::new(v.begin(), v.end().max(v.begin() + 1e-9));
        let screen = |t: f64| rect.left() + ((t - all.min) / all.span()) as f32 * rect.width();
        let time = |x: f32| all.min + f64::from((x - rect.left()) / rect.width()) * all.span();
        if let Some(o) = v.overview.as_ref().filter(|o| !o.t.is_empty()) {
            let levels = View::fit(o.mean.iter().chain(&o.peak).copied()).unwrap_or(View::new(-100.0, 0.0));
            let y =
                |db: f64| rect.bottom() - ((db.max(levels.min) - levels.min) / levels.span()) as f32 * rect.height();
            let mut mesh = egui::Mesh::default();
            for (k, (t, db)) in o.t.iter().zip(&o.peak).enumerate() {
                let color = Color32::from_rgba_unmultiplied(76, 140, 230, 128);
                mesh.colored_vertex(pos2(screen(*t), y(*db)), color);
                mesh.colored_vertex(pos2(screen(*t), rect.bottom()), color);
                if k > 0 {
                    let i = 2 * k as u32;
                    mesh.add_triangle(i - 2, i - 1, i);
                    mesh.add_triangle(i - 1, i, i + 1);
                }
            }
            p.add(mesh);
            let mean = o.t.iter().zip(&o.mean).map(|(t, db)| pos2(screen(*t), y(*db))).collect();
            p.line(mean, Stroke::new(1.2, Color32::from_rgb(153, 217, 255)));
        }
        for b in &v.bookmarks {
            p.vline(screen(b.t0), rect.y_range(), Stroke::new(1.0, Color32::from_rgb(200, 160, 60)));
        }

        // The edges move alone, the inside moves the view, and outside of it the view jumps.
        let (a, b) = (screen(v.time.min), screen(v.time.max));
        let id = r.id.with("grab");
        #[derive(Clone, Copy, PartialEq)]
        enum Grab {
            Left,
            Right,
            Box,
            Jump,
        }
        let grab_at = |x: f32| {
            let near = |edge: f32| (x - edge).abs() < 5.0;
            match () {
                () if near(a) && (!near(b) || x < a) => Grab::Left,
                () if near(b) => Grab::Right,
                () if x > a && x < b => Grab::Box,
                () => Grab::Jump,
            }
        };
        if let Some(at) = ui.input(|i| i.pointer.press_origin()).filter(|_| r.is_pointer_button_down_on()) {
            let grab = ui.data(|d| d.get_temp::<Grab>(id)).unwrap_or_else(|| {
                let g = grab_at(at.x);
                ui.data_mut(|d| d.insert_temp(id, g));
                g
            });
            let x = ui.input(|i| i.pointer.latest_pos()).unwrap_or(at).x;
            let moved = f64::from(r.drag_delta().x / rect.width()) * all.span();
            let (now, span) = (time(x), v.time.span());
            match grab {
                Grab::Left if now < v.time.max => v.set_view(now, v.time.max),
                Grab::Right if now > v.time.min => v.set_view(v.time.min, now),
                Grab::Left | Grab::Right => {}
                Grab::Box => v.set_view(v.time.min + moved, v.time.max + moved),
                Grab::Jump => v.set_view(now - span / 2.0, now + span / 2.0),
            }
        } else {
            ui.data_mut(|d| d.remove::<Grab>(id));
        }
        let (a, b) = (screen(v.time.min), screen(v.time.max).max(screen(v.time.min) + 1.0));
        let dim = Color32::from_black_alpha(110);
        p.rect_filled(Rect::from_x_y_ranges(rect.left()..=a, rect.y_range()), 0.0, dim);
        p.rect_filled(Rect::from_x_y_ranges(b..=rect.right(), rect.y_range()), 0.0, dim);
        let view = Rect::from_x_y_ranges(a..=b, rect.y_range());
        p.rect_stroke(view, 0.0, Stroke::new(1.0, Color32::from_white_alpha(230)), egui::StrokeKind::Inside);
        if let Some(at) = r.hover_pos() {
            let icon = match grab_at(at.x) {
                Grab::Left | Grab::Right => egui::CursorIcon::ResizeHorizontal,
                Grab::Box => egui::CursorIcon::Grab,
                Grab::Jump => egui::CursorIcon::Default,
            };
            ui.set_cursor_icon(icon);
            let text = fmt_si(time(at.x), "s", 6);
            r.on_hover_text_at_pointer(format!("{text}\nclick to jump, drag box to move, drag edges to resize"));
        }
    }

    /// The part of the file in view. A click beside the thumb goes one view that way.
    fn scroll_bar(&mut self, ui: &mut Ui) {
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 16.0), Sense::click_and_drag());
        let v = &mut self.viewer;
        ui.painter().rect_filled(rect, 3.0, Color32::from_rgb(8, 8, 10));
        let (all, span) = (v.extent(), v.time.span());
        if all.span() <= 0.0 {
            return;
        }
        let thumb = ((span / all.span()).min(1.0) as f32 * rect.width()).max(10.0);
        let travel = rect.width() - thumb;
        let most = (all.span() - span).max(0.0);
        let left = |start: f64| rect.left() + if most > 0.0 { ((start - all.min) / most) as f32 * travel } else { 0.0 };
        let at = left(v.time.min);
        // Where the thumb was taken; negative: beside it.
        let id = r.id.with("grab");
        if let Some(from) = ui.input(|i| i.pointer.press_origin()).filter(|_| r.is_pointer_button_down_on()) {
            let grab = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or_else(|| {
                let inside = (at..=at + thumb).contains(&from.x);
                if !inside {
                    v.pan(if from.x < at { -1.0 } else { 1.0 });
                }
                let g = if inside { from.x - at } else { -1.0 };
                ui.data_mut(|d| d.insert_temp(id, g));
                g
            });
            let x = ui.input(|i| i.pointer.latest_pos()).unwrap_or(from).x;
            if grab >= 0.0 && travel > 0.0 {
                let part = f64::from(((x - grab - rect.left()) / travel).clamp(0.0, 1.0));
                v.set_view(all.min + part * most, all.min + part * most + span);
            }
        } else {
            ui.data_mut(|d| d.remove::<f32>(id));
        }
        if r.contains_pointer() {
            let wheel = ui.input(|i| i.smooth_scroll_delta().y);
            if wheel != 0.0 {
                v.pan(-f64::from(wheel) / 40.0 * 0.25);
            }
        }
        let gray = if r.is_pointer_button_down_on() { 150 } else { 80 + 25 * u8::from(r.hovered()) };
        let shown = Rect::from_min_size(pos2(left(v.time.min), rect.top() + 2.0), vec2(thumb, rect.height() - 4.0));
        ui.painter().rect_filled(shown, 3.0, Color32::from_gray(gray));
    }

    // --- the status bar and the keys ----------------------------------------
    fn status_text(&mut self, now: f64) -> String {
        let Hover { time, freq } = self.hover;
        let v = &mut self.viewer;
        let mut s = String::new();
        if self.export.selecting {
            s += "Drag a box on the waterfall to export it; Esc cancels   | ";
        }
        if time.is_none() && freq.is_none() {
            s += self.snapshots.message(now).unwrap_or(&v.status);
        }
        if let Some(t) = time {
            s += &format!("t={} (#{})  ", fmt_si(t, "s", 7), (t * v.fs).round() as i64);
        }
        if let Some(f) = freq {
            s += &format!("f={}  ", fmt_si(f - if v.rel_freq { v.fc } else { 0.0 }, "Hz", 8));
        }
        if let Some(level) = time.zip(freq).and_then(|(t, f)| v.level_at(t, f)) {
            s += &format!("{level:.1} dB  ");
        }
        if let (Some(t), Some((_, d))) = (time, &v.demodulated) {
            let g = |v: f64| wvt_common::num::fmt_g(v, 4);
            let (am, fm, pm) = (series_at(&d.am, t), series_at(&d.fm, t), series_at(&d.pm, t));
            s += &format!("AM={}  FM={}  PM={}", g(am), fmt_si(fm, "Hz", 5), g(pm));
        }
        if v.show_time_markers {
            let dt = (v.time_markers[1] - v.time_markers[0]).abs();
            s += &format!("   | dT={}{}", fmt_si(dt, "s", 6), interval(dt, v.fs));
        }
        if v.show_freq_markers {
            s += &format!("   | dF={}", fmt_si((v.freq_markers[1] - v.freq_markers[0]).abs(), "Hz", 6));
        }
        if let Some(p) = v.point_readout() {
            s += &format!("   | {p}");
        }
        s
    }
    /// "GPU" and its model, or "CPU": where the waterfall or the live spectrum was computed, with
    /// the details. `None` in a build without a GPU backend.
    fn gpu_tag(&self) -> Option<(String, String)> {
        let g = wvt_gpu::info();
        if !g.built {
            return None;
        }
        let live = self.live.on;
        let used = if !live {
            self.viewer.waterfall.as_ref().map_or_else(wvt_gpu::spectrogram_usable, |w| w.gpu)
        } else if self.live.running() {
            self.live.stats.gpu
        } else {
            wvt_gpu::live_usable()
        };
        let tag = if used { format!("GPU {}", g.model) } else { "CPU".into() };
        if !g.available {
            return Some((tag, format!("Processing on the CPU: no GPU can be used ({})", g.reason)));
        }
        let mut tip = format!("{}\n{}", g.name, g.version);
        if !wvt_gpu::enabled() {
            tip += "\nSwitched off in the Tools menu: the CPU does the work.";
        } else if !used {
            tip += &format!("\nThis {} was computed on the CPU.", if live { "spectrum" } else { "view" });
        }
        let notes = wvt_gpu::fallback_notes();
        if !notes.is_empty() {
            tip += &format!("\n{notes}");
        }
        Some((tag, tip))
    }
    fn status_bar(&mut self, ui: &mut Ui) {
        let now = ui.input(|i| i.time);
        let (text, state) = if self.live.on {
            let (text, state) = self.live_status(now);
            (text, state + " | ")
        } else {
            (self.status_text(now), self.viewer.computing())
        };
        ui.horizontal(|ui| {
            let open = self.live.on || self.viewer.file.is_some();
            let snapshot =
                ui.add_enabled(open, Button::new("Snapshot...")).on_hover_text("Save the plots as PNG files");
            if snapshot.clicked() {
                self.snapshots.open = true;
            }
            let right = format!("{} | {:.0} fps", self.about.renderer, self.fps);
            let gpu = self.gpu_tag();
            let tag = gpu.as_ref().map_or(String::new(), |g| format!("{} |", g.0));
            let room = ui.available_width() - text_width(ui, &format!("{state}{tag} {right}")) - em(ui);
            elided_label(ui, &text, room);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Not in the texts: a space at the end of one has no width.
                ui.spacing_mut().item_spacing.x = text_width(ui, " ");
                ui.label(weak(right));
                if let Some((_, tip)) = gpu {
                    ui.label(weak(tag)).on_hover_text(tip);
                }
                if !state.is_empty() {
                    ui.label(weak(state.trim_end()));
                }
            });
        });
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let ctrl_q = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::Q));
        self.quit |= ctrl_q;
        let ctrl_e = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::E));
        self.audio.open ^= ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::D));
        let ctrl_y = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::Y));
        self.analysis.open ^= ctrl_y && !self.live.on;
        let ctrl_u = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::U));
        self.suppression.open ^= ctrl_u && !self.live.on;
        self.siggen.open ^= ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::G));
        if ctrl_e && self.on_file() {
            self.export.toggle(&self.viewer);
        }
        if ctx.egui_wants_keyboard_input() || ctx.input(|i| i.modifiers.command || i.modifiers.ctrl) {
            return;
        }
        // With the repeats of a key that is held, and without.
        let held = |k: Key| ctx.input(|i| i.key_pressed(k));
        let once = |k: Key| {
            let first =
                |e: &egui::Event| matches!(e, egui::Event::Key { key, pressed: true, repeat: false, .. } if *key == k);
            ctx.input(|i| i.events.iter().any(first))
        };
        if once(Key::A) {
            self.show_all();
        }
        let v = &mut self.viewer;
        v.show_freq_markers ^= once(Key::F);
        if self.live.on {
            return;
        }
        let shift = ctx.input(|i| i.modifiers.shift);
        for (key, part) in [(Key::ArrowLeft, -0.1), (Key::ArrowRight, 0.1), (Key::PageUp, -1.0), (Key::PageDown, 1.0)] {
            if held(key) {
                v.pan(part);
            }
        }
        let (begin, end, span) = (v.begin(), v.end(), v.time.span());
        if once(Key::Home) {
            v.set_view(begin, begin + span);
        }
        if once(Key::End) {
            v.set_view(end - span, end);
        }
        if held(Key::Equals) || held(Key::Plus) {
            v.zoom(0.5);
        }
        if held(Key::Minus) {
            v.zoom(2.0);
        }
        v.show_time_markers ^= once(Key::T);
        if shift && once(Key::M) {
            v.points.clear();
        }
        if shift && once(Key::P) {
            v.place_peak_point();
        }
        v.demod.chan_on ^= once(Key::C);
        if once(Key::B) {
            v.add_bookmark();
        }
        if v.show_time_markers && once(Key::Z) {
            v.set_view(v.time_markers[0], v.time_markers[1]);
        }
    }
}

/// The sample format and its details, which rarely change, in one list.
fn format_field(ui: &mut Ui, v: &mut Viewer) {
    let mut now = v.fp.fmt.short().to_string();
    if v.fp.big_endian {
        now += " BE";
    }
    if v.fp.swap_iq {
        now += " swap";
    }
    if v.fp.header_bytes > 0 {
        now += &format!(" +{} B", v.fp.header_bytes);
    }
    label(ui, "Format", width(ui, 14.0));
    let before = v.fp;
    let r = combo_form(ui, "format", &now, 14.0, |ui| {
        for f in SampleFormat::ALL {
            if ui.selectable_value(&mut v.fp.fmt, f, f.name()).clicked() {
                ui.close();
            }
        }
        ui.separator();
        ui.checkbox(&mut v.fp.swap_iq, "Swap I/Q").on_hover_text("Swap I and Q (spectral inversion)");
        ui.checkbox(&mut v.fp.big_endian, "Big endian");
        ui.horizontal(|ui| {
            ui.label("Header bytes");
            number(ui, &mut v.fp.header_bytes, 0..=i64::MAX, 1.0);
        })
        .response
        .on_hover_text("Bytes to skip at the start of the file");
    });
    r.on_hover_text(
        "Sample format, byte order, I/Q swap and header bytes.\nSigMF and gqrx files set these by themselves.",
    );
    if v.fp != before {
        v.source_changed(false);
    }
}

trait IdOf {
    fn id_of(&self, name: &str) -> egui::Id;
}
impl IdOf for Ui {
    fn id_of(&self, name: &str) -> egui::Id {
        self.scope_id().with(name)
    }
}
