//! The phase noise of a carrier (issue #150): L(f), its spurs and the integrated
//! phase error.
use std::f64::consts::{PI, TAU};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use super::math::*;
use crate::fft::Fft;
use crate::filter::{make_window, WindowType};
use crate::parallel::parallel_map;
use crate::Cf32;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhaseNoiseParams {
    /// The points of the curve in a decade (fewer = smoother).
    pub per_decade: i64,
    /// The offsets of the integrated phase error (Hz); 0 = the end of the curve.
    pub integrate: (f64, f64),
}
impl Default for PhaseNoiseParams {
    fn default() -> Self {
        PhaseNoiseParams { per_decade: 20, integrate: (0.0, 0.0) }
    }
}
/// A line of the spectrum of the phase, or a point of the curve.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PhaseSpur {
    /// Offset (Hz).
    pub f: f64,
    /// The level of one sideband (dBc).
    pub dbc: f64,
}
#[derive(Debug, Clone, PartialEq)]
pub struct PhaseNoiseRes {
    /// The mean (absolute Hz).
    pub carrier_hz: f64,
    /// The linear drift that was removed (Hz/s).
    pub drift: f64,
    /// The curve without the spurs: offset (Hz), L(f) (dBc/Hz).
    pub f: Vec<f64>,
    pub l: Vec<f64>,
    /// The curve at 1, 10, 100 ... Hz (dBc/Hz).
    pub decades: Vec<PhaseSpur>,
    /// By offset.
    pub spurs: Vec<PhaseSpur>,
    /// The offsets of the curve.
    pub range: (f64, f64),
    /// The offsets used for the two values below.
    pub integrated: (f64, f64),
    /// With the spurs. The jitter needs a carrier over 0 Hz, else NaN.
    pub rms_rad: f64,
    pub jitter_s: f64,
    /// "", or why the result can be wrong.
    pub warn: String,
}

/// The frequency of the strongest line (Hz from the channel center).
fn carrier(y: &[Cf32], rate: f64) -> f64 {
    let nf = 1usize << y.len().min(1 << 16).ilog2();
    let w = make_window(WindowType::BlackmanHarris, nf);
    let fft = Fft::get(nf);
    let blocks = (y.len() / nf).clamp(1, 64);
    let step = if blocks > 1 { (y.len() - nf) / (blocks - 1) } else { 0 };
    let mut p = vec![0f64; nf];
    let mut b = vec![[0f32; 2]; nf];
    for s in 0..blocks {
        b.iter_mut().zip(&y[s * step..]).zip(&w).for_each(|((o, v), w)| *o = v.map(|x| x * w));
        fft.forward(&mut b);
        let shifted = b[nf / 2..].iter().chain(&b[..nf / 2]);
        p.iter_mut().zip(shifted).for_each(|(p, &v)| *p += f64::from(norm(v)));
    }
    p.iter_mut().for_each(|v| *v = db(*v));
    let k = argmax(&p);
    (k as f64 + parabolic(&p, k).0 - (nf / 2) as f64) * rate / nf as f64
}

