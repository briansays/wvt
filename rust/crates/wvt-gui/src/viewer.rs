//! The file viewer without its layout: the open recording, what is shown of it, and the
//! results from the worker threads.
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::Arc;

use bstr::{BStr, BString, ByteSlice};
use wvt_common::json::Json;
use wvt_common::num::{fmt_f, fmt_g, fmt_si};
use wvt_common::{log_debug, log_error, log_info, log_warn, os};
use wvt_dsp::engine::{
    self, segment_range, AmMode, Channel, DemodReq, DemodRes, OverviewReq, OverviewRes, PmMode, Series, Source,
    WaterfallReq, WaterfallRes,
};
use wvt_dsp::filter::WindowType;
use wvt_dsp::measure::peak_band;
use wvt_dsp::worker::Worker;
use wvt_io::container::BlueLayout;
use wvt_io::format::{FormatParams, SampleFormat};
use wvt_io::iq_file::IqFile;
use wvt_io::meta::{guess_meta, SigmfAnnotation};
use wvt_io::session::{self, Bookmark, Session};
use wvt_io::sigmf_annotate::meta_path;

use crate::axis::View;
use crate::colormap;
use crate::level_image::LevelImage;
use crate::points::Points;

/// Format settings that win over what the file says.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Overrides {
    /// And whether it is big-endian.
    pub format: Option<(SampleFormat, bool)>,
    pub rate: Option<f64>,
    pub fc: Option<f64>,
    pub header: Option<i64>,
    pub swap_iq: bool,
}

/// The values of the configuration file.
#[derive(Debug, Clone)]
pub struct Defaults {
    pub fft_size: usize,
    pub window: WindowType,
    pub overlap_pct: f64,
    pub colormap: BString,
    /// One of them turns the automatic range off.
    pub db_min: Option<f64>,
    pub db_max: Option<f64>,
    pub snapshot_folder: BString,
    pub recording_folder: BString,
    pub audio_folder: BString,
    /// Of an export.
    pub blue: BlueLayout,
    pub band_ci16: bool,
}
impl Default for Defaults {
    fn default() -> Self {
        Defaults {
            fft_size: 1024,
            window: WindowType::BlackmanHarris,
            overlap_pct: 50.0,
            colormap: "viridis".into(),
            db_min: None,
            db_max: None,
            snapshot_folder: "~/wvt-recordings/".into(),
            recording_folder: "~/wvt-recordings/".into(),
            audio_folder: "~/wvt-recordings/".into(),
            blue: BlueLayout::default(),
            band_ci16: false,
        }
    }
}

/// The time plots, from the top.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimePlot {
    Iq,
    Am,
    Fm,
    Pm,
}
impl TimePlot {
    pub const ALL: [TimePlot; 4] = [Self::Iq, Self::Am, Self::Fm, Self::Pm];
}

/// The demodulation settings. The channel keeps its values while it is off.
#[derive(Debug, Clone, PartialEq)]
pub struct Demod {
    pub chan_on: bool,
    pub chan: Channel,
    pub am_mode: AmMode,
    pub am_smooth: usize,
    pub fm_smooth: usize,
    pub fm_relative: bool,
    pub pm_mode: PmMode,
    pub pm_smooth: usize,
    pub pm_degrees: bool,
    pub squelch: bool,
    pub squelch_db: f64,
    pub max_dense: i64,
}
impl Demod {
    fn new() -> Demod {
        let r = DemodReq::default();
        Demod {
            chan_on: false,
            chan: Channel { bw: 50e3, ..Default::default() },
            am_mode: r.am_mode,
            am_smooth: r.am_smooth,
            fm_smooth: r.fm_smooth,
            fm_relative: r.fm_relative,
            pm_mode: r.pm_mode,
            pm_smooth: r.pm_smooth,
            pm_degrees: r.pm_degrees,
            squelch: false,
            squelch_db: -60.0,
            max_dense: r.max_dense,
        }
    }
    fn request(&self, src: Source, s0: i64, s1: i64) -> DemodReq {
        DemodReq {
            src,
            s0,
            s1,
            chan: self.chan_on.then_some(self.chan),
            am_mode: self.am_mode,
            am_smooth: self.am_smooth,
            fm_smooth: self.fm_smooth,
            fm_relative: self.fm_relative,
            pm_mode: self.pm_mode,
            pm_smooth: self.pm_smooth,
            pm_degrees: self.pm_degrees,
            squelch_db: self.squelch.then_some(self.squelch_db),
            max_dense: self.max_dense,
            ..Default::default()
        }
    }
}

/// What a live stream has in the place of the file: the frequencies and the colors.
#[derive(Debug, Clone, Copy)]
pub struct Tuning {
    pub fs: f64,
    pub fc: f64,
    pub freq: View,
    pub freq_markers: [f64; 2],
    pub level: View,
    pub db: (f32, f32),
    pub auto_db: bool,
}

