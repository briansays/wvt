//! The live window: the stream of a device as a spectrum over a waterfall.
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bstr::{BString, ByteSlice};
use egui::{pos2, vec2, Color32, ColorImage, Rect, TextureHandle, TextureOptions, Tooltip, Ui};
use wvt_common::num::{fmt_g, fmt_si};
use wvt_common::{log_debug, log_error, log_info, log_warn};
use wvt_dsp::density::{fast_db, DensityImage};
use wvt_dsp::filter::WindowType;
use wvt_io::recorder::RecordConfig;
use wvt_io::snapshot::SnapPlot;
use wvt_live::device::{self, Caps, DeviceInfo, GainRange, StreamConfig};
use wvt_live::live::{LiveEngine, LiveParams, Stats};
use wvt_net::format::{self, StreamFormat};

use super::fields::{choose, label, number, options, row, si_field, width};
use super::spectrum::{color_bar, color_bar_width, db_fields, key, split, AVG, PEAK};
use super::stream::Outputs;
use super::{App, HOVER};
use crate::axis::{Format, View};
use crate::colormap;
use crate::history::History;
use crate::plot::{em, plot, Axis, Options, Plot};
use crate::viewer::{Tuning, Viewer};

/// What the configuration file says about the devices.
pub trait DeviceBook: std::fmt::Debug + Send + Sync {
    /// The devices that are there. It can take a while.
    fn scan(&self) -> Vec<DeviceInfo>;
    /// The one to start with. `first`: it is the first scan.
    fn choice(&self, all: &[DeviceInfo], first: bool) -> Option<usize>;
    /// Sets the values of the device's profile. False when there is none.
    fn apply(&self, d: &DeviceInfo, c: &mut StreamConfig) -> bool;
}
/// Without a configuration.
#[derive(Debug)]
struct NoBook;
impl DeviceBook for NoBook {
    fn scan(&self) -> Vec<DeviceInfo> {
        device::enumerate(None)
    }
    fn choice(&self, _: &[DeviceInfo], _: bool) -> Option<usize> {
        None
    }
    fn apply(&self, _: &DeviceInfo, _: &mut StreamConfig) -> bool {
        false
    }
}

/// The values of the configuration file.
#[derive(Debug, Clone)]
pub struct LiveDefaults {
    pub book: Arc<dyn DeviceBook>,
    pub params: LiveParams,
    /// The rows of the waterfall.
    pub history: usize,
    /// The folder with the message formats of ZMQ streams; empty = none.
    pub format_folder: BString,
    /// The message format of the device ZMQ stream, and its address for the built-in one.
    pub format: String,
    pub address: String,
    pub record: RecordConfig,
    /// Of the publisher.
    pub publish_format: String,
    pub publish_ttl: u8,
}
impl Default for LiveDefaults {
    fn default() -> Self {
        LiveDefaults {
            book: Arc::new(NoBook),
            params: LiveParams::default(),
            history: 600,
            format_folder: BString::default(),
            format: String::new(),
            address: String::new(),
            record: RecordConfig::default(),
            publish_format: String::new(),
            publish_ttl: 1,
        }
    }
}

/// The message formats, read again each time that a list of them opens.
pub(super) struct Formats {
    pub folder: BString,
    pub list: Vec<format::Entry>,
}

pub struct Live {
    /// The source is a device, not a file. The values of the viewer that both have are those of
    /// the stream then, and `file` has those of the file.
    pub on: bool,
    file: Tuning,
    pub(super) defaults: LiveDefaults,
    pub engine: LiveEngine,
    /// Of the stream, also after it ended.
    pub stats: Stats,
    pub(super) caps: Caps,
    pub(super) range: Option<GainRange>,
    pub cfg: StreamConfig,
    /// The fields Args and Address; they apply on Enter and at the start.
    pub(super) args: String,
    /// The user or the command line chose the device: a scan does not change it.
    picked: bool,
    /// `cfg` is a chosen device, not the one built in.
    selected: bool,
    pub devices: Vec<DeviceInfo>,
    scanned: bool,
    scan: Option<Receiver<Vec<DeviceInfo>>>,
    pub(super) formats: Formats,
    pub error: String,
    pub(super) out: Outputs,