/// L(f) in each bin of an `nf`-point FFT (linear, 1/Hz), and the number of segments:
/// the mean over segments that overlap by half, each one less its own line. Two real
/// segments go in one FFT.
fn psd(c: &Ctx, ph: &[f64], nf: usize) -> Result<(Vec<f64>, usize), Stop> {
    let w = make_window(WindowType::BlackmanHarris, nf);
    let w2: f64 = w.iter().map(|&w| f64::from(w) * f64::from(w)).sum();
    let fft = Fft::get(nf);
    let half = nf / 2;
    let segs = (ph.len() - nf) / half + 1;
    let n = nf as f64;
    let mid = 0.5 * (n - 1.0);
    let stop = AtomicBool::new(false);
    let parts = parallel_map(segs.div_ceil(2), 1, |range| {
        let mut x = vec![[0f32; 2]; nf];
        let mut acc = vec![0f64; half];
        for q in range {
            if stop.load(Relaxed) || (c.cancelled)() {
                stop.store(true, Relaxed);
                break;
            }
            for (part, s) in [2 * q, 2 * q + 1].into_iter().enumerate() {
                if s >= segs {
                    x.iter_mut().for_each(|v| v[part] = 0.0);
                    continue;
                }
                let p = &ph[s * half..][..nf];
                let (mut s0, mut s1) = (0.0, 0.0);
                for (i, v) in p.iter().enumerate() {
                    s0 += v - p[0];
                    s1 += (v - p[0]) * (i as f64 - mid);
                }
                let (off, slope) = (p[0] + s0 / n, s1 * 12.0 / (n * (n * n - 1.0)));
                for (i, ((o, v), &w)) in x.iter_mut().zip(p).zip(&w).enumerate() {
                    o[part] = ((v - off - slope * (i as f64 - mid)) * f64::from(w)) as f32;
                }
            }
            fft.forward(&mut x);
            for k in 1..half {
                acc[k] += 0.5 * (f64::from(norm(x[k])) + f64::from(norm(x[nf - k])));
            }
        }
        acc
    });
    if stop.into_inner() {
        return Err(Stop::Cancelled);
    }
    let mut out = vec![0f64; half];
    parts.iter().for_each(|p| out.iter_mut().zip(p).for_each(|(a, b)| *a += b));
    let scale = c.rate() * w2 * segs as f64;
    out.iter_mut().for_each(|v| *v /= scale);
    Ok((out, segs))
}

/// The unwrapped phase of a signal, and what tells that it is not a clean carrier.
struct Unwrapped {
    ph: Vec<f64>,
    /// The samples whose phase jumps.
    jumps: usize,
    /// The deviation of the magnitude over its mean.
    spread: f64,
}
/// `None` without a signal.
fn unwrap(y: &[Cf32]) -> Option<Unwrapped> {
    let (mut turns, mut m1, mut m2) = (0.0, 0.0, 0.0);
    let mut jumps = 0;
    let mut ph: Vec<f64> = Vec::with_capacity(y.len());
    for &v in y {
        let a = f64::from(v[1]).atan2(v[0].into());
        if let Some(&last) = ph.last() {
            let step = a - (last - turns);
            if step > PI {
                turns -= TAU;
            } else if step < -PI {
                turns += TAU;
            }
            jumps += usize::from((a + turns - last).abs() > 1.0);
        }
        ph.push(a + turns);
        let p = f64::from(norm(v));
        m1 += p.sqrt();
        m2 += p;
    }
    let n = y.len() as f64;
    let (m1, m2) = (m1 / n, m2 / n);
    (m2 > 0.0).then(|| Unwrapped { ph, jumps, spread: (m2 - m1 * m1).max(0.0).sqrt() / m1 })
}

/// Removes the mean, the mean frequency and the linear drift from the phase. Returns
/// the last two (Hz, Hz/s).
fn remove_drift(ph: &mut [f64], rate: f64) -> (f64, f64) {
    // The grid is symmetric, so 1, x and x^2 - mean(x^2) are orthogonal.
    let n = ph.len() as f64;
    let half = 0.5 * (n - 1.0);
    let at = |k: usize| (k as f64 - half) / half;
    let mean_x2 = (0..ph.len()).map(|k| at(k) * at(k)).sum::<f64>() / n;
    let (mut s0, mut s1, mut s2, mut q2) = (0.0, 0.0, 0.0, 0.0);
    for (k, v) in ph.iter().enumerate() {
        let x = at(k);
        let q = x * x - mean_x2;
        s0 += v;
        s1 += x * v;
        s2 += q * v;
        q2 += q * q;
    }
    let (s0, s1, s2) = (s0 / n, s1 / (mean_x2 * n), s2 / q2);
    for (k, v) in ph.iter_mut().enumerate() {
        let x = at(k);
        *v -= s0 + s1 * x + s2 * (x * x - mean_x2);
    }
    let per_s = rate / half; // dx/dt
    (s1 * per_s / TAU, s2 * per_s * per_s / PI)
}

