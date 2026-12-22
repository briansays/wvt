//! The constellation, the symbol clock with the eye, and the digital demodulation
//! with its error vectors.
use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_4, PI, TAU};

use num_complex::Complex64;

use super::bits::{bit_periods, BitPeriod};
use super::math::*;
use crate::fft::Fft;
use crate::filter::{make_window, moving_average, WindowType};
use crate::Cf32;

// ---------------------------------------------------------------------------
// Constellation
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CarrierFix {
    None,
    Manual,
    MeanFreq,
    #[default]
    PowerN,
}
impl CarrierFix {
    pub const ALL: [CarrierFix; 4] = [Self::None, Self::Manual, Self::MeanFreq, Self::PowerN];
    pub fn name(self) -> &'static str {
        ["None", "Manual", "Mean frequency", "x^N peak"][self as usize]
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConstellationParams {
    pub carrier: CarrierFix,
    /// With `Manual`: the offset to remove (Hz from the channel center).
    pub manual_hz: f64,
    /// With `PowerN`: x^power (2, 4 or 8).
    pub power: i32,
    /// To an RMS magnitude of 1.
    pub normalize: bool,
    pub bins: i64,
    pub max_points: usize,
    /// Over 0: one point per symbol, at `symbol_t0` + k / `symbol_rate`.
    pub symbol_rate: f64,
    /// s (file time)
    pub symbol_t0: f64,
}
impl Default for ConstellationParams {
    fn default() -> Self {
        ConstellationParams {
            carrier: CarrierFix::PowerN,
            manual_hz: 0.0,
            power: 4,
            normalize: true,
            bins: 160,
            max_points: 20000,
            symbol_rate: 0.0,
            symbol_t0: 0.0,
        }
    }
}
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConstellationRes {
    /// The frequency offset that was removed.
    pub removed_hz: f64,
    /// The samples were multiplied by this (`normalize`).
    pub scale: f64,
    /// The density grid covers -extent to extent on both axes.
    pub extent: f64,
    pub bins: usize,
    /// bins x bins counts, row 0 = top (the largest Q).
    pub density: Vec<f32>,
    /// The points of the scatter.
    pub i: Vec<f64>,
    pub q: Vec<f64>,
    /// Of the points, after the scale.
    pub rms: f64,
    pub mag_stdev: f64,
}

/// The times first, first + T ... up to `end`, of a clock with a tick at `t0`, from `start` on.
fn ticks(t0: f64, rate: f64, start: f64, end: f64, most: usize) -> impl Iterator<Item = f64> {
    let period = 1.0 / rate;
    let first = t0 + ((start - t0) / period).ceil() * period;
    (0..most).map(move |k| first + k as f64 * period).take_while(move |&t| t <= end)
}

pub(super) fn constellation(c: &Ctx, p: &ConstellationParams, used: &mut i64) -> Result<ConstellationRes, Stop> {
    let mut y = c.read_all(c.n)?;
    let rate = c.rate();
    let removed_hz = remove_carrier(&mut y, p.carrier, p.manual_hz, valid_power(p.power), rate, c.j0);
    let ms = y.iter().map(|&v| f64::from(norm(v))).sum::<f64>() / y.len().max(1) as f64;
    let scale = if p.normalize && ms > 0.0 { 1.0 / ms.sqrt() } else { 1.0 };
    let mut pts = if p.symbol_rate > 0.0 {
        let ends = (c.rd.time_of(c.j0 as f64), c.rd.time_of((c.j0 + c.n - 1) as f64));
        let at = |t: f64| lerp_c(&y, t * rate - c.j0 as f64);
        let v: Vec<Cf32> = ticks(p.symbol_t0, p.symbol_rate, ends.0, ends.1, 4_000_000).map(at).collect();
        *used = v.len() as i64;
        v
    } else {
        y
    };
    pts.iter_mut().for_each(|v| *v = v.map(|x| x * scale as f32));
    let mag: Vec<f32> = pts.iter().map(|&v| abs(v)).collect();
    let extent = (1.25 * percentile_of(&mag, 0.999)).max(1e-9);
    let bins = p.bins.clamp(16, 512) as usize;
    let mut density = vec![0f32; bins * bins];
    let sc = bins as f64 / (2.0 * extent);
    let (mut s1, mut s2) = (0.0, 0.0);
    for (v, &m) in pts.iter().zip(&mag) {
        // Toward 0: the cells at the edge also have the points just outside.
        let x = ((f64::from(v[0]) + extent) * sc) as i64;
        let y = ((extent - f64::from(v[1])) * sc) as i64;
        let inside = 0..bins as i64;
        if inside.contains(&x) && inside.contains(&y) {
            density[y as usize * bins + x as usize] += 1.0;
        }
        let m = f64::from(m);
        s1 += m;
        s2 += m * m;
    }
    let n = pts.len().max(1) as f64;
    let step = (pts.len() / p.max_points.clamp(100, 200_000)).max(1);
    let axis = |k: usize| pts.iter().step_by(step).map(|v| v[k].into()).collect();
    Ok(ConstellationRes {
        removed_hz,
        scale,
        extent,
        bins,
        density,
        i: axis(0),
        q: axis(1),
        rms: (s2 / n).sqrt(),
        mag_stdev: (s2 / n - (s1 / n) * (s1 / n)).max(0.0).sqrt(),
    })
}

// ---------------------------------------------------------------------------
// Symbols
// ---------------------------------------------------------------------------
/// The detector of the symbol clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SymMethod {
    /// The power: shaped PSK, QAM.
    Envelope,
    /// The size of its changes: OOK, ASK.
    EnvChange,
    /// The size of the changes of the frequency: FSK, PSK with sharp edges.
    #[default]
    Transitions,
}
impl SymMethod {
    pub const ALL: [SymMethod; 3] = [Self::Envelope, Self::EnvChange, Self::Transitions];
    pub fn name(self) -> &'static str {
        ["Envelope", "Envelope changes", "Frequency changes"][self as usize]
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SymTrace {
    I,
    Q,
    Am,
    #[default]
    Fm,
    Pm,
}
impl SymTrace {
    pub const ALL: [SymTrace; 5] = [Self::I, Self::Q, Self::Am, Self::Fm, Self::Pm];
    pub fn name(self) -> &'static str {
        ["I", "Q", "AM", "FM", "PM"][self as usize]
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SymbolParams {
    pub method: SymMethod,
    /// The search range (Hz); 0 = automatic.
    pub min_rate: f64,
    pub max_rate: f64,
    /// Over 0: this rate in place of the estimate.
    pub rate: f64,
    /// The time of a symbol center (s, file time), in place of the estimate.
    pub t0: Option<f64>,
    /// The trace for the cursors and the eye.
    pub trace: SymTrace,
    pub eye_symbols: i64,
    pub eye_bins: i64,
    /// Of the x^power spectrum.
    pub power: i32,
}
impl Default for SymbolParams {
    fn default() -> Self {
        SymbolParams {
            method: SymMethod::Transitions,
            min_rate: 0.0,
            max_rate: 0.0,
            rate: 0.0,
            t0: None,
            trace: SymTrace::Fm,
            eye_symbols: 2,
            eye_bins: 128,
            power: 4,
        }
    }
}
/// How the trace goes over a few symbols, one over the other.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Eye {
    pub w: usize,
    pub h: usize,
    /// The range of the values.
    pub lo: f64,
    pub hi: f64,
    /// h x w counts, row 0 = top.
    pub counts: Vec<f32>,
}
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SymbolRes {
    /// The estimate.
    pub est_rate: f64,
    pub est_t0: f64,
    /// What was used.
    pub rate: f64,
    pub t0: f64,
    /// How far the symbol line is over the median of the search range.
    pub line_snr_db: f64,
    /// The spectrum of the detector, 0 to rate / 2.
    pub line_f: Vec<f64>,
    pub line_db: Vec<f64>,
    /// The spectrum of x^power.
    pub power: PowerLine,
    /// The carrier offset from it (Hz from the channel center).
    pub power_carrier_hz: f64,
    /// The trace (s from the start of the region), for the cursors.
    pub trace_t: Vec<f32>,
    pub trace_y: Vec<f32>,
    /// The trace at each symbol center.
    pub sym_t: Vec<f64>,
    pub sym_v: Vec<f64>,
    /// `None` without a rate.
    pub eye: Option<Eye>,
}

/// A spectral line of a real signal.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Line {
    pub hz: f64,
    /// Over the median of the search range.
    pub snr_db: f64,
    /// The spectrum, 0 to fs / 2.
    pub f: Vec<f64>,
    pub db: Vec<f64>,
}
/// The strongest line of `v` (at the rate `fs`) between `lo` and `hi` Hz. `None`
/// for fewer than 8 values.
pub fn strongest_line(v: &[f32], fs: f64, lo: f64, hi: f64) -> Option<Line> {
    if v.len() < 8 {
        return None;
    }
    let nf = next_pow2(v.len() as i64).clamp(64, 1 << 22);
    let mean = v.iter().map(|&x| f64::from(x)).sum::<f64>() / v.len() as f64;
    let w = make_window(WindowType::Hann, v.len().min(nf));
    let mut x = vec![[0f32; 2]; nf];
    for ((o, &v), &w) in x.iter_mut().zip(v).zip(&w) {
        *o = [((f64::from(v) - mean) * f64::from(w)) as f32, 0.0];
    }
    Fft::get(nf).forward(&mut x);
    let half = nf / 2;
    let level: Vec<f64> = x[..half].iter().map(|&v| db(norm(v).into())).collect();
    let bin = fs / nf as f64;
    let a = ((lo / bin).ceil() as usize).clamp(1, half - 2);
    let b = ((hi / bin).floor() as usize).min(half - 2).max(a + 1);
    let strongest = a + argmax(&level[a..=b]);
    let median = percentile(&mut level[a..=b].to_vec(), 0.5);
    // Sharp symbol edges give harmonics as strong as the fundamental: take the
    // lowest sub-multiple whose line is within 6 dB of the strongest.
    let need = level[strongest] - (0.5 * (level[strongest] - median)).min(6.0);
    let mut best = strongest;
    for m in 2..=16 {
        let c = strongest as f64 / f64::from(m);
        if c < a as f64 {
            break;
        }
        let near = a.max((c as usize).saturating_sub(2))..=b.min(c as usize + 2);
        let k = near.fold(c.round() as usize, |m, k| if level[k] > level[m] { k } else { m });
        if level[k] >= need {
            best = k;
        }
    }
    let (off, top) = parabolic(&level, best);
    Some(Line {
        hz: (best as f64 + off) * bin,
        snr_db: top - median,
        f: (0..half).map(|k| k as f64 * bin).collect(),
        db: level,
    })
}