    pub params: LiveParams,
    pub history_rows: usize,
    spec_avg: usize,
    pub history: Option<History>,
    /// Since the start of the stream.
    pub rows_received: usize,
    ranged: Option<Instant>,
    /// Seconds ago, of the waterfall.
    ago: View,
    fit_ago: bool,
    fit_level: bool,
    /// Under the pointer, of the frame before and of this one.
    pub(super) hover_ago: (Option<f64>, Option<f64>),
    pub density: Option<DensityImage>,
    /// The colors are logarithmic.
    density_log: bool,
    /// The picture, and the colormap and the scale that it has.
    density_picture: Option<(TextureHandle, usize, bool)>,
}

impl Live {
    pub fn new(d: &LiveDefaults, v: &Viewer) -> Live {
        let mut cfg = StreamConfig::default();
        match format::resolve(&d.format_folder, &d.format) {
            Ok(f) => cfg.format = f,
            Err(e) => log_warn!("config", "zmq.format: {e}; using the built-in format"),
        }
        let wake = v.wake.clone();
        let file = Tuning { fs: cfg.rate, fc: cfg.fc, auto_db: true, ..v.tuning() };
        Live {
            on: false,
            file,
            defaults: d.clone(),
            engine: LiveEngine::new(d.params, move || wake()),
            stats: Stats::default(),
            caps: UNKNOWN,
            range: None,
            cfg,
            args: String::new(),
            picked: false,
            selected: false,
            devices: Vec::new(),
            scanned: false,
            scan: None,
            formats: Formats { list: Vec::new(), folder: d.format_folder.clone() },
            error: String::new(),
            out: Outputs::new(d),
            params: d.params,
            history_rows: d.history,
            spec_avg: 8,
            history: None,
            rows_received: 0,
            ranged: None,
            ago: View::new(0.0, d.history as f64 / d.params.rows_per_sec),
            fit_ago: true,
            fit_level: true,
            hover_ago: (None, None),
            density: None,
            density_log: true,
            density_picture: None,
        }
    }

    // --- the source and the device ------------------------------------------
    pub fn enter(&mut self, v: &mut Viewer) {
        if self.on {
            return;
        }
        self.on = true;
        v.swap_tuning(&mut self.file);
        v.freq = v.band();
        if !self.scanned {
            self.scan(v);
        }
        v.status = "Pick a device, set the frequency and sample rate, then press Start".into();
    }
    pub fn leave(&mut self, v: &mut Viewer) {
        if !self.on {
            return;
        }
        self.engine.stop();
        self.on = false;
        v.swap_tuning(&mut self.file);
        v.status = match v.file {
            Some(_) => format!("Back to {}", v.path()),
            None => "No file loaded - type a path in the File box and press Enter".into(),
        };
    }
    pub fn running(&self) -> bool {
        self.engine.running()
    }
    pub fn title(&self) -> String {
        let name = if self.running() { self.stats.description.to_str_lossy() } else { "live".into() };
        format!("wvt - {name}")
    }