pub type Wake = Arc<dyn Fn() + Send + Sync>;

pub struct Viewer {
    waterfall_worker: Worker<WaterfallReq, (WaterfallReq, WaterfallRes)>,
    demod_worker: Worker<DemodReq, (DemodReq, DemodRes)>,
    overview_worker: Worker<OverviewReq, OverviewRes>,

    pub file: Option<Arc<IqFile>>,
    /// The File box.
    pub path_text: String,
    pub fp: FormatParams,
    pub fs: f64,
    pub fc: f64,
    pub samples: i64,
    /// The segment as typed, in seconds; -1 = the start or the end of the file.
    pub segment: (f64, f64),
    /// The samples it selects.
    pub seg: (i64, i64),
    /// Counts the files that were opened.
    pub opened: u32,
    /// The time of sample 0 (s since 1970), when the file says it.
    pub file_start: Option<f64>,
    pub status: String,
    /// The file got shorter while open, and the status said so.
    trunc_warned: bool,

    /// Shared by the plots: seconds of file time, absolute Hz.
    pub time: View,
    pub freq: View,
    pub rel_freq: bool,

    pub nfft: usize,
    pub window: WindowType,
    pub overlap_pct: f64,
    pub max_rows: usize,
    pub max_cols: usize,
    pub avg: usize,
    pub db: (f32, f32),
    pub auto_db: bool,
    pub colormap: usize,
    /// Of the persistence spectra, live and in the analysis: rare signals show.
    pub density_log: bool,
    pub show_peak: bool,
    pub left_frac: f32,
    pub spec_frac: f32,
    /// The level axis of the spectrum; it follows the first result of a file.
    pub level: View,
    fit_level: bool,

    pub demod: Demod,
    pub show: [bool; 4],
    pub auto_y: [bool; 4],
    pub values: [View; 4],
    /// Of each time plot; 0 = fit the window.
    pub plot_height: f32,
    pub show_overview: bool,

    pub show_time_markers: bool,
    pub show_freq_markers: bool,
    /// Seconds.
    pub time_markers: [f64; 2],
    /// Absolute Hz.
    pub freq_markers: [f64; 2],
    pub points: Points,
    pub bookmarks: Vec<Bookmark>,
    pub bookmark: Option<usize>,
    /// By start.
    pub annotations: Vec<SigmfAnnotation>,
    pub show_annotations: bool,
    /// The longest one: to find those that reach into the view.
    pub longest_annotation: i64,

    /// The colors of the waterfall follow `db` and `colormap`; the image has only the levels.
    pub image: Option<LevelImage>,
    pub waterfall: Option<WaterfallRes>,
    pub demodulated: Option<(DemodReq, DemodRes)>,
    pub overview: Option<OverviewRes>,
    pub defaults: Defaults,
    /// Asks for a frame, from any thread.
    pub wake: Wake,
    /// The Analysis window in the session that was opened, until the window takes it.
    pub analysis: Option<Json>,
    /// And the Suppression window.
    pub suppress: Option<Json>,
}

/// Warnings of an empty spectrum, so that they don't flood the log.
static EMPTY_WARNINGS: AtomicU32 = AtomicU32::new(0);

impl Viewer {
    pub fn new(defaults: Defaults, wake: Wake) -> Viewer {
        let waker = || {
            let w = wake.clone();
            move || w()
        };
        let d = &defaults;
        let colormap = colormap::find(&d.colormap, false).unwrap_or_else(|| {
            let names = colormap::ALL.iter().map(|m| m.name).collect::<Vec<_>>().join(", ");
            log_warn!("config", "display.colormap: no colormap '{}' (colormaps: {names}); using Viridis", d.colormap);
            colormap::VIRIDIS
        });
        Viewer {
            waterfall_worker: Worker::new(
                "waterfall",
                |r: &WaterfallReq, c, p| Some((r.clone(), engine::compute_waterfall(r, c, Some(p))?)),
                waker(),
            ),
            demod_worker: Worker::new(
                "demod",
                |r: &DemodReq, c, p| Some((r.clone(), engine::compute_demod(r, c, Some(p))?)),
                waker(),
            ),
            overview_worker: Worker::new("overview", |r, c, p| engine::compute_overview(r, c, Some(p)), waker()),
            file: None,
            path_text: String::new(),
            fp: FormatParams::default(),
            fs: 1e6,
            fc: 0.0,
            samples: 0,
            segment: (-1.0, -1.0),
            seg: (0, 0),
            opened: 0,
            file_start: None,
            status: "No file loaded - type a path in the File box and press Enter (or run: wvt <file>)".into(),
            trunc_warned: false,
            time: View::new(0.0, 1.0),
            freq: View::new(-0.5e6, 0.5e6),
            rel_freq: false,
            nfft: d.fft_size,
            window: d.window,
            overlap_pct: d.overlap_pct,
            max_rows: 1024,
            max_cols: 2048,
            avg: 1,
            db: (d.db_min.unwrap_or(-110.0) as f32, d.db_max.unwrap_or(-20.0) as f32),
            auto_db: d.db_min.is_none() && d.db_max.is_none(),
            colormap,
            density_log: true,
            show_peak: true,
            left_frac: 0.45,
            spec_frac: 0.25,
            level: View::new(-115.0, -10.0),
            fit_level: true,
            demod: Demod::new(),
            show: [true; 4],
            auto_y: [true; 4],
            values: [View::new(-1.0, 1.0); 4],
            plot_height: 0.0,
            show_overview: true,
            show_time_markers: false,
            show_freq_markers: false,
            time_markers: [0.0; 2],
            freq_markers: [0.0; 2],
            points: Points::default(),
            bookmarks: Vec::new(),
            bookmark: None,
            annotations: Vec::new(),
            show_annotations: true,
            longest_annotation: 0,
            image: None,
            waterfall: None,
            demodulated: None,
            overview: None,
            defaults,
            wake,
            analysis: None,
            suppress: None,
        }
    }

