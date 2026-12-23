//! The outputs of the signal generator: a file, the live window, and a transmitter. A transmission
//! needs three steps (arm, Transmit..., Transmit), and it obeys the limits of the configuration.
use bstr::{BString, ByteSlice};
use egui::{Button, Color32, DragValue, Modal, ProgressBar, Slider, TextEdit, Ui};
use wvt_common::num::{fmt_f, fmt_si};
use wvt_common::{log_error, os};
use wvt_io::container::FileContainer;
use wvt_io::format::SampleFormat;
use wvt_io::recorder::OutputName;
use wvt_live::device::GainRange;
use wvt_live::transmit::{drivers, TxConfig};
use wvt_live::tx_engine::{Stats, TxEngine};
use wvt_siggen::bus::bus;
use wvt_siggen::file_job::{event_name, FileGenConfig, FileGenJob, Length, Status};
use wvt_siggen::params::{GenMode, WaveformParams};
use wvt_siggen::tx_limits::TxLimits;

use super::audio::form;
use super::device::driver_name;
use super::fields::{choose, container_rows, row, weak, width, ERROR, WARN};
use super::siggen::{failed, note, si, Around, Generator, Note, Wish, FIELD};
use super::stream::{prefix_field, red_button};
use crate::plot::em;
use crate::viewer::Viewer;

pub(super) const TRANSMITTING: Color32 = Color32::from_rgb(255, 89, 77);
/// The formats of a generated file.
const FORMATS: [SampleFormat; 4] = [SampleFormat::Cf32, SampleFormat::Ci16, SampleFormat::Ci8, SampleFormat::Cu8];
/// Of the B200, before a device is open.
const TX_GAIN_MAX: f64 = 89.75;

/// The settings that the generator window starts with.
#[derive(Debug, Clone, Default)]
pub struct GeneratorDefaults {
    /// The name, container and sample format of a file.
    pub file: FileGenConfig,
    pub limits: TxLimits,
}

/// The output to a file.
pub struct FileOutput {
    pub prefix: String,
    pub cfg: FileGenConfig,
    /// The length is a number of events, not a time.
    by_events: bool,
    seconds: f64,
    events: i64,
    job: Option<FileGenJob>,
    status: Status,
    pub message: Note,
    /// The last file that was written: its metadata when it has some.
    pub last: BString,
}
impl FileOutput {
    pub fn new(d: &GeneratorDefaults) -> FileOutput {
        let (OutputName::Prefix(prefix) | OutputName::Exact(prefix)) = &d.file.rec.name;
        FileOutput {
            prefix: prefix.to_string(),
            cfg: d.file.clone(),
            by_events: false,
            seconds: 1.0,
            events: 100,
            job: None,
            status: Status::default(),
            message: Note::default(),
            last: BString::default(),
        }
    }
    pub fn active(&self) -> bool {
        self.job.is_some()
    }
    /// Where a file dialog starts.
    pub fn start_path(&self, typed: &str) -> BString {
        match typed.trim() {
            "" if !self.last.is_empty() => self.last.clone(),
            "" => self.prefix.as_str().into(),
            t => t.into(),
        }
    }
    pub fn poll(&mut self, v: &mut Viewer) {
        let Some(job) = &self.job else { return };
        self.status = job.status();
        if self.status.active {
            return;
        }
        self.job = None;
        let (s, rec) = (&self.status, &self.status.rec);
        let name = os::base_name(&rec.data_path).to_str_lossy();
        self.message = if s.error.is_empty() {
            let (long, size) = (fmt_si(rec.seconds, "s", 4), fmt_si(rec.bytes as f64, "B", 4));
            (format!("Wrote {name} ({long}, {size})"), false)
        } else {
            (format!("Generation {}: {name}", s.error), true)
        };
        if self.message.1 && s.error != "cancelled" {
            log_error!("app", "{}", self.message.0);
        }
        self.last = if rec.meta_path.is_empty() { rec.data_path.clone() } else { rec.meta_path.clone() };
        v.status.clone_from(&self.message.0);
    }
    /// The seconds that a file has. `pass`: of a chain; `play`: of a recording.
    fn estimate(&self, p: &WaveformParams, by_events: bool, pass: f64, play: f64) -> f64 {
        let n = self.events.max(1);
        let count = n as f64;
        match p.mode {
            GenMode::Chain => {
                let loops = i64::from(p.chain_loops);
                let passes = match (by_events, loops > 0) {
                    (true, true) => n.min(loops),
                    (true, false) => n,
                    (false, true) => loops,
                    (false, false) => return self.seconds,
                };
                let all = p.start_delay + passes as f64 * pass;
                if by_events {
                    all
                } else {
                    all.min(self.seconds)
                }
            }
            _ if !by_events => self.seconds,
            GenMode::Cw => count * p.sweep_samples() as f64 / p.rate,
            GenMode::Pulsed => count * p.mean_pri() + p.start_delay,
            GenMode::Playback if p.play_loop => p.start_delay + count * (play + p.play_gap),
            GenMode::Playback => p.start_delay + play,
        }
    }
}

