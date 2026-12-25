//! The Suppression window (issue #161), for recordings only: the signals in a part of the
//! recording, rules on their parameters, and the matches highlighted on the waterfall and
//! suppressed in an exported copy. The picture "after" is an estimate at once (the mask on the
//! picture before), and then the spectrogram of the suppressed samples.
use std::sync::Arc;

use egui::{pos2, vec2, Button, Color32, Context, Grid, Popup, PopupCloseBehavior, Pos2, ProgressBar, Rect, Slider};
use egui::{Stroke, StrokeKind, Ui, Window};
use wvt_common::json::Json::{self, Bool, Number};
use wvt_common::num::fmt_si;
use wvt_common::{json, log_debug, log_error, log_warn};
use wvt_dsp::detect::{Detection, Image};
use wvt_dsp::suppress::{
    boxes, preview, render, scan, Fill, Mask, Method, Params, Range, RenderReq, RenderRes, Rules, ScanReq, ScanRes,
    Settings, FULL_DB, MAX_GAP,
};
use wvt_dsp::worker::Worker;
use wvt_io::session::Bookmark;

use super::analysis::{self, ends, optional, over, samples, HZ, SECONDS};
use super::fields::{choose, label, number, si_field, weak, width, ERROR, LINE, WARN};
use super::pictures::Picture;
use super::table::{table_with, Click, Extras};
use crate::axis::View;
use crate::plot::{em, plot, Options, Plot};
use crate::viewer::{Viewer, Wake};

const MATCH: Color32 = Color32::from_rgba_premultiplied(230, 72, 180, 230);
const MATCH_FAINT: Color32 = Color32::from_rgba_premultiplied(90, 28, 71, 90);
const MATCH_AREA: Color32 = Color32::from_rgba_premultiplied(30, 9, 24, 30);
const MATCH_ROW: Color32 = Color32::from_rgba_premultiplied(45, 14, 35, 45);
const SELECTED: Color32 = Color32::from_rgb(255, 90, 90);
/// The most boxes on a plot, and the most bookmarks from the button.
const DRAWN: usize = 5000;
const BOOKMARKS: usize = 1000;

/// Where to look for signals.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Scope {
    View,
    Channel,
    Markers,
    Segment,
}
impl Scope {
    /// With the names in a session and in the list.
    const ALL: [(Scope, &'static str, &'static str); 4] = [
        (Scope::View, "view", "View"),
        (Scope::Channel, "channel", "Channel in the view"),
        (Scope::Markers, "markers", "Time markers"),
        (Scope::Segment, "segment", "Whole segment"),
    ];
}
const LAYOUTS: [&str; 3] = ["Before and after", "Before", "After"];

struct Scan {
    req: ScanReq,
    res: Result<ScanRes, String>,
}
struct Render {
    req: Arc<RenderReq>,
    res: Result<RenderRes, String>,
}

/// What the rules select in a scan.
struct Matches {
    /// The settings that this is for.
    rules: Rules,
    params: Params,
    suppress: bool,
    /// The signals, and for each signal whether it is one of them.
    which: Vec<usize>,
    is: Vec<bool>,
    /// Their boxes, for the picture and for an export.
    req: Arc<RenderReq>,
    /// The estimate of the picture after.
    after: Image,
}

pub struct Suppression {
    pub open: bool,
    pub(super) scope: Scope,
    /// Off: search and highlight only.
    pub(super) suppress: bool,
    highlight: bool,
    /// The signals that don't match, on the pictures.
    others: bool,
    /// The picture from the suppressed samples, after the estimate.
    pub(super) render_on: bool,
    layout: usize,
    pub(super) set: Settings,
    fill: Fill,
    scanner: Worker<ScanReq, Scan>,
    renderer: Worker<Arc<RenderReq>, Render>,
    scan: Option<Scan>,
    render: Option<Render>,
    matches: Option<Matches>,
    pub(super) selected: Option<usize>,
    /// A click on a signal moved the view: its list stays until Update, or until the scope or the
    /// detection changes.
    hold: bool,
    /// The signal of "Rules from a signal", and where that opens.
    ask: Option<(usize, Pos2)>,
    /// The axes of both pictures.
    pub(super) time: View,
    freq: View,
    before: Picture,
    after: Picture,
    /// The picture after is the true one.
    rendered: bool,
    /// `Viewer::opened` of the results.
    recording: u32,
}

impl Suppression {
    pub fn new(wake: &Wake) -> Suppression {
        let (a, b) = (wake.clone(), wake.clone());
        Suppression {
            open: false,
            scope: Scope::View,
            suppress: true,
            highlight: true,
            others: true,
            render_on: true,
            layout: 0,
            set: Settings::default(),
            fill: Fill::default(),
            scanner: Worker::new(
                "suppress scan",
                |r: &ScanReq, c, p| scan(r, c, Some(p)).map(|res| Scan { req: r.clone(), res }),
                move || a(),
            ),
            renderer: Worker::new(
                "suppress render",
                |r: &Arc<RenderReq>, c, p| render(r, c, Some(p)).map(|res| Render { req: r.clone(), res }),
                move || b(),
            ),
            scan: None,
            render: None,
            matches: None,
            selected: None,
            hold: false,
            ask: None,
            time: View::new(0.0, 1.0),
            freq: View::new(0.0, 1.0),
            before: Picture::default(),
            after: Picture::default(),
            rendered: false,
            recording: 0,
        }
    }
    pub fn open_with(&mut self, settings: &Settings) {
        (self.open, self.set) = (true, settings.clone());
    }
    pub fn busy(&self) -> bool {
        self.scanner.busy() || self.renderer.busy()
    }
    /// What an export leaves out: the matches, when they are to be suppressed.
    pub fn chosen(&self) -> Option<&RenderReq> {
        let m = self.matches.as_ref().filter(|m| self.suppress && !m.which.is_empty())?;
        Some(&m.req)
    }