/// The spurs of `psd` from `lo` to `hi` Hz: bins over the level around them by more
/// than the noise can be. Takes them out of `clean`.
fn spurs(
    psd: &[f64],
    clean: &mut [f64],
    df: f64,
    (lo, hi): (f64, f64),
    k1: usize,
    segs: usize,
    out: &mut Vec<PhaseSpur>,
) {
    const LOBE: usize = 4; // the main lobe of the window
    let nb = psd.len();
    // A bound for the mean of `segs` powers: less than 1 in 1000 results has a false
    // one. With many segments that is a fraction of a dB, so also 3 dB: the bend of
    // the curve at the edge of the channel filter is not a spur.
    let n = segs as f64;
    let t = (1000.0 * 2.0 * nb as f64).ln();
    let over = (1.0 + (2.0 * t / n).sqrt() + t / n).max(2.0);
    let to_mean = 1.0 / (1.0 - 1.0 / (9.0 * n)).powi(3); // median to mean
    let median = |a: usize, b: usize| percentile(&mut psd[a..b].to_vec(), 0.5);
    for k in FIRST..=k1.min(nb.saturating_sub(LOBE + 9)) {
        let f = k as f64 * df;
        if f < lo || f >= hi || !(1..=LOBE).all(|i| psd[k] > psd[k - i] && psd[k] >= psd[k + i]) {
            continue;
        }
        let w = (k / 4).clamp(12, 64);
        // Each side by itself: their mean in dB follows a slope.
        let below = median(k.saturating_sub(w).max(1), k - LOBE);
        let above = median(k + LOBE + 1, nb.min(k + w + 1));
        let level = to_mean * (below * above).sqrt();
        if !(psd[k] > level * over) {
            continue;
        }
        let mut power = 0.0;
        for i in k - LOBE..=k + LOBE {
            power += (psd[i] - level).max(0.0) * df;
            clean[i] = clean[i].min(level);
        }
        let (off, _) = vertex(db(psd[k - 1]), db(psd[k]), db(psd[k + 1]));
        out.push(PhaseSpur { f: (k as f64 + off) * df, dbc: db(power) });
    }
}
/// The first bin that is used of an FFT, and of the longest one.
const FIRST: usize = 16;
const FIRST_LONGEST: usize = 6;

/// The curve at the powers of ten in it.
fn at_decades(f: &[f64], l: &[f64], (lo, hi): (f64, f64)) -> Vec<PhaseSpur> {
    let first = lo.log10().ceil() as i32;
    let point = |f0: f64| {
        let i = f.partition_point(|&v| v < f0);
        if i == 0 || i >= f.len() {
            return None;
        }
        let u = (f0 / f[i - 1]).ln() / (f[i] / f[i - 1]).ln();
        Some(PhaseSpur { f: f0, dbc: l[i - 1] + u * (l[i] - l[i - 1]) })
    };
    (first..).map(|e| 10f64.powi(e)).take_while(|&f| f <= hi).filter_map(point).collect()
}