/// The transmitter.
pub struct Transmit {
    pub cfg: TxConfig,
    antenna: String,
    pub limits: TxLimits,
    /// The button works. Only for one transmission.
    pub armed: bool,
    /// The question before it is open.
    pub confirming: bool,
    engine: Option<TxEngine>,
    pub stats: Option<Stats>,
    pub error: String,
}
impl Transmit {
    pub fn new(d: &GeneratorDefaults) -> Transmit {
        let driver = drivers().first().copied().unwrap_or("uhd");
        Transmit {
            cfg: TxConfig { driver: driver.into(), ..Default::default() },
            antenna: String::new(),
            limits: d.limits.clone(),
            armed: false,
            confirming: false,
            engine: None,
            stats: None,
            error: String::new(),
        }
    }
    pub fn on(&self) -> bool {
        self.engine.is_some()
    }
    /// Why this waveform must not be sent.
    fn allowed(&self, p: &WaveformParams) -> Result<(), String> {
        self.limits.check_gain(self.cfg.gain)?;
        self.limits.check_freq(p.fc, p.rate)
    }
    fn start(&mut self, p: &WaveformParams, v: &mut Viewer) {
        self.armed = false;
        self.cfg.antenna = self.antenna.trim().into();
        (self.cfg.fc, self.cfg.rate) = (p.fc, p.rate);
        bus().publish(p);
        match TxEngine::start(bus(), &self.cfg, &self.limits) {
            Ok(engine) => {
                self.error.clear();
                let s = engine.stats();
                v.status = format!("TRANSMITTING on {} from {}", fmt_si(s.fc + p.offset, "Hz", 9), s.description);
                (self.engine, self.stats) = (Some(engine), Some(s));
            }
            Err(e) => {
                failed("Transmit", &e, v);
                self.error = e;
            }
        }
    }
    pub fn stop(&mut self, why: &str, v: &mut Viewer) {
        self.engine = None;
        self.armed = false;
        v.status = why.into();
    }
    fn stop_failed(&mut self, e: String, v: &mut Viewer) {
        log_error!("app", "transmitter stopped: {e}");
        self.stop(&format!("Transmitter stopped: {e}"), v);
        self.error = e;
    }
    pub fn poll(&mut self, v: &mut Viewer) {
        let Some(engine) = &self.engine else { return };
        let s = engine.stats();
        if let Some(e) = s.error.clone() {
            self.stop_failed(e, v);
        } else if s.finished {
            let n = s.chain_passes;
            let passes = if n == 1 { "pass" } else { "passes" };
            self.stop(&format!("The chain finished after {n} {passes}: transmitter stopped"), v);
        }
        self.stats = Some(s);
    }
    /// A new center frequency. `fc` shows where the transmitter is when that fails.
    pub fn tune(&mut self, fc: &mut f64, v: &mut Viewer) {
        let Some(engine) = &self.engine else { return };
        let Err(e) = engine.set_center_freq(*fc) else { return };
        let s = engine.stats();
        *fc = s.fc;
        match s.error {
            Some(e) => self.stop_failed(e, v),
            None => failed("Transmit tune", &e, v),
        }
    }
    fn set_gain(&mut self, v: &mut Viewer) {
        let Some(engine) = &self.engine else { return };
        if let Err(e) = engine.set_gain(self.cfg.gain) {
            self.cfg.gain = engine.stats().gain;
            failed("Transmit gain", &e, v);
        }
    }
}

