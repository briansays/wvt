//! The toolbar of the live window: the device, its tuning and its options.
use bstr::BString;
use egui::{Button, Checkbox, Key, Response, Slider, TextEdit, Ui};
use wvt_common::num::fmt_si;
use wvt_common::{log_error, log_info, log_warn};
use wvt_live::device::{self, Caps, StreamConfig};
use wvt_net::format::{self, Entry, SocketType, StreamFormat};

use super::fields::{choose, combo, label, number, options, room, row, si_field, weak, width, ERROR, WARN};
use super::live::{default_gain, first_address, Formats, Live, UNKNOWN};
use crate::plot::text_width;
use crate::viewer::Viewer;

pub(super) fn driver_name(driver: &str) -> &'static str {
    match driver {
        "rtlsdr" => "RTL-SDR",
        "uhd" => "USRP",
        "bb" => "BB60",
        "skiq" => "Sidekiq",
        "siggen" => "Signal generator",
        "zmq" => "ZMQ stream",
        _ => "Simulator",
    }
}

/// Also while the field is not enabled.
pub(super) fn tip(r: Response, text: &str) -> Response {
    r.on_hover_text(text).on_disabled_hover_text(text)
}
/// A text that applies on Enter.
fn text_field(ui: &mut Ui, text: &mut String, chars: f32, hint: &str, about: &str) -> bool {
    let r = ui.add(TextEdit::singleline(text).desired_width(width(ui, chars) - 8.0).hint_text(hint));
    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    tip(r, about);
    enter
}

impl Formats {
    pub fn scan(&mut self) {
        self.list = format::scan(&self.folder);
    }
    /// The built-in format and the files of the config folder. A file with an error, or
    /// (`publish`) one that wvt can not send, can not be chosen, and its tooltip says why.
    pub fn choose(&mut self, ui: &mut Ui, name: &str, now: &StreamFormat, publish: bool) -> Option<StreamFormat> {
        let shown = |f: &StreamFormat| if f.is_builtin() { "wvt (built-in)".into() } else { f.name.clone() };
        let id = ui.make_persistent_id((name, "was open"));
        let was_open = ui.data(|d| d.get_temp(id).unwrap_or(false));
        let (mut open, mut chosen) = (false, None);
        let r = combo(ui, name, &shown(now), 16.0, |ui| {
            open = true;
            if !was_open {
                self.scan();
            }
            for e in &self.list {
                let usable = e.format.as_ref().map_err(|why| format!("Error: {why}")).and_then(|f| {
                    let can = if publish { f.check_publish() } else { Ok(()) };
                    can.map(|()| f).map_err(|why| format!("Cannot publish: {why}"))
                });
                let text = usable.as_ref().map_or_else(|_| format!("{} (error)", e.id), |f| shown(f));
                let r = ui.add_enabled(usable.is_ok(), Button::selectable(e.id == now.id, text));
                if let (true, Ok(f)) = (r.clicked(), &usable) {
                    chosen = Some((*f).clone()).filter(|f| f.id != now.id);
                }
                tip(r, &about(e, usable.map(StreamFormat::summary)));
            }
            if self.list.len() == 1 {
                let none = "No zmq_*.ini files in the config folder";
                let text = if self.folder.is_empty() { "No config folder: no format files" } else { none };
                ui.label(weak(text));
            }
        });
        ui.data_mut(|d| d.insert_temp(id, open));
        let what = if publish { "The message format to send" } else { "The message format of the stream" };
        tip(r, &format!("{what}: wvt, or a zmq_*.ini file in the config folder\n{}", now.summary()));
        chosen
    }
}
fn about(e: &Entry, summary: Result<String, String>) -> String {
    let mut text = if e.path.is_empty() {
        "The wvt stream: another wvt receives it (ZMQ stream)".to_string()
    } else {
        e.path.to_string()
    };
    let description = e.format.as_ref().map_or("", |f| f.description.as_str());
    let warnings = e.warnings.iter().map(|w| format!("Warning: {w}"));
    let more = [description.to_string(), summary.unwrap_or_else(|why| why)].into_iter().chain(warnings);
    for line in more.filter(|l| !l.is_empty()) {
        text += "\n";
        text += &line;
    }
    text
}

