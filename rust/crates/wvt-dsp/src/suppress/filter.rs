//! The suppressed samples of a file. An STFT (Hann windows, a hop of 1/4 window)
//! gets the gain mask. Only the frames that a box reaches are changed, and the
//! samples that no such frame covers are the file's own, bit for bit. Before the
//! STFT, Cancel subtracts a tone or chirp fitted to each box, and Interpolate
//! replaces short wideband boxes with AR predictions from both sides.
use std::f64::consts::{PI, TAU};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::Relaxed};

use num_complex::Complex64;

use super::mask::{Area, Mask};
use super::{auto_nfft, Box, Method, Params, Shape, ADAPTIVE_BETA};
use crate::detect::percentile;
use crate::engine::{norm, CancelFn, Source};
use crate::fft::Fft;
use crate::parallel::{parallel_chunks, parallel_map};
use crate::Cf32;

/// The longest gap that Interpolate fills (samples, with the margin).
pub const MAX_GAP: i64 = 16384;
const GAP_ORDER: usize = 32;
/// The 20th percentile of an exponential distribution of mean 1: -ln(0.8).
const P20: f64 = 0.22314355;

fn wide(v: Cf32) -> Complex64 {
    Complex64::new(v[0].into(), v[1].into())
}
fn hann(i: usize, n: usize) -> f64 {
    0.5 - 0.5 * (TAU * i as f64 / n as f64).cos()
}

/// A deterministic generator for the noise fill: the same frame gets the same
/// noise whichever block it is read in.
struct SplitMix(u64);
impl SplitMix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Between 0 and 1, without the ends.
    fn uniform(&mut self) -> f64 {
        ((self.next() >> 11) as f64 + 0.5) * (1.0 / 9007199254740992.0)
    }
}

/// With `p.interpolate`: the samples \[g0, g1) of a box that is filled in: one at
/// least half the capture wide and at most [`MAX_GAP`] samples long. It is cut out
/// in the full band, and its samples are predicted from an AR model (Burg) of the
/// samples before and of those after, cross-faded, plus noise at the models'
/// prediction error.
pub fn gap_box(b: &Box, p: &Params, fs: f64) -> Option<(i64, i64)> {
    if !p.interpolate || !(fs > 0.0) || p.attenuation_db <= 0.0 || b.f_hi - b.f_lo + 2.0 * p.margin_hz < 0.5 * fs {
        return None;
    }
    let g0 = ((b.t0 - p.margin_s) * fs).floor() as i64;
    let g1 = ((b.t1 + p.margin_s) * fs).ceil() as i64;
    (g1 > g0 && g1 - g0 <= MAX_GAP).then_some((g0, g1))
}

/// A block of a box's tone model (Cancel): over samples \[c - len/2, c + len/2),
/// with a Hann window, a e^(i 2 pi (f u + k u^2 / 2)) with u = (s - c) / fs. The
/// blocks of a box are len/2 apart, so their windows add up to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tone {
    pub c: i64,
    pub len: usize,
    /// Hz from the center frequency at `c`.
    pub f: f64,
    /// Hz/s.
    pub k: f64,
    pub a: Complex64,
}

/// One pass of the STFT.
struct Stage {
    mask: Mask,
    n: usize,
    window: Vec<f32>,
}

/// The suppressed samples of a file. Many threads can share one.
pub struct Suppressor {
    src: Source,
    params: Params,
    /// The interpolated boxes, by the first sample.
    gaps: Vec<(i64, i64)>,
    /// By `c`.
    tones: Vec<Tone>,
    /// \[a, b): the samples that the models of a box reach, by a.
    tone_spans: Vec<(i64, i64)>,
    /// One for each STFT size, from the smallest; each one reads the one before.
    stages: Vec<Stage>,
    changed: AtomicI64,
}