    // --- the results --------------------------------------------------------
    pub fn poll(&mut self, v: &Viewer) {
        let source = v.source();
        if self.recording != v.opened || self.scan.as_ref().is_some_and(|s| s.req.src != source) {
            self.recording = v.opened;
            (self.scan, self.render, self.matches, self.selected) = (None, None, None, None);
            (self.hold, self.ask) = (false, None);
            self.scanner.invalidate();
            self.renderer.invalidate();
        }
        // Not those for a file or a format that is not open any more.
        while let Some(s) = self.scanner.take() {
            if s.req.src != source {
                continue;
            }
            match &s.res {
                Err(e) => log_debug!("suppress", "scan: {e}"),
                Ok(r) => {
                    let (n, ms) = (r.detect.signals.len(), r.seconds * 1e3);
                    log_debug!("suppress", "scan: {n} signals in {ms:.0} ms");
                    // All of it
                    let d = &r.detect;
                    (self.time, self.freq) = (View::new(d.time.0, d.time.1), View::new(d.freq.0, d.freq.1));
                }
            }
            (self.scan, self.matches, self.selected, self.ask) = (Some(s), None, None, None);
            self.before.stale();
            self.after.stale();
        }
        while let Some(r) = self.renderer.take() {
            if r.req.scan.src == source {
                self.render = Some(r);
                self.after.stale();
            }
        }
    }

    /// The samples and the band to scan; or why there are none.
    fn request(&self, v: &Viewer) -> Result<ScanReq, String> {
        let mut time = (v.time.min, v.time.max);
        let mut band = None;
        match self.scope {
            Scope::View => {}
            Scope::Channel if !v.demod.chan_on => {
                return Err("The channel filter is off. Turn it on (C), or choose another scope.".into())
            }
            Scope::Channel => {
                let (center, half) = (v.fc + v.demod.chan.offset, v.demod.chan.bw / 2.0);
                band = Some((center - half, center + half));
            }
            Scope::Markers if !v.show_time_markers => {
                let how = "(View > Time markers, or T), and put them around the signals.";
                return Err(format!("Turn on the time markers {how}"));
            }
            Scope::Markers => time = ends(v.time_markers),
            Scope::Segment => time = (v.begin(), v.end()),
        }
        let (s0, s1) = samples(v, time.0, time.1);
        if s1 - s0 < 64 {
            return Err("The scope is too short. Select a longer region.".into());
        }
        Ok(ScanReq { src: v.source(), s0, s1, band, detect: self.set.detect.clone() })
    }

    /// The matches follow the rules, also when no scan is running.
    fn match_signals(&mut self) {
        let Some(Scan { req, res: Ok(s) }) = &self.scan else { return };
        let now = |m: &Matches| (m.rules, m.params, m.suppress) == (self.set.rules, self.set.params, self.suppress);
        if self.matches.as_ref().is_some_and(now) {
            return;
        }
        let (rules, params) = (self.set.rules, self.set.params);
        let (d, sk) = (&s.detect, |k: usize| s.shapes.get(k).and_then(|s| s.sk));
        let is: Vec<bool> = d.signals.iter().enumerate().map(|(k, u)| rules.matches(u, sk(k))).collect();
        let which = (0..is.len()).filter(|k| is[*k]).collect();
        let boxes = boxes(&d.signals, &rules, &s.shapes);
        let px = match self.suppress {
            true => preview(d, &Mask::new(&boxes, &params, req.src.fs), &params),
            false => d.image.px.clone(),
        };
        let after = Image { w: d.image.w, h: d.image.h, px };
        let req = Arc::new(RenderReq { scan: req.clone(), layout: d.layout, boxes, params });
        self.matches = Some(Matches { rules, params, suppress: self.suppress, which, is, req, after });
        self.after.stale();
    }
    /// The result of the suppressed samples, when it is for the settings of now.
    fn true_result(&self) -> Option<&RenderRes> {
        let (r, req) = (self.render.as_ref()?, self.chosen()?);
        r.res.as_ref().ok().filter(|_| *r.req == *req)
    }