    pub fn busy(&self) -> bool {
        self.waterfall_worker.busy() || self.demod_worker.busy() || self.overview_worker.busy()
    }
    /// "computing... 40%  ", or nothing.
    pub fn computing(&self) -> String {
        if !self.busy() {
            return String::new();
        }
        let all = [self.waterfall_worker.progress(), self.demod_worker.progress(), self.overview_worker.progress()];
        let known: Vec<f32> = all.into_iter().flatten().collect();
        if known.is_empty() {
            return "computing...  ".into();
        }
        let mean = known.iter().sum::<f32>() / known.len() as f32;
        format!("computing... {}%  ", ((100.0 * mean) as i32).min(99))
    }

    pub fn tuning(&self) -> Tuning {
        let v = self;
        Tuning {
            fs: v.fs,
            fc: v.fc,
            freq: v.freq,
            freq_markers: v.freq_markers,
            level: v.level,
            db: v.db,
            auto_db: v.auto_db,
        }
    }
    /// Between the file and a live stream.
    pub fn swap_tuning(&mut self, other: &mut Tuning) {
        let t = std::mem::replace(other, self.tuning());
        (self.fs, self.fc, self.freq, self.freq_markers) = (t.fs, t.fc, t.freq, t.freq_markers);
        (self.level, self.db, self.auto_db) = (t.level, t.db, t.auto_db);
    }

    pub fn source(&self) -> Source {
        Source { file: self.file.clone(), fp: self.fp, fs: self.fs, fc: self.fc }
    }

    // --- the file -----------------------------------------------------------
    pub fn path(&self) -> &BStr {
        self.file.as_ref().map_or(BStr::new(b""), |f| f.path())
    }
    /// "wvt - name"
    pub fn title(&self) -> String {
        match &self.file {
            Some(f) => format!("wvt - {}", BStr::new(os::base_name(f.path()))),
            None => "wvt - IQ waveform viewer".into(),
        }
    }
    /// Seconds.
    pub fn begin(&self) -> f64 {
        if self.fs > 0.0 {
            self.seg.0 as f64 / self.fs
        } else {
            0.0
        }
    }
    pub fn end(&self) -> f64 {
        if self.fs > 0.0 {
            self.seg.1 as f64 / self.fs
        } else {
            0.0
        }
    }
    /// The whole file or segment.
    pub fn extent(&self) -> View {
        View::new(self.begin(), self.end())
    }
    pub fn segment_active(&self) -> bool {
        self.file.is_some() && (self.seg.0 > 0 || self.seg.1 < self.samples)
    }
    pub fn band(&self) -> View {
        View::new(self.fc - self.fs / 2.0, self.fc + self.fs / 2.0)
    }