impl Suppressor {
    /// With Cancel, this fits the tones (it reads each box once). `cancelled` stops
    /// that, and the suppressor then cancels only what it fitted.
    pub fn new(src: &Source, all: &[Box], p: &Params, cancelled: CancelFn) -> Suppressor {
        let mut gaps = Vec::new();
        let mut boxes = Vec::new();
        for b in all {
            match gap_box(b, p, src.fs) {
                Some(g) => gaps.push(g),
                None => boxes.push(b.clone()),
            }
        }
        gaps.sort_unstable();
        let mut groups = std::collections::BTreeMap::<usize, Vec<Box>>::new();
        for b in &boxes {
            groups.entry(p.nfft_for(b, src.fs)).or_default().push(b.clone());
        }
        let stages = groups
            .into_iter()
            .map(|(n, boxes)| Stage {
                mask: Mask::new(&boxes, &Params { nfft: n, ..*p }, src.fs),
                n,
                // Periodic Hann: at a hop of n / 4, the squares of the windows add up
                // to 1.5 at every sample, so analysis and synthesis with it give the
                // samples back.
                window: (0..n).map(|i| hann(i, n) as f32).collect(),
            })
            .collect();
        let mut s = Suppressor {
            src: src.clone(),
            params: *p,
            gaps,
            tones: Vec::new(),
            tone_spans: Vec::new(),
            stages,
            changed: AtomicI64::new(0),
        };
        if p.method == Method::Cancel && src.file.is_some() && src.fs > 0.0 && p.attenuation_db > 0.0 {
            for b in &boxes {
                let Some((tones, span)) = s.fit_tones(b, cancelled) else { break };
                if !tones.is_empty() {
                    s.tones.extend(tones);
                    s.tone_spans.push(span);
                }
            }
            s.tones.sort_by_key(|t| t.c);
            s.tone_spans.sort_unstable();
        }
        s
    }
    /// The largest STFT size of the passes.
    pub fn nfft(&self) -> usize {
        let none = if self.params.nfft > 0 { self.params.nfft_for(&Box::default(), 0.0) } else { 1024 };
        self.stages.last().map_or(none, |s| s.n)
    }
    /// The frames that `read` changed so far (for the reports and the checks).
    pub fn frames_changed(&self) -> i64 {
        self.changed.load(Relaxed)
    }
    /// Cancel: the blocks of the tone models that carry a tone, by `c`.
    pub fn tones(&self) -> &[Tone] {
        &self.tones
    }
    /// False when no box comes near \[s0, s0 + n): `read` gives the file's samples.
    pub fn touches(&self, s0: i64, n: i64) -> bool {
        if !(self.src.fs > 0.0) || n <= 0 {
            return false;
        }
        let s1 = s0 + n;
        self.tone_spans.iter().chain(&self.gaps).any(|&(a, b)| a < s1 && b > s0)
            || self.stages.iter().filter(|s| !s.mask.is_empty()).any(|st| {
                // A frame that covers a sample of the range has its center within N of it.
                let (n, ramp) = (st.n as i64, st.mask.ramp_s);
                let a = (s0 - n) as f64 / self.src.fs - ramp;
                let b = (s1 + n) as f64 / self.src.fs + ramp;
                st.mask.areas.iter().any(|x| x.t0 <= b && x.t1 >= a)
            })
    }
    /// The number of boxes (with the margins) that overlap \[s0, s1) in time.
    pub fn boxes_in(&self, s0: i64, s1: i64) -> usize {
        if !(self.src.fs > 0.0) {
            return 0;
        }
        let (a, b) = (s0 as f64 / self.src.fs, s1 as f64 / self.src.fs);
        let areas = self.stages.iter().flat_map(|s| &s.mask.areas).filter(|x| x.t1 >= a && x.t0 < b).count();
        areas + self.gaps.iter().filter(|g| g.1 > s0 && g.0 < s1).count()
    }
    /// Fills `out` with the samples from `s0` (those outside the file are zero).
    /// False when cancelled.
    #[must_use]
    pub fn read(&self, s0: i64, out: &mut [Cf32], cancelled: CancelFn) -> bool {
        let stages: &[Stage] = if self.src.fs > 0.0 { &self.stages } else { &[] };
        out.is_empty() || self.read_stages(stages, s0, out, cancelled)
    }