/// "Enter applies" of the address of a ZMQ stream.
fn address_tip(f: &StreamFormat) -> &'static str {
    match f.socket {
        _ if f.is_builtin() => {
            "The publisher to connect to (Enter applies): host:port of the other wvt,\n  \
             e.g. 192.168.1.20:5600 or sdr-host.local (TCP; the port is 5600 when not given)\n\
             For the UDP stream: udp:// and an address of this computer, e.g. udp://192.168.1.30:5600,\n  \
             or a multicast group, e.g. 239.10.0.1:5600 (on one interface: en0;239.10.0.1:5600)\n\
             Start waits up to 3 s for the stream; a lost connection is tried again."
        }
        SocketType::Dish => {
            "Where this wvt receives the stream (Enter applies):\n  \
             an address of this computer, e.g. 192.168.1.20:5600 or 127.0.0.1:5600\n    \
             (send to it from the source)\n  \
             or a multicast group, e.g. 239.10.0.1:5600 (the same group as the source),\n    \
             on one interface: en0;239.10.0.1:5600\n\
             The port is 5600 when not given. Start waits up to 3 s for the stream."
        }
        _ if f.bind => {
            "Where this wvt listens for the source (Enter applies): host:port,\n\
             e.g. 127.0.0.1:5555, or *:5555 for all interfaces.\n\
             Empty: the address of the format file (the gray text).\n\
             Start waits up to 3 s for the first message."
        }
        _ => {
            "The source to connect to (Enter applies): host:port, e.g. 192.168.1.30:5555.\n\
             Empty: the address of the format file (the gray text).\n\
             Start waits up to 3 s for the first message."
        }
    }
}

fn rate_tip(driver: &str, caps: &Caps) -> String {
    let (lo, hi) = caps.rate;
    let known = hi > 0.0;
    let range = format!("{}: {} to {}", caps.product, fmt_si(lo, "S/s", 4), fmt_si(hi, "S/s", 4));
    match driver {
        "zmq" => "The source sets the sample rate".into(),
        "rtlsdr" => "RTL-SDR: 225-300 kS/s or 0.9-3.2 MS/s (2.4 MS/s or less is reliable)".into(),
        "bb" => "BB60: 40 MS/s divided by a power of 2.\nAbove 10 MS/s the host CPU does a lot of filtering.".into(),
        "uhd" if known => {
            let usb = if caps.usb { " (USB 3 above about 8 MS/s)" } else { "" };
            format!("USRP {range}{usb}. The USRP uses the nearest rate it can make.")
        }
        "uhd" => "USRP: the limit depends on the model (B2xx 61.44 MS/s on USB 3, N310 153.6 MS/s,\n\
                  X310 200 MS/s, X410 500 MS/s). Network USRPs divide a fixed master clock."
            .into(),
        "skiq" if known => {
            let usb = if caps.usb { ".\nOn USB the card streams much less than on PCIe." } else { "." };
            format!("Sidekiq {range}{usb}")
        }
        "skiq" => "Sidekiq: the range depends on the card (M.2 and mPCIe up to 61.44 MS/s, X2 and X4 245.76 MS/s).\n\
                   On USB the card streams much less than on PCIe."
            .into(),
        _ => "Up to 20 MS/s".into(),
    }
}

impl Live {
    /// A recording has one rate, and a raw or BLUE file one frequency.
    fn recording(&self) -> bool {
        self.engine.recorder().active()
    }

