//! What the kinds of analysis share: the reads of the region, percentiles,
//! peaks, interpolation, and the average of spectra (Welch).
use std::f64::consts::{FRAC_PI_4, TAU};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use num_complex::Complex64;
use wvt_common::progress::Progress;

use super::CarrierFix;
use crate::density::DensityGrid;
pub(super) use crate::detect::{db, percentile};
pub(super) use crate::engine::{madd64, norm};
use crate::engine::{CancelFn, ChannelReader};
use crate::fft::Fft;
use crate::filter::{make_window, window_norm, WindowType};
use crate::parallel::{parallel_chunks, parallel_map};
use crate::Cf32;

pub(super) const TINY: f64 = 1e-30;

/// Why a kind gives no result.
pub(super) enum Stop {
    Cancelled,
    Failed(String),
}
impl From<&str> for Stop {
    fn from(s: &str) -> Stop {
        Stop::Failed(s.into())
    }
}
impl From<String> for Stop {
    fn from(s: String) -> Stop {
        Stop::Failed(s)
    }
}

/// The region: outputs `j0` to `j0 + n` of the channel.
pub(super) struct Ctx<'a> {
    pub rd: &'a ChannelReader,
    pub j0: i64,
    pub n: i64,
    pub cancelled: CancelFn<'a>,
    pub progress: Option<&'a Progress>,
}
impl Ctx<'_> {
    pub fn rate(&self) -> f64 {
        self.rd.rate()
    }
    pub fn check(&self) -> Result<(), Stop> {
        if (self.cancelled)() {
            Err(Stop::Cancelled)
        } else {
            Ok(())
        }
    }
    pub fn read(&self, j: i64, y: &mut [Cf32]) -> Result<(), Stop> {
        if self.rd.read(j, y, self.cancelled, true, None) {
            Ok(())
        } else {
            Err(Stop::Cancelled)
        }
    }
    /// For threads that are already parallel: a cancelled read shows in the next `check`.
    pub fn read_here(&self, j: i64, y: &mut [Cf32]) {
        let _ = self.rd.read(j, y, self.cancelled, false, None);
    }
    /// The first `n` outputs of the region.
    pub fn read_all(&self, n: i64) -> Result<Vec<Cf32>, Stop> {
        let mut y = vec![[0f32; 2]; n as usize];
        if let Some(p) = self.progress {
            p.reset(n);
        }
        if self.rd.read(self.j0, &mut y, self.cancelled, true, self.progress) {
            Ok(y)
        } else {
            Err(Stop::Cancelled)
        }
    }
    /// Reads the region in blocks of `block` outputs. Each one also has the next
    /// `overlap` outputs, so that a window that starts in it can end in the next.
    /// `f` gets the data, the length of the block and the index of its first
    /// output, and returns false to stop.
    pub fn blocks(
        &self,
        block: i64,
        overlap: i64,
        progress: Option<&Progress>,
        mut f: impl FnMut(&[Cf32], usize, i64) -> bool,
    ) -> Result<(), Stop> {
        if let Some(p) = progress {
            p.reset(self.n);
        }
        let mut y = Vec::new();
        for a in (0..self.n).step_by(block as usize) {
            let len = block.min(self.n - a);
            y.resize((len + overlap).min(self.n - a) as usize, [0f32; 2]);
            self.read(self.j0 + a, &mut y)?;
            if let Some(p) = progress {
                p.add(len);
            }
            if !f(&y, len as usize, self.j0 + a) {
                break;
            }
            self.check()?;
        }
        self.check()
    }
}

