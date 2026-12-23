//! The signal generator: its window, the settings of the waveform, and the preview. The outputs
//! are in `transmit.rs` and the chain in `chain.rs`.
use bstr::BString;
use egui::{CollapsingHeader, Color32, Context, DragValue, RichText, ScrollArea, TextEdit, Ui, Window};
use wvt_common::num::{fmt_g, fmt_si, parse_si};
use wvt_common::{log_error, log_warn, os};
use wvt_dsp::worker::Worker;
use wvt_io::format::{FormatParams, SampleFormat};
use wvt_io::meta::guess_meta;
use wvt_siggen::bus::bus;
use wvt_siggen::params::{
    EdgeShape, GenMode, IntraMod, ParamCheck, PriPattern, SweepShape, WaveformParams, BARKER_LENGTHS,
};
use wvt_siggen::playback;
use wvt_siggen::preview::{self, Preview, PreviewReq};

use super::audio::form;
use super::fields::{choose, combo_form, row, si_field, weak, ERROR, LINE, WARN};
use super::live::Live;
use super::transmit::{FileOutput, GeneratorDefaults, Transmit, TRANSMITTING};
use crate::axis::{Format, View};
use crate::dialogs;
use crate::plot::{em, plot, text_width, Axis, Options, Plot};
use crate::viewer::Viewer;

pub(super) const ENVELOPE: Color32 = Color32::from_rgb(102, 230, 128);
const TRACE_I: Color32 = Color32::from_rgb(89, 179, 255);
const TRACE_Q: Color32 = Color32::from_rgb(255, 140, 64);
/// The width of the fields, in characters, and of two in one row.
pub(super) const FIELD: f32 = 38.0;
pub(super) const HALF: f32 = 17.5;

/// Where the waveform goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    File,
    Loopback,
    Transmit,
}
impl Output {
    const ALL: [(Output, &'static str); 3] =
        [(Self::File, "File (SigMF / raw)"), (Self::Loopback, "Loopback (live view)"), (Self::Transmit, "Transmit")];
}

/// What the rest of the window does for the generator.
#[derive(Debug, Clone, PartialEq)]
pub enum Wish {
    /// Stream the waveform into the live window, or start that again at another rate.
    Loopback,
    Open(BString),
}

/// A line for people, and whether it is an error.
pub(super) type Note = (String, bool);

pub struct Generator {
    pub open: bool,
    pub params: WaveformParams,
    pub output: Output,
    pub wish: Option<Wish>,
    pub(super) check: ParamCheck,
    /// The outputs can have the waveform: it is valid, and its recordings are loaded.
    pub ready: bool,
    worker: Worker<PreviewReq, Preview>,
    pub preview: Option<Preview>,
    /// The preview shows several pulses.
    train: bool,
    /// The list of PRIs while it is edited.
    stagger: Option<String>,
    play_path: String,
    play_note: Note,
    pub(super) chain: super::chain::Editor,
    pub(super) file: FileOutput,
    pub tx: Transmit,
}

/// What the generator uses of the rest of the window.
pub(super) struct Around<'a> {
    pub v: &'a mut Viewer,
    pub live: &'a mut Live,
    pub dialogs: bool,
}
impl Around<'_> {
    pub fn viewer_file(&self) -> bool {
        self.v.file.is_some() && !self.live.on
    }
    /// The live window shows the generator.
    pub fn loopback(&self) -> bool {
        self.live.running() && self.live.engine.config().driver == "siggen"
    }
    pub fn recording(&self) -> bool {
        self.live.engine.recorder().active()
    }
}