pub(super) fn phase_noise(c: &Ctx, p: &PhaseNoiseParams, chan_bw: Option<f64>) -> Result<PhaseNoiseRes, Stop> {
    let rate = c.rate();
    let n = c.n as usize;
    if n < 1024 {
        return Err("The region is too short. Select 1024 samples or more.".into());
    }
    let mut y = c.read_all(c.n)?;
    let line = carrier(&y, rate);
    if line != 0.0 {
        mix_down(&mut y, line / rate, c.j0);
    }
    c.check()?;
    let none = "There is no signal in the region. Select a region with the signal in it.";
    let Unwrapped { mut ph, jumps, spread } = unwrap(&y).ok_or(none)?;
    drop(y);
    let (off, drift) = remove_drift(&mut ph, rate);
    let carrier = line + off;

    // One FFT length for each range of offsets: the long ones for the small offsets.
    let mut longest = 256;
    while longest * 2 <= n / 4 && longest < 1 << 22 {
        longest *= 2;
    }
    let shorter = std::iter::successors(Some(longest.min(1024)), |s| Some(s * 8)).take_while(|&s| s < longest);
    let sizes: Vec<usize> = shorter.chain([longest]).collect();
    let lo = FIRST_LONGEST as f64 * rate / longest as f64;
    // Outside of the channel filter there is only one sideband, or none.
    let hi = chan_bw.map_or(rate / 2.0, |bw| (rate / 2.0).min(bw / 2.0 - carrier.abs()));
    if !(hi > 2.0 * lo) {
        return Err(
            "The region is too short, or the carrier is at the edge of the channel. Select a longer region, or \
                    put the channel's center on the carrier."
                .into(),
        );
    }
    let given = |v: f64, end: f64| if v > 0.0 { v } else { end };
    let int_lo = given(p.integrate.0, lo).clamp(lo, hi);
    let int_hi = given(p.integrate.1, hi).clamp(int_lo, hi);

    // The cells of the curve: the sums of the powers and of the logs of the offsets.
    let per = p.per_decade.clamp(5, 100) as f64;
    let g0 = (lo.log10() * per).floor();
    let mut cells = vec![(0f64, 0f64, 0u32); ((hi.log10() * per).ceil() - g0) as usize + 2];
    let mut area = 0.0; // the integral of L(f)
    let mut spur_list = Vec::new();
    let mut top = hi;
    for nf in sizes {
        let (psd, segs) = psd(c, &ph, nf)?;
        let df = rate / nf as f64;
        let k0 = if nf == longest { FIRST_LONGEST } else { FIRST };
        let from = lo.max(k0 as f64 * df);
        let k1 = ((top / df).ceil() as usize).min(psd.len() - 1);
        for (k, v) in psd.iter().enumerate().take(k1 + 1).skip(k0) {
            let a = ((k as f64 - 0.5) * df).max(from).max(int_lo);
            let b = ((k as f64 + 0.5) * df).min(top).min(int_hi);
            if b > a {
                area += v * (b - a);
            }
        }
        let mut clean = psd.clone();
        spurs(&psd, &mut clean, df, (from, top), k1, segs, &mut spur_list);
        for (k, v) in clean.iter().enumerate().take(k1 + 1).skip(k0) {
            let f = k as f64 * df;
            if f < from || f > top || (f == top && top < hi) {
                continue;
            }
            let i = ((f.log10() * per).floor() - g0).clamp(0.0, cells.len() as f64 - 1.0) as usize;
            let cell = &mut cells[i];
            *cell = (cell.0 + v, cell.1 + f.ln(), cell.2 + 1);
        }
        top = from;
    }
    let curve = cells.iter().filter(|c| c.2 > 0 && c.0 > 0.0).map(|&(p, f, n)| {
        let n = f64::from(n);
        ((f / n).exp(), 10.0 * (p / n).log10())
    });
    let (f, l): (Vec<f64>, Vec<f64>) = curve.unzip();
    spur_list.sort_by(|a, b| a.f.total_cmp(&b.f));
    let carrier_hz = c.rd.center() + carrier;
    let rms_rad = (2.0 * area).sqrt();
    let warn = if jumps as f64 > (1e-5 * n as f64).max(3.0) {
        "The phase jumps between samples: the signal has modulation, or the SNR is too low."
    } else if spread > 0.25 {
        "The amplitude is not constant: the signal has modulation or pulses, or the SNR is too low."
    } else if rms_rad > 1.0 {
        "The phase error is more than 1 rad: the signal has modulation, or the carrier is not stable."
    } else {
        ""
    };
    Ok(PhaseNoiseRes {
        carrier_hz,
        drift,
        decades: at_decades(&f, &l, (lo, hi)),
        f,
        l,
        spurs: spur_list,
        range: (lo, hi),
        integrated: (int_lo, int_hi),
        rms_rad,
        jitter_s: if carrier_hz > 0.0 { rms_rad / (TAU * carrier_hz) } else { f64::NAN },
        warn: warn.into(),
    })
}