pub(super) fn wide(v: Cf32) -> Complex64 {
    Complex64::new(v[0].into(), v[1].into())
}
/// Not fused: a phase step of exactly half a turn keeps its sign.
pub(super) fn mul(a: Cf32, b: Cf32) -> Cf32 {
    [a[0] * b[0] - a[1] * b[1], a[0] * b[1] + a[1] * b[0]]
}
/// a times the conjugate of b.
pub(super) fn mul_conj(a: Cf32, b: Cf32) -> Cf32 {
    mul(a, [b[0], -b[1]])
}
pub(super) fn abs(v: Cf32) -> f32 {
    v[0].hypot(v[1])
}
pub(super) fn arg(v: Cf32) -> f32 {
    v[1].atan2(v[0])
}
/// The unit vector at a phase (rad).
pub(super) fn cis(ph: f64) -> Cf32 {
    let (s, c) = ph.sin_cos();
    [c as f32, s as f32]
}
/// v^power (1 or more).
pub(super) fn pow(v: Cf32, power: i32) -> Cf32 {
    (1..power).fold(v, |p, _| mul(p, v))
}
pub(super) fn sum(v: &[f64]) -> f64 {
    v.iter().sum()
}

/// The smallest power of two that is `n` or more, at most 2^30.
pub fn next_pow2(n: i64) -> usize {
    (n.clamp(1, 1 << 30) as usize).next_power_of_two()
}

/// The percentile of the finite values, of at most about a million of them.
pub(super) fn percentile_of<T: Copy + Into<f64>>(x: &[T], q: f64) -> f64 {
    let step = (x.len() / 1_000_000).max(1);
    let mut v: Vec<f64> = x.iter().step_by(step).map(|&v| v.into()).filter(|v| v.is_finite()).collect();
    percentile(&mut v, q)
}

/// The first of the largest values.
pub(super) fn argmax(v: &[f64]) -> usize {
    (1..v.len()).fold(0, |m, i| if v[m] < v[i] { i } else { m })
}

/// The top of a parabola through 3 values: its offset from the middle one (-0.5
/// to 0.5), and its height.
pub(super) fn vertex(a: f64, b: f64, c: f64) -> (f64, f64) {
    let den = a - 2.0 * b + c;
    let off = if den < 0.0 { (0.5 * (a - c) / den).clamp(-0.5, 0.5) } else { 0.0 };
    (off, b - 0.25 * (a - c) * off)
}
/// The same at the peak `k` of `y`: no offset at its ends.
pub(super) fn parabolic(y: &[f64], k: usize) -> (f64, f64) {
    if k == 0 || k + 1 >= y.len() {
        return (0.0, y[k]);
    }
    vertex(y[k - 1], y[k], y[k + 1])
}

/// `d` holds FFTs of `n` points one after the other: forward (e^-i) or inverse
/// (e^+i), in place, not scaled. False when cancelled.
pub(super) fn fft_blocks(d: &mut [Cf32], n: usize, inverse: bool, cancelled: CancelFn) -> bool {
    let fft = Fft::get(n);
    let aborted = AtomicBool::new(false);
    parallel_chunks(d, n, 1, |_, part| {
        for (k, x) in part.chunks_exact_mut(n).enumerate() {
            if k & 63 == 0 && cancelled() {
                aborted.store(true, Relaxed);
                return;
            }
            if inverse {
                inverse_fft(&fft, x);
            } else {
                fft.forward(x);
            }
        }
    });
    !aborted.into_inner()
}
/// The inverse FFT, not scaled.
pub(super) fn inverse_fft(fft: &Fft, x: &mut [Cf32]) {
    x.iter_mut().for_each(|v| v[1] = -v[1]);
    fft.forward(x);
    x.iter_mut().for_each(|v| v[1] = -v[1]);
}