    /// The matched signals on the waterfall.
    pub(super) fn highlight(&self, p: &Plot) {
        let (Some(m), Some(Scan { res: Ok(s), .. })) = (&self.matches, &self.scan) else { return };
        if !self.open || !self.highlight {
            return;
        }
        let (seen, em) = (p.y_view(), em(p.ui));
        let font = egui::TextStyle::Body.resolve(p.ui.style());
        let word = self.word();
        let all = m.which.iter().map(|k| (*k, &s.detect.signals[*k]));
        for (k, u) in all.filter(|(_, u)| u.t1 >= seen.min && u.t0 <= seen.max).take(DRAWN) {
            let area = at_least(p.area(View::new(u.f_lo, u.f_hi), View::new(u.t0, u.t1)));
            let line = if self.selected == Some(k) { Stroke::new(2.5, SELECTED) } else { Stroke::new(1.5, MATCH) };
            p.painter().rect(area, 0.0, MATCH_AREA, line, StrokeKind::Middle);
            if area.height() > em + 2.0 && area.width() > em * 4.0 {
                let at = area.min + vec2(3.0, 1.0);
                p.painter().text(at, egui::Align2::LEFT_TOP, word, font.clone(), MATCH);
            }
        }
    }
    /// What happens to a match.
    fn word(&self) -> &'static str {
        if self.suppress {
            "suppress"
        } else {
            "match"
        }
    }

    // --- the window ---------------------------------------------------------
    /// The time range to export, when the button is clicked.
    pub(super) fn window(&mut self, ctx: &Context, v: &mut Viewer) -> Option<[f64; 2]> {
        if !self.open {
            return None;
        }
        let screen = ctx.content_rect();
        let size = vec2(LINE * 64.0, LINE * 44.0).min(screen.size() - vec2(LINE * 7.0, LINE * 6.0));
        let mut open = true;
        let mut export = None;
        let window = Window::new("Suppression").id(egui::Id::unique("suppression")).open(&mut open).collapsible(false);
        window.default_pos(screen.min + vec2(LINE * 6.0, LINE * 5.0)).default_size(size).show(ctx, |ui| {
            // The size stays, also when there is little to show.
            ui.set_min_size(ui.available_size());
            if v.file.is_none() {
                ui.label(weak("Open a file first. Suppression works on the file viewer's data."));
                return;
            }
            export = self.contents(ui, v);
        });
        self.open = open;
        export
    }

    fn contents(&mut self, ui: &mut Ui, v: &mut Viewer) -> Option<[f64; 2]> {
        let before = (self.scope, self.set.detect.clone());
        let scope = ui.horizontal_wrapped(|ui| self.scope_row(ui, v)).inner;
        ui.collapsing("Detection settings", |ui| self.detection(ui));
        self.hold &= before == (self.scope, self.set.detect.clone());
        let current = scope.is_ok() && self.scan.as_ref().map(|s| &s.req) == scope.as_ref().ok();
        if let (Ok(q), false) = (&scope, current || self.hold) {
            self.scanner.submit(q);
        }
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| self.rules(ui));
            ui.add_space(LINE);
            ui.vertical(|ui| self.rule_buttons(ui));
        });
        ui.separator();
        ui.horizontal_wrapped(|ui| self.method(ui, v.fs));
        let suppress = self.suppress;
        ui.add_enabled_ui(suppress, |ui| ui.horizontal_wrapped(|ui| self.edges(ui, v.fs)));

        self.match_signals();
        if let (true, Some(m), Some(_)) = (self.render_on, &self.matches, self.chosen()) {
            if self.render.as_ref().is_none_or(|r| *r.req != *m.req) {
                self.renderer.submit(&m.req);
            }
        }
        self.status(ui, scope.as_ref().err(), current);
        if scope.is_ok() && !current && self.hold {
            ui.horizontal(|ui| {
                ui.colored_label(WARN, "This list is for the scope before you selected a signal.");
                self.hold &= !ui.small_button("Update").clicked();
            });
        }
        let export = ui.horizontal_wrapped(|ui| self.actions(ui, v)).inner;
        self.results(ui, v);
        self.fill_popup(ui, v);
        export
    }

    /// The scope, and what it is now.
    fn scope_row(&mut self, ui: &mut Ui, v: &Viewer) -> Result<ScanReq, String> {
        ui.label("Scope");
        let all = Scope::ALL.map(|(s, _, name)| (s, name.to_string()));
        ui.scope(|ui| choose(ui, "scope", &mut self.scope, 19.0, all)).response.on_hover_text(
            "Where to look for signals: the time range of the view (full band), the channel\n\
             filter's band in the view, between the time markers, or the whole loaded segment.\n\
             The export suppresses the signals found in the scope.",
        );
        let q = self.request(v);
        if let Ok(q) = &q {
            let time = |s: i64, digits| fmt_si(s as f64 / v.fs, "s", digits);
            let hz = |f: f64| fmt_si(f, "Hz", 8);
            let band = q.band.map_or("full band".into(), |(lo, hi)| format!("{} to {}", hz(lo), hz(hi)));
            let text = format!("{} to {} ({}), {band}", time(q.s0, 7), time(q.s1, 7), time(q.s1 - q.s0, 4));
            ui.label(weak(text));
        }
        q
    }

    fn detection(&mut self, ui: &mut Ui) {
        let p = &mut self.set.detect;
        ui.horizontal_wrapped(|ui| {
            label(ui, "FFT size", width(ui, 9.0));
            let list = ui.scope(|ui| fft_size(ui, "scan fft", &mut p.nfft, false));
            list.response.on_hover_text("The frequency resolution of the scan: the rate / this");
            label(ui, "Time resolution", width(ui, 9.0));
            let tip = "The time of one row of the spectrogram. Empty: the scope in up to 2048 rows";
            optional(ui, "resolution", &mut p.resolution_s, "s", 9.0, "auto", tip);
            ui.checkbox(&mut p.auto_threshold, "Auto threshold");
            let name = if p.auto_threshold { "Over the noise" } else { "Threshold" };
            label(ui, name, width(ui, 7.0));
            p.threshold_db = si_field(ui, "threshold", p.threshold_db, "dB", 7.0, "").unwrap_or(p.threshold_db);
        });
        ui.horizontal_wrapped(|ui| {
            label(ui, "Join gaps", width(ui, 8.0) * 2.0);
            let tip = "Parts of a signal that are this close in time and in frequency are one signal";
            optional(ui, "gap time", &mut p.gap_s, "s", 8.0, "2 rows", tip);
            optional(ui, "gap band", &mut p.gap_hz, "Hz", 8.0, "3 bins", tip);
            label(ui, "Min BW", width(ui, 8.0));
            optional(ui, "min bw", &mut p.min_bw_hz, "Hz", 8.0, "none", "");
            label(ui, "Min duration", width(ui, 8.0));
            optional(ui, "min duration", &mut p.min_dur_s, "s", 8.0, "none", "");
        });
    }

    fn rules(&mut self, ui: &mut Ui) {
        let r = &mut self.set.rules;
        let all: [(&str, &mut Range, &str, &str); 7] = [
            ("Center frequency", &mut r.freq, "Hz", "The power-weighted center of the signal"),
            ("Bandwidth", &mut r.bw, "Hz", "The width of the signal's box"),
            ("Duration", &mut r.dur, "s", "The length of the signal's box"),
            ("Power", &mut r.power, "dBFS", "The mean power of the signal"),
            ("SNR", &mut r.snr, "dB", "The mean of its cells over the noise floor"),
            ("Start time", &mut r.time, "s", "The signal starts in this range (file time)"),
            (
                "Spectral kurtosis",
                &mut r.sk,
                "",
                "How the power of the signal's cells varies from FFT to FFT: about 0 for a constant\n\
                 envelope (a carrier, FM, a chirp), about 1 for a signal like noise (OFDM, spread\n\
                 spectrum), over 1 for pulses or on-off bursts. A signal with no value (rows of one FFT)\n\
                 does not match",
            ),
        ];
        Grid::new("rules").num_columns(4).spacing(vec2(8.0, 3.0)).show(ui, |ui| {
            for (name, range, unit, tip) in all {
                let tip = format!("{tip}. On: only the signals with this value in the range match.");
                ui.checkbox(&mut range.on, name).on_hover_text(tip);
                let on = range.on;
                let end = |ui: &mut Ui, which: &str, v: &mut f64| {
                    ui.add_enabled_ui(on, |ui| {
                        // A new column has no room yet.
                        ui.set_min_width(width(ui, 14.0));
                        match unit {
                            "" => drop(number(ui, v, -1e300..=1e300, 0.01)),
                            _ => *v = si_field(ui, &format!("{name} {which}"), *v, unit, 14.0, "").unwrap_or(*v),
                        }
                    });
                };
                end(ui, "from", &mut range.lo);
                ui.label("to");
                end(ui, "to", &mut range.hi);
                ui.end_row();
            }
        });
    }
    fn rule_buttons(&mut self, ui: &mut Ui) {
        let tip = "Set the rules from the selected signal: each chosen parameter within +/- a percentage\n\
                   of its value (power and SNR: +/- dB). Or right-click a signal in the list or on a picture.";
        let button = ui.add_enabled(self.selected.is_some(), Button::new("Rules from the selected signal..."));
        let at = button.rect.left_bottom();
        if button.on_hover_text(tip).on_disabled_hover_text(tip).clicked() {
            self.ask = self.selected.map(|k| (k, at));
        }
        if ui.button("Clear the rules").on_hover_text("No rule: every signal found matches").clicked() {
            self.set.rules = Rules::default();
        }
        ui.checkbox(&mut self.highlight, "Highlight on the waterfall");
        let tip = "The signals that do not match, as thin boxes on the pictures";
        ui.checkbox(&mut self.others, "Show the other signals").on_hover_text(tip);
    }

    fn method(&mut self, ui: &mut Ui, fs: f64) {
        let tip = "Find and show the matches, change nothing";
        ui.radio_value(&mut self.suppress, false, "Search and highlight").on_hover_text(tip);
        let tip = "Attenuate the matches: the pictures show the result, and Export writes it";
        ui.radio_value(&mut self.suppress, true, "Suppress").on_hover_text(tip);
        let on = self.suppress;
        let p = &mut self.set.params;
        ui.add_enabled_ui(on, |ui| {
            let all = [(Method::Fixed, "Fixed"), (Method::Adaptive, "Adaptive"), (Method::Cancel, "Cancel")];
            let all = all.map(|(m, name)| (m, name.to_string()));
            ui.scope(|ui| choose(ui, "method", &mut p.method, 11.0, all)).response.on_hover_text(
                "Fixed: every cell of a match gets the attenuation; noise in the box goes too.\n\
                 Adaptive: a Wiener-type gain takes each cell down to the local noise floor, and\n\
                 no further than the attenuation. Strong signals go, the noise in the box stays,\n\
                 and the cells under twice the noise are not changed.\n\
                 Cancel: subtracts a tone or a chirp fitted to each match, block by block (it\n\
                 follows a carrier that drifts), then Adaptive on what is left. The noise under\n\
                 the signal is kept. For carriers and chirps, not for modulated signals.\n\
                 The quick picture shows Adaptive; True render shows the cancellation.",
            );
        });
        let adaptive = p.method.adaptive();
        let mut full = p.attenuation_db >= FULL_DB;
        ui.add_enabled_ui(on && !full, |ui| {
            let mut db = p.attenuation_db.min(100.0);
            ui.spacing_mut().slider_width = width(ui, 12.0);
            let text = move |v: f64, _| if full { "removed".into() } else { format!("{v:.0} dB") };
            let read = |t: &str| t.trim().trim_end_matches("dB").trim().parse().ok();
            let slider = Slider::new(&mut db, 0.0..=100.0).step_by(1.0).custom_formatter(text).custom_parser(read);
            let tip = match adaptive {
                true => "The most that a cell is attenuated (click the number to type a value)",
                false => "How much the matches are attenuated (click the number to type a value)",
            };
            if ui.add(slider).on_hover_text(tip).changed() {
                p.attenuation_db = db;
            }
        });
        ui.add_enabled_ui(on, |ui| {
            let tip = "Remove the matches entirely (no attenuation limit)";
            if ui.checkbox(&mut full, "Remove").on_hover_text(tip).changed() {
                p.attenuation_db = if full { FULL_DB } else { 40.0 };
            }
            if adaptive {
                let tip = "Adaptive and Cancel always put back the noise that they take away";
                ui.add_enabled(false, egui::Checkbox::new(&mut true, "Noise fill")).on_disabled_hover_text(tip);
            } else {
                ui.checkbox(&mut p.noise_fill, "Noise fill").on_hover_text(
                    "Put noise at the local noise floor where a signal was taken away,\n\
                     so that the box does not show as a hole",
                );
            }
            ui.checkbox(&mut p.shaped, "Signal shape").on_hover_text(
                "On: suppress only the cells of each match that the scan found over the threshold\n\
                 (grown by one cell and the margin, with the ramp around them). A chirp, a hopper or a\n\
                 drifting carrier then keeps the data in the rest of its box.\n\
                 Off: suppress the whole box of each match.",
            );
            ui.checkbox(&mut p.interpolate, "Interpolate").on_hover_text(format!(
                "For impulses: a match at least half the band wide and at most {MAX_GAP} samples long\n\
                 ({} at this rate) is cut out in the whole band. Its samples are predicted from\n\
                 the samples on each side (AR models, Burg), so carriers go on through it. The\n\
                 quick picture shows the method; True render shows the interpolation.",
                fmt_si(MAX_GAP as f64 / fs.max(1.0), "s", 3)
            ));
        });
    }
    /// How far and how gently it goes beyond a box.
    fn edges(&mut self, ui: &mut Ui, fs: f64) {
        let p = &mut self.set.params;
        let two = width(ui, 8.0) * 2.0;
        label(ui, "Margin", two);
        let tip = "Added on each side of each box, at the full attenuation";
        optional(ui, "margin time", &mut p.margin_s, "s", 8.0, "0 s", tip);
        optional(ui, "margin band", &mut p.margin_hz, "Hz", 8.0, "0 Hz", tip);
        label(ui, "Ramp", two);
        let tip = "The raised-cosine taper outside the box, from the attenuation back to nothing.\n\
                   Longer and wider ramps change the data around a box more gently.\n\
                   Auto: one STFT window in time, two bins in frequency.";
        optional(ui, "ramp time", &mut p.ramp_s, "s", 8.0, "auto", tip);
        optional(ui, "ramp band", &mut p.ramp_hz, "Hz", 8.0, "auto", tip);
        label(ui, "STFT", width(ui, 9.0));
        let size = "The FFT size of the suppression: larger cuts narrower in frequency,\n\
                    smaller cuts shorter in time.";
        let more = match p.nfft {
            0 => "Auto: a size for each box, near\nrate x sqrt(duration / bandwidth), 64 to 65536.".into(),
            n => format!("Bin {} at this rate.", fmt_si(fs / n as f64, "Hz", 4)),
        };
        let list = ui.scope(|ui| fft_size(ui, "stft", &mut p.nfft, true));
        list.response.on_hover_text(format!("{size} {more}"));
    }

    /// The counts, and the result in numbers.
    fn status(&self, ui: &mut Ui, why: Option<&String>, current: bool) {
        if let Some(why) = why {
            ui.colored_label(WARN, why);
        } else if self.scanner.busy() && !current {
            let part = self.scanner.progress().unwrap_or(0.0);
            ui.add(ProgressBar::new(part).desired_width(em(ui) * 12.0).text("Scanning..."));
        }
        let s = match self.scan.as_ref().map(|s| &s.res) {
            None => return,
            Some(Err(e)) => return drop(ui.colored_label(ERROR, e)),
            Some(Ok(s)) => s,
        };
        let d = &s.detect;
        let matched = self.matches.as_ref().map_or(0, |m| m.which.len());
        let suppressed = match self.suppress {
            true => format!("Suppressed {matched}"),
            false => "Suppressed (Search mode) 0".into(),
        };
        ui.horizontal(|ui| {
            let more = if d.truncated { "+" } else { "" };
            let text = format!("Detected {}{more}   Matched {matched}   {suppressed}", d.signals.len());
            ui.label(text).on_hover_text(
                "Detected: the signals in the scope. Matched: those the rules select.\n\
                 Suppressed: the matches that the after picture and the export attenuate.",
            );
            let (noise, threshold) =
                (analysis::number(d.noise_db, 1, "dBFS/bin"), analysis::number(d.threshold_db, 1, "dBFS/bin"));
            ui.label(weak(format!("noise {noise}, threshold {threshold}, RBW {}", fmt_si(d.rbw_hz, "Hz", 3))));
        });
        let Some(r) = self.true_result() else { return };
        if r.in_cells == 0 {
            ui.label(weak("The boxes are smaller than one cell of the scan: no numbers."));
            return;
        }
        // No "-0.00"
        let near = |v: f64, least: f64| if v.abs() < least { 0.0 } else { v };
        ui.label(format!(
            "In the boxes: {:+.1} dB, now {:+.1} dB over the noise.   Outside: {:+.2} dB (largest cell {:.2} dB)",
            near(r.in_change_db, 0.05),
            near(r.in_over_noise_db, 0.05),
            near(r.out_change_db, 0.005),
            r.out_max_db
        ))
        .on_hover_text(
            "From the rendered spectrogram, cell by cell (one row by one bin):\n\
             In the boxes: the power of the cells inside the boxes after, over before, and\n\
             their mean power over the noise floor (0 dB: down to the noise).\n\
             Outside: the cells that no box, ramp or window reaches (0 dB: unchanged).\n\
             The largest cell can change a little where a strong signal's side lobes went away.",
        );
    }

    /// The time range to export.
    fn actions(&mut self, ui: &mut Ui, v: &mut Viewer) -> Option<[f64; 2]> {
        let good = self.scan.as_ref().and_then(|s| Some((&s.req, s.res.as_ref().ok()?)));
        let tip = "Write the scope's time range, full band, to a new file with the matches suppressed.\n\
                   The Export region window opens to choose the name and the file type; you can change\n\
                   the range there. Only the signals found in this scope are suppressed.";
        let export = ui.add_enabled(good.is_some(), Button::new("Export...")).on_hover_text(tip).clicked();
        let export = good.filter(|_| export).map(|(q, _)| [q.s0 as f64 / v.fs, q.s1 as f64 / v.fs]);
        let which = self.matches.as_ref().map_or(&[][..], |m| &m.which);
        let tip = "A bookmark for the time of each match (the first 1000)";
        let add = ui.add_enabled(!which.is_empty(), Button::new("Add as bookmarks")).on_hover_text(tip).clicked();
        if let (true, Some((_, s))) = (add, good) {
            for (n, k) in which.iter().take(BOOKMARKS).enumerate() {
                let u = &s.detect.signals[*k];
                let name = format!("Match {} @ {}", n + 1, fmt_si(u.f_center, "Hz", 7));
                v.bookmarks.push(Bookmark { name: name.into(), t0: u.t0, t1: u.t1 });
            }
            let more = if which.len() > BOOKMARKS { " (the first 1000)" } else { "" };
            v.status = format!("Added {} match bookmarks{more}", which.len().min(BOOKMARKS));
        }
        label(ui, "Show", width(ui, 16.0));
        choose(ui, "layout", &mut self.layout, 16.0, LAYOUTS.into_iter().map(String::from).enumerate());
        ui.checkbox(&mut self.render_on, "True render").on_hover_text(
            "On: after the instant estimate, the after picture is made from the suppressed\n\
             samples (as the export writes them). Off: the estimate only (faster on long scopes).",
        );
        if self.renderer.busy() {
            let part = self.renderer.progress().unwrap_or(0.0);
            ui.add(ProgressBar::new(part).desired_width(em(ui) * 8.0).text("Rendering"));
        }
        export
    }

    // --- the list and the pictures ------------------------------------------
    fn results(&mut self, ui: &mut Ui, v: &mut Viewer) {
        // Out of `self`, so that a click can change that.
        let Some(scan) = self.scan.take() else { return };
        if let Ok(s) = &scan.res {
            let room = ui.available_size();
            ui.horizontal_top(|ui| {
                let list = (room.x * 0.47).min(em(ui) * 40.0).floor();
                self.list(ui, s, vec2(list, room.y), v);
                let space = ui.spacing().item_spacing.x;
                let rest = ui.available_width();
                let half = vec2(((rest - space) / 2.0).floor(), room.y);
                let picked = match self.layout {
                    0 => {
                        let a = self.picture(ui, &scan.req, s, false, half, v.colormap);
                        let b = self.picture(ui, &scan.req, s, true, half, v.colormap);
                        a.or(b)
                    }
                    k => self.picture(ui, &scan.req, s, k == 2, vec2(rest, room.y), v.colormap),
                };
                if let Some((k, menu)) = picked {
                    self.selected = Some(k);
                    self.ask = menu.map(|at| (k, at)).or(self.ask);
                }
            });
        }
        self.scan = Some(scan);
    }

    fn list(&mut self, ui: &mut Ui, s: &ScanRes, size: egui::Vec2, v: &mut Viewer) {
        let all = &s.detect.signals;
        let is = |k: usize| self.matches.as_ref().is_some_and(|m| m.is[k]);
        let word = self.word();
        let cell = |k: usize, column: usize| {
            let u = &all[k];
            match column {
                0 => (k + 1).to_string(),
                // A word as well as the color of the row (WCAG 1.4.1).
                1 => if is(k) { word } else { "" }.into(),
                2 => fmt_si(u.t0, "s", 6),
                3 => fmt_si(u.f_center, "Hz", 7),
                4 => fmt_si(u.bw(), "Hz", 3),
                5 => analysis::number(u.power_db, 1, ""),
                6 => analysis::number(u.snr_db, 1, ""),
                _ => kurtosis(s, k).map_or("-".into(), |v| format!("{v:.2}")),
            }
        };
        let tip = |k: usize| {
            let u = &all[k];
            let state = match (is(k), self.suppress) {
                (true, true) => "Matches: suppressed",
                (true, false) => "Matches",
                _ => "Does not match",
            };
            let (from, to, long) = (fmt_si(u.t0, "s", 7), fmt_si(u.t1, "s", 7), fmt_si(u.duration(), "s", 4));
            let how = "Click to show it in the viewer; right-click to set the rules from it.\n\
                       SK, the spectral kurtosis: about 0 for a constant envelope, 1 for noise-like,\n\
                       over 1 for pulses";
            format!("{state}\n{from} to {to}, {long}\n{how}")
        };
        let more = Extras { tint: &|k| is(k).then_some(MATCH_ROW), tip: &tip };
        let columns = ["#", "Rules", "Start", "Center", "BW", "Power", "SNR", "SK"];
        let clicked = table_with(ui, "signals", size, &columns, all.len(), self.selected, cell, Some(more));
        let Some((k, how)) = clicked else { return };
        self.selected = Some(k);
        if how == Click::Menu {
            self.ask = ui.input(|i| i.pointer.latest_pos()).map(|at| (k, at));
            return;
        }
        self.hold = true;
        let u = &all[k];
        let margin = (0.1 * u.duration()).max(s.detect.row_s);
        v.set_view(u.t0 - margin, u.t1 + margin);
    }

    /// The signal that was clicked, and the place when that was with the right button.
    fn picture(
        &mut self,
        ui: &mut Ui,
        req: &ScanReq,
        s: &ScanRes,
        after: bool,
        size: egui::Vec2,
        map: usize,
    ) -> Option<(usize, Option<Pos2>)> {
        let d = &s.detect;
        let rendered = after && self.true_result().is_some_and(|r| (r.image.w, r.image.h) == (d.image.w, d.image.h));
        if after && std::mem::replace(&mut self.rendered, rendered) != rendered {
            self.after.stale();
        }
        let image = match (&self.matches, &self.render) {
            (_, Some(Render { res: Ok(r), .. })) if rendered => &r.image,
            (Some(m), _) if after => &m.after,
            _ => &d.image,
        };
        let (time, freq) = (View::new(d.time.0, d.time.1), View::new(d.freq.0, d.freq.1));
        let texture = if after { &mut self.after } else { &mut self.before };
        let note = match (rendered, self.renderer.busy()) {
            (true, _) => "rendered",
            (_, true) => "estimate, rendering...",
            _ => "estimate",
        };
        let note = Some(note).filter(|_| after && self.suppress);
        let (is, others, selected) = (self.matches.as_ref().map(|m| &m.is), self.others, self.selected);
        let note = note.filter(|_| self.matches.as_ref().is_some_and(|m| !m.which.is_empty()));
        let x = over(&mut self.time, time, time.span() * 1e-6, SECONDS, "Time");
        let y = over(&mut self.freq, freq, freq.span() * 1e-6, HZ, "");
        let mut picked = None;
        let name = if after { "After" } else { "Before" };
        ui.allocate_ui_with_layout(size, egui::Layout::top_down(egui::Align::Center), |ui| {
            ui.label(name);
            plot(ui, name, Options { size: vec2(size.x, ui.available_height()), ..Default::default() }, x, y, |p| {
                texture.levels(p, image, (time, freq), true, d.display, map);
                if req.band.is_some() {
                    p.hline(d.search.0, Color32::from_white_alpha(89));
                    p.hline(d.search.1, Color32::from_white_alpha(89));
                }
                let shown = &d.signals[..d.signals.len().min(DRAWN)];
                let seen = p.x_view();
                for (k, u) in shown.iter().enumerate().filter(|(_, u)| u.t1 >= seen.min && u.t0 <= seen.max) {
                    // Not told apart by the color alone: a match has a wider line. On the picture
                    // after, it is faint: what is left in it shows.
                    let line = match (selected == Some(k), is.is_some_and(|m| m[k])) {
                        (true, _) => Stroke::new(2.5, SELECTED),
                        (_, true) => Stroke::new(1.5, if after { MATCH_FAINT } else { MATCH }),
                        _ if others => Stroke::new(1.0, Color32::from_white_alpha(110)),
                        _ => continue,
                    };
                    let area = at_least(p.area(View::new(u.t0, u.t1), View::new(u.f_lo, u.f_hi)));
                    p.painter().rect_stroke(area, 0.0, line, StrokeKind::Middle);
                }
                if let Some(note) = note {
                    p.note(p.x_view().min, p.y_view().max, Color32::from_gray(25), note);
                }
                if let Some((t, f, _)) = p.clicked {
                    picked = smallest(shown, t, f).map(|k| (k, None));
                } else if let (true, Some((t, f))) = (p.menu, p.pointer) {
                    let at = p.at(t, f);
                    picked = smallest(shown, t, f).map(|k| (k, Some(pos2(at.x, at.y))));
                }
            });
        });
        picked
    }

    /// "Rules from a signal": each chosen parameter within a range around that of the signal.
    fn fill_popup(&mut self, ui: &mut Ui, v: &mut Viewer) {
        let Some((k, at)) = self.ask else { return };
        let Some(Scan { res: Ok(s), .. }) = &self.scan else { return };
        let u = &s.detect.signals[k];
        let sk = kurtosis(s, k);
        let id = ui.make_persistent_id("rules from a signal");
        // The click that opened it does not close it.
        let new = ui.data(|d| d.get_temp::<(usize, Pos2)>(id)) != Some((k, at));
        ui.data_mut(|d| d.insert_temp(id, (k, at)));
        let (fill, rules) = (&mut self.fill, &mut self.set.rules);
        let (mut open, mut done) = (true, false);
        let popup = Popup::new(id, ui.ctx().clone(), at, ui.layer_id()).open_bool(&mut open);
        let shown = popup.close_behavior(PopupCloseBehavior::IgnoreClicks).show(|ui| {
            ui.label(format!("Signal {}", k + 1));
            ui.label(weak(format!(
                "{}, {} wide, {} long, {}, SNR {}",
                fmt_si(u.f_center, "Hz", 8),
                fmt_si(u.bw(), "Hz", 4),
                fmt_si(u.duration(), "s", 4),
                analysis::number(u.power_db, 1, "dBFS"),
                analysis::number(u.snr_db, 1, "dB")
            )));
            ui.separator();
            let new = fill_form(ui, fill, *rules, u, sk);
            ui.label(weak("The rules that are not checked stay as they are."));
            ui.horizontal(|ui| {
                let f = &fill;
                let any = f.freq || f.bw || f.dur || f.time || f.power || f.snr || (f.sk && sk.is_some());
                if ui.add_enabled(any, Button::new("Set the rules")).clicked() {
                    *rules = new;
                    v.status = format!("Rules set from signal {}", k + 1);
                    done = true;
                }
                done |= ui.button("Cancel").clicked();
            });
        });
        done |= !new && shown.is_some_and(|s| s.response.clicked_elsewhere());
        if done || !open {
            self.ask = None;
            ui.data_mut(|d| d.remove::<(usize, Pos2)>(id));
        }
    }

    // --- the session --------------------------------------------------------
    pub fn to_json(&self) -> Json {
        let f = &self.fill;
        let scope = Scope::ALL.iter().find(|a| a.0 == self.scope).map_or("", |a| a.1);
        let settings = json::parse(self.set.to_json().as_bytes());
        analysis::object([
            ("open", Bool(self.open)),
            ("scope", analysis::text(scope)),
            ("suppress", Bool(self.suppress)),
            ("highlight", Bool(self.highlight)),
            ("show_others", Bool(self.others)),
            ("render", Bool(self.render_on)),
            ("layout", Number(self.layout as f64)),
            (
                "fill",
                analysis::object([
                    ("pct", Number(f.pct)),
                    ("db", Number(f.db)),
                    ("freq", Bool(f.freq)),
                    ("bw", Bool(f.bw)),
                    ("duration", Bool(f.dur)),
                    ("start", Bool(f.time)),
                    ("power", Bool(f.power)),
                    ("snr", Bool(f.snr)),
                    ("sk", Bool(f.sk)),
                    ("sk_tol", Number(f.sk_tol)),
                ]),
            ),
            (
                "settings",
                settings.unwrap_or_else(|e| {
                    log_error!("suppress", "the settings are not JSON: {e}");
                    Json::Null
                }),
            ),
        ])
    }
    /// A session without the window changes nothing.
    pub fn restore(&mut self, all: &Json) {
        if !all.is_object() {
            return;
        }
        let from = analysis::From(all);
        self.open = from.on("open", false);
        let scope = all.string("scope");
        self.scope = Scope::ALL.iter().find(|a| a.1.as_bytes() == scope.as_slice()).map_or(Scope::View, |a| a.0);
        self.suppress = from.on("suppress", true);
        self.highlight = from.on("highlight", true);
        self.others = from.on("show_others", true);
        self.render_on = from.on("render", true);
        self.layout = from.num("layout", 0.0, 0.0, 2.0) as usize;
        if let Some(o) = all.get("fill").filter(|o| o.is_object()) {
            let (o, d) = (analysis::From(o), Fill::default());
            self.fill = Fill {
                pct: o.num("pct", d.pct, 0.0, 1000.0),
                db: o.num("db", d.db, 0.0, 200.0),
                sk_tol: o.num("sk_tol", d.sk_tol, 0.0, 100.0),
                freq: o.on("freq", d.freq),
                bw: o.on("bw", d.bw),
                dur: o.on("duration", d.dur),
                power: o.on("power", d.power),
                snr: o.on("snr", d.snr),
                time: o.on("start", d.time),
                sk: o.on("sk", d.sk),
            };
        }
        if let Some(settings) = all.get("settings") {
            match self.set.with_json(settings) {
                Ok(s) => self.set = s,
                Err(e) => log_warn!("suppress", "the session's suppression settings are not used: {e}"),
            }
        }
    }

    #[cfg(test)]
    pub(super) fn found(&self) -> (&ScanReq, &ScanRes, &[usize]) {
        let s = self.scan.as_ref().expect("a scan");
        (&s.req, s.res.as_ref().expect("signals"), &self.matches.as_ref().expect("matches").which)
    }
    #[cfg(test)]
    pub(super) fn numbers(&self) -> Option<&RenderRes> {
        self.true_result()
    }
}