    /// The last of `stages`: its input is the pass before, or the file.
    fn read_stages(&self, stages: &[Stage], s0: i64, out: &mut [Cf32], cancelled: CancelFn) -> bool {
        let Some((st, before)) = stages.split_last() else {
            match &self.src.file {
                Some(f) => f.read(&self.src.fp, s0, out),
                None => out.fill([0.0; 2]),
            }
            self.subtract_tones(s0, out);
            self.fill_gaps(s0, out);
            return !cancelled();
        };
        if st.mask.is_empty() {
            return self.read_stages(before, s0, out, cancelled);
        }
        let n = st.n as i64;
        let h = n / 4;
        // The frames that cover a sample of the block: frame f is [f h, f h + n).
        let (fa, fb) = ((s0 - n).div_euclid(h) + 1, (s0 + out.len() as i64 - 1).div_euclid(h));
        let base = fa * h;
        let mut x = vec![[0f32; 2]; (fb * h + n - base) as usize];
        if !self.read_stages(before, base, &mut x, cancelled) {
            return false;
        }
        let len = out.len();
        out.copy_from_slice(&x[(s0 - base) as usize..][..len]);

        // The boxes that reach a frame of this block.
        let (fs, ramp) = (self.src.fs, st.mask.ramp_s);
        let (ta, tb) = (base as f64 / fs - ramp, (base + x.len() as i64) as f64 / fs + ramp);
        let near: Vec<&Area> = st.mask.areas.iter().filter(|a| a.t0 <= tb && a.t1 >= ta).collect();
        if near.is_empty() {
            return true;
        }
        let aborted = AtomicBool::new(false);
        // Frames 4 apart do not overlap: each of the 4 phases runs in parallel, a
        // frame with its own part of the output.
        for phase in 0..4.min(fb - fa + 1) {
            let mut rest = &mut *out;
            let mut at = s0;
            let mut parts = Vec::new();
            for f in (fa + phase..=fb).step_by(4) {
                let skip = (f * h - at).max(0);
                let (_, tail) = rest.split_at_mut(skip as usize);
                at += skip;
                let len = ((f * h + n - at) as usize).min(tail.len());
                let (part, tail) = tail.split_at_mut(len);
                parts.push((f, at, part));
                at += len as i64;
                rest = tail;
            }
            parallel_chunks(&mut parts, 1, 1, |_, parts| {
                let mut work = Frame::new(self, st, &near);
                for (i, (f, at, part)) in parts.iter_mut().enumerate() {
                    if i & 31 == 0 && cancelled() {
                        aborted.store(true, Relaxed);
                        return;
                    }
                    let start = *f * h;
                    if work.change(*f, start, &x[(start - base) as usize..][..st.n]) {
                        self.changed.fetch_add(1, Relaxed);
                        // The synthesis: the window sum, and the inverse FFT's 1/N.
                        let scale = 1.0 / (1.5 * n as f32);
                        let from = (*at - start) as usize;
                        for ((o, d), w) in part.iter_mut().zip(&work.x[from..]).zip(&st.window[from..]) {
                            let w = w * scale;
                            *o = [o[0] + d[0] * w, o[1] - d[1] * w];
                        }
                    }
                }
            });
            if aborted.load(Relaxed) {
                return false;
            }
        }
        true
    }
}