/// The sum, the largest and the smallest of the powers of each bin, over `count` FFTs.
pub(super) struct Welch {
    pub sum: Vec<f64>,
    pub max: Vec<f64>,
    pub min: Vec<f64>,
    pub count: i64,
    pub density: Option<DensityGrid>,
}
impl Welch {
    pub fn new(nfft: usize, density: Option<DensityGrid>) -> Welch {
        Welch { sum: vec![0.0; nfft], max: vec![0.0; nfft], min: vec![f64::INFINITY; nfft], count: 0, density }
    }
    fn merge(&mut self, o: &Welch) {
        self.sum.iter_mut().zip(&o.sum).for_each(|(a, b)| *a += b);
        self.max.iter_mut().zip(&o.max).for_each(|(a, &b)| *a = a.max(b));
        self.min.iter_mut().zip(&o.min).for_each(|(a, &b)| *a = a.min(b));
        self.count += o.count;
        if let (Some(a), Some(b)) = (&mut self.density, &o.density) {
            a.merge(b);
        }
    }
    /// The mean power of each bin.
    pub fn mean(&self) -> Vec<f64> {
        let count = self.count.max(1) as f64;
        self.sum.iter().map(|v| v / count).collect()
    }
}

/// How the FFTs are taken: their window, and the step from one to the next.
pub(super) struct Segments {
    w: Vec<f32>,
    norm: f64,
    hop: usize,
}
impl Segments {
    pub fn new(nfft: usize, window: WindowType, overlap: f64) -> Segments {
        let w = make_window(window, nfft);
        let hop = (nfft as f64 * (1.0 - overlap.clamp(0.0, 0.95))).round().max(1.0) as usize;
        Segments { norm: window_norm(&w), w, hop }
    }
    /// Adds `count` FFTs of `x`.
    fn add(&self, x: &[Cf32], count: usize, acc: &mut Welch, cancelled: CancelFn) {
        let nfft = self.w.len();
        let fft = Fft::get(nfft);
        let empty = acc.density.as_ref().map(|d| {
            let mut d = d.clone();
            d.clear();
            d
        });
        let parts = parallel_map(count, 4, |range| {
            let mut a = Welch::new(nfft, empty.clone());
            let mut buf = vec![[0f32; 2]; nfft];
            let mut one = vec![0f32; if a.density.is_some() { nfft } else { 0 }];
            for s in range {
                if s & 15 == 0 && cancelled() {
                    break;
                }
                for ((o, v), w) in buf.iter_mut().zip(&x[s * self.hop..]).zip(&self.w) {
                    *o = [v[0] * w, v[1] * w];
                }
                fft.forward(&mut buf);
                let (hi, lo) = buf.split_at(nfft / 2);
                for (half, at) in [(lo, 0), (hi, nfft / 2)] {
                    let sums = a.sum[at..].iter_mut().zip(&mut a.max[at..]).zip(&mut a.min[at..]);
                    for (((sum, max), min), &v) in sums.zip(half) {
                        let p = f64::from(norm(v)) * self.norm;
                        *sum += p;
                        *max = max.max(p);
                        *min = min.min(p);
                    }
                    if a.density.is_some() {
                        one[at..].iter_mut().zip(half).for_each(|(o, &v)| *o = (f64::from(norm(v)) * self.norm) as f32);
                    }
                }
                if let Some(d) = &mut a.density {
                    d.add(&one, 1.0);
                }
                a.count += 1;
            }
            a
        });
        parts.iter().for_each(|p| acc.merge(p));
    }
    /// All of `x`. Fewer samples than one FFT: one FFT, filled with zeros.
    pub fn all(&self, x: &[Cf32], acc: &mut Welch) {
        let nfft = self.w.len();
        let never = &crate::engine::never;
        if x.len() < nfft {
            let mut y = x.to_vec();
            y.resize(nfft, [0.0; 2]);
            self.add(&y, 1, acc, never);
        } else {
            self.add(x, (x.len() - nfft) / self.hop + 1, acc, never);
        }
    }
    /// The region, read in blocks.
    pub fn stream(&self, c: &Ctx, acc: &mut Welch) -> Result<(), Stop> {
        let nfft = self.w.len() as i64;
        if c.n < nfft {
            let mut y = c.read_all(c.n)?;
            y.resize(nfft as usize, [0.0; 2]);
            self.add(&y, 1, acc, c.cancelled);
            return c.check();
        }
        let hop = self.hop as i64;
        let count = (c.n - nfft) / hop + 1;
        let per_block = ((1 << 22) / hop).max(1);
        c.blocks(per_block * hop, nfft, c.progress, |y, _, ja| {
            let first = (ja - c.j0) / hop; // blocks start at a multiple of hop
            let here = per_block.min(count - first);
            let fit = ((y.len() as i64 - nfft) / hop + 1).clamp(0, here);
            self.add(y, fit as usize, acc, c.cancelled);
            first + here < count
        })
    }
}