impl Generator {
    // --- a file -------------------------------------------------------------
    pub(super) fn file_output(&mut self, ui: &mut Ui, a: &mut Around) {
        // The length can be a count of events.
        let counted = self.params.mode != GenMode::Cw || self.params.sweeping();
        let active = self.file.active();
        ui.add_enabled_ui(!active, |ui| form(ui, "file output", |ui| self.file_rows(ui, counted, a.dialogs)));
        let by_events = self.file.by_events && counted;

        let p = &self.params;
        let pass = self.preview.as_ref().filter(|r| r.req.p.chain == p.chain).map_or(0.0, |r| r.pass_seconds);
        let play = self.current().and_then(|r| r.play.as_ref()).map_or(0.0, |l| l.seconds);
        let long = self.file.estimate(p, by_events, pass, play);
        let bytes = long * p.rate * self.file.cfg.fmt.bytes() as f64;
        ui.label(weak(format!("about {}, {}", fmt_si(long, "s", 4), fmt_si(bytes, "B", 3))));

        if active {
            ui.horizontal(|ui| {
                ui.add(
                    ProgressBar::new(self.file.status.progress as f32).desired_width(em(ui) * 14.0).show_percentage(),
                );
                if ui.button("Cancel").clicked() {
                    if let Some(job) = &mut self.file.job {
                        job.cancel();
                    }
                }
            });
        } else if ui.add_enabled(self.ready, Button::new("Generate file")).clicked() {
            self.generate(by_events);
        }
        note(ui, &self.file.message);
        if !active && !self.file.last.is_empty() && !self.file.message.1 {
            let tip = "Open the generated file in the main window (File mode)";
            if ui.button("Open in viewer").on_hover_text(tip).clicked() {
                self.wish = Some(Wish::Open(self.file.last.clone()));
            }
        }
    }
    fn generate(&mut self, by_events: bool) {
        let f = &mut self.file;
        let mut cfg = f.cfg.clone();
        cfg.rec.name = OutputName::Prefix(f.prefix.as_str().into());
        cfg.length = if by_events { Length::Events(f.events.max(1)) } else { Length::Seconds(f.seconds) };
        f.message = Note::default();
        match FileGenJob::start(&self.params, &cfg) {
            Ok(job) => (f.status, f.job) = (job.status(), Some(job)),
            Err(e) => f.message = (format!("Generation failed: {e}"), true),
        }
    }
    fn file_rows(&mut self, ui: &mut Ui, counted: bool, dialogs: bool) {
        let (f, p) = (&mut self.file, &self.params);
        let tip = "Path prefix. Date, time, frequency and rate are appended, and missing folders are created.";
        row(ui, "Save to", tip, |ui| prefix_field(ui, &mut f.prefix, FIELD, dialogs));
        let tip = "cf32 keeps the waveform exactly. Integer formats quantize and clip at full scale.";
        row(ui, "Samples", tip, |ui| {
            choose(ui, "file format", &mut f.cfg.fmt, FIELD, FORMATS.map(|f| (f, f.name().into())))
        });
        let tips = [
            "SigMF stores the rate, frequency and all generator settings in a .sigmf-meta file.",
            "Raw is bare samples; rate and frequency go in the file name.",
        ];
        container_rows(ui, "Container", &mut f.cfg.rec.container, &mut f.cfg.rec.blue, tips);
        let once = p.mode == GenMode::Playback && !p.play_loop;
        let events = match p.mode {
            GenMode::Pulsed => "Pulses",
            GenMode::Cw => "Sweeps",
            GenMode::Chain => "Passes",
            GenMode::Playback if once => "One play",
            GenMode::Playback => "Repeats",
        };
        let tip = match p.mode {
            GenMode::Playback => "Repeats / One play: the file holds whole plays of the recording, gaps included",
            _ => "",
        };
        row(ui, "Length", tip, |ui| {
            if counted {
                choose(ui, "file length", &mut f.by_events, 11.0, [(false, "Duration".into()), (true, events.into())]);
            }
            if !(counted && f.by_events) {
                si(ui, "file seconds", &mut f.seconds, "s", 20.0);
            } else if once {
                ui.label(weak("start delay + the recording"));
            } else {
                ui.add(DragValue::new(&mut f.events).range(1..=i64::MAX).update_while_editing(false));
            }
        });
        if counted && f.cfg.rec.container == FileContainer::SigMf {
            let tip = "Adds a SigMF annotation (start and length) for every pulse, sweep, play of the recording\n\
                       or chain item, up to 10000.";
            let what = if p.mode == GenMode::Chain { "item" } else { event_name(p) };
            row(ui, "Annotations", tip, |ui| ui.checkbox(&mut f.cfg.annotate, format!("Mark each {what}")));
        }
    }

