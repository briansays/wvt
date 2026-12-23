//! The Analysis window: one tab for each kind of `wvt_dsp::analysis`, for recordings only. Every
//! tab has the same input: a region of the recording, through the channel filter of the viewer.
//! Only the open tab calculates; each tab keeps its last result, so that it shows again at once.
mod bits;
mod levels;
mod maps;
mod pulses;
mod session;
mod symbols;

#[cfg(test)]
pub(super) use bits::{file_of, Writing};
pub(super) use session::{object, t as text, From};

use std::sync::Arc;

use egui::{vec2, Color32, Context, ScrollArea, Ui, Window};
use wvt_common::log_debug;
use wvt_common::num::{fmt_g, fmt_si};
use wvt_dsp::analysis::{compute, recording_gaps, AnaKind, AnaRegion, AnaReq, AnaRes, HistQty, Output, RdRef};
use wvt_dsp::engine::ChannelReader;
use wvt_dsp::filter::WindowType;
use wvt_dsp::worker::Worker;

use super::fields::{choose, combo, label, si_field, si_optional, weak, width, LINE, WARN};
use super::pictures::Picture;
use super::windows::Snapshots;
use crate::axis::{Format, View};
use crate::plot::{em, plot, Axis, Options, Plot};
use crate::viewer::{Viewer, Wake};

const A: Color32 = Color32::from_rgb(153, 217, 255);
const B: Color32 = Color32::from_rgb(230, 102, 77);
const C: Color32 = Color32::from_rgb(128, 230, 128);
const CURSOR: Color32 = Color32::from_rgba_premultiplied(178, 62, 62, 178);
pub(super) const HZ: Format = Format::Si { unit: "Hz", offset: 0.0 };
pub(super) const SECONDS: Format = Format::Si { unit: "s", offset: 0.0 };
const KINDS: usize = AnaKind::ALL.len();

/// Which samples.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Region {
    View,
    Markers,
    Bookmark,
    Segment,
}
impl Region {
    /// With the names in a session and in the list.
    const ALL: [(Region, &'static str, &'static str); 4] = [
        (Region::View, "view", "View"),
        (Region::Markers, "markers", "Time markers"),
        (Region::Bookmark, "bookmark", "Bookmark"),
        (Region::Segment, "segment", "Whole segment"),
    ];
}

/// How the bits of a demodulation are written, with the names in a session.
const BIT_VIEWS: [&str; 3] = ["text", "hex", "raster"];

/// The settings that only change what is shown, or where the request gets a value from.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Look {
    pub(super) max_hold: bool,
    min_hold: bool,
    pub(super) quantity: HistQty,
    pub(super) log_counts: bool,
    /// The constellation has one point for each symbol of the Symbols tab.
    symbols_only: bool,
    point_density: bool,
    /// The template is a bookmark, not between the time markers.
    template_bookmark: bool,
    template: usize,
    /// Look for the template in the view, not in the whole segment.
    search_view: bool,
    pub(super) cyclo_range: f64,
    /// Meters and m/s, not seconds and Hz.
    meters: bool,
    pub(super) viewer_cursors: bool,
    bits: usize,
    invert: bool,
    lsb_first: bool,
    pub(super) row_bits: i64,
    row_offset: i64,
    pattern: String,
    rows_at_pattern: bool,
    pub(super) error_plot: i64,
    pub(super) bits_file: String,
}
impl Default for Look {
    fn default() -> Look {
        Look {
            max_hold: true,
            min_hold: false,
            quantity: HistQty::I,
            log_counts: false,
            symbols_only: false,
            point_density: true,
            template_bookmark: false,
            template: 0,
            search_view: false,
            cyclo_range: 40.0,
            meters: false,
            viewer_cursors: false,
            bits: 0,
            invert: false,
            lsb_first: false,
            row_bits: 64,
            row_offset: 0,
            pattern: String::new(),
            rows_at_pattern: false,
            error_plot: 0,
            bits_file: "~/wvt-recordings/bits.txt".into(),
        }
    }
}

