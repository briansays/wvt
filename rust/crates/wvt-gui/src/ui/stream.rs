//! What the live window does with a stream: it records and publishes it, and finds its signals.
use bstr::{BString, ByteSlice};
use egui::{Button, Checkbox, Color32, Response, Stroke, StrokeKind, TextEdit, Ui};
use wvt_common::num::fmt_si;
use wvt_common::{log_error, log_info, log_warn, os};
use wvt_dsp::live_detect::{LiveSignal, SignalOptions};
use wvt_io::format::SampleFormat;
use wvt_io::recorder::{OutputName, RecordConfig};
use wvt_live::live::LiveRows;
use wvt_live::publish::PublishConfig;
use wvt_live::signals::{Event, LiveSignals};
use wvt_net::format::{self, SocketType, StreamFormat, Target};
use wvt_net::tcp::default_publish_address;

use super::device::tip;
use super::fields::{choose, container_rows, number, options, room, row, si_field, weak, width, ERROR, WARN};
use super::live::{first_address, Live, LiveDefaults};
use super::pictures::pointer_note;
use crate::dialogs;
use crate::plot::{em, text_width, Plot};
use crate::viewer::Viewer;

pub(super) const RECORDING: Color32 = Color32::from_rgb(255, 82, 82);
const PUBLISHING: Color32 = Color32::from_rgb(115, 204, 255);

pub struct Outputs {
    record: RecordConfig,
    /// The path prefix; the name in `record` is not used.
    pub(super) prefix: String,
    record_error: String,
    pub(super) publish: PublishConfig,
    publish_error: String,
    /// At the last frame.
    was_publishing: bool,
    /// Signals are marked; only those in the channel.
    pub(super) detect: bool,
    in_channel: bool,
    pub(super) signals: LiveSignals,
}
impl Outputs {
    pub fn new(d: &LiveDefaults) -> Outputs {
        let format = format::resolve(&d.format_folder, &d.publish_format).unwrap_or_else(|e| {
            log_warn!("config", "publish.format: {e}; using the built-in format");
            StreamFormat::builtin()
        });
        let address = first_address(&format, &default_publish_address(&d.address));
        Outputs {
            record: d.record.clone(),
            prefix: prefix_of(&d.record),
            record_error: String::new(),
            publish: PublishConfig { address, ttl: d.publish_ttl, format },
            publish_error: String::new(),
            was_publishing: false,
            detect: false,
            in_channel: false,
            signals: LiveSignals::default(),
        }
    }
    fn record_config(&self) -> RecordConfig {
        RecordConfig { name: OutputName::Prefix(self.prefix.as_str().into()), ..self.record.clone() }
    }
}
fn prefix_of(c: &RecordConfig) -> String {
    let (OutputName::Prefix(p) | OutputName::Exact(p)) = &c.name;
    p.to_string()
}

pub(super) fn red_button(ui: &mut Ui, enabled: bool, text: &str) -> Response {
    let button = Button::new(text).fill(Color32::from_rgb(140, 31, 31));
    ui.add_enabled(enabled, button)
}
/// A text of the toolbar, in the next line when it does not fit.
fn note(ui: &mut Ui, text: &str, color: Option<Color32>) {
    room(ui, text_width(ui, text));
    match color {
        Some(c) => ui.colored_label(c, text),
        None => ui.label(weak(text)),
    };
}
/// For the widest text of a button, and the gear after it.
fn button_room(ui: &mut Ui, text: &str) {
    let need = text_width(ui, text) + 45.0;
    room(ui, need);
}
/// The path prefix of recordings, and a button for its folder: the name part stays.
pub(super) fn prefix_field(ui: &mut Ui, prefix: &mut String, chars: f32, dialogs: bool) {
    let browse = if dialogs { em(ui) * 5.0 } else { 0.0 };
    ui.add(TextEdit::singleline(prefix).desired_width(width(ui, chars) - 8.0 - browse));
    let tip = "Choose the folder in a file browser (the name part is kept)";
    if dialogs && ui.button("Folder...").on_hover_text(tip).clicked() {
        let name = BString::from(os::base_name(prefix.as_bytes()));
        let folder = &prefix.as_bytes()[..prefix.len() - name.len()];
        if let Some(p) = dialogs::pick_folder(folder) {
            *prefix = os::join(p, name).to_string();
        }
    }
}