/// The detector of symbol transitions.
fn detector(y: &[Cf32], method: SymMethod) -> Vec<f32> {
    let changes = |v: Vec<f32>| {
        let first = (!v.is_empty()).then_some(0.0);
        first.into_iter().chain(v.windows(2).map(|w| (w[1] - w[0]).abs())).collect()
    };
    match method {
        SymMethod::Envelope => y.iter().map(|&v| norm(v)).collect(),
        SymMethod::EnvChange => changes(y.iter().map(|&v| abs(v)).collect()),
        SymMethod::Transitions => changes(inst_freq(y)),
    }
}

/// The symbol rate and the time of a symbol center, from the strongest line of the
/// detector between `lo` and `hi`. The first sample is at `t_first`.
fn estimate_rate(y: &[Cf32], method: SymMethod, rate: f64, lo: f64, hi: f64, t_first: f64) -> Option<(Line, f64)> {
    let d = detector(y, method);
    let line = strongest_line(&d, rate, lo, hi)?;
    if line.hz <= 0.0 {
        return Some((line, 0.0));
    }
    // The phase of the line, at the exact rate.
    let mean = d.iter().map(|&v| f64::from(v)).sum::<f64>() / d.len() as f64;
    let step = Complex64::cis(-TAU * line.hz / rate);
    let (mut x, mut rot) = (Complex64::default(), Complex64::from(1.0));
    for block in d.chunks(1024) {
        for &v in block {
            x += (f64::from(v) - mean) * rot;
            rot *= step;
        }
        rot /= rot.norm();
    }
    let period = 1.0 / line.hz;
    // The detector peaks at -arg(x) / (2 pi rate) after the first sample.
    let mut tp = -x.arg() / (TAU * line.hz);
    // Transitions peak between symbols (and the detector is half a sample late); Envelope at the centers.
    if method != SymMethod::Envelope {
        tp += period / 2.0 - 0.5 / rate;
    }
    Some((line, t_first + tp.rem_euclid(period)))
}