/// A number with a unit after it, to type or to drag.
pub(super) fn value(ui: &mut Ui, v: &mut f64, range: std::ops::RangeInclusive<f64>, speed: f64, unit: &str) {
    let field = DragValue::new(v).range(range).speed(speed).update_while_editing(false).suffix(unit);
    ui.add(field.custom_formatter(|v, _| fmt_g(v, 6)));
}
/// A field with an SI prefix. True when it changed.
pub(super) fn si(ui: &mut Ui, name: &str, v: &mut f64, unit: &str, chars: f32) -> bool {
    let new = si_field(ui, name, *v, unit, chars, "");
    *v = new.unwrap_or(*v);
    new.is_some()
}
pub(super) fn section(ui: &mut Ui, name: &str, open: bool, body: impl FnOnce(&mut Ui)) {
    CollapsingHeader::new(name).default_open(open).show_unindented(ui, body);
}
/// The format, byte order and I/Q order of a recording.
pub(super) fn format_field(ui: &mut Ui, name: &str, fp: &mut FormatParams) {
    let now = format!("{}{}", fp.fmt.name(), if fp.big_endian { " BE" } else { "" });
    combo_form(ui, name, &now, FIELD, |ui| {
        for f in SampleFormat::ALL {
            if ui.selectable_value(&mut fp.fmt, f, f.name()).clicked() {
                ui.close();
            }
        }
        ui.separator();
        ui.checkbox(&mut fp.big_endian, "Big-endian");
        ui.checkbox(&mut fp.swap_iq, "Swap I/Q");
    });
}
pub(super) fn note(ui: &mut Ui, n: &Note) {
    match n {
        (text, _) if text.is_empty() => {}
        (text, true) => drop(ui.colored_label(ERROR, text)),
        (text, false) => drop(ui.label(weak(text))),
    }
}
/// A path with Browse... after it. True when Enter or `action` applies it.
pub(super) fn path_field(
    ui: &mut Ui,
    path: &mut String,
    (action, hint): (&str, &str),
    dialogs: bool,
    browse: impl FnOnce() -> Option<BString>,
) -> bool {
    let buttons = text_width(ui, action) + 16.0 + if dialogs { text_width(ui, "Browse...") + 16.0 } else { 0.0 };
    let field = TextEdit::singleline(path).desired_width(super::fields::width(ui, FIELD) - 8.0 - buttons);
    let r = ui.add(field.hint_text(hint));
    let mut apply = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    apply |= ui.button(action).clicked();
    if dialogs && ui.button("Browse...").on_hover_text("Choose it in a file browser").clicked() {
        if let Some(p) = browse() {
            *path = p.to_string();
            apply = true;
        }
    }
    apply
}

fn stagger_text(all: &[f64]) -> String {
    all.iter().map(|v| fmt_si(*v, "s", 6)).collect::<Vec<_>>().join(", ")
}
/// "1m, 1.25 ms; 800u"
fn parse_stagger(text: &str) -> Option<Vec<f64>> {
    let parts = text.split([',', ';']).map(str::trim).filter(|t| !t.is_empty());
    let all: Vec<f64> = parts.map(|t| parse_si(t.as_bytes())).collect::<Option<_>>()?;
    (!all.is_empty()).then_some(all)
}

impl Generator {
    pub fn new(d: &GeneratorDefaults, v: &Viewer) -> Generator {
        let wake = v.wake.clone();
        Generator {
            open: false,
            params: WaveformParams::default(),
            output: Output::File,
            wish: None,
            check: ParamCheck::default(),
            ready: false,
            worker: Worker::new("siggen preview", |r, cancelled, _| preview::compute(r, cancelled), move || wake()),
            preview: None,
            train: false,
            stagger: None,
            play_path: String::new(),
            play_note: Note::default(),
            chain: Default::default(),
            file: FileOutput::new(d),
            tx: Transmit::new(d),
        }
    }
    /// The window, with this waveform.
    pub fn open_with(&mut self, p: Option<&WaveformParams>) {
        if let Some(p) = p {
            self.params = p.clone();
            self.play_path = p.play_path.to_string();
        }
        self.open = true;
        if self.params.check().ok() {
            bus().publish(&self.params);
        }
    }
    /// The first preview is still to come, or a new one.
    pub fn previewing(&self) -> bool {
        self.open && (self.worker.busy() || (self.preview.is_none() && self.params.check().ok()))
    }
    /// The preview of the present settings, also while its plots are of older ones.
    pub(super) fn current(&self) -> Option<&Preview> {
        self.preview.as_ref().filter(|r| r.req.p == self.params)
    }
    /// The output keeps its rate: a device or a file has only one.
    pub(super) fn rate_locked(&self, a: &Around) -> bool {
        self.tx.on() || self.file.active() || (a.loopback() && a.recording())
    }
    pub(super) fn set_rate(&mut self, rate: f64, a: &Around) {
        self.params.rate = rate;
        if a.loopback() {
            self.wish = Some(Wish::Loopback);
        }
    }

    /// Each frame, also while the window is closed.
    pub(super) fn poll(&mut self, v: &mut Viewer) {
        self.preview = self.worker.take().or(self.preview.take());
        self.file.poll(v);
        self.tx.poll(v);
        if !self.open {
            // Nothing transmits unseen, and a new window starts with the safety catch on.
            (self.tx.armed, self.tx.confirming) = (false, false);
            if self.tx.on() {
                self.tx.stop("Transmitter stopped (generator window closed)", v);
            }
        }
    }