    /// The recording to open, when the user wants that.
    pub(super) fn device_bar(&mut self, ui: &mut Ui, v: &mut Viewer, dialogs: bool) -> Option<bstr::BString> {
        let (running, rec) = (self.running(), self.recording());
        let mut restart = self.device_fields(ui, v, running && !rec, rec);
        let zmq = self.cfg.driver == "zmq";
        if zmq && !running {
            // A stream has the tuning of its source.
            let text = "Frequency, rate and gain come from the source";
            room(ui, text_width(ui, text));
            ui.label(weak(text));
        } else {
            self.tuning(ui, v, zmq, rec);
            restart |= self.rate(ui, v, zmq, rec);
            self.gain(ui, v, zmq);
        }
        restart |= self.device_options(ui, rec);
        if restart && running {
            self.start(v);
        }

        room(ui, width(ui, 8.0));
        if !self.running() {
            if ui.button("Start").clicked() {
                self.start(v);
            }
        } else if ui.button("Stop").clicked() {
            self.engine.stop();
            v.status = "Stopped".into();
        }
        let note = match &self.stats.notes {
            Some(n) if self.running() => Some((n.clone(), WARN)),
            _ if !self.running() && !self.error.is_empty() => Some((self.error.clone(), ERROR)),
            _ => None,
        };
        if let Some((text, color)) = note {
            room(ui, text_width(ui, &text));
            ui.colored_label(color, text);
        }
        let open = self.record_bar(ui, v, dialogs);
        self.publish_bar(ui, v);
        open
    }

    /// The device and its address. True when the stream must start again.
    fn device_fields(&mut self, ui: &mut Ui, v: &mut Viewer, restarts: bool, rec: bool) -> bool {
        let mut restart = false;
        let name = driver_name(&self.cfg.driver);
        let listed = self.devices.iter().find(|d| self.is_selected(d)).map(|d| d.label.clone());
        // An open BB60 is not in the list: the name is that of the device that streams.
        let now = if self.running() && !self.stats.description.is_empty() {
            self.stats.description.to_string()
        } else if self.first_scan() {
            "Scanning...".into()
        } else {
            listed.unwrap_or_else(|| format!("{name} {}", self.cfg.args).trim_end().into())
        };
        ui.label("Device");
        let mut chosen = None;
        ui.add_enabled_ui(!rec, |ui| {
            combo(ui, "device", &now, 30.0, |ui| {
                for d in &self.devices {
                    if ui.selectable_label(self.is_selected(d), &d.label).clicked() {
                        chosen = Some(d.clone());
                    }
                }
            });
        });
        if let Some(d) = chosen {
            self.select(&d);
            restart = restarts;
        }
        let text = if self.scanning() { "Scanning" } else { "Rescan" };
        let r = ui.add_enabled(!rec && !self.scanning(), Button::new(text));
        if tip(r, "Look for attached devices again (USB, and USRPs on the network)").clicked() {
            self.scan(v);
        }

        if self.cfg.driver == "uhd" {
            label(ui, "Args", width(ui, 22.0));
            let about = "UHD device arguments (Enter applies), e.g.\n  \
                         serial=31A2B3C               a USB B2xx\n  \
                         addr=192.168.10.2            a network USRP (N3xx, X3xx, X4xx)\n  \
                         addr=192.168.40.2,master_clock_rate=184.32e6\n\
                         Empty: the first USRP UHD finds.";
            if ui.add_enabled_ui(!rec, |ui| text_field(ui, &mut self.args, 22.0, "", about)).inner {
                self.caps = UNKNOWN;
                restart = restarts;
            }
        }
        if self.cfg.driver == "zmq" {
            label(ui, "Format", width(ui, 16.0));
            let format = ui.add_enabled_ui(!rec, |ui| self.formats.choose(ui, "format", &self.cfg.format, false));
            if let Some(f) = format.inner {
                log_info!("app", "ZMQ format {}", f.id);
                self.args = first_address(&f, &self.defaults.address);
                (self.cfg.format, restart) = (f, restarts);
            }
            label(ui, "Address", width(ui, 16.0));
            let f = &self.cfg.format;
            let hint = if f.is_builtin() { String::new() } else { f.address.clone() };
            let about = address_tip(f);
            if ui.add_enabled_ui(!rec, |ui| text_field(ui, &mut self.args, 16.0, &hint, about)).inner {
                restart = restarts;
            }
        }
        restart
    }