/// The average of the spectra of `x`: `nfft` powers, fftshifted, scaled so that a
/// full-scale tone in one bin reads 1.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Psd {
    pub mean: Vec<f64>,
    pub max: Vec<f64>,
    pub min: Vec<f64>,
    /// The number of FFTs; 0 when `x` is shorter than one (then one with zeros).
    pub ffts: i64,
}
pub fn welch_psd(x: &[Cf32], nfft: usize, window: WindowType, overlap: f64) -> Psd {
    let mut acc = Welch::new(nfft, None);
    Segments::new(nfft, window, overlap).all(x, &mut acc);
    let ffts = if x.len() < nfft { 0 } else { acc.count };
    Psd { mean: acc.mean(), max: acc.max, min: acc.min, ffts }
}

/// The frequency of each bin (fftshifted).
pub(super) fn bin_freqs(nfft: usize, rate: f64, center: f64) -> Vec<f64> {
    (0..nfft).map(|i| center + (i as f64 - (nfft / 2) as f64) * rate / nfft as f64).collect()
}

/// The phase steps, in cycles per sample (the first one is the second one's).
pub(super) fn inst_freq(y: &[Cf32]) -> Vec<f32> {
    let step = |w: &[Cf32]| (f64::from(arg(mul_conj(w[1], w[0]))) / TAU) as f32;
    let mut f: Vec<f32> = std::iter::once(0.0).chain(y.windows(2).map(step)).collect();
    if f.len() > 1 {
        f[0] = f[1];
    }
    f.truncate(y.len());
    f
}

/// The strongest line of the spectrum of x^power.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PowerLine {
    /// Hz from the channel center, of x^power: the carrier offset times the power.
    pub hz: f64,
    /// Over the median.
    pub db: f64,
    /// The spectrum.
    pub f: Vec<f64>,
    pub spectrum_db: Vec<f64>,
}
pub(super) fn power_line(y: &[Cf32], power: i32, rate: f64) -> PowerLine {
    let nfft = next_pow2(y.len() as i64).clamp(64, 1 << 18);
    let z: Vec<Cf32> = y.iter().map(|&v| pow(v, power)).collect();
    let spectrum_db: Vec<f64> = welch_psd(&z, nfft, WindowType::Hann, 0.5).mean.into_iter().map(db).collect();
    let k = argmax(&spectrum_db);
    let (off, top) = parabolic(&spectrum_db, k);
    PowerLine {
        hz: (k as f64 + off - (nfft / 2) as f64) * rate / nfft as f64,
        db: top - percentile(&mut spectrum_db.clone(), 0.5),
        f: bin_freqs(nfft, rate, 0.0),
        spectrum_db,
    }
}

/// At most `m` points: the largest y of each group, at the middle of the group.
pub(super) fn pool_max(x: &mut Vec<f64>, y: &mut Vec<f64>, m: usize) {
    let n = y.len();
    if n <= m {
        return;
    }
    let groups = (0..m).map(|b| (n * b / m, (n * b / m + 1).max(n * (b + 1) / m)));
    let (xs, ys) = groups.map(|(a, e)| (x[(a + e - 1) / 2], y[a + argmax(&y[a..e])])).unzip();
    (*x, *y) = (xs, ys);
}