/// The work of one thread on the frames of a stage.
struct Frame<'a> {
    src: &'a Source,
    params: &'a Params,
    st: &'a Stage,
    near: &'a [&'a Area],
    fft: std::sync::Arc<Fft>,
    /// The reduction of each bin.
    r: Vec<f32>,
    x: Vec<Cf32>,
    pw: Vec<f64>,
    smooth: Vec<f64>,
}
impl<'a> Frame<'a> {
    fn new(s: &'a Suppressor, st: &'a Stage, near: &'a [&'a Area]) -> Frame<'a> {
        let n = st.n;
        Frame {
            src: &s.src,
            params: &s.params,
            st,
            near,
            fft: Fft::get(n),
            r: vec![0.0; n],
            x: vec![[0.0; 2]; n],
            pw: vec![0.0; n],
            smooth: vec![0.0; n],
        }
    }
    /// Fills `r` for the frame whose center is at `tc`. False when it is all 0.
    fn reductions(&mut self, tc: f64) -> bool {
        let (n, fc) = (self.st.n as i64, self.src.fc);
        let bin_hz = self.src.fs / n as f64;
        self.r.fill(0.0);
        let mut any = false;
        for a in self.near.iter().filter(|a| tc >= a.t0 - a.ramp_s && tc <= a.t1 + a.ramp_s) {
            let ka = (((a.f0 - a.ramp_hz - fc) / bin_hz).ceil() as i64).max(-n / 2);
            let kb = (((a.f1 + a.ramp_hz - fc) / bin_hz).floor() as i64).min(n / 2 - 1);
            for k in ka..=kb {
                let r = self.st.mask.reduction(a, tc, fc + k as f64 * bin_hz) as f32;
                if r > 0.0 {
                    let dst = &mut self.r[((k + n) % n) as usize];
                    *dst = dst.max(r);
                    any = true;
                }
            }
        }
        any
    }
    /// Frame `f` with the samples `input` (from sample `start`): `x` becomes the
    /// complex conjugate of N times its change. False when it does not change.
    fn change(&mut self, f: i64, start: i64, input: &[Cf32]) -> bool {
        let n = self.st.n;
        if !self.reductions((start + n as i64 / 2) as f64 / self.src.fs) {
            return false;
        }
        for ((x, s), w) in self.x.iter_mut().zip(input).zip(&self.st.window) {
            *x = [s[0] * w, s[1] * w];
        }
        self.fft.forward(&mut self.x);
        let depth = self.st.mask.depth;
        let adaptive = self.params.method.adaptive();
        let fill = adaptive || self.params.noise_fill;
        let mut sigma = 0.0;
        if fill {
            for (p, &x) in self.pw.iter_mut().zip(&self.x) {
                *p = norm(x).into();
            }
            if adaptive {
                // Smoothed over +/- 2 bins (fewer "musical" gains).
                for (i, s) in self.smooth.iter_mut().enumerate() {
                    *s = (n - 2..=n + 2).map(|k| self.pw[(i + k) & (n - 1)]).sum::<f64>() / 5.0;
                }
            }
            // The noise in a bin of this frame, from the 20th percentile over the bins.
            sigma = (percentile(&mut self.pw, 0.2) / P20).sqrt();
        }
        let noise = sigma * sigma;
        let mut rng = SplitMix((f as u64).wrapping_mul(0xD1B5_4A32_D192_ED03) ^ 0x5EED);
        // The change: -r X, plus noise with the power that the bin lost. Overlap-add
        // of independent noise keeps 1/4 of its power at a hop of N / 4 with Hann
        // windows on both sides: the noise gets twice the amplitude.
        for ((x, &r), &p) in self.x.iter_mut().zip(&self.r).zip(&self.smooth) {
            let (u1, u2) = if fill { (rng.uniform(), rng.uniform()) } else { (1.0, 0.0) };
            if r <= 0.0 {
                *x = [0.0; 2];
                continue;
            }
            // The power to put back, as a fraction of the noise.
            let (r, deficit) = if adaptive {
                // m: the mask's shape (1 in the box, the ramp outside); then the Wiener gain.
                let m = f64::from(r) / depth;
                let wiener = if p > 0.0 { ADAPTIVE_BETA * noise / p } else { 1.0 };
                let g = 1.0 - m * (1.0 - wiener.clamp(1.0 - depth, 1.0));
                let lost = (p.min(noise) - g * g * p).max(0.0);
                ((1.0 - g) as f32, if noise > 0.0 { m * lost / noise } else { 0.0 })
            } else {
                let g = 1.0 - f64::from(r);
                (r, if fill { (1.0 - g * g).max(0.0) } else { 0.0 })
            };
            let mut d = [-r * x[0], -r * x[1]];
            if r > 0.0 && deficit > 0.0 {
                // Complex Gaussian: a Rayleigh magnitude, a uniform phase.
                let m = 2.0 * sigma * deficit.sqrt() * (-u1.ln()).sqrt();
                let (sin, cos) = (TAU * u2).sin_cos();
                d = [d[0] + (m * cos) as f32, d[1] + (m * sin) as f32];
            }
            *x = [d[0], -d[1]];
        }
        self.fft.forward(&mut self.x); // conj(fft(conj(D))) = N ifft(D)
        true
    }
}