    // --- the live window ----------------------------------------------------
    pub(super) fn loopback_output(&mut self, ui: &mut Ui, a: &mut Around) {
        ui.label(weak(
            "Streams the waveform into the main window's live spectrum and waterfall, as a receiver tuned to the \
             center frequency would see it. Changes apply as you make them. Record it with the main toolbar's \
             Record button.",
        ));
        let recording = a.recording();
        if !a.loopback() {
            let tip = if recording {
                "A recording is running from another device"
            } else {
                "Switch the main window to the live view of the generator"
            };
            let r = ui.add_enabled(self.ready && !recording, Button::new("Start loopback"));
            if super::device::tip(r, tip).clicked() {
                self.wish = Some(Wish::Loopback);
            }
            if self.params.rate > 20e6 {
                ui.colored_label(WARN, "Loopback runs at up to 20 MS/s");
            }
            return;
        }
        let tip = if recording { "Stop the recording first" } else { "Stop streaming into the live view" };
        let r = ui.add_enabled(!recording, Button::new("Stop loopback"));
        if super::device::tip(r, tip).clicked() {
            a.live.engine.stop();
            a.v.status = "Loopback stopped".into();
        }
        if self.params.mode == GenMode::Chain {
            let n = bus().chain_passes();
            if bus().chain_finished() {
                let passes = if n == 1 { "pass" } else { "passes" };
                ui.label(weak(format!("The chain finished after {n} {passes}: the loopback is silent")));
            } else if n > 0 {
                ui.label(weak(self.pass(n)));
            }
        }
    }
    fn pass(&self, n: i32) -> String {
        match self.params.chain_loops {
            0 => format!("Pass {n}"),
            all => format!("Pass {n} of {all}"),
        }
    }

    // --- the transmitter ----------------------------------------------------
    pub(super) fn transmit_output(&mut self, ui: &mut Ui, a: &mut Around) {
        if drivers().is_empty() {
            let text = "This wvt was built without UHD and without the Sidekiq SDK, so it can't transmit. Install \
                        one of them (see the manual: Live devices) and rebuild.";
            ui.colored_label(WARN, text);
            return;
        }
        form(ui, "transmit", |ui| self.tx.rows(ui, a.v));
        if self.tx.on() {
            self.transmitting(ui, a.v);
            return;
        }
        // The B2xx and the Sidekiq have one clock for both directions.
        let (tx, rx) = (self.tx.cfg.driver.as_str(), a.live.engine.config().driver.as_str());
        let one_clock = tx == rx && (tx == "skiq" || (tx == "uhd" && a.live.caps.usb));
        let rate = a.live.stats.rate;
        if a.live.running() && one_clock && (rate - self.params.rate).abs() > 1.0 {
            ui.horizontal_wrapped(|ui| {
                let text = format!("Receiving at {}: transmit must use the same rate.", fmt_si(rate, "S/s", 6));
                ui.colored_label(WARN, text);
                if ui.small_button("Use it").clicked() {
                    self.params.rate = rate;
                }
            });
        }
        ui.horizontal(|ui| {
            let tip = "Safety catch: the transmit button works only while armed. Disarms after every transmission.";
            if ui.checkbox(&mut self.tx.armed, "Arm transmitter").on_hover_text(tip).clicked() && self.tx.armed {
                self.tx.error.clear();
            }
            if red_button(ui, self.tx.armed && self.ready, "Transmit...").clicked() {
                self.tx.confirming = true;
            }
        });
        if !self.tx.error.is_empty() {
            ui.colored_label(ERROR, &self.tx.error);
        }
        if self.tx.confirming {
            self.question(ui, a.v);
        }
    }