    /// The path in the File box: the open file again when its name is not UTF-8 and did not change.
    pub fn open_typed(&mut self) {
        let typed = self.path_text.clone();
        let same = self.file.is_some() && self.path().to_str_lossy() == typed.as_str();
        let path = if same { self.path().to_owned() } else { typed.into() };
        self.open(&path, &Overrides::default());
    }
    /// A recording, or a session file (issue #76), which opens its recording. The reason of a
    /// failure is in the status and the log.
    pub fn open(&mut self, path: &[u8], o: &Overrides) -> bool {
        if session::is_session_file(path) {
            return self.open_session(os::expand_home(path).as_ref());
        }
        self.open_recording(path, o)
    }
    fn open_recording(&mut self, path: &[u8], o: &Overrides) -> bool {
        let g = guess_meta(path);
        let opened = match (&o.format, g.readable()) {
            (None, Err(e)) => Err(format!("{e}; -f FMT reads it anyway")),
            _ => IqFile::open(&g.data_path),
        };
        let file = match opened {
            Ok(f) => Arc::new(f),
            Err(e) => {
                log_error!("app", "{e}");
                self.status = e;
                return false;
            }
        };
        self.trunc_warned = false;
        self.path_text = g.data_path.to_str_lossy().into_owned();
        g.apply(&mut self.fp);
        if let Some((fmt, big_endian)) = o.format {
            (self.fp.fmt, self.fp.big_endian) = (fmt, big_endian);
        }
        self.fs = o.rate.or(g.rate).unwrap_or(self.fs);
        self.fc = o.fc.or(g.fc).unwrap_or(self.fc);
        if let Some(h) = o.header {
            self.fp.header_bytes = h;
        }
        self.fp.swap_iq |= o.swap_iq;
        let note = match g.source.as_str() {
            "" => "no metadata found - set format / rate below".to_string(),
            s => format!("settings from {s}"),
        };
        log_info!(
            "app",
            "opened {}: {}{}, {} at {}, {} ({note})",
            g.data_path,
            self.fp.fmt.name(),
            if self.fp.big_endian { " big-endian" } else { "" },
            fmt_si(self.fs, "S/s", 6),
            fmt_si(self.fc, "Hz", 9),
            fmt_si(file.size_bytes() as f64, "B", 4)
        );
        self.file = Some(file);
        self.opened += 1;
        self.file_start = Some(g.start_time).filter(|t| *t > 0.0);
        self.bookmarks.clear();
        self.bookmark = None;
        self.set_annotations(g.annotations);
        if !self.annotations.is_empty() {
            log_info!("app", "{} SigMF annotations", self.annotations.len());
        }
        self.seg = (-1, -1); // a new file: log the segment it gets
        let segment = self.source_changed(true);
        self.status = format!("Opened {} ({note})", g.data_path);
        if let Some(s) = segment {
            self.status += &format!(" - {s}");
        } else if self.segment_active() {
            self.status += &format!(" - segment {}", self.segment_text());
        }
        true
    }
    fn segment_text(&self) -> String {
        format!("{} to {}", fmt_si(self.begin(), "s", 6), fmt_si(self.end(), "s", 6))
    }

    /// After a change of the file, the format, the rate or the frequency. Gives a note about
    /// the segment.
    pub fn source_changed(&mut self, reset_view: bool) -> Option<String> {
        self.samples = self.file.as_ref().map_or(0, |f| f.num_samples(&self.fp));
        let note = self.apply_segment();
        if let Some(n) = &note {
            self.status.clone_from(n);
        }
        if reset_view {
            self.reset_time();
            self.freq = self.band();
            self.freq_markers = [self.fc - self.fs / 8.0, self.fc + self.fs / 8.0];
            self.points.clear();
            self.fit_level = true;
        } else if self.samples > 0 {
            self.set_view(self.time.min, self.time.max);
        }
        self.drop_results();
        note
    }
    fn drop_results(&mut self) {
        self.waterfall = None;
        self.image = None;
        self.demodulated = None;
        self.overview = None;
    }
    fn reset_time(&mut self) {
        let e = self.extent();
        self.time = View::new(e.min, if e.span() > 0.0 { e.max } else { e.min + 1.0 });
        self.time_markers = [e.min + e.span() * 0.25, e.min + e.span() * 0.75];
    }
    /// Finds the samples of the segment. One that does not fit the file gives the whole file.
    fn apply_segment(&mut self) -> Option<String> {
        let before = self.seg;
        let mut note = None;
        match segment_range(self.segment.0, self.segment.1, self.fs, self.samples) {
            Ok(r) => {
                self.seg = (r.s0, r.s1);
                // Once, not on each change of the format.
                if let Some(w) = r.warn.filter(|_| self.seg != before) {
                    log_warn!("app", "{w}");
                    note = Some(w);
                }
            }
            Err(e) => {
                log_error!("app", "{e}; using the whole file");
                note = Some(format!("Segment not used: {e}"));
                self.segment = (-1.0, -1.0);
                self.seg = (0, self.samples);
            }
        }
        if self.file.is_some() && self.seg != before {
            if self.segment_active() {
                log_info!(
                    "app",
                    "segment {} ({} of {})",
                    self.segment_text(),
                    fmt_si((self.seg.1 - self.seg.0) as f64, "S", 4),
                    fmt_si(self.samples as f64, "S", 4)
                );
            } else if before.0 >= 0 {
                log_info!("app", "segment: whole file");
            }
        }
        note
    }
    /// Loads only a part of the file; -1 = its start or end. It stays for the next file. A bad
    /// one changes nothing.
    pub fn set_segment(&mut self, t0: f64, t1: f64) -> bool {
        let part = |t: f64| if t < 0.0 { -1.0 } else { t };
        let (t0, t1) = (part(t0), part(t1));
        if let Err(e) = segment_range(t0, t1, self.fs, self.samples) {
            log_error!("app", "{e}");
            self.status = format!("Segment not changed: {e}");
            return false;
        }
        self.segment = (t0, t1);
        if self.file.is_none() {
            self.status = "Segment set for the next file".into();
            return true;
        }
        let note = self.apply_segment();
        self.reset_time();
        self.drop_results();
        self.waterfall_worker.invalidate();
        self.demod_worker.invalidate();
        self.overview_worker.invalidate();
        self.status = match note {
            Some(n) => n,
            None if self.segment_active() => format!("Loaded segment {}", self.segment_text()),
            None => "Loaded the whole file".into(),
        };
        true
    }