/// What a tab keeps.
struct Tab {
    result: Option<Arc<AnaRes>>,
    /// The axes of its plot. A new result sets them once; then they pan and zoom freely.
    x: View,
    y: View,
    fit: bool,
}
impl Tab {
    fn fit_to(&mut self, x: View, y: View) {
        if std::mem::take(&mut self.fit) {
            (self.x, self.y) = (x, y);
        }
    }
}

/// A list of signals or symbols stays after a click on one of them, although the click moves the
/// view or the channel and so the region. A change of the settings of the tab ends that.
#[derive(Default)]
struct Hold {
    signals: bool,
    symbols: bool,
}

pub struct Analysis {
    pub open: bool,
    pub(super) tab: AnaKind,
    pub(super) region: Region,
    bookmark: usize,
    /// Through the channel filter of the viewer, when that is on.
    use_channel: bool,
    pub(super) max_samples: f64,
    /// The settings of all tabs. The kind and the region are set for each request.
    pub(super) req: AnaReq,
    pub(super) look: Look,
    worker: Worker<AnaReq, AnaRes>,
    tabs: [Tab; KINDS],
    density: Picture,
    points: Picture,
    eye: Picture,
    /// The part of the trace on the Symbols tab: it stays when the timing moves.
    pub(super) trace: Option<View>,
    /// The pulse that was clicked.
    pub(super) pulse: Option<usize>,
    /// The map of the open tab: that of another one is made again.
    map: Picture,
    map_of: AnaKind,
    /// What was clicked on the Range-Doppler, the Detection and the Demodulation tab.
    pub(super) echo: Option<usize>,
    pub(super) signal: Option<usize>,
    pub(super) symbol: Option<usize>,
    hold: Hold,
    /// The result shown is not for the region of now: see [`Hold`].
    pub(super) stale: bool,
    /// The question before the signals go into the metadata.
    annotate: bool,
    pub(super) raster: bits::Raster,
    /// The symbols in view on the plot of the decisions.
    decided: Option<View>,
    /// What came of Save bits.
    pub(super) saved: Option<Result<String, String>>,
    /// `Viewer::opened` of the results.
    recording: u32,
}

impl Analysis {
    pub fn new(wake: Wake) -> Analysis {
        let empty = |_| Tab { result: None, x: View::new(0.0, 1.0), y: View::new(0.0, 1.0), fit: false };
        Analysis {
            open: false,
            tab: AnaKind::Measure,
            region: Region::View,
            bookmark: 0,
            use_channel: true,
            max_samples: 16e6,
            req: AnaReq::default(),
            look: Look::default(),
            worker: Worker::new("analysis", |r: &AnaReq, c, p| compute(r, c, Some(p)), move || wake()),
            tabs: std::array::from_fn(empty),
            density: Picture::default(),
            points: Picture::default(),
            eye: Picture::default(),
            trace: None,
            pulse: None,
            map: Picture::default(),
            map_of: AnaKind::Cyclo,
            echo: None,
            signal: None,
            symbol: None,
            hold: Hold::default(),
            stale: false,
            annotate: false,
            raster: bits::Raster::default(),
            decided: None,
            saved: None,
            recording: 0,
        }
    }
    /// The settings before a bad one of the window stay; those of a tab only if all are good.
    pub fn open_on(&mut self, tab: AnaKind, options: &str, rate: f64) -> Result<(), String> {
        (self.open, self.tab) = (true, tab);
        let mut rest = Vec::new();
        for option in options.split(',') {
            match option.split_once('=') {
                Some(("cursors", v)) => self.look.viewer_cursors = v != "0",
                Some(("bits", v)) => {
                    let bad = || format!("bits wants text, hex or raster (got '{v}')");
                    self.look.bits = BIT_VIEWS.iter().position(|b| *b == v).ok_or_else(bad)?;
                }
                _ => rest.push(option),
            }
        }
        let mut r = self.req.clone();
        r.reg.src.fs = rate;
        r.set_options(&rest.join(","))?;
        self.max_samples = r.reg.max_samples as f64;
        self.req = r;
        Ok(())
    }
    /// Of the open tab, and the axes of its plot.
    #[cfg(test)]
    pub(super) fn shown(&self) -> (Option<&AnaRes>, View, View) {
        let t = &self.tabs[self.tab as usize];
        (t.result.as_deref(), t.x, t.y)
    }
    pub fn busy(&self) -> bool {
        self.worker.busy()
    }