// ---------------------------------------------------------------------------
// Cancel: a tone or a chirp fitted to each box, block by block
// ---------------------------------------------------------------------------
/// A block of samples with its Hann window, times counted from its center.
struct ToneBlock<'a> {
    x: &'a [Cf32],
    window: &'a [f64],
    fs: f64,
}
impl ToneBlock<'_> {
    /// The sum of w x e^(-i 2 pi (f u + k u^2 / 2)).
    fn dtft(&self, f: f64, k: f64) -> Complex64 {
        let mid = (self.x.len() / 2) as f64;
        let mut acc = Complex64::ZERO;
        for (j, (&x, w)) in self.x.iter().zip(self.window).enumerate() {
            let u = (j as f64 - mid) / self.fs;
            acc += w * wide(x) * Complex64::cis(-TAU * (f * u + 0.5 * k * u * u));
        }
        acc
    }
    /// The peak of |dtft| near `f`: parabolas on log |dtft|^2 at steps that shrink.
    fn refine(&self, mut f: f64, k: f64, mut step: f64) -> f64 {
        for _ in 0..4 {
            let [a, b, c] = [f - step, f, f + step].map(|f| (self.dtft(f, k).norm_sqr() + 1e-300).ln());
            let den = a - 2.0 * b + c;
            f += step
                * if den < 0.0 {
                    (0.5 * (a - c) / den).clamp(-1.0, 1.0)
                } else if c > a {
                    1.0
                } else if a > c {
                    -1.0
                } else {
                    0.0
                };
            step *= 0.25;
        }
        f
    }
}

/// The bins of a shape in which it has cells near a time, grown by one cell and the margins.
struct ShapeBins<'a> {
    shape: &'a Shape,
    /// From bin `-grow`.
    on: Vec<bool>,
    grow: usize,
}
impl ShapeBins<'_> {
    fn new(s: &Shape, (t0, t1): (f64, f64), (margin_s, margin_hz): (f64, f64)) -> ShapeBins<'_> {
        let (gt, gf) = (margin_s / s.dt + 1.0, margin_hz / s.df + 1.0);
        let row = |r: f64| r.clamp(0.0, s.rows as f64) as usize;
        let rows = row(((t0 - s.t0) / s.dt - gt).floor())..row(((t1 - s.t0) / s.dt + gt).ceil());
        let grow = gf.min(s.bins as f64).ceil() as usize;
        let mut on = vec![false; s.bins + 2 * grow];
        for r in rows {
            for k in (0..s.bins).filter(|k| s.on[r * s.bins + k]) {
                on[k..=k + 2 * grow].fill(true);
            }
        }
        ShapeBins { shape: s, on, grow }
    }
    /// `f`: absolute Hz.
    fn has(&self, f: f64) -> bool {
        let k = ((f - self.shape.f0) / self.shape.df).floor() + self.grow as f64;
        k >= 0.0 && self.on.get(k as usize) == Some(&true)
    }
}