    fn tuning(&mut self, ui: &mut Ui, v: &mut Viewer, zmq: bool, rec: bool) {
        label(ui, "Center freq", width(ui, 15.0));
        let running = self.running();
        let fc = if running { self.stats.fc } else { self.cfg.fc };
        let fixed = self.engine.recorder().container().filter(|c| rec && *c != wvt_io::container::FileContainer::SigMf);
        let r = ui.add_enabled_ui(!zmq && fixed.is_none(), |ui| si_field(ui, "live fc", fc, "Hz", 15.0, ""));
        let about = match fixed {
            _ if zmq => "The source sets the frequency".into(),
            Some(c) => {
                format!(
                    "A {} recording can't store a frequency change.\nStop recording, or record SigMF instead.",
                    c.label()
                )
            }
            None => "Accepts SI suffixes, e.g. 915M, 100.1M, 7.074M".into(),
        };
        tip(r.response, &about);
        let Some(fc) = r.inner else { return };
        self.cfg.fc = fc;
        if running {
            if let Err(e) = self.engine.set_center_freq(fc) {
                log_error!("app", "tune failed: {e}");
                v.status = format!("Tune failed: {e}");
            }
        }
    }

    fn rate(&mut self, ui: &mut Ui, v: &mut Viewer, zmq: bool, rec: bool) -> bool {
        label(ui, "Sample rate", width(ui, 13.0));
        let mut rate = if self.running() { self.stats.rate } else { self.cfg.rate };
        // A BB60 has only some rates.
        let all = device::supported_rates(&self.cfg.driver);
        let r = ui.add_enabled_ui(!rec && !zmq, |ui| {
            if all.is_empty() {
                return si_field(ui, "live fs", rate, "Sps", 13.0, "");
            }
            rate = all.iter().copied().find(|r| (r - rate).abs() < 1.0).unwrap_or(rate);
            let names = all.iter().map(|r| (*r, fmt_si(*r, "S/s", 6)));
            choose(ui, "live fs", &mut rate, 13.0, names).then_some(rate)
        });
        let recorded = "A recording has a single sample rate. Stop recording to change it.".into();
        tip(r.response, &if rec && !zmq { recorded } else { rate_tip(&self.cfg.driver, &self.caps) });
        let Some(rate) = r.inner else { return false };
        match device::check_sample_rate(&self.cfg.driver, rate) {
            Err(e) => {
                log_warn!("app", "{e}");
                v.status = e;
                return false;
            }
            Ok(Some(warning)) => {
                log_warn!("app", "{warning}");
                v.status = warning;
            }
            Ok(None) => {}
        }
        self.cfg.rate = rate;
        true
    }

    fn gain(&mut self, ui: &mut Ui, v: &mut Viewer, zmq: bool) {
        let running = self.running();
        let range = self.range.clone().filter(|_| running).unwrap_or_else(|| default_gain(&self.cfg.driver));
        let bb = self.cfg.driver == "bb";
        label(ui, range.label, width(ui, 24.0));
        let mut gain = if zmq { range.min } else { self.cfg.gain };
        let slider = Slider::new(&mut gain, range.min..=range.max).suffix(format!(" {}", range.unit)).fixed_decimals(1);
        let r = ui.add_enabled(!(zmq || self.cfg.agc && range.agc), slider);
        // A BB60 starts its stream again for a level: that waits for the end of the drag.
        let mut apply = if bb { r.drag_stopped() || (r.changed() && !r.dragged()) } else { r.changed() };
        if r.changed() {
            let near = |s: &&f64| (*s - gain).abs();
            let step = range.steps.iter().min_by(|a, b| near(a).total_cmp(&near(b)));
            self.cfg.gain = step.copied().unwrap_or(gain);
        }
        if zmq {
            tip(r, "The gain of the source");
        } else if bb {
            tip(
                r,
                "The strongest input you expect, in dBm. The BB60 sets its attenuator and amplifier from it\n\
                 (unless Atten and Amp are set by hand in the options). Too low overloads the ADC;\n\
                 too high raises the noise floor.",
            );
        }
        if range.agc {
            apply |= ui.checkbox(&mut self.cfg.agc, "AGC").changed();
        }
        if !(apply && running) {
            return;
        }
        if let Err(e) = self.engine.set_gain(self.cfg.agc && range.agc, self.cfg.gain) {
            let what = if bb { "Reference level" } else { "Gain" };
            log_error!("app", "{} failed: {e}", what.to_lowercase());
            v.status = format!("{what} failed: {e}");
        }
    }

