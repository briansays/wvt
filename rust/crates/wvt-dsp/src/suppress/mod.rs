//! Suppression of the signals that match RF parameters (issue #161):
//!
//! 1. [`scan`]: signal detection on a time range and a band of a file, at the
//!    full rate, and the picture of its spectrogram;
//! 2. [`Rules`] and [`boxes`]: the signals that the rules select, as
//!    time-frequency boxes;
//! 3. [`Suppressor`]: the file's samples with the boxes attenuated;
//! 4. [`preview`] (instant, on the picture) and [`render`] (the true result, as
//!    the same picture) for the before / after view.
use std::sync::Arc;

use crate::detect::Detection;

mod filter;
mod mask;
mod scan;
mod settings;

pub use filter::{gap_box, Suppressor, Tone, MAX_GAP};
pub use mask::Mask;
pub use scan::{preview, render, scan, RenderReq, RenderRes, ScanReq, ScanRes};
pub use settings::Settings;

/// The core:generator of the annotations of the suppressed signals in an export.
pub const GENERATOR: &str = "wvt suppress";

/// One parameter of a rule: the signals with lo <= value <= hi. Off: any value.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Range {
    pub on: bool,
    pub lo: f64,
    pub hi: f64,
}
impl Range {
    pub fn new(lo: f64, hi: f64) -> Range {
        Range { on: true, lo, hi }
    }
    pub fn has(&self, v: f64) -> bool {
        !self.on || (v >= self.lo && v <= self.hi)
    }
}

/// A signal matches when each parameter that is on has its value in range. With
/// none on, every signal matches.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rules {
    /// The center frequency (absolute Hz).
    pub freq: Range,
    /// Hz.
    pub bw: Range,
    /// s.
    pub dur: Range,
    /// The mean power (dBFS).
    pub power: Range,
    /// dB.
    pub snr: Range,
    /// The signal starts in it (s, file time).
    pub time: Range,
    /// The spectral kurtosis ([`Shape::sk`]).
    pub sk: Range,
}
impl Rules {
    /// `sk`: the signal's spectral kurtosis; a rule on it fails when it is not known.
    pub fn matches(&self, d: &Detection, sk: Option<f64>) -> bool {
        self.freq.has(d.f_center)
            && self.bw.has(d.bw())
            && self.dur.has(d.duration())
            && self.power.has(d.power_db)
            && self.snr.has(d.snr_db)
            && self.time.has(d.t0)
            && (!self.sk.on || sk.is_some_and(|v| self.sk.has(v)))
    }
    /// Sets the rules that `f` chooses from one signal. The others stay as they are.
    pub fn fill(&mut self, d: &Detection, f: &Fill, sk: Option<f64>) {
        let (k, db, sk_tol) = (f.pct.max(0.0) / 100.0, f.db.max(0.0), f.sk_tol.max(0.0));
        let around = |v: f64, by: f64| Range::new(v - by, v + by);
        let rel = |v: f64| around(v, v.abs() * k);
        for (on, rule, range) in [
            (f.freq, &mut self.freq, rel(d.f_center)),
            (f.bw, &mut self.bw, rel(d.bw())),
            (f.dur, &mut self.dur, rel(d.duration())),
            (f.time, &mut self.time, rel(d.t0)),
            (f.power, &mut self.power, around(d.power_db, db)),
            (f.snr, &mut self.snr, around(d.snr_db, db)),
        ] {
            if on {
                *rule = range;
            }
        }
        if let Some(v) = sk.filter(|_| f.sk) {
            self.sk = around(v, sk_tol);
        }
    }
}

/// Which rules a click on a signal sets, and how wide.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fill {
    /// +/- %, for the center frequency, bandwidth, duration and start time.
    pub pct: f64,
    /// +/- dB, for the power and the SNR.
    pub db: f64,
    pub sk_tol: f64,
    pub freq: bool,
    pub bw: bool,
    pub dur: bool,
    pub power: bool,
    pub snr: bool,
    pub time: bool,
    pub sk: bool,
}
impl Default for Fill {
    fn default() -> Self {
        Fill {
            pct: 5.0,
            db: 3.0,
            sk_tol: 0.3,
            freq: true,
            bw: true,
            dur: true,
            power: false,
            snr: false,
            time: false,
            sk: false,
        }
    }
}

/// How the gain in a box is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Method {
    /// Every cell gets the attenuation.
    Fixed,
    /// A Wiener-type gain min(1, 2 N / P) (N the local noise in a bin, P the
    /// cell's power smoothed over 5 bins), no lower than the attenuation; then
    /// noise tops the cell up to min(P, N). A strong signal is removed to the
    /// noise floor, a cell under twice the noise is left as it was, and there is
    /// no hole.
    #[default]
    Adaptive,
    /// First subtracts a tone or a chirp fitted to each box, block by block (it
    /// follows a carrier that drifts), then the adaptive gain on what is left. The
    /// noise under the signal stays as it was.
    Cancel,
}
/// Adaptive: cells under this times the noise are not changed.
const ADAPTIVE_BETA: f64 = 2.0;