    // --- the results --------------------------------------------------------
    pub fn poll(&mut self, v: &Viewer) {
        if self.recording != v.opened {
            self.recording = v.opened;
            self.tabs.iter_mut().for_each(|t| t.result = None);
            (self.trace, self.decided, self.pulse, self.echo) = (None, None, None, None);
            (self.signal, self.symbol, self.hold) = (None, None, Hold::default());
            self.raster.clear();
            self.worker.invalidate();
        }
        while let Some(r) = self.worker.take() {
            // For a file or a format that is not open any more.
            if r.req.reg.src != v.source() {
                continue;
            }
            let (kind, samples, ms) = (r.req.kind, r.used, r.seconds * 1e3);
            match &r.out {
                Err(e) => log_debug!("analysis", "{}: {e}", kind.name()),
                Ok(_) => log_debug!("analysis", "{}: {samples} samples in {ms:.0} ms", kind.name()),
            }
            match kind {
                AnaKind::Spectrum => self.density.stale(),
                AnaKind::Constellation => self.points.stale(),
                AnaKind::Symbols => self.eye.stale(),
                AnaKind::Demod => {
                    self.symbol = None;
                    self.raster.clear();
                }
                AnaKind::RangeDoppler => self.echo = None,
                AnaKind::Detect => self.signal = None,
                _ => {}
            }
            if kind == self.map_of {
                self.map.stale();
            }
            let t = &mut self.tabs[kind as usize];
            (t.result, t.fit) = (Some(Arc::new(r)), true);
        }
    }
    /// The rate and the time of a symbol center that the Symbols tab found.
    fn symbol_clock(&self) -> Option<(f64, f64)> {
        match &self.tabs[AnaKind::Symbols as usize].result.as_ref()?.out {
            Ok(Output::Symbols(s)) if s.rate > 0.0 => Some((s.rate, s.t0)),
            _ => None,
        }
    }

    // --- the request --------------------------------------------------------
    /// The samples and the channel; or why there are none.
    fn region(&self, v: &Viewer) -> Result<AnaRegion, String> {
        let (t0, t1) = match self.region {
            Region::View => (v.time.min, v.time.max),
            Region::Markers if !v.show_time_markers => {
                return Err("Turn on the time markers (View > Time markers, or T), and put them on the signal.".into())
            }
            Region::Markers => ends(v.time_markers),
            Region::Bookmark => {
                let none = "There is no bookmark. Add one with the bookmark button (or B), or select a bookmark.";
                let b = v.bookmarks.get(self.bookmark).ok_or(none)?;
                (b.t0, b.t1)
            }
            Region::Segment => (v.begin(), v.end()),
        };
        let (s0, s1) = samples(v, t0, t1);
        if s1 - s0 < 16 {
            return Err("The region is too short. Select a longer region.".into());
        }
        let chan = (self.use_channel && v.demod.chan_on).then_some(v.demod.chan);
        Ok(AnaRegion { src: v.source(), s0, s1, chan, max_samples: self.max_samples as i64 })
    }
    /// The template of a search in input samples; or why there is none.
    fn template(&self, v: &Viewer) -> Result<(i64, i64), String> {
        let (t0, t1) = if self.look.template_bookmark {
            let none = "Select the bookmark that has the signal to find.";
            let b = v.bookmarks.get(self.look.template).ok_or(none)?;
            (b.t0, b.t1)
        } else if v.show_time_markers {
            ends(v.time_markers)
        } else {
            return Err("Turn on the time markers (T) and put them around the signal to find.".into());
        };
        Ok(((t0 * v.fs).round() as i64, (t1 * v.fs).round() as i64))
    }
    fn request(&self, reg: AnaRegion, v: &Viewer) -> Result<AnaReq, String> {
        let mut r = AnaReq { kind: self.tab, reg, ..self.req.clone() };
        match self.tab {
            AnaKind::Spectrum => r.spectrum.band = v.show_freq_markers.then(|| ends(v.freq_markers)),
            AnaKind::Correlation if r.corr.search => {
                r.corr.template = self.template(v)?;
                r.corr.range = if self.look.search_view { samples(v, v.time.min, v.time.max) } else { v.seg };
            }
            AnaKind::RangeDoppler => {
                r.rdop.gaps = recording_gaps(&v.annotations);
                r.rdop.template = if r.rdop.reference == RdRef::Template { self.template(v)? } else { (0, 0) };
            }
            AnaKind::Constellation => {
                let clock = self.symbol_clock().filter(|_| self.look.symbols_only);
                (r.cons.symbol_rate, r.cons.symbol_t0) = clock.unwrap_or_default();
            }
            _ => {}
        }
        Ok(r.only_kind())
    }