    /// The last step before a transmission.
    fn question(&mut self, ui: &mut Ui, v: &mut Viewer) {
        let (p, tx) = (&self.params, &self.tx);
        let skiq = tx.cfg.driver == "skiq";
        let allowed = tx.allowed(p);
        let mut go = false;
        let r = Modal::new(egui::Id::unique("start transmitting")).show(ui.ctx(), |ui| {
            ui.set_width(em(ui) * 32.0);
            ui.heading("Start transmitting?");
            ui.colored_label(TRANSMITTING, format!("Transmit at {}", fmt_si(p.fc + p.offset, "Hz", 9)));
            let or = |text: &str, none: &str| if text.trim().is_empty() { none.to_string() } else { text.to_string() };
            let (gain, port) = (fmt_f(tx.cfg.gain, 2), or(&tx.antenna, "default"));
            let at = format!("Center {}, {}, TX gain {gain} dB", fmt_si(p.fc, "Hz", 9), fmt_si(p.rate, "S/s", 6));
            ui.label(match skiq {
                true => format!("{at} above the most attenuation, port {port}"),
                false => format!("{at}, antenna {port}, channel {}", tx.cfg.channel),
            });
            let first = if skiq { "(the open card, else the first)" } else { "(the first found)" };
            ui.label(format!("Device: {} {}", driver_name(&tx.cfg.driver), or(&tx.cfg.args, first)));
            if tx.limits.any() {
                ui.label(format!("Limits: {}", tx.limits));
            }
            ui.label(weak(p.describe()));
            ui.add_space(6.0);
            ui.label(
                "Only transmit into a dummy load or an attenuated cable, or on a frequency and power you are licensed \
                 for. Never connect a transmit port straight to a receiver input without at least 30 dB of \
                 attenuation.",
            );
            if let Err(e) = &allowed {
                ui.add_space(6.0);
                ui.colored_label(ERROR, format!("Not allowed: {e}"));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                go = red_button(ui, allowed.is_ok() && self.ready, "Transmit").clicked();
                if ui.button("Cancel").clicked() {
                    ui.close();
                }
            });
        });
        if go {
            self.tx.start(&self.params, v);
        }
        self.tx.confirming = !go && !r.should_close();
    }

    fn transmitting(&mut self, ui: &mut Ui, v: &mut Viewer) {
        let size = egui::vec2(ui.available_width(), em(ui) * 2.2);
        let stop = Button::new("STOP TRANSMITTING").fill(Color32::from_rgb(140, 31, 31)).min_size(size);
        if ui.add(stop).clicked() {
            self.tx.stop("Transmitter stopped", v);
            return;
        }
        let Some(s) = &self.tx.stats else { return };
        let (fc, signal) = (fmt_si(s.fc, "Hz", 9), fmt_si(s.fc + self.params.offset, "Hz", 9));
        ui.colored_label(TRANSMITTING, format!("TX ON  {fc}  (signal at {signal})"));
        let (rate, gain) = (fmt_si(s.rate, "S/s", 6), fmt_f(s.gain, 2));
        ui.label(if self.tx.cfg.driver == "skiq" {
            let down = fmt_f(s.range.max - s.gain, 2);
            format!("{}, {rate}, gain {gain} dB (attenuation {down} dB), port {}", s.description, s.antenna)
        } else {
            format!("{}, {rate}, gain {gain} dB, antenna {}", s.description, s.antenna)
        });
        let (sent, tx) = (fmt_si(s.tx.sent as f64, "S", 4), s.tx);
        ui.label(format!("sent {sent}   underflows {}   lost packets {}", tx.underflows, tx.sequence_errors));
        if let Some(n) = &s.notes {
            ui.colored_label(WARN, n);
        }
        if self.params.mode == GenMode::Chain && s.chain_passes > 0 {
            ui.label(self.pass(s.chain_passes));
        }
        if !self.ready {
            ui.colored_label(WARN, "Still transmitting the last valid settings.");
        }
    }
}