    pub fn scanning(&self) -> bool {
        self.scan.is_some()
    }
    pub(super) fn first_scan(&self) -> bool {
        self.scanning() && !self.scanned
    }
    /// In the background: UHD searches the network too.
    pub(super) fn scan(&mut self, v: &Viewer) {
        if self.scanning() {
            return;
        }
        log_debug!("app", "scanning for devices");
        let (book, wake, (to, from)) = (self.defaults.book.clone(), v.wake.clone(), channel());
        std::thread::spawn(move || {
            let _ = to.send(book.scan());
            wake();
        });
        self.scan = Some(from);
    }
    fn poll_scan(&mut self) {
        let Some(from) = &self.scan else { return };
        let found = match from.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(all) => all,
            Err(TryRecvError::Disconnected) => Vec::new(),
        };
        self.scan = None;
        let first = !std::mem::replace(&mut self.scanned, true);
        self.devices = found;
        log_info!("app", "found {} device entries", self.devices.len());
        let listed = self.devices.iter().any(|d| self.is_selected(d));
        // The first scan takes the first radio, a later one too when the device is gone. Not
        // while a device streams: an open BB60 is not in the list.
        if self.picked || self.running() || !first && listed {
            return;
        }
        let at = self.defaults.book.choice(&self.devices, first).unwrap_or(0);
        if let Some(d) = self.devices.get(at).cloned() {
            self.select(&d);
            self.picked = false;
        }
    }
    pub(super) fn is_selected(&self, d: &DeviceInfo) -> bool {
        (&d.driver, &d.args) == (&self.cfg.driver, &self.cfg.args)
    }
    pub fn select(&mut self, d: &DeviceInfo) {
        let c = &mut self.cfg;
        let other_driver = d.driver != c.driver;
        let other = !self.selected || other_driver || d.args != c.args;
        (self.selected, self.picked) = (true, true);
        if other_driver || d.args != c.args {
            self.caps = UNKNOWN;
        }
        // The gain of a BB60 is a level in dBm.
        let other_meaning = other_driver && (d.driver == "bb" || c.driver == "bb");
        (c.driver, c.args) = (d.driver.clone(), d.args.clone());
        // The list has the address for the built-in format; a format file has its own.
        if d.driver == "zmq" && !c.format.is_builtin() {
            c.args.clear();
        }
        self.args.clone_from(&c.args);
        let limits = default_gain(&d.driver);
        if other_driver {
            c.rate = device::snap_sample_rate(&d.driver, c.rate);
            if device::check_sample_rate(&d.driver, c.rate).is_err() {
                c.rate = if ["uhd", "bb", "skiq"].contains(&d.driver.as_str()) { 10e6 } else { 2.4e6 };
            }
            if other_meaning {
                c.gain = if d.driver == "bb" { -20.0 } else { 30.0 };
            }
            c.gain = c.gain.clamp(limits.min, limits.max);
            c.channel = 0;
            (c.antenna, c.reference) = Default::default();
        }
        if !other || !self.defaults.book.apply(d, c) {
            return;
        }
        let rate = device::snap_sample_rate(&d.driver, c.rate);
        if (rate - c.rate).abs() > 1.0 {
            log_info!("config", "rate {}: using {}", fmt_si(c.rate, "S/s", 6), fmt_si(rate, "S/s", 6));
        }
        c.rate = rate;
        if let Err(e) = device::check_sample_rate(&d.driver, rate) {
            log_warn!("config", "{e}");
        }
        c.gain = c.gain.clamp(limits.min, limits.max);
    }

    /// Opens the device, or opens it again with other settings.
    pub fn start(&mut self, v: &mut Viewer) -> bool {
        self.cfg.args.clone_from(&self.args);
        if let Err(e) = self.engine.start(&self.cfg) {
            log_error!("app", "device error: {e}");
            v.status = format!("Device error: {e}");
            self.error = e;
            return false;
        }
        self.error.clear();
        self.rows_received = 0;
        self.stats = self.engine.stats().unwrap_or_default();
        self.caps = self.engine.caps().unwrap_or(UNKNOWN);
        self.range = self.engine.gain_range();
        v.status = format!("Streaming from {}", self.stats.description);
        true
    }
    /// The device of the command line.
    pub fn start_with(&mut self, cfg: &StreamConfig, v: &mut Viewer) -> bool {
        self.args.clone_from(&cfg.args);
        self.cfg = cfg.clone();
        (self.picked, self.selected) = (true, true);
        self.enter(v);
        self.start(v)
    }

    // --- the rows -----------------------------------------------------------
    /// Seconds between two rows.
    pub(super) fn row_time(&self) -> f64 {
        if self.stats.row_period > 0.0 {
            self.stats.row_period
        } else {
            1.0 / self.params.rows_per_sec
        }
    }
    /// Before the plots of a frame.
    pub fn poll(&mut self, v: &mut Viewer) {
        self.poll_scan();
        let Some(stats) = self.engine.stats() else {
            if !self.running() && self.on && self.history.is_none() {
                // Nothing streamed yet: the plots show the band to come.
                (v.fs, v.fc) = (self.cfg.rate, self.cfg.fc);
                v.freq = v.band();
            }
            return;
        };
        self.stats = stats;
        if let Some(e) = &self.stats.error {
            log_error!("app", "device stopped: {e}");
            v.status = format!("Device stopped: {e}");
            self.error.clone_from(e);
            self.engine.stop();
            return;
        }
        if (v.fs, v.fc) != (self.stats.rate, self.stats.fc) || self.rows_received == 0 {
            (v.fs, v.fc) = (self.stats.rate, self.stats.fc);
            v.freq = v.band();
            v.freq_markers = [v.fc - v.fs / 8.0, v.fc + v.fs / 8.0];
        }
        self.engine.set_params(self.params);

        let r = self.engine.take_rows();
        if let Some(d) = self.engine.take_density() {
            self.density = Some(d);
            self.density_picture = self.density_picture.take().map(|(t, ..)| (t, usize::MAX, false));
        }
        let new = !r.spans.is_empty();
        let same = |h: &History| {
            h.gen == r.gen && h.rows == self.history_rows && (!new || h.cols == r.cols) && self.rows_received > 0
        };
        if !self.history.as_ref().is_some_and(same) {
            self.history = new.then(|| History::new(r.gen, r.cols, self.history_rows));
            self.density = self.density.take().filter(|d| d.gen == r.gen);
            (self.fit_ago, self.fit_level) = (true, true);
        }
        if let Some(h) = self.history.as_mut().filter(|_| new) {
            self.rows_received += r.spans.len();
            h.push(&r, self.spec_avg);
        }
        self.poll_signals(&r, v);
        self.auto_range(v);
        if self.fit_level && self.history.is_some() {
            v.level = View::new(f64::from(v.db.0) - 5.0, f64::from(v.db.1) + 10.0);
            self.fit_level = false;
        }
    }
    /// Twice a second.
    fn auto_range(&mut self, v: &mut Viewer) {
        if !v.auto_db || self.ranged.is_some_and(|t| t.elapsed() < Duration::from_millis(500)) {
            return;
        }
        let Some((lo, hi)) = self.history.as_ref().and_then(History::range) else { return };
        self.ranged = Some(Instant::now());
        // Small changes would make the waterfall flicker.
        if (lo - v.db.0).abs() >= 2.0 || (hi - v.db.1).abs() >= 2.0 {
            v.db = (lo, hi);
        }
    }

    // --- on the plots -------------------------------------------------------
    fn draw_density(&mut self, p: &mut Plot, v: &Viewer) {
        let Some(d) = self.density.as_ref().filter(|d| self.params.density && d.levels > 0 && d.peak > 0.0) else {
            return;
        };
        let look = (v.colormap, self.density_log);
        if self.density_picture.as_ref().is_none_or(|(_, map, log)| (*map, *log) != look) {
            let image = density_picture(d, look.0, look.1);
            let old = self.density_picture.take().map(|(t, ..)| t);
            let texture = match old {
                Some(mut t) => {
                    t.set(image, DENSITY_LOOK);
                    t
                }
                None => p.ui.ctx().load_texture("density", image, DENSITY_LOOK),
            };
            self.density_picture = Some((texture, look.0, look.1));
        }
        let Some((texture, ..)) = &self.density_picture else { return };
        let levels = View::new(d.db0, d.db0 + d.levels as f64 * d.step);
        if let Some((rect, uv)) = p.visible(View::new(d.f0, d.f1), levels) {
            // The first row of the picture is the highest level.
            let uv = Rect { min: pos2(uv.min.x, 1.0 - uv.min.y), max: pos2(uv.max.x, 1.0 - uv.max.y) };
            p.painter().image(texture.id(), rect, uv, Color32::WHITE);
        }
        let Some((f, db)) = p.pointer else { return };
        if let Some(part) = d.at(f, db).filter(|v| *v > 0.0) {
            let text =
                format!("{}, {db:.1} dBFS\n{} % of the FFTs", fmt_si(f, "Hz", 8), fmt_g(100.0 * f64::from(part), 3));
            pointer_note(p, "density", &text);
        }
    }
}
const DENSITY_LOOK: TextureOptions = TextureOptions {
    magnification: egui::TextureFilter::Nearest,
    minification: egui::TextureFilter::Linear,
    ..TextureOptions::NEAREST
};
/// The colors go up to the largest fraction; logarithmic: over 4 decades. Nothing is transparent.
fn density_picture(d: &DensityImage, map: usize, log: bool) -> ColorImage {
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
/// A text at the pointer.
pub(super) fn pointer_note(p: &Plot, name: &str, text: &str) {
    let (ctx, layer, id) = (p.ui.ctx().clone(), p.ui.layer_id(), p.ui.scope_id().with(name));
    Tooltip::always_open(ctx, layer, id, egui::PopupAnchor::Pointer).show(|ui| ui.label(text));
}

/// Of a device that was not open yet.
pub(super) const UNKNOWN: Caps = Caps {
    product: String::new(),
    usb: false,
    channels: 0,
    antennas: Vec::new(),
    refs: Vec::new(),
    freq: (0.0, 0.0),
    rate: (0.0, 0.0),
    bandwidth: (0.0, 0.0),
};
/// The gains to show before a device is open.
pub(super) fn default_gain(driver: &str) -> GainRange {
    let gain = |min, max, step| GainRange { min, max, step, ..Default::default() };
    match driver {
        "rtlsdr" => gain(0.0, 49.6, 0.1),
        "uhd" | "skiq" => gain(0.0, 76.0, 1.0),
        "bb" => GainRange { agc: false, label: "Ref level", unit: "dBm", ..gain(-130.0, 20.0, 1.0) },
        _ => gain(0.0, 60.0, 1.0),
    }
}
/// The address that a new format starts with: a file has its own.
pub(super) fn first_address(f: &StreamFormat, builtin: &str) -> String {
    if f.is_builtin() {
        builtin.into()
    } else {
        String::new()
    }
}

impl App {
    pub(super) fn live_side(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| self.live_row(ui));
        let size = ui.available_size();
        let plots = size.x - color_bar_width(ui) - 6.0;
        let top = (size.y * self.viewer.spec_frac).max(em(ui) * 7.0);
        ui.horizontal(|ui| {
            self.live_spectrum(ui, vec2(plots, top));
            key(ui, "Live\nspectrum", self.viewer.show_peak);
        });
        split(ui, size, &mut self.viewer.spec_frac);
        let height = ui.available_height().max(80.0);
        ui.horizontal(|ui| {
            self.live_waterfall(ui, vec2(plots, height));
            let bar = color_bar(ui, height, &self.viewer);
            self.snapshots.extend(SnapPlot::Waterfall, bar);
        });
    }

    fn live_row(&mut self, ui: &mut Ui) {
        let (l, v) = (&mut self.live, &mut self.viewer);
        let p = &mut l.params;
        ui.label("FFT");
        let tip = format!("FFT size: frequency resolution = Fs / N = {}", fmt_si(v.fs / p.nfft as f64, "Hz", 4));
        ui.scope(|ui| choose(ui, "live nfft", &mut p.nfft, 7.0, (8..=16).map(|k| (1 << k, (1 << k).to_string()))))
            .response
            .on_hover_text(tip);
        label(ui, "Window", width(ui, 14.0));
        choose(ui, "live window", &mut p.window, 14.0, WindowType::ALL.map(|w| (w, w.name().into())));
        db_fields(ui, v, "Auto-range the color scale to the waterfall history");
        let tip = "Averaging, scroll speed, history, image size, colormap, peak hold and density";
        options(ui, tip, false, |ui| {
            let tip = "FFTs averaged into each waterfall row.\n\
                       auto: all samples since the previous row (up to 20 MS/s), so nothing is missed\n\
                       at RTL-SDR rates. Lower values show short bursts more sharply.";
            row(ui, "Avg", tip, |ui| {
                let mut avg = p.avg.unwrap_or(0);
                let name = |v: f64, _: std::ops::RangeInclusive<usize>| match v as usize {
                    0 => "auto".into(),
                    n => n.to_string(),
                };
                if ui.add(egui::Slider::new(&mut avg, 0..=64).custom_formatter(name)).changed() {
                    p.avg = (avg > 0).then_some(avg);
                }
            });
            let tip = "Waterfall scroll speed (rows per second)";
            row(ui, "Rows/s", tip, |ui| number(ui, &mut p.rows_per_sec, 1.0..=100.0, 0.5));
            row(ui, "History", "Waterfall rows kept", |ui| number(ui, &mut l.history_rows, 64..=4096, 8.0));
            let tip = "Maximum waterfall columns; FFT bins beyond this are max-pooled";
            row(ui, "Cols", tip, |ui| number(ui, &mut p.max_cols, 64..=8192, 8.0));
            let tip = "Spectrum averaging time constant, in rows";
            row(ui, "Spec avg", tip, |ui| number(ui, &mut l.spec_avg, 1..=200, 0.1));
            row(ui, "Colormap", "", |ui| {
                let names = colormap::ALL.iter().enumerate().map(|(k, m)| (k, m.name.to_string()));
                choose(ui, "live colormap", &mut v.colormap, 14.0, names)
            });
            row(ui, "Peak hold", "Show the peak-hold trace in the spectrum", |ui| {
                ui.checkbox(&mut v.show_peak, "");
                if ui.small_button("Reset").on_hover_text("Restart the peak hold").clicked() {
                    if let Some(h) = &mut l.history {
                        h.reset_peak();
                    }
                }
            });
            let tip = "Show how often each level occurs at each frequency (a persistence spectrum), behind the \
                       traces.\nIt counts single FFTs, so it shows short signals that the average hides.\n\
                       Up to 20 MS/s it sees each sample; at higher rates a part of them.";
            row(ui, "Density", tip, |ui| {
                ui.checkbox(&mut p.density, "");
                let reset = ui.add_enabled(p.density, egui::Button::new("Reset density").small());
                if reset.on_hover_text("Start the density again").clicked() {
                    l.engine.reset_density();
                }
            });
            let on = p.density;
            let tip = "Old spectra fade with this time constant. 0 = they stay until Reset.";
            row(ui, "Decay", tip, |ui| {
                let decay = ui.add_enabled_ui(on, |ui| si_field(ui, "decay", p.density_decay, "s", 9.0, "")).inner;
                p.density_decay = decay.map_or(p.density_decay, |s| s.clamp(0.0, 3600.0));
            });
            row(ui, "Step", "The height of one density cell (dB)", |ui| {
                ui.add_enabled_ui(on, |ui| number(ui, &mut p.density_step, 0.1..=10.0, 0.02))
            });
            let tip = "A logarithmic color scale shows rare signals. Off: in proportion to the time.";
            row(ui, "Log colors", tip, |ui| ui.add_enabled(on, egui::Checkbox::without_text(&mut l.density_log)));
        });
        l.signal_controls(ui, v);
    }

    fn live_freqs<'a>(v: &Viewer, freq: &'a mut View, format: Format) -> Axis<'a> {
        Axis {
            view: freq,
            limits: View::new(v.fc - v.fs, v.fc + v.fs),
            min_span: v.fs * 1e-9,
            fit: Some(v.band()),
            format,
            label: "",
        }
    }
    fn live_spectrum(&mut self, ui: &mut Ui, size: egui::Vec2) {
        let v = &self.viewer;
        let (mut freq, mut level) = (v.freq, v.level);
        let x = Self::live_freqs(v, &mut freq, self.freq_format());
        let h = self.live.history.as_ref();
        let peaks = h.filter(|_| v.show_peak).map_or(&[][..], |h| &h.peak_db);
        let y = Axis {
            view: &mut level,
            limits: View::new(-1000.0, 1000.0),
            min_span: 1e-3,
            fit: h.and_then(|h| View::fit(h.avg_db.iter().chain(peaks).copied())),
            format: Format::Plain,
            label: "dBFS",
        };
        plot(ui, "live spectrum", Options { size, ..Default::default() }, x, y, |p| {
            self.live.draw_density(p, &self.viewer);
            if let Some(h) = &self.live.history {
                if self.viewer.show_peak {
                    p.line(&h.freqs, &h.peak_db, PEAK);
                }
                p.line(&h.freqs, &h.avg_db, AVG);
            }
            self.on_freqs(p);
            self.snapshots.note_plot(SnapPlot::Spectrum, p, None);
        });
        (self.viewer.freq, self.viewer.level) = (freq, level);
    }

    /// The newest row is at the top; the y axis is in seconds ago.
    fn live_waterfall(&mut self, ui: &mut Ui, size: egui::Vec2) {
        let (mut freq, dt) = (self.viewer.freq, self.live.row_time());
        let rows = self.live.history.as_ref().map_or(self.live.history_rows, |h| h.rows);
        // The measured time varies a little, and the axis must not.
        let all = View::new(0.0, rows as f64 * dt.max(1.0 / self.live.params.rows_per_sec));
        if std::mem::take(&mut self.live.fit_ago) {
            self.live.ago = all;
        }
        let mut ago = self.live.ago;
        let x = Self::live_freqs(&self.viewer, &mut freq, self.freq_format());
        let y = Axis {
            view: &mut ago,
            limits: View::new(-0.02 * all.max, 1.02 * all.max),
            min_span: dt,
            fit: Some(all),
            format: Format::Value("s"),
            label: "ago",
        };
        plot(ui, "live waterfall", Options { size, inverted: true, ..Default::default() }, x, y, |p| {
            let v = &self.viewer;
            if let Some(h) = self.live.history.as_ref().filter(|h| h.filled > 0) {
                if let Some((rect, uv)) = p.visible(h.band, View::new(0.0, h.filled as f64 * dt)) {
                    let (top, bottom) = (h.place(uv.min.y), h.place(uv.max.y));
                    let uv = Rect { min: pos2(uv.min.x, top), max: pos2(uv.max.x, bottom) };
                    p.add(h.image.shape(rect, uv, v.db, &colormap::ALL[v.colormap]));
                }
            }
            self.on_freqs(p);
            self.live.draw_signals(p, dt);
            if let Some(a) = self.live.hover_ago.0 {
                p.hline(a, HOVER);
            }
            if let Some((_, a)) = p.pointer {
                self.live.hover_ago.1 = Some(a);
            }
            self.snapshots.note_plot(SnapPlot::Waterfall, p, None);
        });
        (self.viewer.freq, self.live.ago) = (freq, ago);
    }

    /// The left and the right side of the status bar.
    pub(super) fn live_status(&self, now: f64) -> (String, String) {
        let (l, v) = (&self.live, &self.viewer);
        let mut s = match self.hover.freq {
            None => self.snapshots.message(now).unwrap_or(&v.status).to_string(),
            Some(f) => format!("f={}  ", fmt_si(f - if v.rel_freq { v.fc } else { 0.0 }, "Hz", 8)),
        };
        if let (Some(f), Some(ago)) = (self.hover.freq, l.hover_ago.0) {
            s += &format!("{} ago  ", fmt_si(ago, "s", 3));
            if let Some(db) = l.history.as_ref().and_then(|h| h.at(ago / l.row_time(), f)) {
                s += &format!("{db:.1} dB");
            }
        }
        if v.show_freq_markers {
            s += &format!("   | dF={}", fmt_si((v.freq_markers[1] - v.freq_markers[0]).abs(), "Hz", 6));
        }
        if !l.running() {
            return (s, "not streaming".into());
        }
        let t = &l.stats;
        let mut right = format!(
            "{} | {} @ {} | FFT sees {:.0}%",
            t.description,
            fmt_si(t.rate, "S/s", 4),
            fmt_si(t.fc, "Hz", 9),
            t.analyzed.min(1.0) * 100.0
        );
        if t.gap_events > 0 {
            let what = if l.cfg.driver == "zmq" { "network loss" } else { "overflows" };
            right += &format!(" | {what} {}", t.gap_events);
            if t.dropped > 0 {
                right += &format!(" ({} lost)", fmt_si(t.dropped as f64, "S", 3));
            }
        }
        (s, right + &l.output_status())
    }
}
