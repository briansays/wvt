//! Streaming demodulation. A channel at an offset from the center frequency is shifted
//! to 0 Hz, decimated, filtered, demodulated and resampled to the audio rate. Unlike
//! `wvt_dsp::engine::compute_demod` (for the plots), every stage keeps its state
//! between blocks, so blocks in a row give audio without breaks.
use std::f64::consts::{PI, TAU};

use num_complex::Complex64;
use wvt_dsp::engine::madd;
use wvt_dsp::filter::design_lowpass;
use wvt_dsp::Cf32;

use crate::filter::{FirDecim, Resampler};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AudioMode {
    Am,
    #[default]
    Nfm,
    Wfm,
    Usb,
    Lsb,
    Cw,
}
impl AudioMode {
    pub const ALL: [AudioMode; 6] = [Self::Am, Self::Nfm, Self::Wfm, Self::Usb, Self::Lsb, Self::Cw];
    pub fn name(self) -> &'static str {
        ["AM", "NFM", "WFM", "USB", "LSB", "CW"][self as usize]
    }
    /// Hz.
    pub fn default_bw(self) -> f64 {
        [10e3, 12.5e3, 200e3, 2.8e3, 2.8e3, 500.0][self as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Deemphasis {
    #[default]
    Off,
    Us50,
    Us75,
}
impl Deemphasis {
    pub const ALL: [Deemphasis; 3] = [Self::Off, Self::Us50, Self::Us75];
    pub fn name(self) -> &'static str {
        ["Off", "50 us", "75 us"][self as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioParams {
    pub mode: AudioMode,
    /// The center of the passband from the center frequency, and its width (Hz). The
    /// carrier is at its lower edge for USB, and at its upper edge for LSB.
    pub offset: f64,
    pub bw: f64,
    /// AM: relative to the carrier. SSB and CW: an even level.
    pub agc: bool,
    /// After the demodulation and the AGC.
    pub gain_db: f64,
    pub deemphasis: Deemphasis,
    /// CW: the pitch of a carrier at the center of the passband (Hz).
    pub bfo: f64,
    pub squelch: bool,
    /// The power of the channel (dBFS).
    pub squelch_db: f64,
}
impl Default for AudioParams {
    fn default() -> Self {
        AudioParams {
            mode: AudioMode::Nfm,
            offset: 0.0,
            bw: 12.5e3,
            agc: true,
            gain_db: 0.0,
            deemphasis: Deemphasis::Off,
            bfo: 700.0,
            squelch: false,
            squelch_db: -60.0,
        }
    }
}
impl AudioParams {
    /// The highest audio frequency of the mode.
    fn cutoff(&self) -> f64 {
        match self.mode {
            AudioMode::Am => self.bw / 2.0,
            AudioMode::Nfm => (self.bw / 2.0).min(5e3),
            AudioMode::Wfm => 15e3,
            AudioMode::Usb | AudioMode::Lsb => self.bw,
            AudioMode::Cw => 2000.0 + self.bw / 2.0, // for any pitch
        }
    }
    /// From the center of the passband to the audio.
    fn shift(&self) -> f64 {
        match self.mode {
            AudioMode::Usb => self.bw / 2.0,
            AudioMode::Lsb => -self.bw / 2.0,
            AudioMode::Cw => self.bfo,
            AudioMode::Am | AudioMode::Nfm | AudioMode::Wfm => 0.0,
        }
    }
}

/// The factor of a low-pass of one pole with the time constant `tau`.
fn one_pole(tau: f64, fs: f64) -> f32 {
    (1.0 - (-1.0 / (tau * fs).max(1e-9)).exp()) as f32
}
fn rotation(hz: f64, fs: f64) -> Complex64 {
    Complex64::cis(TAU * hz / fs)
}
/// A half-band filter that halves the rate.
fn half<T: crate::filter::Sample>(taps: usize) -> FirDecim<T> {
    FirDecim::new(&design_lowpass(taps, 0.25), 2)
}

/// Follows a value, `up` for a rise and `down` for a fall.
#[derive(Default)]
struct Follow {
    v: f32,
    up: f32,
    down: f32,
}
impl Follow {
    fn next(&mut self, x: f32) -> f32 {
        // From the first sample, not from 0.
        if self.v <= 0.0 {
            self.v = x;
        }
        self.v = madd(if x > self.v { self.up } else { self.down }, x - self.v, self.v);
        self.v
    }
}

/// What depends on the mode, the bandwidth and the de-emphasis.
struct Stages {
    /// The rates after the channel filter, and before the resampler.
    if_rate: f64,
    audio_rate: f64,
    halves: Vec<FirDecim<Cf32>>,
    channel: FirDecim<Cf32>,
    audio_halves: Vec<FirDecim<f32>>,
    resampler: Resampler,
    fm_scale: f32,
    /// The level of the carrier (AM) or of the signal (SSB, CW).
    level: Follow,
    /// 0 = off.
    deemphasis: f32,
    dc_pole: f32,
    power_a: f32,
    squelch_a: f32,
}

pub struct AudioDemod {
    in_rate: f64,
    out_rate: f64,
    p: AudioParams,
    trim: f64,
    s: Stages,
    turn: Complex64,
    bfo: Complex64,
    last: Cf32,
    deemphasized: f32,
    dc: (f32, f32),
    power: f32,
    open: bool,
    /// Follows the squelch without a click.
    gate: f32,
    x: [Vec<Cf32>; 2],
    a: [Vec<f32>; 2],
}

impl AudioDemod {
    pub fn new(in_rate: f64, out_rate: f64, p: &AudioParams) -> AudioDemod {
        let p = Self::checked(p);
        let s = Stages::new(in_rate, out_rate, &p, 0.0);
        let one = Complex64::new(1.0, 0.0);
        let mut d = AudioDemod {
            in_rate,
            out_rate,
            p,
            trim: 0.0,
            s,
            turn: one,
            bfo: one,
            last: [0.0; 2],
            deemphasized: 0.0,
            dc: (0.0, 0.0),
            power: 0.0,
            open: true,
            gate: 1.0,
            x: Default::default(),
            a: Default::default(),
        };
        d.reset();
        d
    }
    fn checked(p: &AudioParams) -> AudioParams {
        AudioParams { bfo: p.bfo.clamp(100.0, 2000.0), ..*p }
    }

    /// The mode, the bandwidth and the de-emphasis make new filters. The rest changes
    /// without a glitch.
    pub fn set_params(&mut self, p: &AudioParams) {
        let p = Self::checked(p);
        let filters = |p: &AudioParams| (p.mode, p.bw, p.deemphasis);
        let rebuild = filters(&p) != filters(&self.p);
        self.p = p;
        if rebuild {
            self.s = Stages::new(self.in_rate, self.out_rate, &p, self.trim);
            self.reset();
        }
    }
    /// For clocks that drift: +100e-6 gives 100 ppm more output.
    pub fn set_ratio_trim(&mut self, trim: f64) {
        self.trim = trim;
        self.s.resampler.set_ratio(self.out_rate / self.s.audio_rate * (1.0 + trim));
    }
    /// Forgets the samples before (after a seek or a gap).
    pub fn reset(&mut self) {
        let s = &mut self.s;
        s.halves.iter_mut().for_each(FirDecim::reset);
        s.channel.reset();
        s.audio_halves.iter_mut().for_each(FirDecim::reset);
        s.resampler.reset();
        s.level.v = 0.0;
        self.turn = Complex64::new(1.0, 0.0);
        self.bfo = self.turn;
        self.last = [0.0; 2];
        self.deemphasized = 0.0;
        self.dc = (0.0, 0.0);
        self.power = 0.0;
        self.open = !self.p.squelch;
        self.gate = if self.open { 1.0 } else { 0.0 };
    }

    pub fn if_rate(&self) -> f64 {
        self.s.if_rate
    }
    /// The power of the channel (dBFS).
    pub fn channel_db(&self) -> f32 {
        10.0 * (self.power + 1e-20).log10()
    }
    pub fn squelch_open(&self) -> bool {
        self.open
    }

    /// Appends the audio of the next samples to `out`.
    pub fn process(&mut self, x: &[Cf32], out: &mut Vec<f32>) {
        if x.is_empty() {
            return;
        }
        let [x0, x1] = &mut self.x;
        shift(x, &mut self.turn, rotation(-self.p.offset, self.in_rate), x0);
        for f in &mut self.s.halves {
            f.process(x0, x1);
            std::mem::swap(x0, x1);
        }
        self.s.channel.process(x0, x1);
        self.demodulate();
        let [a0, a1] = &mut self.a;
        for f in &mut self.s.audio_halves {
            f.process(a0, a1);
            std::mem::swap(a0, a1);
        }
        self.s.resampler.process(a0, out);
    }

    /// The channel (`x[1]`) to audio at the same rate (`a[0]`).
    /// The products are fused as in C++: the first samples of a stream are so small that
    /// their squares have few bits left, or none.
    fn demodulate(&mut self) {
        let p = &self.p;
        let s = &mut self.s;
        let gain = 10f64.powf(p.gain_db / 20.0) as f32;
        let open_at = 10f64.powf(p.squelch_db / 10.0) as f32;
        let close_at = open_at * 0.5; // 3 dB lower
        let step = rotation(p.shift(), s.if_rate);
        self.a[0].clear();
        self.a[0].extend(self.x[1].iter().enumerate().map(|(k, &[re, im])| {
            let power = madd(re, re, im * im);
            self.power = madd(s.power_a, power - self.power, self.power);
            let mut v = match p.mode {
                AudioMode::Am if p.agc => {
                    let env = power.sqrt();
                    env / s.level.next(env).max(1e-9) - 1.0
                }
                AudioMode::Am => power.sqrt(),
                AudioMode::Nfm | AudioMode::Wfm => {
                    let [lr, li] = std::mem::replace(&mut self.last, [re, im]);
                    // At the start of a stream the products underflow, and the sign of the 0
                    // that is left decides between a step of +pi and -pi.
                    let (sin, cos) = (madd(im, lr, -(re * li)), madd(re, lr, im * li));
                    sin.atan2(cos) * s.fm_scale
                }
                AudioMode::Usb | AudioMode::Lsb | AudioMode::Cw => {
                    let g = if p.agc { 0.3 / s.level.next(power.sqrt()).max(1e-4) } else { 1.0 };
                    let v = madd(g * re, self.bfo.re as f32, -(g * im * self.bfo.im as f32));
                    self.bfo *= step;
                    if k & 1023 == 0 {
                        self.bfo /= self.bfo.norm();
                    }
                    v
                }
            };
            if s.deemphasis > 0.0 {
                self.deemphasized = madd(s.deemphasis, v - self.deemphasized, self.deemphasized);
                v = self.deemphasized;
            }
            // Without the DC: the offset of the carrier in FM, its level in AM.
            self.dc = (v, madd(s.dc_pole, self.dc.1, v - self.dc.0));
            if !p.squelch {
                self.open = true;
            } else if if self.open { self.power < close_at } else { self.power > open_at } {
                self.open = !self.open;
            }
            self.gate = madd(s.squelch_a, if self.open { 1.0 } else { 0.0 } - self.gate, self.gate);
            self.dc.1 * self.gate * gain
        }));
    }
}

impl Stages {
    fn new(in_rate: f64, out_rate: f64, p: &AudioParams, trim: f64) -> Stages {
        let bw = p.bw.max(50.0).min(in_rate);
        let cutoff = p.cutoff();
        // Halves down to a rate of two channel widths, or what the audio needs.
        let least = (2.0 * bw).max(2.2 * cutoff);
        let mut r = in_rate;
        let mut halves = Vec::new();
        while r / 2.0 >= least && halves.len() < 20 {
            // A short filter is enough for a channel that is narrow at this rate: only
            // the band near half the rate folds onto it.
            halves.push(half(if bw / 2.0 / r < 0.05 { 15 } else { 31 }));
            r /= 2.0;
        }
        let taps = ((44.0 * r / bw).ceil() as usize).clamp(31, 511) | 1;
        let channel = FirDecim::new(&design_lowpass(taps, (bw / 2.0 / r).min(0.49)), 1);

        // Halves down to the output rate, then the resampler (which also sets the width
        // of the audio).
        let mut a = r;
        let mut audio_halves = Vec::new();
        while a / 2.0 >= out_rate && audio_halves.len() < 20 {
            audio_halves.push(half(31));
            a /= 2.0;
        }
        let resampler = Resampler::new(out_rate / a * (1.0 + trim), cutoff.min(0.45 * out_rate).min(0.45 * a) / a);
        let level = match p.mode {
            AudioMode::Am => Follow { v: 0.0, up: one_pole(0.1, r), down: one_pole(0.1, r) },
            _ => Follow { v: 0.0, up: one_pole(0.002, r), down: one_pole(0.3, r) },
        };
        let deviation = if p.mode == AudioMode::Wfm { 75e3 } else { (0.2 * bw).max(500.0) };
        Stages {
            if_rate: r,
            audio_rate: a,
            halves,
            channel,
            audio_halves,
            resampler,
            fm_scale: (r / TAU / deviation * 0.5) as f32,
            level,
            deemphasis: match p.deemphasis {
                Deemphasis::Off => 0.0,
                Deemphasis::Us50 => one_pole(50e-6, r),
                Deemphasis::Us75 => one_pole(75e-6, r),
            },
            dc_pole: (1.0 - 2.0 * PI * 20.0 / r).max(0.9) as f32,
            power_a: one_pole(0.02, r),
            squelch_a: one_pole(0.005, r),
        }
    }
}

/// Turns the samples: the first by `z`, and each one after it by `step` more. `z` goes on
/// after the last one.
fn shift(x: &[Cf32], z: &mut Complex64, step: Complex64, out: &mut Vec<Cf32>) {
    const LANES: usize = 4;
    out.clear();
    out.resize(x.len(), [0.0; 2]);
    let jump = step.powu(LANES as u32);
    // The rounding errors of the length stay small in a part.
    for (x, out) in x.chunks(4096).zip(out.chunks_mut(4096)) {
        *z /= z.norm();
        let lanes: [Complex64; LANES] = std::array::from_fn(|k| *z * step.powu(k as u32));
        let (mut re, mut im) = (lanes.map(|z| z.re), lanes.map(|z| z.im));
        for (x, out) in x.chunks(LANES).zip(out.chunks_mut(LANES)) {
            for (((o, x), re), im) in out.iter_mut().zip(x).zip(&re).zip(&im) {
                let (re, im) = (*re as f32, *im as f32);
                *o = [madd(x[0], re, -(x[1] * im)), madd(x[0], im, x[1] * re)];
            }
            for k in 0..LANES {
                (re[k], im[k]) = (re[k] * jump.re - im[k] * jump.im, re[k] * jump.im + im[k] * jump.re);
            }
        }
        *z *= step.powu(x.len() as u32);
    }
}