/// Linear interpolation at a fractional index, that stays inside.
pub(super) fn lerp(v: &[f32], x: f64) -> f64 {
    let Some(&last) = v.last() else { return f64::NAN };
    if x <= 0.0 {
        return v[0].into();
    }
    let i = x as usize;
    if i + 1 >= v.len() {
        return last.into();
    }
    let f = x - i as f64;
    f64::from(v[i]) * (1.0 - f) + f64::from(v[i + 1]) * f
}
pub(super) fn lerp_c(v: &[Cf32], x: f64) -> Cf32 {
    let Some(&last) = v.last() else { return [0.0; 2] };
    if x <= 0.0 {
        return v[0];
    }
    let i = x as usize;
    if i + 1 >= v.len() {
        return last;
    }
    let f = (x - i as f64) as f32;
    [0, 1].map(|k| v[i][k] * (1.0 - f) + v[i + 1][k] * f)
}
/// Cubic (4-point Lagrange) interpolation. Between the samples of a filtered signal
/// with few samples in a symbol, the error of the linear one is much larger.
pub(super) fn cubic(v: &[Cf32], x: f64) -> Cf32 {
    let i = x.floor();
    if i < 1.0 || i as usize + 2 >= v.len() {
        return lerp_c(v, x);
    }
    let f = (x - i) as f32;
    let p = &v[i as usize - 1..][..4];
    let c = [
        -f * (f - 1.0) * (f - 2.0) / 6.0,
        (f + 1.0) * (f - 1.0) * (f - 2.0) / 2.0,
        -(f + 1.0) * f * (f - 2.0) / 2.0,
        (f + 1.0) * f * (f - 1.0) / 6.0,
    ];
    [0, 1].map(|k| p[0][k] * c[0] + p[1][k] * c[1] + p[2][k] * c[2] + p[3][k] * c[3])
}

/// Turns `y` down by `frac` cycles per sample; the first sample is `j0`.
pub(super) fn mix_down(y: &mut [Cf32], frac: f64, j0: i64) {
    const BLOCK: usize = 4096;
    let step = Complex64::cis(-TAU * frac);
    parallel_chunks(y, BLOCK, 1, |first, part| {
        for (c, block) in (first..).zip(part.chunks_mut(BLOCK)) {
            let cycles = (frac * (j0 + (c * BLOCK) as i64) as f64) % 1.0;
            let mut rot = Complex64::cis(-TAU * cycles);
            for v in block {
                *v = mul(*v, [rot.re as f32, rot.im as f32]);
                rot *= step;
            }
        }
    });
}

/// Removes the carrier offset from `y`, whose first sample is `j0`, and returns it
/// (Hz). `PowerN` also removes the mean phase.
pub(super) fn remove_carrier(y: &mut [Cf32], fix: CarrierFix, manual: f64, power: i32, rate: f64, j0: i64) -> f64 {
    let hz = match fix {
        CarrierFix::None => return 0.0,
        CarrierFix::Manual => manual,
        CarrierFix::MeanFreq => {
            let s: Complex64 = y.windows(2).map(|w| wide(mul_conj(w[1], w[0]))).sum();
            s.arg() / TAU * rate
        }
        CarrierFix::PowerN => power_line(y, power, rate).hz / f64::from(power),
    };
    let frac = hz / rate;
    if frac != 0.0 {
        mix_down(y, frac, j0);
    }
    if fix == CarrierFix::PowerN {
        let s: Complex64 = y.iter().map(|&v| wide(pow(v, power))).sum();
        // QPSK on the diagonals.
        let ph = s.arg() / f64::from(power) - if power == 4 { FRAC_PI_4 } else { 0.0 };
        let rot = cis(-ph);
        y.iter_mut().for_each(|v| *v = mul(*v, rot));
    }
    hz
}

/// 2, 4 or 8; others become 4.
pub(super) fn valid_power(p: i32) -> i32 {
    if matches!(p, 2 | 8) {
        p
    } else {
        4
    }
}
