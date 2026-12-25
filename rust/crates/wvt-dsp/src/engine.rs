//! The waterfall, the channel filter with AM / FM / PM demodulation, and the
//! power overview. The waterfall and large channel filters run on the GPU when
//! it is usable (wvt-gpu). `None` from a function here means cancelled.
use std::f64::consts::{PI, TAU};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Instant;

use wvt_common::num::{fmt_g, fmt_si};
use wvt_common::progress::Progress;
use wvt_common::{log_debug, log_warn};
use wvt_io::format::{Cf32, FormatParams};
use wvt_io::iq_file::IqFile;

use crate::fft::Fft;
use crate::filter::{design_lowpass, make_window, moving_average, WindowType};
use crate::parallel::{parallel_chunks, parallel_map};

pub use crate::worker::Worker;

const EPS: f32 = 1e-20;

pub use wvt_gpu::{CancelFn, ChanJob, SpecJob};

pub fn never() -> bool {
    false
}

/// `a * b + c`, fused where that is one fast instruction (the C++ compilers do
/// the same).
#[inline(always)]
pub fn madd(a: f32, b: f32, c: f32) -> f32 {
    if cfg!(any(target_arch = "aarch64", target_feature = "fma")) {
        a.mul_add(b, c)
    } else {
        a * b + c
    }
}

/// The same in double precision. For values that are then rounded to a whole
/// number: a half has to go the same way as in C++.
#[inline(always)]
pub fn madd64(a: f64, b: f64, c: f64) -> f64 {
    if cfg!(any(target_arch = "aarch64", target_feature = "fma")) {
        a.mul_add(b, c)
    } else {
        a * b + c
    }
}

#[inline(always)]
pub(crate) fn norm(v: Cf32) -> f32 {
    madd(v[0], v[0], v[1] * v[1])
}

// ---------------------------------------------------------------------------
// The source
// ---------------------------------------------------------------------------
#[derive(Debug, Clone)]
pub struct Source {
    pub file: Option<Arc<IqFile>>,
    pub fp: FormatParams,
    pub fs: f64,
    pub fc: f64,
}
impl Default for Source {
    fn default() -> Self {
        Source { file: None, fp: FormatParams::default(), fs: 1e6, fc: 0.0 }
    }
}
/// The same open file, not a file with the same bytes.
impl PartialEq for Source {
    fn eq(&self, o: &Self) -> bool {
        self.file.as_ref().map(Arc::as_ptr) == o.file.as_ref().map(Arc::as_ptr)
            && self.fp == o.fp
            && self.fs == o.fs
            && self.fc == o.fc
    }
}

// ---------------------------------------------------------------------------
// Value checks for the waterfall log (issue #29)
// ---------------------------------------------------------------------------
struct ValStats {
    n: usize,
    nan: usize,
    inf: usize,
    neg: usize,
    zero: usize,
    /// Over the finite values.
    min: f64,
    max: f64,
}
impl ValStats {
    fn new<T: Copy + Into<f64>>(v: &[T]) -> ValStats {
        let mut s =
            ValStats { n: v.len(), nan: 0, inf: 0, neg: 0, zero: 0, min: f64::INFINITY, max: f64::NEG_INFINITY };
        for &x in v {
            let x: f64 = x.into();
            if x.is_nan() {
                s.nan += 1;
            } else if x.is_infinite() {
                s.inf += 1;
            } else {
                s.min = s.min.min(x);
                s.max = s.max.max(x);
                s.neg += usize::from(x < 0.0);
                s.zero += usize::from(x == 0.0);
            }
        }
        s
    }
    fn bad(&self) -> usize {
        self.nan + self.inf
    }
    fn text(&self, unit: &str) -> String {
        let ValStats { n, nan, inf, neg, zero, .. } = self;
        if self.min > self.max {
            return format!("{n} values, none finite, NaN {nan}, inf {inf}");
        }
        let (lo, hi) = (fmt_g(self.min, 4), fmt_g(self.max, 4));
        format!("{n} values, finite {lo} to {hi}{unit}, NaN {nan}, inf {inf}, negative {neg}, zero {zero}")
    }
}

/// The first few warnings show on the console, later ones go to the log file
/// only, so that panning over a bad part of a file does not flood it.
static WF_WARNINGS: AtomicU32 = AtomicU32::new(0);
macro_rules! wf_warn {
    ($($a:tt)*) => {
        if WF_WARNINGS.fetch_add(1, Relaxed) < 5 { log_warn!("waterfall", $($a)*) } else { log_debug!("waterfall", $($a)*) }
    };
}

// ---------------------------------------------------------------------------
// Waterfall
// ---------------------------------------------------------------------------

/// The first sample of FFT `a` of a row (`specFftStart` for the GPU).
pub fn fft_start(j: &SpecJob, row: usize, a: usize) -> i64 {
    let center = madd64(row as f64, j.hop, j.s0) + (a as f64 + 0.5) * j.hop / j.avg as f64;
    center.round() as i64 - (j.n / 2) as i64
}