    // --- the window ---------------------------------------------------------
    pub(super) fn window(&mut self, ctx: &Context, v: &mut Viewer, snapshots: &mut Snapshots) {
        if !self.open {
            return;
        }
        let screen = ctx.content_rect();
        let size = vec2(LINE * 62.0, LINE * 42.0).min(screen.size() - egui::Vec2::splat(LINE * 6.0));
        let mut open = true;
        let window = Window::new("Analysis").id(egui::Id::unique("analysis")).open(&mut open).collapsible(false);
        let window = window.default_pos(screen.min + egui::Vec2::splat(LINE * 4.0)).default_size(size);
        window.show(ctx, |ui| {
            // The size stays, also when a tab has little to show.
            ui.set_min_size(ui.available_size());
            if v.file.is_none() {
                ui.label(weak("Open a file first. The analysis tools work on the file viewer's data."));
                return;
            }
            self.contents(ui, v, snapshots);
        });
        self.open = open;
    }

    fn contents(&mut self, ui: &mut Ui, v: &mut Viewer, snapshots: &mut Snapshots) {
        ui.horizontal_wrapped(|ui| self.input_row(ui, v));
        let reg = self.region(v);
        ui.label(weak(match &reg {
            Ok(g) => described(g),
            Err(_) => " ".into(),
        }));
        ui.horizontal_wrapped(|ui| {
            for k in AnaKind::ALL {
                ui.selectable_value(&mut self.tab, k, k.label());
            }
        });
        let k = self.tab as usize;
        let request = reg.and_then(|g| self.request(g, v));
        let result = self.tabs[k].result.clone();
        let old = result.as_deref().map(|r| &r.req);
        let current = old.is_some() && old == request.as_ref().ok();
        self.hold.signals &= self.tab != AnaKind::Detect || old.is_some_and(|r| r.detect == self.req.detect);
        self.hold.symbols &= self.tab != AnaKind::Demod || old.is_some_and(|r| r.digital == self.req.digital);
        self.stale = !current
            && match self.tab {
                AnaKind::Detect => self.hold.signals,
                AnaKind::Demod => self.hold.symbols,
                _ => false,
            };
        if let (Ok(r), false) = (&request, current || self.stale) {
            self.worker.submit(r);
        }
        if std::mem::replace(&mut self.map_of, self.tab) != self.tab {
            self.map.stale();
        }
        self.status(ui, request.as_ref().err(), result.as_deref());
        ui.separator();
        // An old result stays until the new one is there.
        let shown = result.as_deref().filter(|r| r.out.is_ok() && (request.is_ok() || self.stale));
        match self.tab {
            AnaKind::Measure => self.measurements(ui, shown, snapshots),
            AnaKind::Spectrum => self.spectrum(ui, shown, v, snapshots),
            AnaKind::Histogram => self.histogram(ui, shown, snapshots),
            AnaKind::Constellation => self.constellation(ui, shown, v, snapshots),
            AnaKind::Pulses => self.pulses(ui, shown, v, snapshots),
            AnaKind::Correlation => self.correlation(ui, shown, v, snapshots),
            AnaKind::Symbols => self.symbols(ui, shown, v, snapshots),
            AnaKind::PhaseNoise => self.phase_noise(ui, shown, snapshots),
            AnaKind::Cyclo => self.cyclo(ui, shown, v, snapshots),
            AnaKind::Demod => self.demodulation(ui, shown, v, snapshots),
            AnaKind::Detect => self.detection(ui, shown, v, snapshots),
            AnaKind::RangeDoppler => self.range_doppler(ui, shown, v, snapshots),
        }
    }