    pub(super) fn window(&mut self, ctx: &Context, a: &mut Around) {
        if !self.open {
            return;
        }
        let (mut open, screen) = (true, ctx.content_rect());
        let at = [(screen.right() - LINE * 35.0).max(0.0), LINE * 3.0];
        let height = (screen.height() - LINE * 5.0).min(LINE * 56.0);
        let title = if self.tx.on() {
            RichText::new("Signal Generator - TRANSMITTING").color(TRANSMITTING)
        } else {
            RichText::new("Signal Generator")
        };
        let window = Window::new(title).id(egui::Id::unique("siggen")).open(&mut open).collapsible(false);
        let window = window.default_pos(at).default_size([LINE * 33.0, height]).min_width(LINE * 24.0);
        window.show(ctx, |ui| {
            let fixed = self.tx.on() || self.file.active();
            form(ui, "generator output", |ui| {
                let tip = "File: write the waveform to disk.\n\
                           Loopback: show it in the live spectrum and waterfall.\n\
                           Transmit: send it over the air with a USRP or a Sidekiq.";
                row(ui, "Output", tip, |ui| {
                    let all = Output::ALL.map(|(o, name)| (o, name.to_string()));
                    ui.add_enabled_ui(!fixed, |ui| choose(ui, "siggen output", &mut self.output, FIELD, all));
                });
            });
            ui.separator();
            ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| self.body(ui, a));
        });
        self.open = open;
    }
    fn body(&mut self, ui: &mut Ui, a: &mut Around) {
        self.waveform(ui, a);
        self.apply(ui, a);
        section(ui, "Preview", true, |ui| self.draw_preview(ui));
        match self.output {
            Output::File => section(ui, "File output", true, |ui| self.file_output(ui, a)),
            Output::Loopback => section(ui, "Loopback", true, |ui| self.loopback_output(ui, a)),
            Output::Transmit => section(ui, "Transmit", true, |ui| self.transmit_output(ui, a)),
        }
    }

    /// Checks the settings, and gives them to the outputs and the preview.
    fn apply(&mut self, ui: &mut Ui, a: &Around) {
        let p = &self.params;
        self.check = p.check();
        // A recording goes on the bus only once the preview has loaded it, so that a stream takes
        // it from the cache and does not wait for the disk.
        let loaded = p.chain.iter().filter(|c| playback::cached(&p.for_item(c)).is_some()).count();
        self.ready = self.check.ok()
            && match p.mode {
                GenMode::Playback => playback::cached(p).is_some(),
                GenMode::Chain => !p.chain.is_empty() && loaded == p.chain.len(),
                _ => true,
            };
        let failed =
            self.current().map(|r| r.error.as_str()).filter(|e| self.check.ok() && !self.ready && !e.is_empty());
        for e in &self.check.errors {
            ui.colored_label(ERROR, e);
        }
        if let Some(e) = failed {
            let what = if p.mode == GenMode::Chain { "Chain" } else { "Recording" };
            ui.colored_label(ERROR, format!("{what}: {e}"));
        }
        for w in &self.check.warnings {
            ui.colored_label(WARN, w);
        }
        if (self.tx.on() || a.loopback()) && (!self.check.ok() || failed.is_some()) {
            ui.colored_label(ERROR, "Not applied: the output keeps the last valid settings.");
        }
        if !self.check.ok() {
            return;
        }
        ui.label(weak(p.describe()));
        if self.ready {
            bus().publish(p);
        } else if failed.is_none() {
            ui.label(weak(match p.mode {
                GenMode::Chain => format!("Loading the chain ({loaded} of {})...", p.chain.len()),
                _ => "Loading the recording...".into(),
            }));
        }
        self.worker.submit(&PreviewReq { p: p.clone(), train: self.train && p.mode == GenMode::Pulsed });
    }

    // --- the waveform -------------------------------------------------------
    fn waveform(&mut self, ui: &mut Ui, a: &mut Around) {
        section(ui, "Carrier", true, |ui| form(ui, "carrier", |ui| self.carrier(ui, a)));
        match self.params.mode {
            GenMode::Cw => section(ui, "CW", true, |ui| {
                form(ui, "cw", |ui| {
                    let p = &mut self.params;
                    sweep_rows(ui, p);
                    let tip = "Linear frequency drift, e.g. to test a tracking loop. 0 = steady tone.\n\
                               Not used while the frequency sweeps.";
                    row(ui, "Drift", tip, |ui| {
                        let steady = p.f_sweep == SweepShape::Off;
                        ui.add_enabled_ui(steady, |ui| si(ui, "drift", &mut p.drift_hz_per_sec, "Hz/s", FIELD));
                    });
                });
            }),
            GenMode::Playback => section(ui, "Playback", true, |ui| self.playback(ui, a)),
            GenMode::Chain => section(ui, "Chain", true, |ui| self.chain_section(ui, a)),
            GenMode::Pulsed => {
                section(ui, "Pulse", true, |ui| form(ui, "pulse", |ui| self.pulse(ui, a.v)));
                let p = &mut self.params;
                // Frequency agility and scans: from pulse to pulse.
                section(ui, "Sweep", p.sweeping(), |ui| form(ui, "sweep", |ui| sweep_rows(ui, p)));
            }
        }
        section(ui, "Impairments", false, |ui| form(ui, "impairments", |ui| impairments(ui, &mut self.params)));
    }

    fn carrier(&mut self, ui: &mut Ui, a: &mut Around) {
        let locked = self.rate_locked(a);
        let tip = if locked {
            "Stop the output to change the sample rate"
        } else {
            "Sample rate of the generated stream (also the transmit rate)"
        };
        let mut rate = self.params.rate;
        let field = |ui: &mut Ui| ui.add_enabled_ui(!locked, |ui| si(ui, "rate", &mut rate, "Sps", FIELD)).inner;
        if row(ui, "Sample rate", tip, field) && rate > 0.0 {
            self.set_rate(rate, a);
        }
        let tip = "RF center frequency: the transmit tuning and the file's frequency.\n\
                   The signal itself sits at center + offset.";
        if row(ui, "Center freq", tip, |ui| si(ui, "fc", &mut self.params.fc, "Hz", FIELD)) {
            self.tx.tune(&mut self.params.fc, a.v);
        }

        let p = &mut self.params;
        let chain = p.mode == GenMode::Chain;
        let sweeps = |s: SweepShape| p.sweeping() && s != SweepShape::Off;
        let (f_sweep, a_sweep) = (sweeps(p.f_sweep), sweeps(p.a_sweep));
        let tip = match (chain, f_sweep) {
            (true, _) => "Each chain item has its own offset (Chain section)",
            (_, true) => "The frequency sweep sets the frequency (Sweep rows)",
            _ => {
                "Carrier offset from the center frequency, inside +-rate/2.\n\
                 A non-zero offset keeps the signal away from the USRP's LO leakage at the center."
            }
        };
        row(ui, "Offset", tip, |ui| {
            ui.add_enabled_ui(!(chain || f_sweep), |ui| si(ui, "offset", &mut p.offset, "Hz", FIELD))
        });
        let tip = match (chain, a_sweep) {
            (true, _) => "Each chain item has its own level (Chain section)",
            (_, true) => "The level sweep sets the amplitude (Sweep rows)",
            _ => "Peak amplitude relative to full scale (0 dBFS)",
        };
        row(ui, "Amplitude", tip, |ui| {
            ui.add_enabled_ui(!(chain || a_sweep), |ui| value(ui, &mut p.amp_db, -300.0..=100.0, 0.1, " dBFS"))
        });
        row(ui, "Start phase", "", |ui| value(ui, &mut p.phase_deg, -36000.0..=36000.0, 1.0, " deg"));
        row(ui, "Mode", "", |ui| {
            ui.radio_value(&mut p.mode, GenMode::Cw, "CW");
            ui.radio_value(&mut p.mode, GenMode::Pulsed, "Pulsed");
            let tip = "A canned waveform from a SigMF or raw IQ recording, e.g. one this generator wrote";
            ui.radio_value(&mut p.mode, GenMode::Playback, "Playback").on_hover_text(tip);
            let tip = "Several recordings played in turn, each with its own offset, level, plays and gap,\n\
                       looped forever or a set number of times";
            ui.radio_value(&mut p.mode, GenMode::Chain, "Chain").on_hover_text(tip);
        });
    }

    fn pulse(&mut self, ui: &mut Ui, v: &mut Viewer) {
        let p = &mut self.params;
        row(ui, "PRI / PRF", "Pulse repetition interval, or its inverse, the repetition frequency", |ui| {
            si(ui, "pri", &mut p.pri, "s", HALF);
            let mut prf = if p.pri > 0.0 { 1.0 / p.pri } else { 0.0 };
            if si(ui, "prf", &mut prf, "Hz", HALF) && prf > 0.0 {
                p.pri = 1.0 / prf;
            }
        });
        let tip = "Pulse width (the whole on-time, edges included), or the duty cycle";
        row(ui, "Width / duty", tip, |ui| {
            si(ui, "pw", &mut p.pw, "s", HALF);
            let before = if p.pri > 0.0 { 100.0 * p.pw / p.pri } else { 0.0 };
            let mut duty = before;
            value(ui, &mut duty, 0.0..=100.0, 0.1, " %");
            if duty != before && duty > 0.0 {
                p.pw = p.pri * duty / 100.0;
            }
        });
        let edges = [EdgeShape::Rect, EdgeShape::Linear, EdgeShape::RaisedCos, EdgeShape::Gaussian];
        let changed =
            row(ui, "Edges", "", |ui| choose(ui, "edges", &mut p.edge, FIELD, edges.map(|e| (e, e.name().into()))));
        if changed && p.edge != EdgeShape::Rect && p.rise == 0.0 && p.fall == 0.0 {
            (p.rise, p.fall) = (p.pw * 0.1, p.pw * 0.1);
        }
        if p.edge != EdgeShape::Rect {
            row(ui, "Rise / fall", "Duration of each edge (0-100%)", |ui| {
                si(ui, "rise", &mut p.rise, "s", HALF);
                si(ui, "fall", &mut p.fall, "s", HALF);
            });
        }
        let tip = "Fixed: every PRI the same.\nStagger: cycle through a list of PRIs.\n\
                   Jitter: each PRI varies randomly around the set PRI.";
        row(ui, "PRI pattern", tip, |ui| {
            let all = [PriPattern::Fixed, PriPattern::Stagger, PriPattern::Jitter].map(|k| (k, k.name().into()));
            choose(ui, "pri pattern", &mut p.pri_pattern, FIELD, all)
        });
        if p.pri_pattern == PriPattern::Stagger {
            row(ui, "PRIs", "Comma-separated PRIs used in turn, e.g. 1m, 1.25m, 800u (Enter applies)", |ui| {
                let mut text = self.stagger.take().unwrap_or_else(|| stagger_text(&p.stagger));
                let r = ui.add(TextEdit::singleline(&mut text).desired_width(super::fields::width(ui, FIELD) - 8.0));
                if r.has_focus() {
                    self.stagger = Some(text);
                } else if r.lost_focus() {
                    match parse_stagger(&text) {
                        Some(all) => p.stagger = all,
                        None => v.status = "Could not read the stagger list (use e.g. 1m, 1.25m)".into(),
                    }
                }
            });
        }
        if p.pri_pattern == PriPattern::Jitter {
            let tip = "PRI varies uniformly by +- this percentage. The same seed repeats the sequence.";
            row(ui, "Jitter / seed", tip, |ui| {
                value(ui, &mut p.jitter_pct, 0.0..=100.0, 0.1, " %");
                ui.add(DragValue::new(&mut p.seed).update_while_editing(false));
            });
        }
        let tip = "Pulses per burst (0 = continuous train) and the extra dead time after each burst";
        row(ui, "Burst", tip, |ui| {
            ui.add(DragValue::new(&mut p.burst_pulses).range(0..=i32::MAX).speed(0.1).update_while_editing(false));
            ui.add_enabled_ui(p.burst_pulses > 0, |ui| si(ui, "burst gap", &mut p.burst_gap, "s", HALF));
        });
        row(ui, "Start delay", "Silence before the first pulse", |ui| si(ui, "delay", &mut p.start_delay, "s", FIELD));
        row(ui, "Modulation", "Modulation inside each pulse", |ui| {
            let all = [IntraMod::None, IntraMod::LfmUp, IntraMod::LfmDown, IntraMod::LfmTriangle, IntraMod::Barker];
            choose(ui, "modulation", &mut p.intra, FIELD, all.map(|k| (k, k.name().into())))
        });
        if p.intra == IntraMod::Barker {
            row(ui, "Code length", "", |ui| {
                choose(ui, "barker", &mut p.barker_len, FIELD, BARKER_LENGTHS.map(|n| (n, format!("Barker-{n}"))))
            });
            let n = f64::from(p.barker_len);
            let (chip, bw) = (fmt_si(p.pw / n, "s", 4), fmt_si(n / p.pw, "Hz", 4));
            row(ui, "", "", |ui| ui.label(weak(format!("chip {chip}, bandwidth ~{bw}"))));
        } else if p.intra != IntraMod::None {
            row(ui, "Chirp BW", "Frequency sweep of the chirp, centered on the offset", |ui| {
                si(ui, "chirp", &mut p.chirp_bw, "Hz", FIELD)
            });
            let product = fmt_g(p.chirp_bw * p.pw, 4);
            row(ui, "", "", |ui| ui.label(weak(format!("time-bandwidth product {product}"))));
        }
    }

    // --- playback -----------------------------------------------------------
    /// A recording, with its metadata; `viewer`: as the viewer reads its own file.
    pub(super) fn set_playback(&mut self, path: &[u8], viewer: bool, a: &Around) {
        let path = path.trim_ascii();
        if path.is_empty() {
            return;
        }
        let mut g = guess_meta(&os::expand_home(path));
        self.params.play_path = g.data_path.clone();
        self.play_path = g.data_path.to_string();
        let mut fp = FormatParams::default();
        g.apply(&mut fp);
        let readable = if viewer { Ok(()) } else { g.readable() };
        if viewer {
            fp = a.v.fp;
            (g.rate, g.fc, g.source) = (Some(a.v.fs), Some(a.v.fc), "the viewer".into());
        }
        let p = &mut self.params;
        p.play_fp = fp;
        p.play_rate = g.rate.unwrap_or(p.rate);
        (p.play_start, p.play_len) = (0.0, 0.0);
        // As recorded: the same rate, at its own frequency. A running output keeps its rate and
        // tuning; the recording is resampled then.
        if let Some(rate) = g.rate.filter(|r| *r != self.params.rate && !self.rate_locked(a)) {
            self.set_rate(rate, a);
        }
        if let Some(fc) = g.fc.filter(|_| !self.tx.on()) {
            (self.params.fc, self.params.offset) = (fc, 0.0);
        }
        playback::forget(); // Load reads the file again.
        self.play_note = match (readable, g.source.as_str()) {
            (Err(e), _) => {
                log_warn!("app", "playback: {e}");
                (format!("{e}: set the format below"), true)
            }
            (_, "") => ("no metadata found: set the format and rate below".into(), false),
            (_, from) => (format!("settings from {from}"), false),
        };
    }

    fn playback(&mut self, ui: &mut Ui, a: &mut Around) {
        form(ui, "playback", |ui| {
            let tip = "A SigMF (.sigmf-meta / .sigmf-data) or raw IQ file. Enter or Load reads it and its metadata.";
            let load = row(ui, "Recording", tip, |ui| {
                let start = self.file.start_path(&self.play_path);
                path_field(ui, &mut self.play_path, ("Load", ""), a.dialogs, || dialogs::open_file(&start))
            });
            if load {
                self.set_playback(&BString::from(self.play_path.as_str()), false, a);
            }
            let last = self.file.last.clone();
            if !last.is_empty() || a.viewer_file() {
                row(ui, "", "", |ui| {
                    if !last.is_empty() && ui.small_button("Last generated").on_hover_text(last.to_string()).clicked() {
                        self.set_playback(&last, false, a);
                    }
                    if !a.viewer_file() {
                        return;
                    }
                    let path = a.v.path().to_owned();
                    let tip = "Play the file open in the main window, read with the viewer's format and rate";
                    if ui.small_button("Viewer's file").on_hover_text(tip).clicked() {
                        self.set_playback(&path, true, a);
                    }
                    let tip = "Play only the part between the viewer's time markers (T)";
                    if self.params.play_path == path && ui.small_button("Viewer's markers").on_hover_text(tip).clicked()
                    {
                        (self.params.play_start, self.params.play_len) = between_markers(a.v);
                    }
                });
            }
            let p = &mut self.params;
            row(ui, "Format", "Sample format of the recording", |ui| format_field(ui, "play format", &mut p.play_fp));
            let tip = "The recording's sample rate. If it differs from the output rate, the recording is resampled.";
            row(ui, "File rate", tip, |ui| {
                let mut rate = p.play_file_rate();
                if si(ui, "file rate", &mut rate, "Sps", FIELD) && rate > 0.0 {
                    p.play_rate = rate;
                }
            });
            let tip = "Start and length of the part to play, in the recording's time. Length 0 = to the end.";
            row(ui, "Segment", tip, |ui| {
                si(ui, "play start", &mut p.play_start, "s", HALF);
                si(ui, "play length", &mut p.play_len, "s", HALF);
            });
            let tip = "Loop the recording, with this much silence between plays. Unticked: play it once.";
            row(ui, "Repeat", tip, |ui| {
                ui.checkbox(&mut p.play_loop, "Loop");
                ui.add_enabled_ui(p.play_loop, |ui| si(ui, "play gap", &mut p.play_gap, "s", HALF));
            });
            row(ui, "Start delay", "Silence before the first play", |ui| {
                si(ui, "play delay", &mut p.start_delay, "s", FIELD)
            });
        });
        note(ui, &self.play_note);
        let Some(w) = self.current().and_then(|r| r.play.clone()) else { return };
        ui.horizontal(|ui| {
            let (part, all) = (fmt_si(w.seconds, "s", 4), fmt_si(w.file_seconds, "s", 4));
            ui.label(weak(format!("{part} of {all}, peak {:.1} dBFS", w.peak_db)));
            let tip = "Amplitude scales the recording's peak. This sets it to the recorded peak, so it plays at its \
                       own level.";
            if ui.small_button("Keep its level").on_hover_text(tip).clicked() {
                self.params.amp_db = ((w.peak_db * 10.0).round() / 10.0).min(0.0);
            }
        });
        if w.out_peak_db > 0.0 {
            let peak = w.out_peak_db;
            let text = format!("Resampling overshoot peaks at {peak:+.1} dBFS: lower the amplitude to avoid clipping");
            ui.colored_label(WARN, text);
        }
    }

    // --- the preview --------------------------------------------------------
    fn draw_preview(&mut self, ui: &mut Ui) {
        if self.params.mode == GenMode::Pulsed {
            ui.horizontal(|ui| {
                ui.radio_value(&mut self.train, false, "One pulse");
                ui.radio_value(&mut self.train, true, "Pulse train");
            });
        }
        let Some(r) = &self.preview else {
            let text = if self.check.ok() { "computing..." } else { "fix the settings above to see a preview" };
            ui.label(weak(text));
            return;
        };
        let old = r.req.p != self.params;
        if !r.error.is_empty() {
            ui.label(weak(if old { "loading..." } else { "no preview: the recording could not be loaded" }));
            return;
        }
        let (seconds, hz) = (Format::Si { unit: "s", offset: 0.0 }, Format::Si { unit: "Hz", offset: 0.0 });
        let all = |v: &[f64]| View::fit(v.iter().copied()).unwrap_or(View::new(0.0, 1.0));
        if r.req.p.f_sweep != SweepShape::Off && !r.sweep_f.is_empty() {
            let legend = vec![("frequency", TRACE_I)];
            small_plot(ui, "sweep f", legend, (all(&r.sweep_t), seconds), (all(&r.sweep_f), "Hz"), |p| {
                p.line(&r.sweep_t, &r.sweep_f, TRACE_I);
            });
        }
        if r.req.p.a_sweep != SweepShape::Off && !r.sweep_db.is_empty() {
            let legend = vec![("level", ENVELOPE)];
            small_plot(ui, "sweep level", legend, (all(&r.sweep_t), seconds), (all(&r.sweep_db), "dBFS"), |p| {
                p.line(&r.sweep_t, &r.sweep_db, ENVELOPE);
            });
        }
        if r.req.p.mode == GenMode::Chain {
            super::chain::draw_pass(ui, r);
        } else if !r.t.is_empty() {
            let mut legend = vec![("I", TRACE_I), ("Q", TRACE_Q), ("|x|", ENVELOPE)];
            if r.i.is_empty() {
                legend = vec![("|x| (peak)", ENVELOPE)];
            }
            let y = View::fit(r.mag.iter().chain(&r.i).chain(&r.q).copied()).unwrap_or(View::new(0.0, 1.0));
            small_plot(ui, "time", legend, (all(&r.t), seconds), (y, ""), |p| {
                p.line(&r.t, &r.i, TRACE_I);
                p.line(&r.t, &r.q, TRACE_Q);
                p.line(&r.t, &r.mag, ENVELOPE);
            });
        }
        let known = r.db.iter().copied().filter(|v| v.is_finite());
        let (lo, hi) = known.fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(v), b.max(v)));
        if lo <= hi {
            let y = View::new(lo.max(hi - 120.0) - 5.0, hi + 5.0);
            small_plot(ui, "spectrum", Vec::new(), (all(&r.f), hz), (y, "dBFS"), |p| p.line(&r.f, &r.db, TRACE_I));
        }
        let (hold, more) =
            (if r.hold { ", max-hold over the sweep" } else { "" }, if old { "  (updating)" } else { "" });
        ui.label(weak(format!("spectrum: {} bins, power per bin{hold}{more}", fmt_si(r.rbw, "Hz", 3))));
    }
}