fn trace(y: &[Cf32], trace: SymTrace, rate: f64) -> Vec<f32> {
    match trace {
        SymTrace::I => y.iter().map(|v| v[0]).collect(),
        SymTrace::Q => y.iter().map(|v| v[1]).collect(),
        SymTrace::Am => y.iter().map(|&v| abs(v)).collect(),
        SymTrace::Fm => inst_freq(y).iter().map(|&f| (f64::from(f) * rate) as f32).collect(),
        SymTrace::Pm => y.iter().map(|&v| arg(v)).collect(),
    }
}

fn eye(v: &[f32], p: &SymbolParams, rate: f64, sym_rate: f64, t_first: f64, t0: f64) -> Eye {
    let symbols = p.eye_symbols.clamp(1, 8) as f64;
    let size = p.eye_bins.clamp(32, 512) as usize;
    let (lo, hi) = (percentile_of(v, 0.001), percentile_of(v, 0.999));
    let pad = 0.05 * (hi - lo).max(1e-12);
    let mut e = Eye { w: size, h: size, lo: lo - pad, hi: hi + pad, counts: vec![0.0; size * size] };
    let period = 1.0 / sym_rate;
    let (span, width) = (symbols * period, size as f64);
    // More points between the samples when there are few samples in the eye.
    let sub = ((width / (symbols * (rate * period).max(1.0))).ceil() as i32).clamp(1, 64);
    let scale = width / (e.hi - e.lo);
    for (k, w) in v[..v.len().min(2_000_000)].windows(2).enumerate() {
        for q in 0..sub {
            let fr = f64::from(q) / f64::from(sub);
            let t = t_first + (k as f64 + fr) / rate;
            let u = (t - t0 + span / 2.0).rem_euclid(span);
            let v = f64::from(w[0]) * (1.0 - fr) + f64::from(w[1]) * fr;
            let x = ((u / span * width) as usize).min(size - 1);
            let y = ((e.hi - v) * scale) as i64;
            if (0..size as i64).contains(&y) {
                e.counts[y as usize * size + x] += 1.0;
            }
        }
    }
    e
}