    fn input_row(&mut self, ui: &mut Ui, v: &Viewer) {
        ui.label("Region");
        let all = Region::ALL.map(|(r, _, name)| (r, name.to_string()));
        ui.scope(|ui| choose(ui, "region", &mut self.region, 15.0, all)).response.on_hover_text(
            "The samples to analyze: the time range of the view, between the time markers,\n\
             of a bookmark, or the whole loaded segment.",
        );
        if self.region == Region::Bookmark {
            bookmark(ui, "bookmark", v, &mut self.bookmark);
        }
        ui.checkbox(&mut self.use_channel, "Channel filter").on_hover_text(
            "On: analyze the output of the viewer's channel filter (when it is on).\n\
             Off: analyze the full band of the file.",
        );
        label(ui, "Max samples", width(ui, 8.0));
        let tip = "The most samples that the histogram, constellation, correlation, symbol,\n\
                   cyclostationary, demodulation and phase noise tabs hold in memory (8 bytes each).\n\
                   The measurement, spectrum, pulse and detection tabs read the whole region in blocks.";
        if let Some(n) = si_field(ui, "max samples", self.max_samples, "", 8.0, tip) {
            self.max_samples = n.clamp(1e4, 256e6);
        }
    }

    fn status(&self, ui: &mut Ui, why: Option<&String>, result: Option<&AnaRes>) {
        if let Some(why) = why {
            ui.colored_label(WARN, why);
        } else if self.worker.busy() {
            let part = self.worker.progress().map_or(String::new(), |p| format!(" {:.0} %", (p * 100.0).floor()));
            ui.label(weak(format!("Calculating...{part}")));
        } else if let Some(r) = result {
            match &r.out {
                Err(e) => drop(ui.colored_label(WARN, e)),
                Ok(_) => {
                    let cut = "  (the first part of the region only: see Max samples)";
                    let cut = if r.used < r.wanted { cut } else { "" };
                    let side = if r.gpu { " (FFTs on the GPU)" } else { "" };
                    let used = fmt_si(r.used as f64, "", 4);
                    ui.label(weak(format!("{used} samples in {:.0} ms{side}{cut}", r.seconds * 1e3)));
                }
            }
        } else {
            ui.label(" ");
        }
    }

    /// Says that the result is not for the region of now, with a way to get that one.
    fn stale_note(&mut self, ui: &mut Ui, text: &str) {
        if self.stale {
            ui.horizontal(|ui| {
                ui.colored_label(WARN, text);
                if ui.small_button("Update").clicked() {
                    self.hold = Hold::default();
                }
            });
        }
    }
}

/// The input as text.
fn described(g: &AnaRegion) -> String {
    let rd = ChannelReader::new(&g.src, g.chan);
    let (fs, n) = (g.src.fs, rd.out_index(g.s1) - rd.out_index(g.s0));
    let time = |s: i64, digits| fmt_si(s as f64 / fs, "s", digits);
    let band = match &g.chan {
        Some(c) => format!("channel at {}, {} wide", fmt_si(rd.center(), "Hz", 7), fmt_si(c.bw, "Hz", 4)),
        None => "full band".into(),
    };
    format!(
        "{} to {} ({}), {} samples at {}, {band}",
        time(g.s0, 7),
        time(g.s1, 7),
        time(g.s1 - g.s0, 4),
        fmt_si(n as f64, "", 4),
        fmt_si(rd.rate(), "S/s", 5)
    )
}

pub(super) fn ends([a, b]: [f64; 2]) -> (f64, f64) {
    (a.min(b), a.max(b))
}
/// The samples of a time range, inside the segment.
pub(super) fn samples(v: &Viewer, t0: f64, t1: f64) -> (i64, i64) {
    let inside = |s: f64| (s as i64).clamp(v.seg.0, v.seg.1);
    (inside((t0 * v.fs).floor()), inside((t1 * v.fs).ceil()))
}