impl Live {
    /// The settings stay, for the button.
    pub fn start_recording(&mut self, cfg: &RecordConfig, v: &mut Viewer) -> bool {
        self.out.record = cfg.clone();
        self.out.prefix = prefix_of(cfg);
        let started = self.engine.start_recording(cfg.clone(), None);
        self.out.record_error = started.err().unwrap_or_default();
        if self.out.record_error.is_empty() {
            return true;
        }
        log_error!("app", "recording failed: {}", self.out.record_error);
        v.status = format!("Recording failed: {}", self.out.record_error);
        false
    }
    /// The stream that this wvt would send comes back to it.
    fn publish_loops(&self, to: &PublishConfig) -> bool {
        let c = self.engine.config();
        self.running()
            && c.driver == "zmq"
            && format::publish_reaches_subscriber(&c.format, &c.args, &to.format, &to.address)
    }
    pub fn start_publishing(&mut self, cfg: &PublishConfig, v: &mut Viewer) -> bool {
        self.out.publish = cfg.clone();
        let started = if self.publish_loops(cfg) {
            Err("the stream would come back to this wvt: the device receives on that address".into())
        } else if !self.running() {
            Err("start a device before publishing".into())
        } else {
            self.engine.start_publishing(cfg.clone())
        };
        self.out.was_publishing = started.is_ok();
        self.out.publish_error = started.err().unwrap_or_default();
        if self.out.publish_error.is_empty() {
            let to = self.engine.publisher().status().address;
            v.status = format!("Publishing to {to}");
            log_info!("app", "publishing to {to} (TTL {})", cfg.ttl);
            return true;
        }
        log_error!("app", "publishing failed: {}", self.out.publish_error);
        v.status = format!("Publishing failed: {}", self.out.publish_error);
        false
    }

    // --- the signals --------------------------------------------------------
    /// Marks the signals; with `record`, waits for one to record it.
    pub fn detect(&mut self, o: SignalOptions, in_channel: bool, record: Option<&RecordConfig>) {
        self.out.signals = LiveSignals::new(o);
        (self.out.detect, self.out.in_channel) = (true, in_channel);
        if let Some(cfg) = record {
            self.out.record = cfg.clone();
            self.out.prefix = prefix_of(cfg);
            self.arm(true);
        }
    }
    fn arm(&mut self, on: bool) {
        if on == self.out.signals.armed() {
            return;
        }
        if on {
            self.out.signals.arm();
            self.out.record_error.clear();
            log_info!("app", "waiting for a signal to record");
        } else {
            self.out.signals.disarm(&mut self.engine);
            log_info!("app", "not waiting for signals");
        }
    }
    pub(super) fn poll_signals(&mut self, r: &LiveRows, v: &mut Viewer) {
        let out = &mut self.out;
        if !out.detect {
            return;
        }
        out.signals.add_rows(r, self.engine.gain_changes(), v.fs);
        let band = if out.in_channel && v.demod.chan_on {
            let (center, half) = (v.fc + v.demod.chan.offset, v.demod.chan.bw / 2.0);
            (center - half, center + half)
        } else {
            (v.fc - v.fs, v.fc + v.fs)
        };
        if !out.signals.update(band, self.history_rows as i64) || !out.signals.armed() {
            return;
        }
        match out.signals.poll(&mut self.engine, &out.record_config()) {
            Event::None => {}
            Event::Started(what) => {
                out.record_error.clear();
                log_info!("app", "recording: {what}");
                v.status = format!("Recording: {what}");
            }
            Event::Stopped(what) | Event::Done(what) => {
                log_info!("app", "recorded {what}");
                v.status = format!("Recorded {what}");
            }
            Event::Failed(e) => {
                log_error!("app", "recording failed: {e}");
                v.status = format!("Recording failed: {e}");
                out.record_error = e;
            }
        }
    }

