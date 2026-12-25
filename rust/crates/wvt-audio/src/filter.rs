//! Filters that keep their state between blocks.
use std::f64::consts::PI;
use wvt_dsp::engine::madd;
use wvt_dsp::Cf32;

/// A sample that a filter can take: real or complex.
pub trait Sample: Copy + Default {
    /// `self + c * x`.
    fn add(self, c: f32, x: Self) -> Self;
}
impl Sample for f32 {
    #[inline(always)]
    fn add(self, c: f32, x: f32) -> f32 {
        madd(c, x, self)
    }
}
impl Sample for Cf32 {
    #[inline(always)]
    fn add(self, c: f32, x: Cf32) -> Cf32 {
        [madd(c, x[0], self[0]), madd(c, x[1], self[1])]
    }
}

/// Outputs that are computed at once, for the vector unit.
const LANES: usize = 8;

/// A FIR filter that keeps one of `decim` outputs. It leaves out coefficients of zero,
/// so a half-band filter costs half its length.
pub struct FirDecim<T> {
    /// The coefficients and where they are.
    taps: Vec<(usize, f32)>,
    /// The samples before the next block.
    history: usize,
    decim: usize,
    /// Input samples to go until the next output.
    skip: usize,
    buf: Vec<T>,
    /// The input split into every `decim`-th sample, from the first, the second, ...
    phases: Vec<Vec<T>>,
}
impl<T: Sample> FirDecim<T> {
    pub fn new(h: &[f32], decim: usize) -> Self {
        let taps = h.iter().copied().enumerate().filter(|(_, c)| c.abs() > 1e-9).collect();
        let (history, decim) = (h.len().max(1) - 1, decim.max(1));
        FirDecim { taps, history, decim, skip: 0, buf: vec![T::default(); history], phases: vec![Vec::new(); decim] }
    }
    pub fn reset(&mut self) {
        self.buf.clear();
        self.buf.resize(self.history, T::default());
        self.skip = 0;
    }
    /// Replaces `out`.
    pub fn process(&mut self, x: &[T], out: &mut Vec<T>) {
        out.clear();
        self.buf.extend_from_slice(x);
        let ready = self.buf.len().saturating_sub(self.history + self.skip);
        let n = ready.div_ceil(self.decim);
        if n > 0 {
            for (k, phase) in self.phases.iter_mut().enumerate() {
                phase.clear();
                match self.decim {
                    1 => phase.extend_from_slice(&self.buf[self.skip..]),
                    2 => phase.extend(self.buf[self.skip + k..].chunks_exact(2).map(|x| x[0])),
                    d => phase.extend(self.buf[self.skip + k..].iter().step_by(d)),
                }
                // `chunks_exact` leaves out the last sample of an odd number.
                phase.extend(self.buf.last().filter(|_| self.decim == 2 && (self.buf.len() - self.skip - k) % 2 == 1));
            }
            let whole = n - n % LANES;
            (0..whole).step_by(LANES).for_each(|i| out.extend(self.outputs::<LANES>(i)));
            (whole..n).for_each(|i| out.extend(self.outputs::<1>(i)));
        }
        self.skip = self.skip + n * self.decim - x.len();
        self.buf.drain(..x.len());
    }
    /// The outputs `i` to `i + N`.
    #[inline(always)]
    fn outputs<const N: usize>(&self, i: usize) -> [T; N] {
        let mut acc = [T::default(); N];
        for &(at, c) in &self.taps {
            let (phase, at) = if self.decim == 1 { (0, at) } else { (at % self.decim, at / self.decim) };
            let x = self.phases[phase][i + at..].first_chunk::<N>().expect("the samples of an output");
            for k in 0..N {
                acc[k] = acc[k].add(c, x[k]);
            }
        }
        acc
    }
}

const TAPS: usize = 32;
const PHASES: usize = 128;

/// Resamples real samples by any ratio (output rate / input rate), which can change
/// between blocks without a glitch.
#[derive(Default)]
pub struct Resampler {
    /// A filter for each of `PHASES` + 1 positions between two samples.
    table: Vec<[f32; TAPS]>,
    buf: Vec<f32>,
    t: f64,
    step: f64,
}
impl Resampler {
    /// `cutoff` in cycles for each input sample.
    pub fn new(ratio: f64, cutoff: f64) -> Resampler {
        let c = cutoff.clamp(1e-4, 0.5);
        let filter = |phase: usize| {
            let tap = |k: usize| {
                // The distance from the output instant.
                let x = k as f64 - (TAPS / 2 - 1) as f64 - phase as f64 / PHASES as f64;
                let sinc = if x == 0.0 { 2.0 * c } else { (2.0 * PI * c * x).sin() / (PI * x) };
                let u = (x + TAPS as f64 / 2.0) / TAPS as f64;
                (sinc * (0.42 - 0.5 * (2.0 * PI * u).cos() + 0.08 * (4.0 * PI * u).cos())) as f32
            };
            let h: [f32; TAPS] = std::array::from_fn(tap);
            let sum: f64 = h.iter().map(|&v| f64::from(v)).sum();
            h.map(|v| if sum != 0.0 { (f64::from(v) / sum) as f32 } else { v })
        };
        let mut r = Resampler { table: (0..=PHASES).map(filter).collect(), ..Default::default() };
        r.set_ratio(ratio);
        r.reset();
        r
    }
    pub fn set_ratio(&mut self, ratio: f64) {
        self.step = 1.0 / ratio;
    }
    pub fn reset(&mut self) {
        self.buf.clear();
        self.buf.resize(TAPS / 2, 0.0);
        self.t = 0.0;
    }
    /// Makes room, so that blocks of up to `n` samples need no new memory.
    pub fn reserve(&mut self, n: usize) {
        self.buf.reserve(n + 2 * TAPS);
    }
    /// How many input samples `n` more outputs need, about (one more, not fewer).
    pub fn input_for(&self, n: usize) -> usize {
        let last = self.t + self.step * n as f64;
        (last.ceil() as usize + TAPS).saturating_sub(self.buf.len())
    }
    /// Appends to `out`.
    pub fn process(&mut self, x: &[f32], out: &mut Vec<f32>) {
        self.buf.extend_from_slice(x);
        while let Some(x) = self.buf.get(self.t as usize..).and_then(|b| b.first_chunk::<TAPS>()) {
            let phase = self.t.fract() * PHASES as f64;
            let ph = (phase as usize).min(PHASES - 1);
            let mu = (phase - ph as f64) as f32;
            let (h0, h1) = (&self.table[ph], &self.table[ph + 1]);
            let mut acc = [0f32; 8];
            for i in (0..TAPS).step_by(8) {
                for k in 0..8 {
                    let h = h0[i + k] + mu * (h1[i + k] - h0[i + k]);
                    acc[k] += h * x[i + k];
                }
            }
            out.push(acc.iter().sum());
            self.t += self.step;
        }
        let drop = (self.t as usize).min(self.buf.len());
        self.buf.drain(..drop);
        self.t -= drop as f64;
    }
}