pub(super) fn symbols(c: &Ctx, p: &SymbolParams) -> Result<SymbolRes, Stop> {
    let y = c.read_all(c.n)?;
    let rate = c.rate();
    let t_first = c.rd.time_of(c.j0 as f64);
    let lo = if p.min_rate > 0.0 { p.min_rate } else { (rate / 2000.0).max(4.0 * rate / c.n as f64) };
    let hi = if p.max_rate > 0.0 { p.max_rate.min(rate / 2.0) } else { rate * 0.45 };
    let (mut line, est_t0) = estimate_rate(&y, p.method, rate, lo, hi, t_first).unwrap_or_default();
    pool_max(&mut line.f, &mut line.db, 8192);
    let sym_rate = if p.rate > 0.0 { p.rate } else { line.hz };
    let t0 = p.t0.unwrap_or(est_t0);
    c.check()?;
    let power = valid_power(p.power);
    let mut pow = power_line(&y, power, rate);
    pool_max(&mut pow.f, &mut pow.spectrum_db, 8192);
    c.check()?;
    let trace_y = trace(&y, p.trace, rate);
    let mut r = SymbolRes {
        est_rate: line.hz,
        est_t0,
        rate: sym_rate,
        t0,
        line_snr_db: line.snr_db,
        line_f: line.f,
        line_db: line.db,
        power_carrier_hz: pow.hz / f64::from(power),
        power: pow,
        trace_t: (0..trace_y.len()).map(|k| (k as f64 / rate) as f32).collect(),
        ..Default::default()
    };
    if sym_rate > 0.0 {
        let end = t_first + (c.n - 1) as f64 / rate;
        r.sym_t = ticks(t0, sym_rate, t_first, end, 1_000_000).collect();
        r.sym_v = r.sym_t.iter().map(|t| lerp(&trace_y, (t - t_first) * rate)).collect();
        r.eye = Some(eye(&trace_y, p, rate, sym_rate, t_first, t0));
    }
    r.trace_y = trace_y;
    c.check()?;
    Ok(r)
}