impl Suppressor {
    /// The tones of one box, and the samples that they can reach. `None` when
    /// cancelled.
    fn fit_tones(&self, b: &Box, cancelled: CancelFn) -> Option<(Vec<Tone>, (i64, i64))> {
        /// A block's peak over its noise floor (12 dB): a tone is there.
        const TONAL_RATIO: f64 = 16.0;
        let (fs, fc, p) = (self.src.fs, self.src.fc, &self.params);
        let file = self.src.file.as_ref()?;
        // One window as long, in proportion, as the box, at least 256 points for the
        // frequency, at a hop of half a window.
        let len = auto_nfft(b, fs).max(256);
        let (hop, half, padded) = (len as i64 / 2, len as i64 / 2, 4 * len);
        let sa = ((b.t0 - p.margin_s) * fs).round() as i64;
        let sb = ((b.t1 + p.margin_s) * fs).round() as i64;
        let (lo, hi) = (b.f_lo - p.margin_hz - fc, b.f_hi + p.margin_hz - fc);
        let blocks = usize::try_from((sb - sa + hop - 1) / hop + 1).unwrap_or(0);
        let window: Vec<f64> = (0..len).map(|j| hann(j, len)).collect();
        let window_sum: f64 = window.iter().sum();
        let center = |i: usize| sa + i as i64 * hop;

        // With its shape, only the cells of the signal near the block (grown by one cell
        // and the margin): a stronger signal that crosses the box is not the tone to
        // subtract.
        let shape = b.shape.as_deref().filter(|s| p.shaped && s.dt > 0.0 && s.df > 0.0);

        // Pass 1: each block's frequency (a tone, k = 0) from the peak in the band of
        // a 4x zero-padded FFT, then refined on the block's DTFT.
        let fft = Fft::get(padded);
        let freq_of =
            |j: usize| (if j < padded / 2 { j as f64 } else { j as f64 - padded as f64 }) * fs / padded as f64;
        let freqs = parallel_map(blocks, 1, |range| {
            let mut x = vec![[0f32; 2]; len];
            let mut z = vec![[0f32; 2]; padded];
            let mut freqs = Vec::with_capacity(range.len());
            for i in range {
                if cancelled() {
                    return None;
                }
                file.read(&self.src.fp, center(i) - half, &mut x);
                z.fill([0.0; 2]);
                for ((z, x), &w) in z.iter_mut().zip(&x).zip(&window) {
                    *z = [x[0] * w as f32, x[1] * w as f32];
                }
                fft.forward(&mut z);
                let mut pw: Vec<f64> = z.iter().map(|&v| norm(v).into()).collect();
                let near = shape.map(|s| {
                    let time = |at: i64| at as f64 / fs;
                    ShapeBins::new(s, (time(center(i) - half), time(center(i) + half)), (p.margin_s, p.margin_hz))
                });
                let mut best: Option<usize> = None;
                for j in 0..padded {
                    let f = freq_of(j);
                    if f >= lo
                        && f <= hi
                        && best.is_none_or(|b| pw[j] > pw[b])
                        && near.as_ref().is_none_or(|n| n.has(fc + f))
                    {
                        best = Some(j);
                    }
                }
                // The slope of a stronger signal next to the shape: not a peak of this one.
                let slope =
                    |&j: &usize| near.is_some() && pw[(j + 1) % padded].max(pw[(j + padded - 1) % padded]) > pw[j];
                freqs.push(best.filter(|j| !slope(j)).and_then(|j| {
                    let peak = pw[j];
                    // The phase of the FFT does not matter for the peak.
                    (peak > TONAL_RATIO * percentile(&mut pw, 0.2) / P20).then(|| {
                        ToneBlock { x: &x, window: &window, fs }.refine(freq_of(j), 0.0, 0.5 * fs / padded as f64)
                    })
                }));
            }
            Some(freqs)
        });
        let freqs = freqs.into_iter().collect::<Option<Vec<_>>>()?.concat();

        // Pass 2: the chirp rate from the neighbours' frequencies, then the frequency
        // again and the amplitude (least squares, weighted by the window).
        let dt = hop as f64 / fs;
        let tones = parallel_map(blocks, 1, |range| {
            let mut x = vec![[0f32; 2]; len];
            let mut tones = Vec::new();
            for i in range {
                let Some(mut f) = freqs[i] else { continue };
                if cancelled() {
                    return None;
                }
                let before = i.checked_sub(1).and_then(|i| freqs[i]);
                let after = freqs.get(i + 1).copied().flatten();
                let k = match (before, after) {
                    (Some(a), Some(b)) => (b - a) / (2.0 * dt),
                    (Some(a), None) => (f - a) / dt,
                    (None, Some(b)) => (b - f) / dt,
                    (None, None) => 0.0,
                };
                file.read(&self.src.fp, center(i) - half, &mut x);
                let block = ToneBlock { x: &x, window: &window, fs };
                if k != 0.0 {
                    f = block.refine(f, k, 0.25 * fs / len as f64);
                }
                tones.push(Tone { c: center(i), len, f, k, a: block.dtft(f, k) / window_sum });
            }
            Some(tones)
        });
        let tones = tones.into_iter().collect::<Option<Vec<_>>>()?.concat();
        Some((tones, (sa - half, center(blocks.max(1) - 1) + half)))
    }