/// Fills `lin` (rows x cols). False when cancelled.
pub fn spectrogram_cpu(j: &SpecJob, lin: &mut [f32], cancelled: CancelFn) -> bool {
    let (n, per_col) = (j.n, j.n / j.cols);
    let fft = Fft::get(n);
    let aborted = AtomicBool::new(false);
    parallel_chunks(lin, j.cols, 4, |first, part| {
        let mut buf = vec![[0f32; 2]; n];
        let mut pw = vec![0f32; n];
        for (row, out) in (first..).zip(part.chunks_exact_mut(j.cols)) {
            pw.fill(0.0);
            for a in 0..j.avg {
                if (a == 0 || a & 63 == 63) && cancelled() {
                    aborted.store(true, Relaxed);
                    return;
                }
                j.file.read(&j.fp, fft_start(j, row, a), &mut buf);
                for (v, w) in buf.iter_mut().zip(j.win) {
                    *v = [v[0] * w, v[1] * w];
                }
                fft.forward(&mut buf);
                add_shifted(&mut pw, &buf);
            }
            if let Some(p) = j.progress {
                p.add(j.avg as i64);
            }
            let s = j.norm / j.avg as f32;
            for (o, bins) in out.iter_mut().zip(pw.chunks_exact(per_col)) {
                *o = bins.iter().fold(0f32, |m, &p| if m < p { p } else { m }) * s;
            }
        }
    });
    !aborted.into_inner()
}