/// The rules with those from the signal.
fn fill_form(ui: &mut Ui, f: &mut Fill, rules: Rules, u: &Detection, sk: Option<f64>) -> Rules {
    let more = |ui: &mut Ui, v: &mut f64, most: f64, speed: f64, unit: &str, tip: &str| {
        ui.horizontal(|ui| {
            ui.label("+/-");
            number(ui, v, 0.0..=most, speed);
            ui.label(unit);
        })
        .response
        .on_hover_text(tip);
    };
    // A check box, and the range that it gives.
    let item = |ui: &mut Ui, name: &str, on: &mut bool, range: String| {
        ui.checkbox(on, name);
        ui.label(weak(if *on { range } else { "(as it is)".into() }));
        ui.end_row();
    };
    let si = |r: Range, unit: &str, digits| format!("{} to {}", fmt_si(r.lo, unit, digits), fmt_si(r.hi, unit, digits));
    let db = |r: Range| format!("{:.1} to {:.1} dB", r.lo, r.hi);
    let filled = |f: &Fill| {
        let mut new = rules;
        new.fill(u, f, sk);
        new
    };
    more(ui, &mut f.pct, 1000.0, 0.1, "%", "Of each value: 5 % of a 100 MHz center is +/- 5 MHz");
    let new = filled(f);
    Grid::new("percent").num_columns(2).show(ui, |ui| {
        item(ui, "Center frequency", &mut f.freq, si(new.freq, "Hz", 9));
        item(ui, "Bandwidth", &mut f.bw, si(new.bw, "Hz", 5));
        item(ui, "Duration", &mut f.dur, si(new.dur, "s", 5));
        item(ui, "Start time", &mut f.time, si(new.time, "s", 7));
    });
    more(ui, &mut f.db, 200.0, 0.1, "dB", "Power and SNR are in dB, where a percentage has no meaning");
    let new = filled(f);
    Grid::new("decibel").num_columns(2).show(ui, |ui| {
        item(ui, "Power", &mut f.power, db(new.power));
        item(ui, "SNR", &mut f.snr, db(new.snr));
    });
    more(ui, &mut f.sk_tol, 100.0, 0.01, "", "For the spectral kurtosis (no unit)");
    let new = filled(f);
    Grid::new("kurtosis").num_columns(2).show(ui, |ui| match sk {
        Some(_) => item(ui, "Spectral kurtosis", &mut f.sk, format!("{:.2} to {:.2}", new.sk.lo, new.sk.hi)),
        None => {
            ui.add_enabled(false, egui::Checkbox::new(&mut f.sk, "Spectral kurtosis"));
            ui.label(weak("(none: rows of one FFT)"));
        }
    });
    // Also what was clicked in this frame.
    filled(f)
}