    /// The same samples stay in view.
    pub fn set_rate(&mut self, fs: f64) {
        if !(fs > 0.0 && fs.is_finite()) {
            return;
        }
        let (old, fc) = (self.fs, self.fc);
        let time = |t: f64| t * old / fs;
        let freq = |f: f64| fc + (f - fc) * fs / old;
        self.time = View::new(time(self.time.min), time(self.time.max));
        self.freq = View::new(freq(self.freq.min), freq(self.freq.max));
        self.time_markers = self.time_markers.map(time);
        self.points.map(time, freq);
        self.fs = fs;
        self.source_changed(false);
    }
    pub fn set_center(&mut self, fc: f64) {
        let d = fc - self.fc;
        self.freq = self.freq.shift(d);
        self.freq_markers = self.freq_markers.map(|f| f + d);
        self.points.map(|t| t, |f| f + d);
        self.fc = fc;
        self.source_changed(false);
    }
    fn set_annotations(&mut self, all: Vec<SigmfAnnotation>) {
        self.annotations = all;
        self.longest_annotation = self.annotations.iter().filter_map(|a| a.count).max().unwrap_or(0);
    }
    /// This metadata file changed: shows its annotations when it is that of the open recording.
    pub fn reload_annotations(&mut self, meta: &[u8]) {
        let ours = self.file.as_ref().and_then(|f| meta_path(f.path()));
        if ours.is_some_and(|m| m == meta) {
            self.set_annotations(guess_meta(meta).annotations);
        }
        self.show_annotations = true;
    }
    pub fn set_channel(&mut self, offset: f64, bw: f64) {
        self.demod.chan_on = true;
        self.demod.chan.offset = offset;
        self.set_channel_bw(bw);
    }
    pub fn set_channel_bw(&mut self, bw: f64) {
        self.demod.chan.bw = bw.min(self.fs).max(1.0);
    }
    /// The channel on the strongest signal in view, as wide as it is; only its frequency when it
    /// is not clear of the noise.
    pub fn channel_to_peak(&mut self) {
        let Some(w) = &self.waterfall else { return };
        let Some(p) = peak_band(&w.spec_f, &w.spec_avg, self.freq.min, self.freq.max) else { return };
        match p.band {
            Some((lo, hi)) => self.set_channel((lo + hi) / 2.0 - self.fc, 1.25 * (hi - lo)),
            None => self.demod.chan.offset = p.peak_hz - self.fc,
        }
    }

    // --- the view -----------------------------------------------------------
    /// Seconds. It stays inside the segment, and shows at least 4 samples.
    pub fn set_view(&mut self, t0: f64, t1: f64) {
        let e = self.extent();
        let span = (t1 - t0).abs().max(4.0 / self.fs.max(1.0));
        let total = e.span().max(span);
        let start = t0.min(t1).min(e.min + total - span).max(e.min);
        self.time = View::new(start, start + span);
    }
    /// By a part of the view.
    pub fn pan(&mut self, part: f64) {
        let v = self.time.shift(part * self.time.span());
        self.set_view(v.min, v.max);
    }
    pub fn zoom(&mut self, factor: f64) {
        let v = self.time.zoom(self.time.mid(), factor);
        self.set_view(v.min, v.max);
    }
    pub fn show_all(&mut self) {
        self.set_view(self.begin(), self.end());
        self.freq = self.band();
    }
    /// How far a drag can move the time axis.
    pub fn time_limits(&self) -> View {
        let e = self.extent();
        let pad = (e.span() * 0.02).max(1.0 / self.fs.max(1.0));
        View::new(e.min - pad, e.max + pad)
    }
    pub fn add_bookmark(&mut self) {
        let name = format!("B{} @ {}", self.bookmarks.len() + 1, fmt_si(self.time.min, "s", 5));
        self.bookmarks.push(Bookmark { name: name.into(), t0: self.time.min, t1: self.time.max });
        self.bookmark = Some(self.bookmarks.len() - 1);
    }