/// Adds the powers of the bins of an FFT to `pw`, with 0 Hz in the middle.
pub(crate) fn add_shifted(pw: &mut [f32], bins: &[Cf32]) {
    let half = bins.len() / 2;
    let (neg, pos) = pw.split_at_mut(half);
    let (lo, hi) = bins.split_at(half);
    // One bin has no halves.
    for (p, v) in neg.iter_mut().zip(hi).chain(pos.iter_mut().zip(if half == 0 { hi } else { lo })) {
        *p += norm(*v);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WaterfallReq {
    pub src: Source,
    /// The sample range covered by the image.
    pub s0: i64,
    pub s1: i64,
    pub nfft: usize,
    pub window: WindowType,
    /// 0 to 0.95.
    pub overlap: f64,
    pub max_rows: usize,
    pub min_rows: usize,
    pub max_cols: usize,
    /// The minimum of FFTs per row. Zoomed out, rows use as many as cover their slice.
    pub avg_per_row: usize,
}
impl Default for WaterfallReq {
    fn default() -> Self {
        WaterfallReq {
            src: Source::default(),
            s0: 0,
            s1: 0,
            nfft: 1024,
            window: WindowType::BlackmanHarris,
            overlap: 0.5,
            max_rows: 1024,
            min_rows: 128,
            max_cols: 2048,
            avg_per_row: 1,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct WaterfallRes {
    pub rows: usize,
    pub cols: usize,
    /// rows x cols, row 0 = the earliest time.
    pub db: Vec<f32>,
    /// The time extent of the image (s).
    pub t0: f64,
    pub t1: f64,
    /// The frequency extent (absolute Hz).
    pub f0: f64,
    pub f1: f64,
    /// For each column (dB).
    pub spec_f: Vec<f64>,
    pub spec_avg: Vec<f64>,
    pub spec_peak: Vec<f64>,
    /// Percentiles for the automatic color range.
    pub p5: f32,
    pub p50: f32,
    pub p999: f32,
    pub ffts_per_row: usize,
    /// The part of the view's samples inside an FFT (< 1 only past the work budget).
    pub coverage: f64,
    /// Computed on the GPU.
    pub gpu: bool,
}

/// `std::clamp` for a range that can be the wrong way round: `hi` wins.
fn clamp_to(v: i64, lo: i64, hi: i64) -> i64 {
    v.max(lo.min(hi)).min(hi)
}

/// The empty result when the request has no file.
pub fn compute_waterfall(r: &WaterfallReq, cancelled: CancelFn, progress: Option<&Progress>) -> Option<WaterfallRes> {
    let src = &r.src;
    let mut res = WaterfallRes { p5: -100.0, p50: -80.0, ffts_per_row: 1, coverage: 1.0, ..Default::default() };
    let Some(file) = &src.file else {
        log_debug!("waterfall", "no file: empty result");
        return Some(res);
    };
    let start = Instant::now();
    let n = if r.nfft.is_power_of_two() { r.nfft } else { 1024 };
    let nf = n as f64;
    let span = (r.s1 - r.s0).max(1);

    let hop_user = (nf * (1.0 - r.overlap.clamp(0.0, 0.95))).max(1.0);
    let rows = clamp_to((span as f64 / hop_user).ceil() as i64, r.min_rows as i64, r.max_rows as i64).max(1) as usize;
    let hop = span as f64 / rows as f64;
    let cols = n.min(r.max_cols.max(16));
    // Each row averages enough FFTs, at most the nominal hop apart, to cover its
    // whole time slice. Spacing them wider would skip samples, and short pulses
    // falling between FFTs would strobe. A budget caps the work for very wide
    // views; past it, coverage drops below 100 %.
    const MAX_INPUT_SAMPLES: f64 = 256e6;
    let needed = (hop / hop_user).ceil().min(1e9);
    let avg_for = |samples: f64| {
        let budget = (samples / (rows as f64 * nf)).floor().max(1.0);
        (needed.min(budget) as usize).max(r.avg_per_row.clamp(1, 64))
    };

    res.rows = rows;
    res.cols = cols;
    res.t0 = r.s0 as f64 / src.fs;
    res.t1 = r.s1 as f64 / src.fs;
    let bin_hz = src.fs / nf;
    let half = (n / 2) as f64;
    res.f0 = src.fc + (-half - 0.5) * bin_hz;
    res.f1 = src.fc + (half - 0.5) * bin_hz;

    let win = make_window(r.window, n);
    let wsum: f64 = win.iter().map(|&w| f64::from(w)).sum();
    let mut lin = vec![0f32; rows * cols];
    let norm = (1.0 / (wsum * wsum)) as f32;
    let job = |avg| {
        // Also after the GPU failed.
        if let Some(p) = progress {
            p.reset((rows * avg) as i64);
        }
        SpecJob { file, fp: src.fp, s0: r.s0 as f64, hop, rows, avg, n, cols, win: &win, norm, progress }
    };
    let limits = wvt_gpu::limits();
    let mut avg = avg_for(limits.spec_budget);
    if wvt_gpu::spectrogram_usable() && (rows * avg) as f64 * nf >= limits.spec_min_input {
        match wvt_gpu::spectrogram(&job(avg), &mut lin, cancelled) {
            wvt_gpu::Status::Done => res.gpu = true,
            wvt_gpu::Status::Cancelled => return None,
            _ => {}
        }
    }
    if !res.gpu {
        avg = avg_for(MAX_INPUT_SAMPLES);
        if !spectrogram_cpu(&job(avg), &mut lin, cancelled) {
            return None;
        }
    }
    if cancelled() {
        return None;
    }
    let side = if res.gpu { "GPU" } else { "CPU" };
    res.ffts_per_row = avg;
    res.coverage = (avg as f64 * nf / hop).min(1.0);
    log_debug!(
        "waterfall",
        "{side}: samples {} to {} of {} ({}), {} fs, {} fc, N {n}, {rows} rows x {cols} cols, hop {hop:.1}, {avg} FFTs per row, \
         coverage {:.1} %, FFT input {}",
        r.s0,
        r.s1,
        file.num_samples(&src.fp),
        fmt_si(span as f64 / src.fs.max(1.0), "s", 4),
        fmt_si(src.fs, "S/s", 4),
        fmt_si(src.fc, "Hz", 9),
        res.coverage * 100.0,
        fmt_si(rows as f64 * nf * avg as f64, "S", 3)
    );
    let ls = ValStats::new(&lin);
    log_debug!("waterfall", "row powers (linear): {}", ls.text(""));
    if ls.bad() + ls.neg > 0 {
        wf_warn!(
            "row powers have {} NaN, {} infinite and {} negative values ({side}): the spectrum of view is NaN or infinite \
             in those columns",
            ls.nan,
            ls.inf,
            ls.neg
        );
    }
    res.db = lin.iter().map(|v| 10.0 * (v + EPS).log10()).collect();

    // The average and peak spectrum over the rows.
    let col_hz = (res.f1 - res.f0) / cols as f64;
    res.spec_f = (0..cols).map(|c| res.f0 + (c as f64 + 0.5) * col_hz).collect();
    res.spec_avg = vec![0.0; cols];
    res.spec_peak = vec![0.0; cols];
    for row in lin.chunks_exact(cols) {
        for ((&v, a), p) in row.iter().zip(&mut res.spec_avg).zip(&mut res.spec_peak) {
            *a += f64::from(v);
            *p = p.max(f64::from(v));
        }
    }
    let eps = f64::from(EPS);
    res.spec_avg.iter_mut().for_each(|v| *v = 10.0 * (*v / rows as f64 + eps).log10());
    res.spec_peak.iter_mut().for_each(|v| *v = 10.0 * (*v + eps).log10());
    let a = ValStats::new(&res.spec_avg);
    log_debug!(
        "waterfall",
        "spectrum of view: {cols} points, {} to {}; average {}; peak {}",
        fmt_si(res.spec_f[0], "Hz", 9),
        fmt_si(res.spec_f[cols - 1], "Hz", 9),
        a.text(" dB"),
        ValStats::new(&res.spec_peak).text(" dB")
    );
    if a.bad() == a.n {
        wf_warn!(
            "spectrum of view: no finite average value (NaN {}, inf {} of {}): the plot is empty",
            a.nan,
            a.inf,
            a.n
        );
    } else if a.bad() > 0 {
        wf_warn!("spectrum of view: {} of {} average values are not finite", a.bad(), a.n);
    }

    // Percentiles on a subsample, for the automatic range.
    let total = res.db.len();
    let mut sample: Vec<f32> = res.db.iter().copied().step_by((total / 200_000).max(1)).collect();
    let ss = ValStats::new(&sample);
    let mut pct = |p: f64| {
        let k = (p * (sample.len() - 1) as f64) as usize;
        *sample.select_nth_unstable_by(k, f32::total_cmp).1
    };
    (res.p5, res.p50, res.p999) = (pct(0.05), pct(0.5), pct(0.999));
    log_debug!(
        "waterfall",
        "auto range from {} of {total} pixels: p5 {:.1}, p50 {:.1}, p99.9 {:.1} dB (pixels: {})",
        ss.n,
        res.p5,
        res.p50,
        res.p999,
        ss.text(" dB")
    );
    if ss.bad() > 0 || !res.p5.is_finite() || !res.p999.is_finite() {
        wf_warn!(
            "auto range: {} NaN and {} infinite pixels in the sample; p5 {}, p99.9 {}",
            ss.nan,
            ss.inf,
            fmt_g(res.p5.into(), 6),
            fmt_g(res.p999.into(), 6)
        );
    }
    log_debug!("waterfall", "done in {:.0} ms", start.elapsed().as_secs_f64() * 1e3);
    Some(res)
}

// ---------------------------------------------------------------------------
// The channel filter
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Channel {
    /// Hz from the center frequency of the file.
    pub offset: f64,
    /// Hz.
    pub bw: f64,
    /// 0 = automatic.
    pub taps: usize,
    pub decim: usize,
}
impl Default for Channel {
    fn default() -> Self {
        Channel { offset: 0.0, bw: 100e3, taps: 0, decim: 0 }
    }
}

/// The taps and the decimation that a channel uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChanDesign {
    pub decim: usize,
    pub taps: usize,
}

fn chan_bw(c: &Channel, fs: f64) -> f64 {
    c.bw.max(fs * 1e-5).min(fs)
}

pub fn chan_design(chan: Option<&Channel>, fs: f64) -> ChanDesign {
    let Some(c) = chan else { return ChanDesign { decim: 1, taps: 0 } };
    let bw = chan_bw(c, fs);
    ChanDesign {
        decim: if c.decim > 0 { c.decim } else { ((fs / (2.0 * bw)).floor() as usize).max(1) },
        taps: if c.taps > 0 { c.taps } else { ((12.0 * fs / bw).round() as usize).clamp(15, 8191) } | 1,
    }
}

/// The sum of h\[m\] x\[m\], in 8 lanes.
#[inline]
fn fir(h: &[f32], x: &[Cf32]) -> Cf32 {
    const L: usize = 8;
    let (mut re, mut im) = ([0f32; L], [0f32; L]);
    let (hc, xc) = (h.chunks_exact(L), x.chunks_exact(L));
    let mut out = [0f32; 2];
    for (h, x) in hc.remainder().iter().zip(xc.remainder()) {
        out = [madd(*h, x[0], out[0]), madd(*h, x[1], out[1])];
    }
    for (h, x) in hc.zip(xc) {
        for l in 0..L {
            re[l] = madd(h[l], x[l][0], re[l]);
            im[l] = madd(h[l], x[l][1], im[l]);
        }
    }
    [out[0] + re.iter().sum::<f32>(), out[1] + im.iter().sum::<f32>()]
}

/// Fills `y`. `threaded` = false runs on this thread only. False when cancelled.
pub fn channelize_cpu(job: &ChanJob, y: &mut [Cf32], cancelled: CancelFn, threaded: bool) -> bool {
    if y.is_empty() {
        return true;
    }
    let min_chunk = |n| if threaded { n } else { usize::MAX };
    let (taps, d) = (job.h.len(), job.decim);
    let mut x = vec![[0f32; 2]; (y.len() - 1) * d + taps];
    job.file.read(&job.fp, job.in_start, &mut x);
    if cancelled() {
        return false;
    }
    if job.frac != 0.0 {
        const BLOCK: usize = 4096;
        let (ss, sc) = (-TAU * job.frac).sin_cos();
        parallel_chunks(&mut x, BLOCK, min_chunk(1), |first, part| {
            for (c, block) in (first..).zip(part.chunks_mut(BLOCK)) {
                let cyc = (job.frac * (job.in_start + (c * BLOCK) as i64) as f64) % 1.0;
                let (mut im, mut re) = (-TAU * cyc).sin_cos();
                for v in block {
                    let (rr, ri) = (re as f32, im as f32);
                    *v = [madd(v[0], rr, -(v[1] * ri)), madd(v[0], ri, v[1] * rr)];
                    (re, im) = (re * sc - im * ss, re * ss + im * sc);
                }
            }
        });
    }
    if cancelled() {
        return false;
    }
    let aborted = AtomicBool::new(false);
    parallel_chunks(y, 1, min_chunk(2048), |first, part| {
        for (j, o) in (first..).zip(part.iter_mut()) {
            if j & 8191 == 0 && cancelled() {
                aborted.store(true, Relaxed);
                return;
            }
            *o = fir(job.h, &x[j * d..j * d + taps]);
        }
        if let Some(p) = job.progress {
            p.add(part.len() as i64);
        }
    });
    !aborted.into_inner()
}

/// The complex output of the channel filter, or the file's samples without one
/// (issue #111). Output j sits at input sample j * `decim()`, so reads at any j
/// agree with each other and with the time plots.
pub struct ChannelReader {
    src: Source,
    chan: Option<Channel>,
    design: ChanDesign,
    h: Vec<f32>,
}

impl ChannelReader {
    pub fn new(src: &Source, chan: Option<Channel>) -> ChannelReader {
        let design = chan_design(chan.as_ref(), src.fs);
        let h = chan.map_or(Vec::new(), |c| design_lowpass(design.taps, 0.5 * chan_bw(&c, src.fs) / src.fs));
        ChannelReader { src: src.clone(), chan, design, h }
    }
    pub fn source(&self) -> &Source {
        &self.src
    }
    pub fn filtered(&self) -> bool {
        self.chan.is_some()
    }
    pub fn decim(&self) -> i64 {
        self.design.decim as i64
    }
    pub fn taps(&self) -> usize {
        self.design.taps
    }
    pub fn rate(&self) -> f64 {
        self.src.fs / self.design.decim as f64
    }
    /// What 0 Hz of the output is (absolute Hz).
    pub fn center(&self) -> f64 {
        self.src.fc + self.chan.map_or(0.0, |c| c.offset)
    }
    /// The first output at or after input sample `s`.
    pub fn out_index(&self, s: i64) -> i64 {
        // Truncates toward 0 for s < 0, which is up.
        if s >= 0 {
            (s + self.decim() - 1) / self.decim()
        } else {
            s / self.decim()
        }
    }
    pub fn time_of(&self, j: f64) -> f64 {
        j * self.decim() as f64 / self.src.fs
    }
    /// Reads the outputs from `j` into `y`. False when cancelled. `threaded` =
    /// false runs on this thread only (for callers that are already parallel).
    #[must_use]
    pub fn read(
        &self,
        j: i64,
        y: &mut [Cf32],
        cancelled: CancelFn,
        threaded: bool,
        progress: Option<&Progress>,
    ) -> bool {
        let Some(file) = &self.src.file else {
            y.fill([0.0; 2]);
            return true;
        };
        let Some(c) = &self.chan else {
            file.read(&self.src.fp, j, y);
            if let Some(p) = progress {
                p.add(y.len() as i64);
            }
            return !cancelled();
        };
        let job = ChanJob {
            file,
            fp: self.src.fp,
            in_start: j * self.decim() - (self.h.len() / 2) as i64,
            decim: self.design.decim,
            frac: c.offset / self.src.fs,
            h: &self.h,
            progress,
        };
        // The GPU pays off only on large jobs (a few ms of work for the CPU).
        let macs = y.len() as f64 * self.h.len() as f64;
        if threaded && macs >= wvt_gpu::limits().chan_min_macs && wvt_gpu::channel_usable() {
            let before = progress.map(Progress::done);
            match wvt_gpu::channelize(&job, y, cancelled) {
                wvt_gpu::Status::Done => return !cancelled(),
                wvt_gpu::Status::Cancelled => return false,
                _ => progress.zip(before).into_iter().for_each(|(p, n)| p.set_done(n)),
            }
        }
        channelize_cpu(&job, y, cancelled, threaded) && !cancelled()
    }
}

// ---------------------------------------------------------------------------
// Demodulation
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AmMode {
    #[default]
    Linear,
    Decibel,
    Normalized,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PmMode {
    Wrapped,
    #[default]
    Unwrapped,
    /// Without the line that fits best (a carrier offset).
    Detrended,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DemodReq {
    pub src: Source,
    pub s0: i64,
    pub s1: i64,
    pub chan: Option<Channel>,
    pub am_mode: AmMode,
    pub am_smooth: usize,
    pub fm_smooth: usize,
    /// Relative to the channel center, not to the center frequency.
    pub fm_relative: bool,
    pub pm_mode: PmMode,
    pub pm_smooth: usize,
    pub pm_degrees: bool,
    /// Blanks FM and PM where the power is below this (dB).
    pub squelch_db: Option<f64>,
    /// More outputs than this: sparse mode.
    pub max_dense: i64,
    pub display_points: usize,
}
impl Default for DemodReq {
    fn default() -> Self {
        DemodReq {
            src: Source::default(),
            s0: 0,
            s1: 0,
            chan: None,
            am_mode: AmMode::Linear,
            am_smooth: 1,
            fm_smooth: 1,
            fm_relative: false,
            pm_mode: PmMode::Unwrapped,
            pm_smooth: 1,
            pm_degrees: false,
            squelch_db: None,
            max_dense: 4_000_000,
            display_points: 3000,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Series {
    pub t: Vec<f64>,
    pub y: Vec<f64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Stats {
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    /// About the mean.
    pub rms: f64,
    pub n: i64,
}

#[derive(Debug, Clone, Default)]
pub struct DemodRes {
    pub i: Series,
    pub q: Series,
    pub am: Series,
    pub fm: Series,
    pub pm: Series,
    pub pwr: Series,
    pub s_i: Stats,
    pub s_am: Stats,
    pub s_fm: Stats,
    pub s_pm: Stats,
    pub s_pwr: Stats,
    /// (max - min) / (max + min) of the linear envelope.
    pub am_index: f64,
    pub out_rate: f64,
    pub decim: usize,
    pub taps: usize,
    pub sparse: bool,
    pub n_out: i64,
}

/// The order of the traces below.
const TRACES: usize = 7;
const AM_LIN: usize = 6;

struct Traces {
    t: Vec<f64>,
    /// I, Q, AM, FM, PM, power, linear AM.
    y: [Vec<f32>; TRACES],
}

/// Outputs \[ja, jb) of the channel, demodulated. Everything is indexed by the
/// absolute sample number, so results don't shift when the view pans.
fn process_range(
    r: &DemodReq,
    rd: &ChannelReader,
    ja: i64,
    jb: i64,
    cancelled: CancelFn,
    threaded: bool,
    progress: Option<&Progress>,
) -> Option<Traces> {
    let len = (jb - ja).max(0) as usize;
    // One more sample in front, for the FM difference.
    let mut y = vec![[0f32; 2]; len + 1];
    if let Some(p) = progress {
        p.reset(y.len() as i64);
    }
    if len > 0 && (!rd.read(ja - 1, &mut y, cancelled, threaded, progress) || cancelled()) {
        return None;
    }
    let fm_scale = (rd.rate() / TAU) as f32;
    let fm_offset = if r.fm_relative { 0.0 } else { r.chan.map_or(0.0, |c| c.offset as f32) };
    let t = (0..len as i64).map(|k| ((ja + k) * rd.decim()) as f64 / r.src.fs).collect();
    let min_chunk = if threaded { 1 << 14 } else { usize::MAX };
    // f(the sample before, the sample) of each output.
    let trace = |f: &(dyn Fn(&mut [f32], &[Cf32]) + Sync)| {
        let mut out = vec![0f32; len];
        parallel_chunks(&mut out, 1, min_chunk, |first, part| f(part, &y[first..=first + part.len()]));
        out
    };
    fn each(out: &mut [f32], y: &[Cf32], f: impl Fn(Cf32, Cf32) -> f32) {
        out.iter_mut().zip(y.windows(2)).for_each(|(o, w)| *o = f(w[0], w[1]));
    }
    let i = trace(&|o, y| each(o, y, |_, v| v[0]));
    let q = trace(&|o, y| each(o, y, |_, v| v[1]));
    let mut pwr = trace(&|o, y| each(o, y, |_, v| norm(v)));
    let mut env: Vec<f32> = pwr.iter().map(|p| p.sqrt()).collect();
    let mut pm = trace(&|o, y| each(o, y, |_, v| v[1].atan2(v[0])));
    let mut fm = trace(&|o, y| {
        each(o, y, |p, a| {
            // a conj(p)
            let re = madd(a[0], p[0], a[1] * p[1]);
            let im = madd(a[1], p[0], -(a[0] * p[1]));
            madd(im.atan2(re), fm_scale, fm_offset)
        })
    });

    moving_average(&mut env, r.am_smooth);
    let am = match r.am_mode {
        AmMode::Linear => env.clone(),
        AmMode::Decibel => env.iter().map(|v| 20.0 * (v + 1e-10).log10()).collect(),
        AmMode::Normalized => {
            let mean = (env.iter().map(|&v| f64::from(v)).sum::<f64>() / len.max(1) as f64) as f32;
            env.iter().map(|v| if mean > 0.0 { v / mean - 1.0 } else { 0.0 }).collect()
        }
    };

    if r.pm_mode != PmMode::Wrapped {
        unwrap_phase(&mut pm);
    }
    if r.pm_mode == PmMode::Detrended {
        detrend(&mut pm);
    }
    moving_average(&mut pm, r.pm_smooth);
    if r.pm_degrees {
        pm.iter_mut().for_each(|v| *v *= (180.0 / PI) as f32);
    }
    moving_average(&mut fm, r.fm_smooth);

    if let Some(db) = r.squelch_db {
        let mut p = pwr.clone();
        moving_average(&mut p, r.fm_smooth.max(8));
        let thr = 10f64.powf(db / 10.0) as f32;
        for ((p, f), m) in p.iter().zip(&mut fm).zip(&mut pm) {
            if *p < thr {
                (*f, *m) = (f32::NAN, f32::NAN);
            }
        }
    }
    parallel_chunks(&mut pwr, 1, min_chunk, |_, part| {
        part.iter_mut().for_each(|v| *v = 10.0 * (*v + EPS).log10());
    });
    Some(Traces { t, y: [i, q, am, fm, pm, pwr, env] })
}

fn unwrap_phase(pm: &mut [f32]) {
    use std::f32::consts::{PI, TAU};
    let Some(&first) = pm.first() else { return };
    let (mut acc, mut prev) = (0f64, first);
    for v in pm {
        let mut d = *v - prev;
        if d > PI {
            d -= TAU;
        } else if d < -PI {
            d += TAU;
        }
        acc += f64::from(d);
        prev = *v;
        *v = acc as f32 + first;
    }
}

/// Removes the least-squares line.
fn detrend(y: &mut [f32]) {
    if y.len() < 2 {
        return;
    }
    let (mut sx, mut sy, mut sxx, mut sxy) = (0f64, 0f64, 0f64, 0f64);
    for (k, &v) in y.iter().enumerate() {
        let (x, v) = (k as f64, f64::from(v));
        sx += x;
        sy += v;
        sxx += x * x;
        sxy += x * v;
    }
    let n = y.len() as f64;
    let den = n * sxx - sx * sx;
    let b = if den != 0.0 { (n * sxy - sx * sy) / den } else { 0.0 };
    let a = (sy - b * sx) / n;
    for (k, v) in y.iter_mut().enumerate() {
        *v = (f64::from(*v) - (a + b * k as f64)) as f32;
    }
}

impl Series {
    /// Adds at most 2 * `points` points: the min and max of each bucket in time
    /// order, so that the visual envelope is exact.
    fn push_reduced(&mut self, t: &[f64], y: &[f32], points: usize) {
        let n = y.len();
        if n <= 2 * points {
            self.t.extend_from_slice(t);
            self.y.extend(y.iter().map(|&v| f64::from(v)));
            return;
        }
        for b in 0..points {
            let (a, e) = (n * b / points, n * (b + 1) / points);
            let mut ends: Option<(usize, usize)> = None;
            for (k, v) in (a..).zip(&y[a..e]).filter(|(_, v)| v.is_finite()) {
                let (lo, hi) = ends.get_or_insert((k, k));
                if *v < y[*lo] {
                    *lo = k;
                }
                if *v > y[*hi] {
                    *hi = k;
                }
            }
            let Some((lo, hi)) = ends else {
                self.t.push(t[a]);
                self.y.push(f64::NAN);
                continue;
            };
            let (f, g) = (lo.min(hi), lo.max(hi));
            self.t.push(t[f]);
            self.y.push(y[f].into());
            if g != f {
                self.t.push(t[g]);
                self.y.push(y[g].into());
            }
        }
    }
}

struct StatAcc {
    sum: f64,
    sum2: f64,
    min: f64,
    max: f64,
    n: i64,
}
impl Default for StatAcc {
    fn default() -> Self {
        StatAcc { sum: 0.0, sum2: 0.0, min: f64::INFINITY, max: f64::NEG_INFINITY, n: 0 }
    }
}
impl StatAcc {
    fn add(&mut self, v: &[f32]) {
        for v in v.iter().filter(|v| v.is_finite()).map(|&v| f64::from(v)) {
            self.sum += v;
            self.sum2 += v * v;
            self.min = self.min.min(v);
            self.max = self.max.max(v);
            self.n += 1;
        }
    }
    fn merge(&mut self, o: &StatAcc) {
        self.sum += o.sum;
        self.sum2 += o.sum2;
        self.min = self.min.min(o.min);
        self.max = self.max.max(o.max);
        self.n += o.n;
    }
    fn stats(&self) -> Stats {
        if self.n == 0 {
            return Stats::default();
        }
        let n = self.n as f64;
        let mean = self.sum / n;
        let rms = (self.sum2 / n - mean * mean).max(0.0).sqrt();
        Stats { min: self.min, max: self.max, mean, rms, n: self.n }
    }
}

/// The reduced traces and their statistics.
#[derive(Default)]
struct Reduced {
    s: [Series; AM_LIN],
    acc: [StatAcc; TRACES],
}
impl Reduced {
    fn new(c: &Traces, points: usize) -> Reduced {
        let mut r = Reduced::default();
        for (s, y) in r.s.iter_mut().zip(&c.y) {
            s.push_reduced(&c.t, y, points);
        }
        for (a, y) in r.acc.iter_mut().zip(&c.y) {
            a.add(y);
        }
        r
    }
    fn append(&mut self, o: &Reduced) {
        for (s, o) in self.s.iter_mut().zip(&o.s) {
            s.t.extend_from_slice(&o.t);
            s.y.extend_from_slice(&o.y);
        }
        for (a, o) in self.acc.iter_mut().zip(&o.acc) {
            a.merge(o);
        }
    }
}

pub fn compute_demod(r: &DemodReq, cancelled: CancelFn, progress: Option<&Progress>) -> Option<DemodRes> {
    if r.src.file.is_none() || r.s1 <= r.s0 {
        return Some(DemodRes { decim: 1, ..Default::default() });
    }
    let rd = ChannelReader::new(&r.src, r.chan);
    let d = rd.decim();
    // Not `out_index`: before the start of the file this is one output later.
    let ja = (r.s0 + d - 1) / d;
    let jb = ((r.s1 + d - 1) / d).max(ja + 1);
    let n_out = jb - ja;
    let points = r.display_points.max(100);

    // Dense processing holds the whole input span in memory: about 256 MB at most.
    const MAX_DENSE_INPUT: i64 = 32_000_000;
    let sparse = n_out > r.max_dense || n_out * d > MAX_DENSE_INPUT;
    let all = if sparse {
        // A short block at each display bucket, down to its min and max. The
        // buckets run in parallel, each one on one thread.
        let block = (r.max_dense / points as i64).clamp(64, 8192);
        if let Some(p) = progress {
            p.reset(points as i64);
        }
        let parts = parallel_map(points, 8, |range| {
            let mut out = Reduced::default();
            for b in range {
                if cancelled() {
                    return None;
                }
                let a = ja + (i128::from(n_out) * b as i128 / points as i128) as i64;
                out.append(&Reduced::new(&process_range(r, &rd, a, jb.min(a + block), cancelled, false, None)?, 1));
                if let Some(p) = progress {
                    p.add(1);
                }
            }
            Some(out)
        });
        let mut all = Reduced::default();
        for p in parts {
            all.append(&p?);
        }
        all
    } else {
        Reduced::new(&process_range(r, &rd, ja, jb, cancelled, true, progress)?, points)
    };
    let stats = all.acc.map(|a| a.stats());
    let env = stats[AM_LIN];
    let [i, q, am, fm, pm, pwr] = all.s;
    Some(DemodRes {
        i,
        q,
        am,
        fm,
        pm,
        pwr,
        s_i: stats[0],
        s_am: stats[2],
        s_fm: stats[3],
        s_pm: stats[4],
        s_pwr: stats[5],
        am_index: if env.max + env.min > 0.0 { (env.max - env.min) / (env.max + env.min) } else { 0.0 },
        out_rate: rd.rate(),
        decim: d as usize,
        taps: rd.taps(),
        sparse,
        n_out,
    })
}

// ---------------------------------------------------------------------------
// The power overview (for the navigation strip)
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, PartialEq)]
pub struct OverviewReq {
    pub src: Source,
    pub s0: i64,
    /// `None`: to the end of the file.
    pub s1: Option<i64>,
    pub points: usize,
}
impl Default for OverviewReq {
    fn default() -> Self {
        OverviewReq { src: Source::default(), s0: 0, s1: None, points: 2000 }
    }
}
/// `mean` and `peak` in dBFS.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OverviewRes {
    pub t: Vec<f64>,
    pub mean: Vec<f64>,
    pub peak: Vec<f64>,
}

pub fn compute_overview(r: &OverviewReq, cancelled: CancelFn, progress: Option<&Progress>) -> Option<OverviewRes> {
    let Some(file) = &r.src.file else { return Some(OverviewRes::default()) };
    let total = file.num_samples(&r.src.fp);
    let base = r.s0.clamp(0, total);
    let n = r.s1.map_or(total, |s| s.min(total)) - base;
    if n <= 0 {
        return Some(OverviewRes::default());
    }
    let points = (r.points as i64).min(n);
    if let Some(p) = progress {
        p.reset(points);
    }
    let at = |b: i64| base + (i128::from(n) * i128::from(b) / i128::from(points)) as i64;
    let parts = parallel_map(points as usize, 16, |range| {
        // At most 4 short probes spread over each bucket.
        const PROBE: i64 = 2048;
        let mut buf = [[0f32; 2]; PROBE as usize];
        let mut out = Vec::with_capacity(range.len());
        for b in range.start as i64..range.end as i64 {
            if b & 31 == 0 && cancelled() {
                return None;
            }
            let (a, e) = (at(b), at(b + 1));
            let (mut sum, mut peak, mut count) = (0f64, 0f64, 0i64);
            let probes = if e - a > 4 * PROBE { 4 } else { 1 };
            for k in 0..probes {
                let start = a + (e - a) * k / probes;
                let len = PROBE.min(e - start);
                let buf = &mut buf[..len as usize];
                file.read(&r.src.fp, start, buf);
                for &v in buf.iter() {
                    let p = f64::from(norm(v));
                    sum += p;
                    peak = peak.max(p);
                }
                count += len;
            }
            let eps = f64::from(EPS);
            let mean = sum / count.max(1) as f64;
            out.push([(a + e) as f64 * 0.5 / r.src.fs, 10.0 * (mean + eps).log10(), 10.0 * (peak + eps).log10()]);
        }
        if let Some(p) = progress {
            p.add(out.len() as i64);
        }
        Some(out)
    });
    let mut res = OverviewRes::default();
    for p in parts {
        for [t, mean, peak] in p? {
            res.t.push(t);
            res.mean.push(mean);
            res.peak.push(peak);
        }
    }
    Some(res)
}

// ---------------------------------------------------------------------------
// The time segment of a file (issue #16)
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SegmentRange {
    pub s0: i64,
    pub s1: i64,
    pub warn: Option<String>,
}
impl SegmentRange {
    pub fn is_whole(&self, n: i64) -> bool {
        self.s0 == 0 && self.s1 == n
    }
}

/// Turns a segment typed in seconds into samples \[s0, s1) of a file with `n`
/// samples at rate `fs`. A negative `t0` means the file start, a negative `t1`
/// the file end. An end past the file end is clamped, and `warn` says so.
/// On `Err` (why the segment is bad), use the whole file.
pub fn segment_range(t0: f64, t1: f64, fs: f64, n: i64) -> Result<SegmentRange, String> {
    let secs = |t: f64| fmt_si(t, "s", 6);
    if t0 >= 0.0 && t1 >= 0.0 && t1 <= t0 {
        return Err(format!("segment end {} must be after its start {}", secs(t1), secs(t0)));
    }
    let whole = SegmentRange { s0: 0, s1: n.max(0), warn: None };
    if n <= 0 || fs.is_nan() || fs <= 0.0 {
        return Ok(whole);
    }
    let dur = secs(n as f64 / fs);
    let s0 = if t0 < 0.0 { 0 } else { (t0 * fs).round() as i64 };
    let mut s1 = if t1 < 0.0 { n } else { (t1 * fs).round() as i64 };
    if s0 >= n {
        return Err(format!("segment start {} is past the end of the file ({dur})", secs(t0)));
    }
    let mut warn = None;
    if s1 > n {
        warn = Some(format!("segment end {} is past the end of the file, using the end ({dur})", secs(t1)));
        s1 = n;
    }
    if s1 <= s0 {
        return Err(format!("segment {} to {} is shorter than one sample", secs(t0), secs(t1)));
    }
    Ok(SegmentRange { s0, s1, warn })
}