    pub(super) fn signal_controls(&mut self, ui: &mut Ui, v: &Viewer) {
        button_room(ui, "Detect");
        let about = "Mark the signals on the waterfall, and record when a signal starts (in the options)";
        if ui.checkbox(&mut self.out.detect, "Detect").on_hover_text(about).changed() {
            if !self.out.detect {
                self.arm(false);
            }
            self.out.signals.reset();
        }
        let about = "The detection threshold, the smallest signal, and recording when a signal starts";
        let (mut armed, out) = (self.out.signals.armed(), &mut self.out);
        options(ui, about, false, |ui| {
            let SignalOptions { detect: d, trigger: t, .. } = &mut out.signals.options;
            let si = |ui: &mut Ui, name: &str, about: &str, v: &mut f64, unit: &str, max: f64| {
                let new = row(ui, name, about, |ui| si_field(ui, name, *v, unit, 14.0, ""));
                *v = new.map_or(*v, |n| n.clamp(0.0, max));
            };
            row(ui, "Threshold", "Over the noise floor (dB), in one column of the waterfall", |ui| {
                number(ui, &mut d.threshold_db, 3.0..=100.0, 0.2)
            });
            si(ui, "Min BW", "Narrower signals are ignored. 0 = all.", &mut d.min_bw_hz, "Hz", f64::MAX);
            let about = "Shorter signals are ignored, and do not start a recording. 0 = all.";
            si(ui, "Min duration", about, &mut d.min_dur_s, "s", f64::MAX);
            si(ui, "Join gaps", "A signal goes on across a gap up to this. 0 = 2 rows.", &mut d.gap_s, "s", 60.0);
            let about = "Look for signals in the channel only (Ctrl+click the spectrum to put it on a frequency)";
            row(ui, "In channel", about, |ui| {
                ui.add(Checkbox::without_text(&mut out.in_channel));
                if out.in_channel && !v.demod.chan_on {
                    ui.colored_label(WARN, "the channel is off");
                }
            });
            let about = "Start a recording when a signal starts, and stop it after the signal.\n\
                         Signals that are on already do not count. The path and the format are\n\
                         those of Record; its limit applies to each recording.";
            row(ui, "Record", about, |ui| ui.add_enabled(out.detect, Checkbox::without_text(&mut armed)));
            let about = "Record from this long before the signal. wvt keeps the last second or so of samples.";
            si(ui, "Before", about, &mut t.before_s, "s", 60.0);
            let about =
                "Stop this long after the last signal. A signal that starts before that is in the same recording.";
            si(ui, "After", about, &mut t.after_s, "s", 3600.0);
        });
        self.arm(armed);
        if !self.out.detect {
            return;
        }
        let (s, d) = (&self.out.signals, self.out.signals.detector());
        let on = d.signals().iter().filter(|s| s.active).count();
        if d.too_many() {
            note(ui, "Threshold too low", Some(WARN));
        } else if s.recording() {
            note(ui, &format!("{on} on, recording"), Some(RECORDING));
        } else if s.armed() {
            let before = if s.recordings() > 0 { format!(" ({} recorded)", s.recordings()) } else { String::new() };
            note(ui, &format!("{on} on, waiting to record{before}"), Some(WARN));
        } else {
            note(ui, &format!("{on} on"), None);
        }
    }

    /// Boxes on the waterfall, whose y axis is in seconds ago, `dt` for each row.
    pub(super) fn draw_signals(&self, p: &Plot, dt: f64) {
        if !self.out.detect {
            return;
        }
        let d = self.out.signals.detector();
        let ago = |row: i64| (d.rows() - row) as f64 * dt;
        let pointer = p.pointer.map(|(f, t)| p.at(f, t));
        let mut hit: Option<(f32, &LiveSignal)> = None;
        for s in d.signals() {
            let (a, b) = (p.at(s.f_lo, ago(s.r1)), p.at(s.f_hi, ago(s.r0)));
            let mut area = egui::Rect::from_two_pos(a, b);
            area.max = area.max.max(area.min + egui::vec2(2.0, 2.0));
            let (alpha, line) = if s.active { (220, 1.5) } else { (120, 1.0) };
            p.painter().rect_stroke(area, 0.0, Stroke::new(line, Color32::from_white_alpha(alpha)), StrokeKind::Middle);
            let near = area.expand(2.0);
            if pointer.is_some_and(|at| near.contains(at)) && hit.is_none_or(|h| near.area() < h.0) {
                hit = Some((near.area(), s));
            }
        }
        let Some((_, s)) = hit else { return };
        let text = format!(
            "{}, {} wide\nSNR {:.0} dB, peak {:.0} dBFS\n{}{}{}",
            fmt_si(s.f_center, "Hz", 8),
            fmt_si(s.bw(), "Hz", 4),
            s.snr_db,
            s.peak_db,
            if s.start_known { "" } else { "more than " },
            fmt_si((s.s1 - s.s0) as f64 / self.stats.rate.max(1.0), "s", 4),
            if s.active { ", still on" } else { "" }
        );
        pointer_note(p, "signal", &text);
    }