/// The symbol cursors in a plot that shows `lo` to `hi` (s): the symbol centers in
/// it, S0 (the first one after the left 2 % of the plot) and the rate handle, `n`
/// symbols after S0 (80 % of the way across).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SymbolCursors {
    pub x: Vec<f64>,
    pub s0: f64,
    pub handle: f64,
    pub n: i64,
}
/// `None` when there would be more than `max`, or none.
pub fn symbol_cursors(rate: f64, t0: f64, lo: f64, hi: f64, max: usize) -> Option<SymbolCursors> {
    let (period, span) = (1.0 / rate, hi - lo);
    if !(rate > 0.0 && t0.is_finite() && span > 0.0) || span / period > max as f64 {
        return None;
    }
    let first = ((lo + 0.02 * span - t0) / period).ceil() as i64;
    let last = ((hi - t0) / period).floor() as i64;
    let x: Vec<f64> = (first..=last).map(|k| t0 + k as f64 * period).collect();
    let s0 = *x.first()?;
    let n = ((x.len() as f64 * 0.8) as i64 - 1).max(1);
    Some(SymbolCursors { x, s0, handle: s0 + n as f64 * period, n })
}
/// The rate that puts the handle, `n` symbols after `s0`, at `x`. `None` when `x` is
/// not after `s0`.
pub fn rate_from_handle(s0: f64, x: f64, n: i64) -> Option<f64> {
    (n > 0 && x > s0).then(|| n as f64 / (x - s0))
}