/// `auto`: 0 is in the list.
fn fft_size(ui: &mut Ui, name: &str, n: &mut usize, auto: bool) {
    let sizes: Vec<usize> = (8..=16).map(|k| 1 << k).collect();
    let mut all: Vec<(usize, String)> = Vec::new();
    if auto {
        all.push((0, "Auto".into()));
    }
    // Also a smaller one, from a file.
    let other = Some(*n).filter(|n| *n > 0 && !sizes.contains(n));
    all.extend(other.into_iter().chain(sizes).map(|n| (n, n.to_string())));
    choose(ui, name, n, 9.0, all);
}

fn kurtosis(s: &ScanRes, k: usize) -> Option<f64> {
    s.shapes.get(k)?.sk.filter(|v| v.is_finite())
}
/// Large enough to see.
fn at_least(r: Rect) -> Rect {
    Rect::from_center_size(r.center(), r.size().max(egui::Vec2::splat(2.0)))
}
/// The smallest signal there.
fn smallest(all: &[Detection], t: f64, f: f64) -> Option<usize> {
    let under = |u: &Detection| (u.t0..=u.t1).contains(&t) && (u.f_lo..=u.f_hi).contains(&f);
    let size = |u: &Detection| u.duration() * u.bw();
    let there = all.iter().enumerate().filter(|(_, u)| under(u));
    there.min_by(|a, b| size(a.1).total_cmp(&size(b.1))).map(|(k, _)| k)
}