    /// y -= the tone models on the samples from `s0`.
    fn subtract_tones(&self, s0: i64, y: &mut [Cf32]) {
        let fs = self.src.fs;
        let s1 = s0 + y.len() as i64;
        let longest = self.tones.iter().map(|t| t.len as i64).max().unwrap_or(0);
        let first = self.tones.partition_point(|t| t.c < s0 - longest / 2);
        let reach = self.tones[first..].iter().take_while(|t| t.c - longest / 2 < s1);
        for t in reach {
            let half = t.len as i64 / 2;
            for s in s0.max(t.c - half)..s1.min(t.c + half) {
                let u = (s - t.c) as f64 / fs;
                let h = hann((s - (t.c - half)) as usize, t.len);
                let m = h * t.a * Complex64::cis(TAU * (t.f * u + 0.5 * t.k * u * u));
                let y = &mut y[(s - s0) as usize];
                *y = [y[0] - m.re as f32, y[1] - m.im as f32];
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Interpolate: AR models of the samples on each side of a gap
// ---------------------------------------------------------------------------
/// Burg's method on `x`: a\[0\] = 1, ..., a\[order\] (x\[n\] + the sum of a\[i\] x\[n - i\]
/// is the prediction error), and the error's power.
fn burg(x: &[Complex64], order: usize) -> (Vec<Complex64>, f64) {
    let n = x.len();
    let (mut f, mut b) = (x.to_vec(), x.to_vec());
    let mut a = vec![Complex64::ONE];
    let mut err = x.iter().map(Complex64::norm_sqr).sum::<f64>() / n.max(1) as f64;
    for m in 1..=order.min(n.saturating_sub(1)) {
        let mut num = Complex64::ZERO;
        let mut den = 0.0;
        for (f, b) in f[m..].iter().zip(&b[m - 1..]) {
            num += f * b.conj();
            den += f.norm_sqr() + b.norm_sqr();
        }
        if !(den > 0.0) {
            break;
        }
        let k = -2.0 * num / den;
        a.push(Complex64::ZERO);
        let old = a.clone();
        for i in 1..=m {
            a[i] += k * old[m - i].conj();
        }
        // b[i] gets the value for this order from b[i - 1] of the order before.
        let mut last = b[m - 1];
        for (f, b) in f[m..].iter_mut().zip(&mut b[m..]) {
            let (fi, bi) = (*f, std::mem::replace(&mut last, *b));
            *f = fi + k * bi;
            *b = bi + k.conj() * fi;
        }
        err *= 1.0 - k.norm_sqr();
    }
    (a, err)
}

/// The `n` samples after `x` (the last one is the nearest), of the AR model of `x`:
/// the prediction with no error, and the model driven by noise of the error's power
/// from rest.
fn extend(x: &[Complex64], n: usize, seed: u64) -> (Vec<Complex64>, Vec<Complex64>) {
    let (a, err) = burg(x, GAP_ORDER);
    // The sum of a[i] h[end - i]: what came before, times the model.
    let model = |h: &[Complex64]| -> Complex64 { a[1..].iter().zip(h.iter().rev()).map(|(a, h)| a * h).sum() };
    let mut known = x[x.len().saturating_sub(GAP_ORDER)..].to_vec();
    let start = known.len();
    let mut random = Vec::with_capacity(n);
    let mut rng = SplitMix(seed);
    let sd = (err.max(0.0) / 2.0).sqrt();
    for _ in 0..n {
        known.push(-model(&known));
        // Box-Muller: a complex Gaussian with E|e|^2 = err.
        let (u1, u2) = (rng.uniform(), rng.uniform());
        let e = Complex64::from_polar(sd * (-2.0 * u1.ln()).sqrt(), TAU * u2);
        random.push(e - model(&random));
    }
    (known.split_off(start), random)
}

impl Suppressor {
    fn fill_gaps(&self, s0: i64, y: &mut [Cf32]) {
        let s1 = s0 + y.len() as i64;
        let Some(file) = &self.src.file else { return };
        for &(g0, g1) in self.gaps.iter().filter(|g| g.0 < s1 && g.1 > s0) {
            let len = (g1 - g0) as usize;
            let context = (2 * len).clamp(16 * GAP_ORDER, 65536);
            let read = |s: i64| {
                let mut raw = vec![[0f32; 2]; context];
                file.read(&self.src.fp, s, &mut raw);
                raw.into_iter().map(wide)
            };
            let left: Vec<_> = read(g0 - context as i64).collect();
            // Reversed: the nearest last.
            let right: Vec<_> = read(g1).rev().collect();
            let (fwd, fwd_noise) = extend(&left, len, (g0 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xF0D);
            let (back, back_noise) = extend(&right, len, (g1 as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F) ^ 0xBAC0);
            // Cross-fade: the forward prediction from 1 to 0 over the gap. The noise of
            // the two sides is independent, so its weights keep the power.
            for s in g0.max(s0)..g1.min(s1) {
                let j = (s - g0) as usize;
                let w = 0.5 + 0.5 * (PI * (j as f64 + 0.5) / len as f64).cos();
                let v = 1.0 - w;
                let i = len - 1 - j;
                let noise = (w * fwd_noise[j] + v * back_noise[i]) / w.hypot(v);
                let val = w * fwd[j] + v * back[i] + noise;
                y[(s - s0) as usize] = [val.re as f32, val.im as f32];
            }
        }
    }
}