    /// The options of a radio, which start its stream again. True when one changed.
    fn device_options(&mut self, ui: &mut Ui, rec: bool) -> bool {
        let about = match self.cfg.driver.as_str() {
            "rtlsdr" => "Bias-T, direct sampling and frequency correction",
            "bb" => "Attenuator, amplifier, I/Q bandwidth and external reference",
            "skiq" => "RF port, bandwidth and external reference",
            "uhd" => "Antenna, channel, reference and analog bandwidth",
            _ => return false,
        };
        let (c, caps, mut changed) = (&mut self.cfg, &self.caps, false);
        options(ui, about, false, |ui| {
            if rec {
                ui.disable();
            }
            changed = match c.driver.as_str() {
                "rtlsdr" => rtlsdr_options(ui, c),
                "uhd" => uhd_options(ui, c, caps),
                "bb" => bb_options(ui, c),
                _ => skiq_options(ui, c, caps),
            };
        });
        changed
    }
}

fn rtlsdr_options(ui: &mut Ui, c: &mut StreamConfig) -> bool {
    let about = "Sends 4.5 V up the antenna cable to power an LNA or active antenna.\n\
                 Only enable it if your antenna side expects DC.";
    let mut changed = row(ui, "Bias-T", about, |ui| ui.add(Checkbox::without_text(&mut c.bias_tee)).changed());
    let about = "Direct sampling for HF below 24 MHz. The RTL-SDR v3 uses the Q branch.";
    changed |= row(ui, "Direct", about, |ui| {
        let all = [(0, "Off"), (1, "I"), (2, "Q")].map(|(k, name)| (k, name.into()));
        choose(ui, "direct", &mut c.direct_sampling, 12.0, all)
    });
    let about = "Frequency correction of the crystal (the RTL-SDR v3 TCXO is usually within 1-2 ppm)";
    changed | row(ui, "PPM", about, |ui| settled(ui, &mut c.ppm, -200..=200))
}
/// A whole number whose drag counts at its end: each change starts the stream again.
fn settled(ui: &mut Ui, v: &mut i32, range: std::ops::RangeInclusive<i32>) -> bool {
    let id = ui.make_persistent_id("settled");
    let mut now = ui.data(|d| d.get_temp(id)).unwrap_or(*v);
    number(ui, &mut now, range, 0.1);
    if ui.input(|i| i.pointer.primary_down()) {
        ui.data_mut(|d| d.insert_temp(id, now));
        return false;
    }
    ui.data_mut(|d| d.remove::<i32>(id));
    std::mem::replace(v, now) != now
}

/// A list of names; "Default" is the empty one.
fn names(ui: &mut Ui, name: &str, now: &mut BString, all: &[String], none: &str) -> bool {
    let before = now.clone();
    let shown = if now.is_empty() { "Default".into() } else { now.to_string() };
    combo(ui, name, &shown, 18.0, |ui| {
        ui.selectable_value(now, BString::default(), "Default");
        for a in all {
            ui.selectable_value(now, a.as_str().into(), a);
        }
        if all.is_empty() {
            ui.label(weak(none));
        }
    });
    *now != before
}
fn bandwidth(ui: &mut Ui, c: &mut StreamConfig, about: &str) -> bool {
    let new = row(ui, "Bandwidth", about, |ui| si_field(ui, "bandwidth", c.bandwidth, "Hz", 18.0, ""));
    c.bandwidth = new.unwrap_or(c.bandwidth);
    new.is_some()
}