// --- the controls that the tabs share ---------------------------------------
fn bookmark(ui: &mut Ui, name: &str, v: &Viewer, at: &mut usize) {
    let now = v.bookmarks.get(*at).map_or("(none)".into(), |b| b.name.to_string());
    combo(ui, name, &now, 18.0, |ui| {
        for (k, b) in v.bookmarks.iter().enumerate() {
            ui.selectable_value(at, k, b.name.to_string());
        }
    });
}
fn fft_size(ui: &mut Ui, n: &mut i64) {
    label(ui, "FFT size", width(ui, 9.0));
    // Also one from the command line that the list does not have.
    let other = Some(*n).filter(|n| *n < 256);
    let all = other.into_iter().chain((8..=20).map(|k| 1 << k));
    choose(ui, "fft size", n, 9.0, all.map(|n| (n, n.to_string())));
}
fn fft_window(ui: &mut Ui, w: &mut WindowType) {
    label(ui, "Window", width(ui, 15.0));
    choose(ui, "fft window", w, 15.0, WindowType::ALL.map(|w| (w, w.name().to_string())));
}
/// 0 is an empty field, which shows `hint`.
pub(super) fn optional(ui: &mut Ui, name: &str, v: &mut f64, unit: &str, chars: f32, hint: &str, tip: &str) {
    let now = if *v > 0.0 { *v } else { -1.0 };
    if let Some(new) = si_optional(ui, name, now, unit, chars, hint, tip) {
        *v = new.max(0.0);
    }
}
/// The N of x^N.
fn power(ui: &mut Ui, n: &mut i32) {
    let all = [2, 4, 8].map(|n| (n, n.to_string()));
    let list = ui.scope(|ui| choose(ui, "power", n, 5.0, all));
    list.response.on_hover_text("2: BPSK, 4: QPSK and QAM, 8: 8-PSK");
}
/// Rows of a name, a value and a tip.
fn readout<S: Into<egui::WidgetText>>(
    ui: &mut Ui,
    name: &str,
    rows: impl IntoIterator<Item = (S, String, &'static str)>,
) {
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = 0.0;
        egui::Grid::new(name).num_columns(2).striped(true).min_col_width(em(ui) * 9.0).show(ui, |ui| {
            for (name, text, tip) in rows {
                let r = ui.label(name);
                if !tip.is_empty() {
                    r.on_hover_text(tip);
                }
                ui.label(text);
                ui.end_row();
            }
        });
    });
}

// --- the plots --------------------------------------------------------------
/// An axis that always shows all of `view`.
fn whole<'a>(view: &'a mut View, format: Format, label: &'a str) -> Axis<'a> {
    Axis { limits: *view, min_span: 0.0, fit: None, view, format, label }
}
/// An axis to pan and zoom over the part `least` to all of `all`.
pub(super) fn over<'a>(view: &'a mut View, all: View, least: f64, format: Format, label: &'a str) -> Axis<'a> {
    Axis { view, limits: all, min_span: least, fit: Some(all), format, label }
}
type Fixed<'a> = (View, Format, &'a str);
/// A plot of all its data, which the mouse does not move.
fn fixed(
    ui: &mut Ui,
    name: &str,
    size: egui::Vec2,
    legend: &[(&'static str, Color32)],
    (mut x, mut y): (Fixed, Fixed),
    draw: impl FnOnce(&mut Plot),
) {
    let (x, y) = (whole(&mut x.0, x.1, x.2), whole(&mut y.0, y.1, y.2));
    plot(ui, name, Options { size, locked: true, legend: legend.to_vec(), ..Default::default() }, x, y, draw);
}

/// "-" for a value that is not known.
pub(super) fn number(v: f64, decimals: usize, unit: &str) -> String {
    if v.is_finite() {
        format!("{v:.decimals$} {unit}")
    } else {
        "-".into()
    }
}
/// From the smallest to the largest value, and `more` on both sides.
fn around<'a>(values: impl IntoIterator<Item = &'a f64>, more: f64) -> View {
    let none = (f64::INFINITY, f64::NEG_INFINITY);
    let finite = values.into_iter().filter(|v| v.is_finite());
    let (lo, hi) = finite.fold(none, |(lo, hi), v| (lo.min(*v), hi.max(*v)));
    if lo <= hi {
        View::new(lo - more, hi + more)
    } else {
        View::new(-more, more)
    }
}
