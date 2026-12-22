//! The pulses of a region, and the range-Doppler map of a coherent pulse train.
use std::f64::consts::TAU;

use num_complex::Complex64;
use wvt_common::num::fmt_si;
use wvt_io::meta::SigmfAnnotation;

use super::math::*;
use crate::detect::Image;
use crate::fft::Fft;
use crate::filter::{make_window, moving_average, WindowType};
use crate::parallel::{parallel_chunks, parallel_map};
use crate::Cf32;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PulseParams {
    pub auto_threshold: bool,
    /// Automatic: dB over the noise floor; else dBFS.
    pub threshold_db: f64,
    pub hysteresis_db: f64,
    /// Shorter pulses are ignored.
    pub min_width_s: f64,
    /// The samples of the moving average of the power.
    pub smooth: usize,
    pub max_pulses: usize,
    pub overlay_pulses: usize,
}
impl Default for PulseParams {
    fn default() -> Self {
        PulseParams {
            auto_threshold: true,
            threshold_db: 13.0,
            hysteresis_db: 3.0,
            min_width_s: 0.0,
            smooth: 1,
            max_pulses: 100_000,
            overlay_pulses: 200,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Pulse {
    /// The 50 % crossing of the leading edge (s, file time).
    pub toa: f64,
    /// 50 % to 50 % (s).
    pub width: f64,
    /// From the pulse before it (s); NaN for the first.
    pub pri: f64,
    /// dBFS
    pub peak_db: f64,
    pub mean_db: f64,
    /// The mean frequency in the pulse (absolute Hz).
    pub freq_hz: f64,
    /// The slope of the frequency in the pulse (Hz/s).
    pub chirp: f64,
    /// 10 % to 90 % (s); NaN when an edge does not go that far.
    pub rise: f64,
    pub fall: f64,
}
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PulseRes {
    pub pulses: Vec<Pulse>,
    /// There are more than `max_pulses`.
    pub truncated: bool,
    /// dBFS
    pub noise_db: f64,
    pub threshold_db: f64,
    /// The mean of each group of PRIs within 1 % of each other (s). One group: a
    /// fixed PRI; a few: stagger; many: jitter.
    pub pri_groups: Vec<f64>,
    pub mean_width: f64,
    pub mean_pri: f64,
    pub duty: f64,
    /// The envelopes of up to `overlay_pulses` pulses, on top of each other: s from the TOA.
    pub overlay_t: Vec<f64>,
    /// One row per pulse.
    pub overlay_db: Vec<Vec<f32>>,
}

/// The noise floor (dBFS): the 20th percentile of the smoothed power in up to 64 blocks.
fn noise_floor(c: &Ctx, smooth: usize) -> Result<f64, Stop> {
    let blocks = (c.n / 16384).clamp(1, 64);
    let len = c.n.min(16384);
    let mut pw = Vec::new();
    let mut y = vec![[0f32; 2]; len as usize];
    for b in 0..blocks {
        c.read(c.j0 + (c.n - len) * b / (blocks - 1).max(1), &mut y)?;
        let mut q: Vec<f32> = y.iter().map(|&v| norm(v)).collect();
        moving_average(&mut q, smooth);
        pw.extend(q.iter().map(|&v| f64::from(v)));
    }
    // The 20th percentile of noise power smoothed over k samples (a gamma
    // distribution with shape k) is under its mean: correct it with the
    // Wilson-Hilferty approximation of that percentile.
    let (k, z) = (smooth as f64, -0.8416);
    let fix = (1.0 - 1.0 / (9.0 * k) + z * (1.0 / (9.0 * k)).sqrt()).powi(3);
    Ok(db(percentile(&mut pw, 0.2) / fix.max(0.05)))
}

/// Finds the pulses in the power, one value after the other.
struct Edges {
    on: f64,
    off: f64,
    min: i64,
    max: usize,
    start: Option<i64>,
    /// The pulse goes on from before the region: its start is not known.
    cut: bool,
    found: Vec<(i64, i64)>,
}
impl Edges {
    /// A pulse starts or ends at this power.
    #[inline(always)]
    fn is_edge(&self, p: f64) -> bool {
        if self.start.is_some() {
            p < self.off
        } else {
            p > self.on
        }
    }
    /// An edge at output `at`. False when there are `max` pulses.
    fn edge(&mut self, at: i64) -> bool {
        match self.start.take() {
            None => self.start = Some(at),
            Some(a) => {
                if !self.cut && at - a >= self.min {
                    self.found.push((a, at));
                }
                self.cut = false;
            }
        }
        self.found.len() < self.max
    }
}

/// The pulses as output indexes: the first one over the threshold, the first one
/// under it. The power is smoothed with a boxcar. True when there are `max`.
fn edges(c: &Ctx, smooth: usize, mut e: Edges) -> Result<(Vec<(i64, i64)>, bool), Stop> {
    let mut ring = vec![0f64; smooth];
    let (mut at, mut filled, mut acc) = (0, 0, 0.0);
    let shift = (smooth as i64 - 1) / 2;
    let mut more = false;
    c.blocks(1 << 22, 0, c.progress, |y, _, ja| {
        if smooth == 1 {
            more = !raw_edges(y, ja, ja == c.j0, &mut e);
            return !more;
        }
        for (k, &v) in y.iter().enumerate() {
            let v = f64::from(norm(v));
            acc += v - ring[at];
            ring[at] = v;
            at = if at + 1 == smooth { 0 } else { at + 1 };
            let first = filled + 1 == smooth;
            if filled < smooth {
                filled += 1;
                if filled < smooth {
                    continue;
                }
            }
            let p = acc / smooth as f64;
            e.cut |= first && p > e.on;
            if e.is_edge(p) && !e.edge(ja + k as i64 - shift) {
                more = true;
                return false;
            }
        }
        true
    })?;
    Ok((e.found, more))
}
/// Without smoothing: groups without an edge in them are skipped at once. `y` starts at
/// output `ja`. False when there are enough pulses.
fn raw_edges(y: &[Cf32], ja: i64, first: bool, e: &mut Edges) -> bool {
    const GROUP: usize = 32;
    let power = |v: &Cf32| f64::from(norm(*v));
    e.cut |= first && y.first().is_some_and(|v| power(v) > e.on);
    for (g, group) in y.chunks(GROUP).enumerate() {
        // Without a branch for each value.
        if !group.iter().fold(false, |any, v| any | e.is_edge(power(v))) {
            continue;
        }
        for (k, v) in group.iter().enumerate() {
            if e.is_edge(power(v)) && !e.edge(ja + (g * GROUP + k) as i64) {
                return false;
            }
        }
    }
    true
}

/// Measures the pulse from output `a` to `b`. `y` and `env` are scratch.
fn measure(c: &Ctx, (a, b): (i64, i64), smooth: usize, y: &mut Vec<Cf32>, env: &mut Vec<f32>) -> Pulse {
    let rate = c.rate();
    let w = b - a;
    let margin = (w / 2 + smooth as i64).max(8);
    y.resize((w + 2 * margin) as usize, [0.0; 2]);
    c.read_here(a - margin, y);
    env.clear();
    env.extend(y.iter().map(|&v| norm(v)));
    moving_average(env, smooth);
    env.iter_mut().for_each(|v| *v = v.max(0.0).sqrt());
    // The pulse in env.
    let (ia, ib) = (margin as usize, (margin + w) as usize);
    let power = || y[ia..ib].iter().map(|&v| f64::from(norm(v)));
    let peak = power().fold(0.0, f64::max);
    let level = if w >= 5 {
        let part = ib - ia;
        let top = ia + part / 5..ib - part / 5;
        percentile(&mut env[top].iter().map(|&v| f64::from(v)).collect::<Vec<_>>(), 0.5)
    } else {
        peak.sqrt()
    };
    let mid = (ia + ib) / 2;
    // Where the envelope crosses a part of the level, before and after the middle.
    let v = |k: usize| f64::from(env[k]);
    let rising = |part: f64| {
        let t = part * level;
        let k = (1..=mid).rev().find(|&k| v(k - 1) < t && v(k) >= t)?;
        Some((k - 1) as f64 + (t - v(k - 1)) / f64::from(env[k] - env[k - 1]))
    };
    let falling = |part: f64| {
        let t = part * level;
        let k = (mid..env.len() - 1).find(|&k| v(k) >= t && v(k + 1) < t)?;
        Some(k as f64 + (v(k) - t) / f64::from(env[k] - env[k + 1]))
    };
    let r50 = rising(0.5).unwrap_or(ia as f64);
    let f50 = falling(0.5).unwrap_or(ib as f64);
    let between = |a: Option<f64>, b: Option<f64>| a.zip(b).map_or(f64::NAN, |(a, b)| (b - a) / rate);

    // The frequency and the chirp, over the middle 80 %.
    let fa = ((r50 + 0.1 * (f50 - r50)) as usize).max(1);
    let fb = ((f50 - 0.1 * (f50 - r50)) as usize + 1).min(y.len());
    let [mut sw, mut swf, mut sx, mut sxx, mut sxy, mut sy] = [0f64; 6];
    for k in fa..fb {
        let f = f64::from(arg(mul_conj(y[k], y[k - 1]))) / TAU * rate;
        let wt = f64::from(norm(y[k]));
        let x = (k - fa) as f64 / rate;
        sw += wt;
        swf += wt * f;
        sx += x;
        sxx += x * x;
        sxy += x * f;
        sy += f;
    }
    let n = fb.saturating_sub(fa) as f64;
    let den = n * sxx - sx * sx;
    Pulse {
        toa: c.rd.time_of((a - margin) as f64 + r50),
        width: (f50 - r50) / rate,
        pri: f64::NAN,
        peak_db: db(peak),
        mean_db: db(sum(&power().collect::<Vec<_>>()) / w.max(1) as f64),
        freq_hz: c.rd.center() + if sw > 0.0 { swf / sw } else { 0.0 },
        chirp: if n > 2.0 && den > 0.0 { (n * sxy - sx * sy) / den } else { 0.0 },
        rise: between(rising(0.1), rising(0.9)),
        fall: between(falling(0.9), falling(0.1)),
    }
}

/// The mean of each group of values within 1 % of the mean of the smaller ones.
fn group(mut v: Vec<f64>) -> Vec<f64> {
    v.sort_by(f64::total_cmp);
    let mut out = Vec::new();
    let (mut s, mut n) = (0.0, 0.0);
    for x in v {
        if n > 0.0 && x > (s / n) * 1.01 {
            out.push(s / n);
            (s, n) = (0.0, 0.0);
        }
        s += x;
        n += 1.0;
    }
    if n > 0.0 {
        out.push(s / n);
    }
    out
}

pub(super) fn pulses(c: &Ctx, p: &PulseParams) -> Result<PulseRes, Stop> {
    let rate = c.rate();
    let smooth = p.smooth.clamp(1, 1 << 16);
    let noise_db = noise_floor(c, smooth)?;
    let threshold_db = if p.auto_threshold { noise_db + p.threshold_db } else { p.threshold_db };
    let on = 10f64.powf(threshold_db / 10.0);
    let off = on * 10f64.powf(-p.hysteresis_db.max(0.0) / 10.0);
    let min = ((p.min_width_s * rate).round() as i64).max(1);
    let max = p.max_pulses.clamp(1, 10_000_000);
    let search = Edges { on, off, min, max, start: None, cut: false, found: Vec::new() };
    let (edges, truncated) = edges(c, smooth, search)?;
    let mut pulses = parallel_map(edges.len(), 16, |range| {
        let (mut y, mut env, mut out) = (Vec::new(), Vec::new(), Vec::with_capacity(range.len()));
        for i in range {
            if i & 63 == 0 && (c.cancelled)() {
                break;
            }
            out.push(measure(c, edges[i], smooth, &mut y, &mut env));
        }
        out
    })
    .concat();
    c.check()?;
    pulses.sort_by(|a, b| a.toa.total_cmp(&b.toa));
    for i in 1..pulses.len() {
        pulses[i].pri = pulses[i].toa - pulses[i - 1].toa;
    }
    let mut widths: Vec<f64> = pulses.iter().map(|u| u.width).collect();
    let pris: Vec<f64> = pulses.iter().skip(1).map(|u| u.pri).collect();
    let mean = |v: &[f64]| if v.is_empty() { 0.0 } else { sum(v) / v.len() as f64 };
    let (mean_width, mean_pri) = (mean(&widths), mean(&pris));
    let mut r = PulseRes {
        truncated,
        noise_db,
        threshold_db,
        pri_groups: group(pris),
        mean_width,
        mean_pri,
        duty: if mean_pri > 0.0 { mean_width / mean_pri } else { 0.0 },
        ..Default::default()
    };
    let overlay = pulses.len().min(p.overlay_pulses.min(2000));
    if overlay > 0 {
        let width = percentile(&mut widths, 0.5) * rate;
        let pre = ((0.25 * width).max(4.0) + smooth as f64).ceil() as usize;
        let post = ((1.25 * width).max(8.0) + smooth as f64).ceil() as usize;
        let len = pre + post;
        let cols = len.min(800);
        r.overlay_t = (0..cols).map(|i| ((i * len / cols) as f64 - pre as f64) / rate).collect();
        r.overlay_db = parallel_map(overlay, 8, |range| {
            let mut y = vec![[0f32; 2]; len];
            let row = |i: usize| {
                c.read_here((pulses[i].toa * rate).round() as i64 - pre as i64, &mut y);
                let mut row = vec![-200f32; cols];
                for (k, &v) in y.iter().enumerate() {
                    let o = &mut row[k * cols / len];
                    *o = o.max(db(norm(v).into()) as f32);
                }
                row
            };
            range.map(row).collect::<Vec<_>>()
        })
        .concat();
    }
    r.pulses = pulses;
    c.check()?;
    Ok(r)
}

// ---------------------------------------------------------------------------
// Range-Doppler map (issue #152)
// ---------------------------------------------------------------------------
/// m/s
pub const LIGHT_SPEED: f64 = 299_792_458.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RdRef {
    /// The mean of the pulses, with their phases aligned.
    #[default]
    Mean,
    /// One pulse.
    Pulse,
    Template,
}
impl RdRef {
    pub const ALL: [RdRef; 3] = [Self::Mean, Self::Pulse, Self::Template];
    pub fn name(self) -> &'static str {
        ["mean", "pulse", "template"][self as usize]
    }
}
/// A coherent pulse train with a fixed PRI: the matched filter of each pulse
/// interval with a reference pulse (delay), then an FFT over the pulses at each
/// delay (Doppler). The pulses come from the pulse detection; only those within
/// `pulse_db` of the strongest are used (the direct pulses, not the echoes).
/// docs/MANUAL.md, "The range-Doppler calculations".
#[derive(Debug, Clone, PartialEq)]
pub struct RangeDopplerParams {
    pub reference: RdRef,
    /// `RdRef::Pulse`: which one, from 0 (the first used).
    pub ref_pulse: usize,
    /// `RdRef::Template`: input samples.
    pub template: (i64, i64),
    /// In the coherent interval: the first of the region.
    pub pulses: usize,
    pub pulse_db: f64,
    /// On the reference (lower range sidelobes).
    pub range_window: WindowType,
    /// Over the pulses.
    pub doppler_window: WindowType,
    /// Subtract the mean over the pulses at each delay (zero Doppler).
    pub remove_zero: bool,
    /// s from each pulse; the end 0 = the PRI less the reference.
    pub delays: (f64, f64),
    /// The points and the colors: down to the peak minus this.
    pub range_db: f64,
    /// Input samples where the recording has a gap (its SigMF annotations).
    pub gaps: Vec<i64>,
}
impl Default for RangeDopplerParams {
    fn default() -> Self {
        RangeDopplerParams {
            reference: RdRef::Mean,
            ref_pulse: 0,
            template: (0, 0),
            pulses: 256,
            pulse_db: 10.0,
            range_window: WindowType::Rect,
            doppler_window: WindowType::BlackmanHarris,
            remove_zero: false,
            delays: (0.0, 0.0),
            range_db: 60.0,
            gaps: Vec::new(),
        }
    }
}
/// The starts of the gaps that wvt's recorder wrote as annotations ("samples dropped").
pub fn recording_gaps(annotations: &[SigmfAnnotation]) -> Vec<i64> {
    use bstr::ByteSlice;
    annotations.iter().filter(|a| a.comment.contains_str("samples dropped")).map(|a| a.start).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RdPoint {
    pub delay_s: f64,
    /// c delay / 2 (monostatic).
    pub range_m: f64,
    pub doppler_hz: f64,
    /// Doppler c / (2 fc), over 0 = toward the radar; NaN without fc.
    pub speed_mps: f64,
    /// 0 dB: an echo the size of the reference.
    pub db: f64,
}
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RangeDopplerRes {
    /// Used.
    pub pulses: usize,
    /// Detected in the region, of all levels: also the echoes.
    pub pulses_found: usize,
    /// Detected, but more than `pulse_db` under the strongest.
    pub weaker: usize,
    /// s
    pub pri: f64,
    /// Hz
    pub prf: f64,
    /// s (file time)
    pub first_pulse: f64,
    /// The length of the reference (s).
    pub ref_len: f64,
    /// The channel center (Hz); `None`: no speeds.
    pub fc: Option<f64>,
    /// s
    pub delays: (f64, f64),
    /// Hz between the columns (the FFT has 2x zero padding).
    pub doppler_step: f64,
    /// The strongest cell, and the median cell.
    pub peak_db: f64,
    pub floor_db: f64,
    /// The map in dB: columns from -prf / 2, rows from the first delay. A row is the
    /// largest of its delays when there are more than 1024.
    pub image: Image,
    /// The strongest first, at most 100.
    pub points: Vec<RdPoint>,
    /// "" or a remark.
    pub warn: String,
}
impl RangeDopplerRes {
    /// NaN without fc.
    pub fn speed_of(&self, hz: f64) -> f64 {
        self.fc.map_or(f64::NAN, |fc| hz * LIGHT_SPEED / (2.0 * fc))
    }
    pub fn range_of(&self, s: f64) -> f64 {
        s * LIGHT_SPEED / 2.0
    }
}

/// The PRI and the time of the first pulse, from the line that fits the pulses. An
/// error when the PRI is not fixed.
fn fixed_pri(pulses: &[Pulse], rate: f64) -> Result<(f64, f64), String> {
    let pris: Vec<f64> = pulses.windows(2).map(|w| w[1].toa - w[0].toa).collect();
    let median = percentile(&mut pris.clone(), 0.5);
    for (pri, at) in pris.iter().zip(&pulses[1..]) {
        let (ratio, toa) = (pri / median, at.toa);
        if (ratio - 1.0).abs() <= 0.01 {
            continue;
        }
        if (ratio - ratio.round()).abs() < 0.02 && ratio > 1.5 {
            return Err(format!(
                "A pulse is missing before {toa:.6} s (a gap of {ratio:.0} PRIs). The map needs a pulse in each PRI: \
                 select a region without the gap, or a lower threshold on the Pulses tab."
            ));
        }
        return Err(format!(
            "The PRI is not fixed: {} and {} (at {toa:.6} s). The map needs a fixed PRI; a stagger or a jitter needs a \
             different calculation. If strong echoes count as pulses, set a lower Pulses within.",
            fmt_si(median, "s", 5),
            fmt_si(*pri, "s", 5)
        ));
    }
    let n = pulses.len() as f64;
    let (mut sx, mut sy, mut sxx, mut sxy) = (0.0, 0.0, 0.0, 0.0);
    for (k, u) in pulses.iter().enumerate() {
        let k = k as f64;
        sx += k;
        sy += u.toa;
        sxx += k * k;
        sxy += k * u.toa;
    }
    let pri = (n * sxy - sx * sy) / (n * sxx - sx * sx);
    let t0 = (sy - pri * sx) / n;
    let off = |k: usize| (pulses[k].toa - (t0 + pri * k as f64)).abs();
    let worst = (1..pulses.len()).fold(0, |m, k| if off(k) > off(m) { k } else { m });
    if off(worst) > (2.0 / rate).max(0.002 * pri) {
        return Err(format!(
            "The pulses do not fit a fixed PRI: the pulse at {} is {} from it. The recording can have a gap, or the PRI \
             a jitter.",
            fmt_si(pulses[worst].toa, "s", 8),
            fmt_si(off(worst), "s", 3)
        ));
    }
    Ok((pri, t0))
}

/// The reference pulse.
fn reference(c: &Ctx, p: &RangeDopplerParams, pulses: &[Pulse]) -> Result<Vec<Cf32>, Stop> {
    const MOST: i64 = 1 << 17;
    if p.reference == RdRef::Template {
        let (a, b) = (c.rd.out_index(p.template.0), c.rd.out_index(p.template.1));
        if b - a < 2 {
            return Err("The template is too short. Put the time markers around one pulse.".into());
        }
        if b - a > MOST {
            return Err("The template has more than 131072 samples. Put the time markers around one pulse.".into());
        }
        let mut y = vec![[0f32; 2]; (b - a) as usize];
        c.read(a, &mut y)?;
        return Ok(y);
    }
    let width = percentile(&mut pulses.iter().map(|u| u.width).collect::<Vec<_>>(), 0.5);
    let len = ((width * c.rate()).round() as i64).max(2);
    if len > MOST {
        return Err("The pulses are longer than 131072 samples. Decimate with the channel filter.".into());
    }
    // The samples from a time on, interpolated.
    let segment = |toa: f64| {
        let x = toa * c.rate();
        let f = (x - x.floor()) as f32;
        let mut y = vec![[0f32; 2]; len as usize + 1];
        c.read_here(x.floor() as i64, &mut y);
        y.windows(2).map(|w| [0, 1].map(|k| w[0][k] + f * (w[1][k] - w[0][k]))).collect::<Vec<Cf32>>()
    };
    if p.reference == RdRef::Pulse {
        return Ok(segment(pulses[p.ref_pulse.min(pulses.len() - 1)].toa));
    }
    // The mean, each pulse turned to the phase of the first.
    let first = segment(pulses[0].toa);
    let mut mean = vec![[0f32; 2]; len as usize];
    for u in pulses {
        let seg = segment(u.toa);
        let s: Complex64 = first.iter().zip(&seg).map(|(&a, &b)| wide(mul_conj(b, a))).sum();
        let turn = if s.norm() > 0.0 { (s / s.norm()).conj() } else { 1.0.into() };
        let turn = [turn.re as f32, turn.im as f32];
        for (o, &v) in mean.iter_mut().zip(&seg) {
            let v = mul(v, turn);
            *o = [o[0] + v[0], o[1] + v[1]];
        }
    }
    let n = pulses.len() as f32;
    Ok(mean.iter().map(|v| v.map(|x| x / n)).collect())
}

pub(super) fn range_doppler(c: &Ctx, p: &RangeDopplerParams, pulse: &PulseParams) -> Result<RangeDopplerRes, Stop> {
    let rate = c.rate();
    // 1. The pulses, then the strong ones (the direct pulses).
    let mut all = pulses(c, &PulseParams { overlay_pulses: 0, ..*pulse })?.pulses;
    let pulses_found = all.len();
    let top = all.iter().map(|u| u.peak_db).fold(-400.0, f64::max);
    all.retain(|u| u.peak_db >= top - p.pulse_db.max(0.0));
    let strong = all.len();
    all.truncate(p.pulses.clamp(4, 4096));
    let m = all.len();
    if m < 4 {
        return Err(format!(
            "The region has {strong} pulses: the map needs 4 or more. Select a longer region, or change the threshold on \
             the Pulses tab."
        )
        .into());
    }
    // 2. The PRI, and the gaps of the recording in the pulses used.
    let (pri, t0) = fixed_pri(&all, rate)?;
    let gap_s = p.gaps.iter().map(|&g| g as f64 / c.rd.source().fs).find(|&t| t > t0 && t < t0 + pri * m as f64);
    if let Some(t) = gap_s {
        return Err(format!(
            "The recording has a gap at {} (samples dropped). The pulses after it are not coherent with those before \
             it: select a region without the gap.",
            fmt_si(t, "s", 8)
        )
        .into());
    }
    // 3. The reference, with the range window. Scale: an echo of the shape of the
    // reference, and of its size, gives 1.
    let reference = reference(c, p, &all)?;
    let len = reference.len();
    let wr = make_window(p.range_window, len);
    let gain: f64 = reference.iter().zip(&wr).map(|(&v, w)| f64::from(w * norm(v))).sum();
    if !(gain > 0.0) {
        return Err("The reference has no signal.".into());
    }
    // 4. The delays, up to the PRI less the reference: an echo after that meets the
    // next pulse (and the next pulse would be a point at the end).
    let per_pri = ((pri * rate).floor() as i64 - len as i64).max(2);
    let d0 = ((p.delays.0.max(0.0) * rate).floor() as i64).clamp(0, per_pri - 1);
    let end = if p.delays.1 > 0.0 { (p.delays.1 * rate).ceil() as i64 } else { per_pri };
    let d1 = end.clamp(d0 + 1, per_pri);
    let n_del = (d1 - d0) as usize;
    let n_dop = next_pow2(2 * m as i64).max(64);
    if n_del * n_dop > 1 << 24 {
        return Err(format!(
            "The map has too many cells ({n_del} delays by {n_dop} Doppler bins). Use fewer pulses, a shorter delay \
             range, or decimate with the channel filter."
        )
        .into());
    }
    // 5. The matched filter of each pulse interval.
    let nf = next_pow2((n_del + len + 1) as i64).max(1 << 10);
    let fft = Fft::get(nf);
    let mut h = vec![[0f32; 2]; nf];
    h.iter_mut().zip(&reference).zip(&wr).for_each(|((o, v), w)| *o = v.map(|x| x * w));
    fft.forward(&mut h);
    let scale = (1.0 / (nf as f64 * gain)) as f32;
    if let Some(p) = c.progress {
        p.reset(m as i64);
    }
    let intervals = parallel_map(m, 1, |range| {
        let mut x = vec![[0f32; 2]; nf];
        let mut out = Vec::with_capacity(range.len() * n_del);
        for k in range {
            if (c.cancelled)() {
                break;
            }
            let at = (t0 + pri * k as f64) * rate;
            c.read_here(at.floor() as i64 + d0, &mut x);
            fft.forward(&mut x);
            x.iter_mut().zip(&h).for_each(|(x, &h)| *x = mul_conj(*x, h));
            inverse_fft(&fft, &mut x);
            let f = (at - at.floor()) as f32; // the pulse is between two samples
            out.extend(x[..=n_del].windows(2).map(|w| [0, 1].map(|i| (w[0][i] + f * (w[1][i] - w[0][i])) * scale)));
            if let Some(p) = c.progress {
                p.add(1);
            }
        }
        out
    })
    .concat();
    c.check()?;
    // 6. At each delay: zero Doppler out, the window, the FFT over the pulses, and
    // dB with the columns from -prf / 2.
    let wd = make_window(p.doppler_window, m);
    let total: f64 = wd.iter().map(|&w| f64::from(w)).sum();
    let mut level = vec![0f32; n_del * n_dop];
    let fft = Fft::get(n_dop);
    parallel_chunks(&mut level, n_dop, 1, |first, part| {
        let mut s = vec![[0f32; 2]; n_dop];
        for (d, row) in (first..).zip(part.chunks_exact_mut(n_dop)) {
            s.fill([0.0; 2]);
            s.iter_mut().zip(intervals[d..].iter().step_by(n_del)).for_each(|(o, v)| *o = *v);
            if p.remove_zero {
                let sum = s[..m].iter().fold([0f32; 2], |a, v| [a[0] + v[0], a[1] + v[1]]);
                let mean = sum.map(|v| v / m as f32);
                s[..m].iter_mut().for_each(|v| *v = [v[0] - mean[0], v[1] - mean[1]]);
            }
            s.iter_mut().zip(&wd).for_each(|(v, w)| *v = v.map(|x| x * (w / total as f32)));
            fft.forward(&mut s);
            let shifted = s[n_dop / 2..].iter().chain(&s[..n_dop / 2]);
            row.iter_mut().zip(shifted).for_each(|(o, &v)| *o = db(norm(v).into()) as f32);
        }
    });
    c.check()?;
    let fc = Some(c.rd.center()).filter(|&f| f > 0.0);
    let mut r = RangeDopplerRes {
        pulses: m,
        pulses_found,
        weaker: pulses_found - strong,
        pri,
        prf: 1.0 / pri,
        first_pulse: t0,
        ref_len: len as f64 / rate,
        fc,
        delays: (d0 as f64 / rate, d1 as f64 / rate),
        doppler_step: 1.0 / pri / n_dop as f64,
        peak_db: level.iter().copied().fold(f32::NEG_INFINITY, f32::max).into(),
        floor_db: percentile_of(&level, 0.5),
        ..Default::default()
    };
    r.points = points(&r, &level, n_dop, d0, p.range_db, rate);
    // The picture: at most 1024 rows, each the largest of its delays.
    let group = n_del.div_ceil(1024);
    let mut px = vec![-400f32; n_dop * n_del.div_ceil(group)];
    for (rows, out) in level.chunks(group * n_dop).zip(px.chunks_exact_mut(n_dop)) {
        for row in rows.chunks_exact(n_dop) {
            out.iter_mut().zip(row).for_each(|(o, &v)| *o = o.max(v));
        }
    }
    r.image = Image { w: n_dop, h: px.len() / n_dop, px };
    if fc.is_none() {
        r.warn = "The channel center is not known: no speeds (set the center frequency).".into();
    }
    c.check()?;
    Ok(r)
}

/// The cells over their 8 neighbors, over the floor by 12 dB and within `range_db`
/// of the peak: the strongest 100.
fn points(r: &RangeDopplerRes, level: &[f32], n_dop: usize, d0: i64, range_db: f64, rate: f64) -> Vec<RdPoint> {
    let n_del = level.len() / n_dop;
    let limit = (r.floor_db + 12.0).max(r.peak_db - range_db.max(1.0));
    // The columns go around.
    let at = |d: usize, c: usize, dc: i32| level[d * n_dop + (c as i32 + dc + n_dop as i32) as usize % n_dop];
    let is_top = |d: usize, c: usize, v: f32| {
        (-1..=1).filter_map(|dd| Some((dd, d.checked_add_signed(dd).filter(|&d| d < n_del)?))).all(|(dd, d)| {
            (-1..=1).filter(|&dc| (dd, dc) != (0, 0)).all(|dc| {
                let u = at(d, c, dc);
                // The first of equal cells.
                u < v || (u == v && (dd, dc) > (0, 0))
            })
        })
    };
    let mut out = Vec::new();
    for (i, &v) in level.iter().enumerate().filter(|(_, &v)| f64::from(v) >= limit) {
        let (d, c) = (i / n_dop, i % n_dop);
        if !is_top(d, c, v) {
            continue;
        }
        // The peak between the cells: a parabola through 3 cells in dB, in each direction.
        let mid = f64::from(v);
        let peak = |a: f32, b: f32| vertex(a.into(), mid, b.into());
        let (oc, lc) = peak(at(d, c, -1), at(d, c, 1));
        let (od, ld) = if d > 0 && d + 1 < n_del { peak(at(d - 1, c, 0), at(d + 1, c, 0)) } else { (0.0, mid) };
        let hz = (c as f64 - (n_dop / 2) as f64 + oc) * r.doppler_step;
        let doppler_hz = if hz.abs() < 0.01 * r.doppler_step { 0.0 } else { hz }; // not more precise than this
        let delay_s = ((d0 + d as i64) as f64 + od) / rate;
        out.push(RdPoint {
            delay_s,
            range_m: r.range_of(delay_s),
            doppler_hz,
            speed_mps: r.speed_of(doppler_hz),
            db: lc + ld - mid,
        });
    }
    out.sort_by(|a, b| b.db.total_cmp(&a.db));
    out.truncate(100);
    out
}