impl Transmit {
    fn rows(&mut self, ui: &mut Ui, v: &mut Viewer) {
        let (off, all) = (!self.on(), drivers());
        // What fits the device: for a Sidekiq, and for a USRP.
        let skiq = self.cfg.driver == "skiq";
        let of = |a: &'static str, b: &'static str| if skiq { a } else { b };
        let mut now = all.iter().copied().find(|d| *d == self.cfg.driver).unwrap_or(all[0]);
        let have: Vec<_> = all.iter().map(|d| driver_name(d)).collect();
        let tip = format!("The transmitter: a USRP (UHD) or an Epiq Sidekiq. This wvt has: {}.", have.join(", "));
        let changed = row(ui, "Device", &tip, |ui| {
            let list = all.iter().map(|d| (*d, driver_name(d).to_string()));
            ui.add_enabled_ui(off, |ui| choose(ui, "tx device", &mut now, FIELD, list)).inner
        });
        if changed {
            // The names differ between the drivers.
            self.cfg.driver = now.into();
            self.cfg.args.clear();
            self.antenna.clear();
            if now == "skiq" && self.cfg.reference == "gpsdo" {
                self.cfg.reference.clear();
            }
        }
        let text = |ui: &mut Ui, text: &mut String, hint: &str| {
            let field = TextEdit::singleline(text).desired_width(width(ui, FIELD) - 8.0);
            ui.add_enabled(off, field.hint_text(hint));
        };
        let tip = of(
            "The Sidekiq's serial number, or #N for card number N.\n\
             Empty: the card the live view has open, else the first free card.\n\
             If the live view is receiving from the same card, both share it (full duplex).",
            "UHD device arguments, e.g. serial=31A2B3C (USB) or addr=192.168.10.2 (network).\n\
             Empty: the first USRP UHD finds.\n\
             If the live view is receiving from the same USRP, both share it (full duplex).",
        );
        let hint = of("the open card, else the first", "the first USRP");
        row(ui, "Device args", tip, |ui| text(ui, &mut self.cfg.args, hint));
        let tip = of(
            "The transmit port and its handle, e.g. J1 (TX A1), J6 (TX A2) or J1 (TRX A1), or a port\n\
             name alone. Empty: handle A1 on the card's port. A wrong name gives the card's list.\n\
             A TRX port can't transmit while the live view receives from the same card.",
            "The transmit port. Empty: the channel's first transmit port\n\
             (TX/RX on the B2xx and N3xx, TX/RX0 on the X410).",
        );
        let hint = of("default (A1)", "default");
        row(ui, of("TX port", "Antenna"), tip, |ui| text(ui, &mut self.antenna, hint));
        if !skiq {
            row(ui, "Channel", "Transmit channel: the X310, N310 and X410 have several.", |ui| {
                let n = DragValue::new(&mut self.cfg.channel).range(0..=15).speed(0.1);
                ui.add_enabled(off, n.update_while_editing(false))
            });
        }
        let tip = of(
            "Clock reference: internal, or external (10 MHz). It applies to the whole card; when the\n\
             live view has the card open, the transmitter keeps the live view's reference.",
            "Clock and time reference: internal, external (10 MHz and PPS) or gpsdo.\n\
             It applies to the whole USRP, so the live view on the same USRP uses it too.",
        );
        row(ui, "Reference", tip, |ui| {
            const ALL: [&str; 4] = ["", "internal", "external", "gpsdo"];
            let mut now = ALL.into_iter().find(|r| self.cfg.reference == *r).unwrap_or("");
            let list = ALL.into_iter().filter(|r| !(skiq && *r == "gpsdo"));
            let list = list.map(|r| (r, if r.is_empty() { "Default".into() } else { r.to_string() }));
            if ui.add_enabled_ui(off, |ui| choose(ui, "tx reference", &mut now, FIELD, list)).inner {
                self.cfg.reference = now.into();
            }
        });
        row(ui, "Bandwidth", "Analog filter bandwidth. 0 = automatic (follows the sample rate).", |ui| {
            ui.add_enabled_ui(off, |ui| si(ui, "tx bandwidth", &mut self.cfg.bandwidth, "Hz", FIELD))
        });

        let before = GainRange { min: 0.0, max: TX_GAIN_MAX, step: 0.25, ..Default::default() };
        let range = self.stats.as_ref().filter(|_| !off).map_or(before, |s| s.range.clone());
        let max = self.limits.max_gain.map_or(range.max, |g| g.clamp(range.min, range.max));
        if off {
            self.cfg.gain = self.cfg.gain.min(max);
        }
        let tip = if skiq {
            "The Sidekiq sets its power with an attenuation. The gain is dB above the most attenuation:\n\
             0 dB is the lowest power, the top of the range is no attenuation (the full power of the\n\
             card). M.2: 0-89.75 dB; the slider shows the card's range while it transmits. Start low."
        } else if off {
            "Transmit gain (B200/B205: 0-89.75 dB; the slider shows the device's range while it\n\
             transmits). Start low: a B2xx gives about 0 dBm near the top of the range."
        } else {
            "Transmit gain of this USRP. Start low."
        };
        row(ui, "TX gain", tip, |ui| {
            ui.spacing_mut().slider_width = width(ui, FIELD) - em(ui) * 5.5;
            let slider = Slider::new(&mut self.cfg.gain, range.min..=max).fixed_decimals(2).suffix(" dB");
            if ui.add(slider.update_while_editing(false)).changed() {
                self.set_gain(v);
            }
        });
        if self.limits.any() {
            let tip = "Set with --tx-max-gain and --tx-allow, WVT_TX_MAX_GAIN and WVT_TX_ALLOW, or\n\
                       tx.max_gain_db and tx.allow in the configuration file. The strictest applies.\n\
                       wvt refuses a gain above the maximum, and a frequency where the band\n\
                       center +- rate/2 is not inside an allowed band.";
            row(ui, "Limits", tip, |ui| ui.label(self.limits.to_string()));
        }
    }
}