// ---------------------------------------------------------------------------
// Digital demodulation
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DemodMode {
    Ook,
    #[default]
    Fsk,
    Bpsk,
    Qpsk,
}
impl DemodMode {
    pub const ALL: [DemodMode; 4] = [Self::Ook, Self::Fsk, Self::Bpsk, Self::Qpsk];
    pub fn name(self) -> &'static str {
        ["OOK", "2-FSK", "BPSK", "QPSK"][self as usize]
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DigitalParams {
    pub mode: DemodMode,
    /// The symbol rate (Hz); 0 = estimate it.
    pub rate: f64,
    pub auto_threshold: bool,
    /// OOK: linear amplitude; FSK: Hz from the channel center.
    pub threshold: f64,
    /// BPSK, QPSK: a symbol is the phase change.
    pub differential: bool,
    /// Of the timing loop (0 = fixed timing).
    pub loop_gain: f64,
    pub max_symbols: usize,
    /// The reports also list each symbol.
    pub table: bool,
}
impl Default for DigitalParams {
    fn default() -> Self {
        DigitalParams {
            mode: DemodMode::Fsk,
            rate: 0.0,
            auto_threshold: true,
            threshold: 0.0,
            differential: false,
            loop_gain: 0.02,
            max_symbols: 1_000_000,
            table: false,
        }
    }
}

/// The error of the PSK symbols against the nearest ideal points (issue #149),
/// relative to the size of the ideal points, which for PSK is both their RMS and
/// their peak. The ideal points come from the decisions: with many wrong
/// decisions, the error is too small (`unsure`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SymbolError {
    /// The length of the error vector, 1 = 100 %.
    pub evm: Vec<f32>,
    /// The magnitude error, 1 = 100 %.
    pub mag: Vec<f32>,
    /// The phase error (rad).
    pub ph: Vec<f32>,
    pub evm_rms: f64,
    pub evm_peak: f64,
    pub mag_rms: f64,
    pub ph_rms: f64,
    /// The symbol with the largest EVM.
    pub peak_at: usize,
    /// The magnitude of the ideal points, in the units of the symbols.
    pub scale: f64,
    pub unsure: bool,
}
impl SymbolError {
    /// The RMS EVM in dB; the MER is this with the opposite sign.
    pub fn evm_db(&self) -> f64 {
        if self.evm_rms > 0.0 {
            20.0 * self.evm_rms.log10()
        } else {
            -200.0
        }
    }
}
/// `None` without symbols, or when they do not fit any ideal points.
pub fn symbol_error(i: &[f32], q: &[f32], bits_per_symbol: usize) -> Option<SymbolError> {
    let quad = bits_per_symbol == 2;
    let d = if quad { FRAC_1_SQRT_2 as f32 } else { 1.0 };
    let side = |v: f32| if v < 0.0 { -d } else { d };
    let ideal = |v: Cf32| [side(v[0]), if quad { side(v[1]) } else { 0.0 }];
    let symbols = || i.iter().zip(q).map(|(&i, &q)| [i, q]);
    let n = i.len().min(q.len()) as f64;
    // The size of the ideal points: the least-squares fit to the symbols.
    let fit = |v: Cf32| {
        let c = ideal(v);
        f64::from(v[0]) * f64::from(c[0]) + f64::from(v[1]) * f64::from(c[1])
    };
    let scale = symbols().map(fit).sum::<f64>() / n;
    if n == 0.0 || !(scale > 0.0) {
        return None;
    }
    let mut r = SymbolError { scale, ..Default::default() };
    let inv = (1.0 / scale) as f32;
    for v in symbols() {
        let (c, v) = (ideal(v), v.map(|x| x * inv));
        r.evm.push(abs([v[0] - c[0], v[1] - c[1]]));
        r.mag.push(abs(v) - 1.0);
        r.ph.push(arg(mul_conj(v, c)));
    }
    let rms = |v: &[f32]| (v.iter().map(|&x| f64::from(x) * f64::from(x)).sum::<f64>() / n).sqrt();
    (r.evm_rms, r.mag_rms, r.ph_rms) = (rms(&r.evm), rms(&r.mag), rms(&r.ph));
    r.peak_at = (0..r.evm.len()).fold(0, |m, k| if r.evm[k] > r.evm[m] { k } else { m });
    r.evm_peak = r.evm[r.peak_at].into();
    // Noise of this size makes about 1 % of the decisions wrong.
    r.unsure = r.evm_rms > if quad { 0.4 } else { 0.6 };
    Some(r)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DigitalRes {
    /// What was used.
    pub rate: f64,
    /// PSK: the removed offset (Hz from the channel center).
    pub carrier_hz: f64,
    /// OOK, FSK: what was used.
    pub threshold: f64,
    /// s (file time)
    pub sym_t: Vec<f64>,
    /// The decision values (PSK: I and Q after the carrier).
    pub soft: Vec<f32>,
    pub soft_q: Vec<f32>,
    /// One per byte, 0 or 1.
    pub bits: Vec<u8>,
    pub bits_per_symbol: usize,
    /// The symbol of the first bit: 1 for differential PSK (the first symbol gives none).
    pub first_bit_symbol: usize,
    /// There are more than `max_symbols`.
    pub truncated: bool,
    /// PSK.
    pub error: Option<SymbolError>,
    /// The repeat lengths of the bits (8 to 4096).
    pub periods: Vec<BitPeriod>,
}

/// The threshold between two clusters of values (two-means).
fn two_means(v: &[f32]) -> f64 {
    let (mut lo, mut hi) = (percentile_of(v, 0.1), percentile_of(v, 0.9));
    if !(hi > lo) {
        return lo;
    }
    let step = (v.len() / 1_000_000).max(1);
    for _ in 0..20 {
        let t = 0.5 * (lo + hi);
        let (mut s, mut n) = ([0.0; 2], [0.0; 2]);
        for x in v.iter().step_by(step).filter(|x| x.is_finite()).map(|&x| f64::from(x)) {
            let side = usize::from(x > t);
            s[side] += x;
            n[side] += 1.0;
        }
        if n[0] == 0.0 || n[1] == 0.0 {
            break;
        }
        let (a, b) = (s[0] / n[0], s[1] / n[1]);
        if (a - lo).abs() + (b - hi).abs() < 1e-9 * (lo.abs() + hi.abs() + 1e-12) {
            break;
        }
        (lo, hi) = (a, b);
    }
    0.5 * (lo + hi)
}

fn wrap_pi(a: f64) -> f64 {
    let r = a % TAU;
    if r > PI {
        r - TAU
    } else if r < -PI {
        r + TAU
    } else {
        r
    }
}

/// Removes the residual phase of the symbols, from blocks of 256 (x^power), unwrapped.
fn level_phase(syms: &mut [Cf32], power: i32) {
    let p = f64::from(power);
    let mut last = None;
    for block in syms.chunks_mut(256) {
        let s: Complex64 = block.iter().map(|&v| wide(pow(v, power))).sum();
        let ph = s.arg() / p;
        let ph = last.map_or(ph, |l| l + wrap_pi((ph - l) * p) / p);
        last = Some(ph);
        let rot = cis(-ph + if power == 4 { FRAC_PI_4 } else { 0.0 });
        block.iter_mut().for_each(|v| *v = mul(*v, rot));
    }
}

fn psk_bits(syms: &[Cf32], power: i32, differential: bool) -> Vec<u8> {
    let neg = |x: f32| u8::from(x < 0.0);
    match (power, differential) {
        (4, false) => syms.iter().flat_map(|v| [neg(v[0]), neg(v[1])]).collect(),
        (4, true) => {
            // 0: +I+Q, 1: -I+Q, 2: -I-Q, 3: +I-Q
            let quad = |v: Cf32| match (v[0] >= 0.0, v[1] >= 0.0) {
                (true, true) => 0,
                (false, true) => 1,
                (false, false) => 2,
                (true, false) => 3,
            };
            let gray = [[0, 0], [0, 1], [1, 1], [1, 0]];
            syms.windows(2).flat_map(|w| gray[(quad(w[1]) + 4 - quad(w[0])) % 4]).collect()
        }
        (_, false) => syms.iter().map(|v| neg(v[0])).collect(),
        (_, true) => syms.windows(2).map(|w| neg(mul_conj(w[1], w[0])[0])).collect(),
    }
}

pub(super) fn digital(c: &Ctx, p: &DigitalParams) -> Result<DigitalRes, Stop> {
    let mut y = c.read_all(c.n)?;
    let rate = c.rate();
    let t_first = c.rd.time_of(c.j0 as f64);
    let mut d = DigitalRes { bits_per_symbol: 1, ..Default::default() };
    // x^power has the carrier of PSK.
    let power = match p.mode {
        DemodMode::Bpsk => 2,
        DemodMode::Qpsk => 4,
        _ => 0,
    };
    let psk = power > 0;
    if psk {
        d.carrier_hz = remove_carrier(&mut y, CarrierFix::PowerN, 0.0, power, rate, c.j0);
    }
    // The symbol rate and a symbol center. OOK: the envelope changes; FSK: the
    // frequency changes; PSK: the best of all.
    let methods = match p.mode {
        DemodMode::Ook => &SymMethod::ALL[1..2],
        DemodMode::Fsk => &SymMethod::ALL[2..],
        _ => &SymMethod::ALL[..],
    };
    // At a given rate: its phase, in a narrow range.
    let (lo, hi) = if p.rate > 0.0 {
        (p.rate * 0.999, p.rate * 1.001)
    } else {
        ((rate / 2000.0).max(4.0 * rate / c.n as f64), rate * 0.45)
    };
    // SNR, rate, time.
    let mut est: Option<(f64, f64, f64)> = None;
    for &m in methods {
        let Some((line, t0)) = estimate_rate(&y, m, rate, lo, hi, t_first) else { continue };
        let hz = if p.rate > 0.0 { p.rate } else { line.hz };
        if hz > 0.0 && est.is_none_or(|e| line.snr_db > e.0) {
            est = Some((line.snr_db, hz, t0));
        }
    }
    let (_, sym_rate, t0) = est.ok_or("No symbol rate found. Type the symbol rate.")?;
    d.rate = sym_rate;
    let sps = rate / d.rate;
    if sps < 2.0 {
        let e = "Fewer than 2 samples in a symbol. Make the channel filter wider, or select a lower symbol rate.";
        return Err(e.into());
    }
    // The values to decide on: real for OOK and FSK.
    let mut real = match p.mode {
        DemodMode::Ook => y.iter().map(|&v| abs(v)).collect(),
        DemodMode::Fsk => {
            let mut f = trace(&y, SymTrace::Fm, rate);
            moving_average(&mut f, ((sps / 2.0) as usize).max(1));
            f
        }
        _ => Vec::new(),
    };
    if !psk {
        d.threshold = if p.auto_threshold { two_means(&real) } else { p.threshold };
        real.iter_mut().for_each(|v| *v -= d.threshold as f32);
    }
    let energy: f64 = if psk {
        y.iter().map(|&v| f64::from(norm(v))).sum()
    } else {
        real.iter().map(|&v| f64::from(v) * f64::from(v)).sum()
    };
    let energy = (energy / y.len().max(1) as f64).max(TINY);
    // Gardner timing recovery, from the estimated first symbol center.
    let gain = p.loop_gain.clamp(0.0, 0.5);
    let most = p.max_symbols.clamp(1, 100_000_000);
    let mut tau = (t0 - t_first) * rate;
    let mut syms = Vec::new();
    let (mut last_c, mut last_r) = (None, None);
    while tau < y.len() as f64 - 1.0 {
        if d.sym_t.len() >= most {
            d.truncated = true;
            break;
        }
        let e = if psk {
            let (cur, mid) = (lerp_c(&y, tau), lerp_c(&y, tau - sps / 2.0));
            let diff = |l: Cf32| f64::from(mul_conj([cur[0] - l[0], cur[1] - l[1]], mid)[0]);
            syms.push(cubic(&y, tau));
            last_c.replace(cur).map_or(0.0, diff)
        } else {
            let (cur, mid) = (lerp(&real, tau), lerp(&real, tau - sps / 2.0));
            d.soft.push(cur as f32);
            last_r.replace(cur).map_or(0.0, |l: f64| (cur - l) * mid)
        };
        d.sym_t.push(t_first + tau / rate);
        tau += sps - gain * (e / energy).clamp(-1.0, 1.0) * sps / 2.0;
    }
    if psk {
        level_phase(&mut syms, power);
        d.soft = syms.iter().map(|v| v[0]).collect();
        d.soft_q = syms.iter().map(|v| v[1]).collect();
        d.bits_per_symbol = if power == 4 { 2 } else { 1 };
        d.error = symbol_error(&d.soft, &d.soft_q, d.bits_per_symbol);
        d.bits = psk_bits(&syms, power, p.differential);
        d.first_bit_symbol = p.differential.into();
    } else {
        d.bits = d.soft.iter().map(|&v| u8::from(v > 0.0)).collect();
    }
    c.check()?;
    d.periods = bit_periods(&d.bits, 8, 4096, 8);
    c.check()?;
    Ok(d)
}