fn uhd_options(ui: &mut Ui, c: &mut StreamConfig, caps: &Caps) -> bool {
    // The device says what it has once it was open.
    let known = |all: &[String], else_: &[&str]| match all {
        [] => else_.iter().map(|s| s.to_string()).collect(),
        all => all.to_vec(),
    };
    let about = "The receive port of the channel. Default: the device's default (RX2 on the B2xx).";
    let antennas: Vec<String> = known(&caps.antennas, &["RX2", "TX/RX"]);
    let mut changed = row(ui, "Antenna", about, |ui| names(ui, "antenna", &mut c.antenna, &antennas, ""));
    let about = "Receive channel: the X310, N310 and X410 have several (one daughterboard or RF port\n\
                 each). wvt streams one channel at a time.";
    changed |= row(ui, "Channel", about, |ui| {
        let last = if caps.channels > 0 { caps.channels - 1 } else { 15 };
        let changed = settled(ui, &mut c.channel, 0..=last);
        if caps.channels > 0 {
            ui.label(weak(format!("of {}", caps.channels)));
        }
        changed
    });
    let about = "Clock and time reference: internal, external (10 MHz and PPS inputs) or gpsdo.\n\
                 Default: the device's default (internal).";
    let refs: Vec<String> = known(&caps.refs, &["internal", "external", "gpsdo"]);
    changed |= row(ui, "Reference", about, |ui| names(ui, "reference", &mut c.reference, &refs, ""));
    let (lo, hi) = caps.bandwidth;
    let range = if hi > 0.0 { format!(", {} - {}", fmt_si(lo, "Hz", 4), fmt_si(hi, "Hz", 4)) } else { String::new() };
    let about = format!(
        "Analog filter bandwidth{range}. 0 = automatic (follows the sample rate). Not every daughterboard has one."
    );
    changed | bandwidth(ui, c, &about)
}
fn bb_options(ui: &mut Ui, c: &mut StreamConfig) -> bool {
    let list = |all: [&str; 5]| (-1..).zip(all.map(String::from)).collect::<Vec<(i32, String)>>();
    let about = "Input attenuator. Auto: chosen from the reference level.\n\
                 Set Atten and Amp both by hand to override the reference level.";
    let mut changed = row(ui, "Atten", about, |ui| {
        choose(ui, "atten", &mut c.bb_atten, 12.0, list(["Auto", "0 dB", "10 dB", "20 dB", "30 dB"]))
    });
    let about = "Amplifier setting (0 = lowest gain; BB60D: 0, 5, 15, 20 dB). Auto: chosen from the\n\
                 reference level.";
    changed |= row(ui, "Amp", about, |ui| choose(ui, "amp", &mut c.bb_amp, 12.0, list(["Auto", "0", "1", "2", "3"])));
    let widest = device::bb_max_bandwidth(((40e6 / c.rate).round() as i32).max(1));
    let about = format!(
        "I/Q filter bandwidth. 0 = the widest for the rate ({} at {}).",
        fmt_si(widest, "Hz", 4),
        fmt_si(c.rate, "S/s", 4)
    );
    changed |= bandwidth(ui, c, &about);
    changed | external_reference(ui, c, "Lock to a 10 MHz reference on port 1.")
}
fn skiq_options(ui: &mut Ui, c: &mut StreamConfig, caps: &Caps) -> bool {
    let about = "The receive port and the receive handle that it belongs to, for example\n\
                 J3 (RX A2). TRX ports also transmit; wvt sets them to receive.\n\
                 Default: handle A1 on the card's default port.";
    let none = "Start the card to list its ports";
    let mut changed = row(ui, "RF port", about, |ui| names(ui, "port", &mut c.antenna, &caps.antennas, none));
    changed |= bandwidth(ui, c, "RF bandwidth. 0 = 80 % of the sample rate.");
    let about = "Use the external reference clock input. The M.2 and mPCIe can't switch at run\n\
                 time: set their reference with the SDK's ref_clock app.";
    changed | external_reference(ui, c, about)
}
fn external_reference(ui: &mut Ui, c: &mut StreamConfig, about: &str) -> bool {
    row(ui, "Ext ref", about, |ui| ui.add(Checkbox::without_text(&mut c.ext_ref)).changed())
}