    // --- the recording and the publisher -------------------------------------
    /// The path of the recording to open, when the user wants that.
    pub(super) fn record_bar(&mut self, ui: &mut Ui, v: &mut Viewer, dialogs: bool) -> Option<BString> {
        let (running, active) = (self.running(), self.engine.recorder().active());
        button_room(ui, "Stop recording");
        if active {
            if ui.button("Stop recording").clicked() {
                self.engine.stop_recording();
            }
        } else {
            let about = if running { "Start recording the stream" } else { "Start a device first" };
            if tip(red_button(ui, running, "Record"), about).clicked() {
                let cfg = self.out.record_config();
                self.start_recording(&cfg, v);
            }
        }
        let native = match self.stats.fmt {
            _ if !running => "native".into(),
            SampleFormat::Cu8 => "native (cu8)".into(),
            SampleFormat::Cf32 => "native (cf32)".into(),
            _ => "native (ci16)".to_string(),
        };
        let out = &mut self.out;
        options(ui, "Where and how to record: path, format, samples and time limit", false, |ui| {
            if active {
                ui.disable();
            }
            let about = "Path prefix for recordings. Date, time, frequency and rate are appended,\n\
                         e.g. ~/wvt-recordings/wvt_20261016_142233_915.000MHz_2.4MSps.sigmf-data.\n\
                         Missing folders are created.";
            row(ui, "Record to", about, |ui| prefix_field(ui, &mut out.prefix, 50.0, dialogs));
            let tips = [
                "SigMF: .sigmf-data + .sigmf-meta with rate, frequency, retunes and dropped-sample notes.",
                "Raw: bare samples; rate and frequency are in the file name.",
            ];
            container_rows(ui, "Format", &mut out.record.container, &mut out.record.blue, tips);
            let about = "native: exactly what the device sends (smallest, lossless).\n\
                         cf32: complex float32, 2-4x larger, for tools that only read float.";
            let all = [(false, native), (true, "cf32".into())];
            row(ui, "Samples", about, |ui| choose(ui, "record samples", &mut out.record.cf32, 14.0, all));
            row(ui, "Limit", "Stop recording after this long. 0 = no limit.", |ui| {
                if let Some(s) = si_field(ui, "limit", out.record.max_seconds.unwrap_or(0.0), "s", 14.0, "") {
                    out.record.max_seconds = Some(s).filter(|s| *s > 0.0);
                }
            });
        });
        if !active {
            let float = if out.record.cf32 { ", cf32" } else { "" };
            note(ui, &format!("{} ({}{float})", out.prefix, out.record.container.label()), None);
        }

        let s = self.engine.recorder().status();
        let (seconds, bytes) = (fmt_si(s.seconds, "s", 4), fmt_si(s.bytes as f64, "B", 4));
        if s.active {
            let gaps = if s.gaps > 0 { format!("  gaps {}", s.gaps) } else { String::new() };
            let text = format!("REC {seconds}  {bytes}  buffer {:.0}%{gaps}", s.ring_fill * 100.0);
            note(ui, &text, Some(RECORDING));
            return None;
        }
        let name = os::base_name(&s.data_path).as_bstr();
        if !self.out.record_error.is_empty() {
            note(ui, &self.out.record_error, Some(ERROR));
        } else if s.failed {
            note(ui, &format!("Recording stopped: {} - {name}", s.stop_reason), Some(ERROR));
        } else if !name.is_empty() {
            let gaps = if s.gaps > 0 { format!(", {} gaps", s.gaps) } else { String::new() };
            note(ui, &format!("Saved {name} ({seconds}, {bytes}{gaps})"), None);
        }
        let last = if s.meta_path.is_empty() { s.data_path } else { s.meta_path };
        if last.is_empty() {
            return None;
        }
        button_room(ui, "Open");
        let about = "Stop the device and open the last recording in file mode";
        ui.button("Open recording").on_hover_text(about).clicked().then_some(last)
    }