/// The start and the length between the time markers.
pub(super) fn between_markers(v: &Viewer) -> (f64, f64) {
    let [a, b] = v.time_markers;
    (a.min(b).max(0.0), (b - a).abs())
}

/// A plot of the whole data, which the mouse does not move.
pub(super) fn small_plot(
    ui: &mut Ui,
    name: &str,
    legend: Vec<(&'static str, Color32)>,
    (mut x, format): (View, Format),
    (mut y, label): (View, &str),
    draw: impl FnOnce(&mut Plot),
) {
    fn axis<'a>(view: &'a mut View, format: Format, label: &'a str) -> Axis<'a> {
        Axis { limits: *view, min_span: 0.0, fit: None, view, format, label }
    }
    // The values of a frequency have their unit.
    let hz = Format::Si { unit: "Hz", offset: 0.0 };
    let (y_format, label) = if label == "Hz" { (hz, "") } else { (Format::Plain, label) };
    let size = egui::vec2(ui.available_width(), em(ui) * 9.0);
    let (x, y) = (axis(&mut x, format, ""), axis(&mut y, y_format, label));
    plot(ui, name, Options { size, locked: true, legend, ..Default::default() }, x, y, draw);
}

fn sweep_rows(ui: &mut Ui, p: &mut WaveformParams) {
    use SweepShape::*;
    let names = |all: &[SweepShape]| all.iter().map(|s| (*s, s.name().to_string())).collect::<Vec<_>>();
    let tip = "Ramp up: From to To, then again. Ramp down: To to From. Triangle: From to To and back.\n\
               Stepped: From, From + step, ... up to To, each for one dwell. Repeats until the output stops.\n\
               Pulsed: each pulse takes the frequency the sweep has when it starts.";
    row(ui, "Freq sweep", tip, |ui| {
        choose(ui, "f sweep", &mut p.f_sweep, FIELD, names(&[Off, RampUp, RampDown, Triangle, Stepped]))
    });
    if p.f_sweep != Off {
        row(ui, "From / to", "Sweep limits as offsets from the center frequency, inside +-rate/2", |ui| {
            si(ui, "f from", &mut p.f_from, "Hz", HALF);
            si(ui, "f to", &mut p.f_to, "Hz", HALF);
        });
    }
    if p.f_sweep == Stepped {
        row(ui, "Step / dwell", "Frequency step, and how long each frequency is held", |ui| {
            si(ui, "f step", &mut p.f_step, "Hz", HALF);
            si(ui, "f dwell", &mut p.f_dwell, "s", HALF);
        });
    }
    let tip = "Sweeps the amplitude in dB over the same period. Ramp up: From to To. Ramp down: To to From.\n\
               Triangle: From to To and back. Pulsed: each pulse takes the level the sweep has when it starts.";
    row(ui, "Level sweep", tip, |ui| {
        choose(ui, "a sweep", &mut p.a_sweep, FIELD, names(&[Off, RampUp, RampDown, Triangle]))
    });
    if p.a_sweep != Off {
        row(ui, "From / to", "Level limits, dBFS", |ui| {
            value(ui, &mut p.a_from, -300.0..=100.0, 0.1, " dBFS");
            value(ui, &mut p.a_to, -300.0..=100.0, 0.1, " dBFS");
        });
    }
    if p.sweeping() {
        row(ui, "Period", "The time of one sweep, shared by the frequency and level sweeps", |ui| {
            if p.f_sweep == Stepped {
                let period = fmt_si(p.sweep_samples() as f64 / p.rate, "s", 4);
                ui.label(weak(format!("{period} ({} steps x dwell)", p.sweep_steps())));
            } else {
                si(ui, "period", &mut p.sweep_period, "s", FIELD);
            }
        });
    }
}

fn impairments(ui: &mut Ui, p: &mut WaveformParams) {
    let tip = "White Gaussian noise over the whole band. SNR = peak signal power / total noise power.";
    row(ui, "Noise", tip, |ui| {
        ui.checkbox(&mut p.noise, "SNR");
        ui.add_enabled_ui(p.noise, |ui| value(ui, &mut p.snr_db, -200.0..=300.0, 0.1, " dB"));
    });
    row(ui, "DC offset I / Q", "Constant offset in each branch, as a fraction of full scale", |ui| {
        value(ui, &mut p.dc_i, -1.0..=1.0, 0.001, "");
        value(ui, &mut p.dc_q, -1.0..=1.0, 0.001, "");
    });
    let tip = "Q branch gain error and phase error (they create an image at -offset)";
    row(ui, "IQ imbalance", tip, |ui| {
        value(ui, &mut p.iq_gain_db, -100.0..=100.0, 0.01, " dB");
        value(ui, &mut p.iq_phase_deg, -360.0..=360.0, 0.05, " deg");
    });
    let tip = "Carrier phase noise as a random walk with this 3 dB linewidth. 0 = clean carrier.";
    row(ui, "Linewidth", tip, |ui| si(ui, "linewidth", &mut p.linewidth, "Hz", FIELD));
}

/// Shows and logs why an output did not start.
pub(super) fn failed(what: &str, e: &str, v: &mut Viewer) {
    log_error!("app", "{} failed: {e}", what.to_lowercase());
    v.status = format!("{what} failed: {e}");
}

#[cfg(test)]
#[test]
fn stagger_lists() {
    assert_eq!(parse_stagger("1m, 1.25 ms; 2m"), Some(vec![1e-3, 1.25e-3, 2e-3]));
    assert_eq!(parse_stagger(" 2m,, "), Some(vec![2e-3]));
    assert_eq!(parse_stagger("1m, x"), None);
    assert_eq!(parse_stagger(" ; "), None);
    assert_eq!(stagger_text(&[1e-3, 1.25e-3]), "1 ms, 1.25 ms");
}