impl Method {
    pub const ALL: [Method; 3] = [Self::Fixed, Self::Adaptive, Self::Cancel];
    pub fn name(self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::Adaptive => "adaptive",
            Self::Cancel => "cancel",
        }
    }
    /// It uses the adaptive gain.
    pub fn adaptive(self) -> bool {
        self != Self::Fixed
    }
}

/// This attenuation (dB) or more removes the signal.
pub const FULL_DB: f64 = 200.0;

/// How much and how gently.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Params {
    pub method: Method,
    /// In the boxes (adaptive: the most).
    pub attenuation_db: f64,
    /// Added on each side of each box.
    pub margin_s: f64,
    pub margin_hz: f64,
    /// The taper outside the box; 0 = automatic (one window, two bins of its STFT).
    pub ramp_s: f64,
    pub ramp_hz: f64,
    /// Fixed: put noise at the local noise floor in place of what is removed
    /// (adaptive always does).
    pub noise_fill: bool,
    /// Of the STFT (a power of two, 64 to 65536); 0 = for each box ([`auto_nfft`]).
    pub nfft: usize,
    /// The signal's own cells, not its whole box (where boxes have a shape).
    pub shaped: bool,
    /// Short wideband boxes: the samples from AR models of both sides ([`gap_box`]).
    pub interpolate: bool,
}
impl Default for Params {
    fn default() -> Self {
        Params {
            method: Method::default(),
            attenuation_db: 40.0,
            margin_s: 0.0,
            margin_hz: 0.0,
            ramp_s: 0.0,
            ramp_hz: 0.0,
            noise_fill: false,
            nfft: 0,
            shaped: true,
            interpolate: false,
        }
    }
}
impl Params {
    /// The STFT size for box `b`.
    fn nfft_for(&self, b: &Box, fs: f64) -> usize {
        if self.nfft > 0 {
            self.nfft.clamp(64, 1 << 16).next_power_of_two()
        } else {
            auto_nfft(b, fs)
        }
    }
}

/// The shape of a signal: the cells of the scan's spectrogram that were over the
/// threshold in its box. Cell (r, k) is \[t0 + r dt, t0 + (r + 1) dt\] by
/// \[f0 + k df, f0 + (k + 1) df\].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shape {
    pub t0: f64,
    pub f0: f64,
    pub dt: f64,
    pub df: f64,
    pub rows: usize,
    pub bins: usize,
    /// The spectral kurtosis of the signal (Nita and Gary): in each of its cells,
    /// V = (M + 1) / (M - 1) (M S2 / S1^2 - 1) over the M FFTs of the cell's row
    /// (S1 the sum of |X|^2, S2 of |X|^4), and of V the mean over its cells
    /// weighted by their power. About 0: a constant envelope (a carrier, FM, a
    /// chirp, FSK); about 1: like noise (OFDM, spread spectrum); over 1: pulsed or
    /// on and off within a row (radar, bursts). `None` with rows of one FFT.
    pub sk: Option<f64>,
    /// rows x bins, row-major.
    pub on: Vec<bool>,
}

/// \[t0, t1\] (s, file time) by \[f_lo, f_hi\] (absolute Hz), before the margins.
#[derive(Debug, Clone, Default)]
pub struct Box {
    pub t0: f64,
    pub t1: f64,
    pub f_lo: f64,
    pub f_hi: f64,
    /// With [`Params::shaped`], only these cells (grown by a cell and the margin,
    /// with the ramp around them) are suppressed. `None`: the whole box.
    pub shape: Option<Arc<Shape>>,
}
impl PartialEq for Box {
    fn eq(&self, o: &Box) -> bool {
        // The window compares its boxes in each frame: the cells only when they are not the same ones.
        let same = |a: &Arc<Shape>, b: &Arc<Shape>| Arc::ptr_eq(a, b) || a == b;
        let shapes = match (&self.shape, &o.shape) {
            (Some(a), Some(b)) => same(a, b),
            (a, b) => a.is_none() && b.is_none(),
        };
        (self.t0, self.t1, self.f_lo, self.f_hi) == (o.t0, o.t1, o.f_lo, o.f_hi) && shapes
    }
}

/// The boxes of the signals that match `r`. `shapes`: one for each signal, or empty.
pub fn boxes(signals: &[Detection], r: &Rules, shapes: &[Arc<Shape>]) -> Vec<Box> {
    let shapes = shapes.iter().map(Some).chain(std::iter::repeat(None));
    signals
        .iter()
        .zip(shapes)
        .filter(|(d, s)| r.matches(d, s.and_then(|s| s.sk)))
        .map(|(d, s)| Box { t0: d.t0, t1: d.t1, f_lo: d.f_lo, f_hi: d.f_hi, shape: s.cloned() })
        .collect()
}

/// The STFT size for a box: fs sqrt(duration / bandwidth) (the window as much
/// shorter than the box as its bin is narrower than the band), to the nearest
/// power of two from 64 to 65536.
pub fn auto_nfft(b: &Box, fs: f64) -> usize {
    let (d, w) = ((b.t1 - b.t0).abs(), (b.f_hi - b.f_lo).abs());
    if !(fs > 0.0 && d > 0.0 && w > 0.0) {
        return 1024;
    }
    let n = fs * (d / w).sqrt();
    1 << (n.max(1.0).log2().round() as u32).clamp(6, 16)
}