    pub(super) fn publish_bar(&mut self, ui: &mut Ui, v: &mut Viewer) {
        let running = self.running();
        let s = self.engine.publisher().status();
        // One that stops by itself: a send error.
        if self.out.was_publishing && !s.active {
            self.out.publish_error = s.error.clone().unwrap_or_default();
        }
        self.out.was_publishing = s.active;
        button_room(ui, "Stop publishing");
        if s.active {
            if ui.button("Stop publishing").clicked() {
                self.engine.stop_publishing();
                self.out.was_publishing = false;
                v.status = "Stopped publishing".into();
            }
        } else {
            let loops = self.publish_loops(&self.out.publish);
            let about = match () {
                () if !running => "Start a device first",
                () if loops => {
                    "This wvt receives the stream on that address: publishing there would send it back.\n\
                     Choose another address in the options."
                }
                () if self.out.publish.format.is_builtin() => {
                    "Send the stream over the network: this wvt listens on the address in the options\n\
                     (TCP), and any number of other wvts connect with the device ZMQ stream.\n\
                     udp://ADDR or a multicast group sends on UDP instead. Recording still works."
                }
                () => {
                    "Send the stream over ZMQ in the format of the options (a zmq_*.ini file).\n\
                     Recording still works."
                }
            };
            if tip(ui.add_enabled(running && !loops, Button::new("Publish")), about).clicked() {
                let cfg = self.out.publish.clone();
                self.start_publishing(&cfg, v);
            }
        }
        let (c, formats) = (&mut self.out.publish, &mut self.formats);
        let builtin_address = default_publish_address(&self.defaults.address);
        options(ui, "Where and how to publish: the format, and where to listen or send", false, |ui| {
            if s.active {
                ui.disable();
            }
            let about = "The message format: wvt for another wvt, or a zmq_*.ini file\n\
                         in the config folder for another program.";
            if let Some(f) = row(ui, "Format", about, |ui| formats.choose(ui, "publish format", &c.format, true)) {
                log_info!("app", "publish format {}", f.id);
                c.address = first_address(&f, &builtin_address);
                c.format = f;
            }
            row(ui, "Address", publish_address_tip(&c.format), |ui| {
                let hint = if c.format.is_builtin() { "" } else { c.format.address.as_str() };
                ui.add(TextEdit::singleline(&mut c.address).desired_width(width(ui, 20.0)).hint_text(hint));
            });
            match c.format.publish_target(&c.address) {
                Err(e) => {
                    row(ui, "", "", |ui| ui.colored_label(ERROR, e));
                }
                Ok(Target::Udp(a)) if a.multicast() => {
                    let about = "Multicast hops: 1 keeps the stream on the local network.";
                    row(ui, "TTL", about, |ui| number(ui, &mut c.ttl, 1..=255, 0.1));
                }
                Ok(_) => {}
            }
        });

        if s.active {
            let format = if s.format == "wvt" { String::new() } else { format!("{} ", s.format) };
            let mut text = format!("PUB {format}{}  {}/s", s.address, fmt_si(s.bytes_per_sec, "B", 3));
            if s.tcp {
                let n = s.subscribers.len();
                text += &format!("  {n} subscriber{}", if n == 1 { "" } else { "s" });
            }
            if s.skipped > 0 {
                text += &format!("  skipped {}", fmt_si(s.skipped as f64, "S", 3));
            }
            note(ui, &text, Some(PUBLISHING));
        } else if !self.out.publish_error.is_empty() {
            note(ui, &self.out.publish_error, Some(ERROR));
        } else {
            let c = &self.out.publish;
            if c.format.is_builtin() {
                note(ui, &c.address, None);
            } else {
                let to = if c.address.is_empty() { &c.format.address } else { &c.address };
                note(ui, format!("{} {to}", c.format.name).trim_end(), None);
            }
        }
    }

    /// At the right of the status bar.
    pub(super) fn output_status(&self) -> String {
        let (r, p) = (self.engine.recorder().status(), self.engine.publisher().status());
        let mut text = String::new();
        if r.active {
            text += &format!(" | REC {}", fmt_si(r.seconds, "s", 4));
        }
        if p.active {
            text += &format!(" | PUB {}/s", fmt_si(p.bytes_per_sec, "B", 3));
        }
        text
    }
}

fn publish_address_tip(f: &StreamFormat) -> &'static str {
    match f.socket {
        _ if f.is_builtin() => {
            "Where this wvt listens for subscribers (TCP): *:5600 for all interfaces,\n\
             or one interface, e.g. 192.168.1.20:5600. Any number of wvts connect to it.\n\
             For UDP: udp:// and the subscriber's address, e.g. udp://192.168.1.50:5600,\n\
             or a multicast group, e.g. 239.10.0.1:5600 (on one interface: en0;239.10.0.1)."
        }
        SocketType::Dish => {
            "The address of the subscriber (the computer that runs the other wvt),\n\
             e.g. 192.168.1.50:5600, or a multicast group, e.g. 239.10.0.1:5600,\n\
             optionally on one interface: en0;239.10.0.1:5600. The port is 5600 when not given."
        }
        // The subscriber connects.
        _ if !f.bind => {
            "Where this wvt listens for subscribers: host:port, e.g. 127.0.0.1:5555,\n\
             or *:5555 for all interfaces. Empty: the address of the format file."
        }
        _ => {
            "The subscriber to send to: host:port, e.g. 192.168.1.50:5555.\n\
             Empty: the address of the format file."
        }
    }
}