    // --- the results --------------------------------------------------------
    pub fn set_auto_db(&mut self) {
        if let Some(w) = &self.waterfall {
            let lo = (w.p5 - 3.0).floor();
            self.db = (lo, (w.p999 + 3.0).max(lo + 20.0).ceil());
        }
    }
    /// Asks for what the view needs; a worker starts only when something changed.
    pub fn submit(&self) {
        let (s0, s1) = self.seg;
        if self.file.is_none() || self.samples <= 0 || s1 <= s0 {
            return;
        }
        let src = self.source();
        let from = ((self.time.min * self.fs).floor() as i64).clamp(s0, s1 - 1);
        let to = ((self.time.max * self.fs).ceil() as i64).clamp(from + 1, s1);
        self.waterfall_worker.submit(&WaterfallReq {
            src: src.clone(),
            s0: from,
            s1: to,
            nfft: self.nfft,
            window: self.window,
            overlap: self.overlap_pct / 100.0,
            max_rows: self.max_rows,
            max_cols: self.max_cols,
            avg_per_row: self.avg,
            ..Default::default()
        });
        if self.show.contains(&true) {
            self.demod_worker.submit(&self.demod.request(src.clone(), from, to));
        }
        self.overview_worker.submit(&OverviewReq { src, s0, s1: Some(s1), ..Default::default() });
    }
    /// Computes the waterfall again, after a change that its request does not show.
    pub fn redo_waterfall(&mut self) {
        self.waterfall_worker.invalidate();
    }
    /// Takes the results of the workers. They can be of an earlier view, or of an earlier file.
    pub fn poll(&mut self) {
        if self.file.as_ref().is_some_and(|f| f.truncated()) && !self.trunc_warned {
            self.trunc_warned = true;
            if cfg!(windows) {
                self.status = "The drive of the file went away: the part that wvt cannot read shows as zeros. \
                               Connect the drive and open the file again."
                    .into();
                log_warn!("app", "cannot read {} any more; the part that is lost reads as zeros", self.path());
            } else {
                self.status =
                    "The file got shorter while open: its end shows as zeros. Open it again to see its new length."
                        .into();
                log_warn!("app", "{} got shorter while open; the part past its new end reads as zeros", self.path());
            }
        }
        if let Some((req, res)) = self.waterfall_worker.take() {
            self.take_waterfall(&req, res);
        }
        if let Some(r) = self.demod_worker.take() {
            self.demodulated = Some(r);
        }
        if let Some(r) = self.overview_worker.take() {
            self.overview = Some(r);
        }
    }
    fn is_current(&self, src: &Source) -> bool {
        let same = |a: &Arc<IqFile>, b: &Arc<IqFile>| Arc::ptr_eq(a, b);
        let file = src.file.as_ref().zip(self.file.as_ref()).is_some_and(|(a, b)| same(a, b));
        file && src.fp == self.fp && src.fs == self.fs
    }
    fn take_waterfall(&mut self, req: &WaterfallReq, res: WaterfallRes) {
        self.image = LevelImage::new(res.cols, res.rows, &res.db);
        self.waterfall = Some(res);
        if self.auto_db {
            self.set_auto_db();
        }
        let Some(r) = &self.waterfall else { return };
        let (lo, hi) = self.db;
        let stale = !self.is_current(&req.src);
        // Issue #29: which request the result is for, and the color range it sets.
        log_debug!(
            "app",
            "waterfall result: samples {} to {}, {} x {}, {}, dB range {} to {} ({}){}",
            req.s0,
            req.s1,
            r.rows,
            r.cols,
            if r.gpu { "GPU" } else { "CPU" },
            fmt_f(lo.into(), 0),
            fmt_f(hi.into(), 0),
            self.range_text(),
            if stale { ", FOR A PREVIOUS FILE OR FORMAT" } else { "" }
        );
        if stale {
            log_warn!("app", "waterfall result for a previous file or format was taken");
        }
        if !lo.is_finite() || !hi.is_finite() {
            let g = |v: f32| fmt_g(v.into(), 6);
            log_warn!(
                "app",
                "waterfall dB range is not finite: {} to {} (p5 {}, p99.9 {})",
                g(lo),
                g(hi),
                g(r.p5),
                g(r.p999)
            );
        }
        if self.fit_level {
            self.fit_level = false;
            self.level = View::new(f64::from(lo) - 5.0, f64::from(hi) + 10.0);
            log_info!(
                "app",
                "spectrum of view: Y axis fitted to {} to {} dB (waterfall dB range {} to {}, {})",
                fmt_g(self.level.min, 4),
                fmt_g(self.level.max, 4),
                fmt_g(lo.into(), 4),
                fmt_g(hi.into(), 4),
                self.range_text()
            );
        }
        self.log_spectrum();
    }
    fn range_text(&self) -> &'static str {
        if self.auto_db {
            "auto"
        } else {
            "manual"
        }
    }
    /// Issue #29: how much of the spectrum is inside the axes of its plot.
    fn log_spectrum(&self) {
        let Some(w) = &self.waterfall else { return };
        let g = |v: f64| fmt_g(v, 4);
        let finite: Vec<(f64, f64)> = w
            .spec_f
            .iter()
            .copied()
            .zip(w.spec_avg.iter().copied())
            .filter(|(x, y)| x.is_finite() && y.is_finite())
            .collect();
        let (lo, hi) = finite.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(p.1), b.max(p.1)));
        let in_x = finite.iter().filter(|p| self.freq.contains(p.0));
        let inside = in_x.clone().filter(|p| self.level.contains(p.1)).count();
        let (n, in_x) = (w.spec_f.len(), in_x.count());
        log_debug!(
            "app",
            "spectrum of view: {n} points, {} finite ({} to {} dB), {in_x} in the X range, {inside} inside the plot; \
             plot X {} to {}, Y {} to {} dB",
            finite.len(),
            g(lo),
            g(hi),
            fmt_si(self.freq.min, "Hz", 9),
            fmt_si(self.freq.max, "Hz", 9),
            g(self.level.min),
            g(self.level.max)
        );
        if n > 0 && inside == 0 && EMPTY_WARNINGS.fetch_add(1, Relaxed) < 5 {
            log_warn!(
                "app",
                "spectrum of view is empty: {} of {n} points are finite, {in_x} are in the X range, none inside Y {} to \
                 {} dB (data {} to {} dB)",
                finite.len(),
                g(self.level.min),
                g(self.level.max),
                g(lo),
                g(hi)
            );
        }
    }
    /// The level of the waterfall (dB).
    pub fn level_at(&self, t: f64, f: f64) -> Option<f32> {
        let w = self.waterfall.as_ref()?;
        let cell = |v: f64, lo: f64, hi: f64, n: usize| {
            let k = ((v - lo) / (hi - lo) * n as f64).floor();
            (k >= 0.0 && k < n as f64).then_some(k as usize)
        };
        Some(w.db[cell(t, w.t0, w.t1, w.rows)? * w.cols + cell(f, w.f0, w.f1, w.cols)?])
    }

    // --- sessions (issue #76) -----------------------------------------------
    pub fn session(&self, [analysis, suppress]: [Json; 2]) -> Session {
        let d = &self.demod;
        Session {
            file: os::absolute(self.path()),
            fp: self.fp,
            rate: self.fs,
            fc: self.fc,
            seg0: self.segment.0,
            seg1: self.segment.1,
            t0: self.time.min,
            t1: self.time.max,
            f0: self.freq.min,
            f1: self.freq.max,
            rel_freq: self.rel_freq,
            nfft: self.nfft as i32,
            window: self.window.name().into(),
            overlap_pct: self.overlap_pct,
            avg: self.avg as i32,
            max_rows: self.max_rows as i32,
            max_cols: self.max_cols as i32,
            db_min: tidy(self.db.0),
            db_max: tidy(self.db.1),
            auto_db: self.auto_db,
            colormap: colormap::ALL[self.colormap].name.into(),
            show_peak: self.show_peak,
            left_frac: tidy(self.left_frac),
            spec_frac: tidy(self.spec_frac),
            plot_h: tidy(self.plot_height),
            show_overview: self.show_overview,
            show_iq: self.show[0],
            show_am: self.show[1],
            show_fm: self.show[2],
            show_pm: self.show[3],
            show_annotations: self.show_annotations,
            auto_y: self.auto_y,
            chan_enable: d.chan_on,
            chan_offset: d.chan.offset,
            chan_bw: d.chan.bw,
            taps: d.chan.taps as i32,
            decim: d.chan.decim as i32,
            am_mode: d.am_mode as i32,
            am_smooth: d.am_smooth as i32,
            fm_smooth: d.fm_smooth as i32,
            pm_mode: d.pm_mode as i32,
            pm_smooth: d.pm_smooth as i32,
            fm_relative: d.fm_relative,
            pm_degrees: d.pm_degrees,
            squelch: d.squelch,
            squelch_db: d.squelch_db,
            t_markers: self.show_time_markers,
            f_markers: self.show_freq_markers,
            tm1: self.time_markers[0],
            tm2: self.time_markers[1],
            fm1: self.freq_markers[0],
            fm2: self.freq_markers[1],
            points: self.points.shown,
            pt: self.points.at,
            bookmarks: self.bookmarks.clone(),
            analysis,
            suppress,
            ..Default::default()
        }
    }
    /// `windows`: the state of the Analysis and of the Suppression window.
    pub fn save_session(&self, path: &[u8], overwrite: bool, windows: [Json; 2]) -> Result<(), String> {
        if self.file.is_none() {
            return Err("no file is open".into());
        }
        self.session(windows).save(path, overwrite)
    }
    fn open_session(&mut self, path: &BStr) -> bool {
        let s = match Session::load(path) {
            Ok(s) => s,
            Err(e) => {
                log_error!("app", "{e}");
                self.status = format!("Session not opened: {e}");
                return false;
            }
        };
        let o = Overrides {
            format: Some((s.fp.fmt, s.fp.big_endian)),
            rate: Some(s.rate),
            fc: Some(s.fc),
            header: Some(s.fp.header_bytes),
            swap_iq: s.fp.swap_iq,
        };
        self.segment = (s.seg0, s.seg1);
        let recording = s.recording().to_owned();
        if !self.open_recording(&recording, &o) {
            self.status = format!("Session {path}: {}", self.status);
            return false;
        }
        self.restore(&s);
        self.status = format!("Opened session {path}");
        log_info!("app", "opened session {path}: {recording}");
        true
    }
    /// The state of a session, after its recording is open.
    fn restore(&mut self, s: &Session) {
        let count = |v: i32| usize::try_from(v).unwrap_or(0);
        self.nfft = count(s.nfft);
        if let Some(w) = WindowType::ALL.into_iter().find(|w| w.name().as_bytes() == s.window) {
            self.window = w;
        }
        self.overlap_pct = s.overlap_pct.clamp(0.0, 95.0);
        self.avg = count(s.avg);
        self.max_rows = count(s.max_rows);
        self.max_cols = count(s.max_cols);
        self.db = (s.db_min as f32, s.db_max as f32);
        self.auto_db = s.auto_db;
        self.colormap = colormap::find(&s.colormap, true).unwrap_or(self.colormap);
        self.show_peak = s.show_peak;
        self.left_frac = s.left_frac.clamp(0.1, 0.9) as f32;
        self.spec_frac = s.spec_frac.clamp(0.05, 0.9) as f32;
        self.plot_height = s.plot_h.max(0.0) as f32;
        self.show_overview = s.show_overview;
        self.show_annotations = s.show_annotations;
        self.show = [s.show_iq, s.show_am, s.show_fm, s.show_pm];
        self.auto_y = s.auto_y;
        self.demod = Demod {
            chan_on: s.chan_enable,
            chan: Channel { offset: s.chan_offset, bw: s.chan_bw, taps: count(s.taps), decim: count(s.decim) },
            am_mode: [AmMode::Linear, AmMode::Decibel, AmMode::Normalized][count(s.am_mode).min(2)],
            am_smooth: count(s.am_smooth),
            fm_smooth: count(s.fm_smooth),
            fm_relative: s.fm_relative,
            pm_mode: [PmMode::Wrapped, PmMode::Unwrapped, PmMode::Detrended][count(s.pm_mode).min(2)],
            pm_smooth: count(s.pm_smooth),
            pm_degrees: s.pm_degrees,
            squelch: s.squelch,
            squelch_db: s.squelch_db,
            max_dense: self.demod.max_dense,
        };
        self.set_channel_bw(s.chan_bw);
        (self.show_time_markers, self.show_freq_markers) = (s.t_markers, s.f_markers);
        (self.time_markers, self.freq_markers) = ([s.tm1, s.tm2], [s.fm1, s.fm2]);
        self.points = Points::new(s.points, s.pt);
        (self.analysis, self.suppress) = (Some(s.analysis.clone()), Some(s.suppress.clone()));
        self.bookmarks.clone_from(&s.bookmarks);
        if s.t1 > s.t0 {
            self.set_view(s.t0, s.t1);
        }
        if s.f1 > s.f0 {
            self.freq = View::new(s.f0, s.f1);
        }
        self.rel_freq = s.rel_freq;
    }
}

/// The decimal that a person typed: 0.45, not 0.44999998807907104.
fn tidy(v: f32) -> f64 {
    fmt_g(v.into(), 7).parse().unwrap_or(f64::from(v))
}

/// The value nearest to `t`.
pub fn series_at(s: &Series, t: f64) -> f64 {
    wvt_dsp::measure::nearest_index(&s.t, t).and_then(|i| s.y.get(i)).copied().unwrap_or(f64::NAN)
}
