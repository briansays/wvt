//! The stream of samples of a waveform.
//!
//! The carrier is an oscillator that never stops, so pulses are coherent (parts of one
//! carrier). A pulsed waveform is a pulse template (edge shape x modulation in the
//! pulse), built once for each change of the parameters, at the times of the PRI
//! schedule. Playback works the same way with a recording as the template, shifted by
//! the offset. A chain plays recordings in turn, each with its own offset and level.
use std::f64::consts::{PI, TAU};
use std::sync::Arc;

use num_complex::{Complex32, Complex64};
use wvt_dsp::engine::{madd64, never};
use wvt_dsp::Cf32;

use crate::params::*;
use crate::playback::{self, Wave};

/// A sample position that never comes.
const NEVER: f64 = 4e18;

fn barker_code(len: i32) -> Option<&'static [u8]> {
    Some(match len {
        2 => b"+-",
        3 => b"++-",
        4 => b"++-+",
        5 => b"+++-+",
        7 => b"+++--+-",
        11 => b"+++---+--+-",
        13 => b"+++++--++-+-+",
        _ => return None,
    })
}

/// A rising edge, over x from 0 to 1.
fn edge_shape(e: EdgeShape, x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    match e {
        EdgeShape::Rect => 1.0,
        EdgeShape::Linear => x,
        EdgeShape::RaisedCos => 0.5 - 0.5 * (PI * x).cos(),
        // 1 % at its start.
        EdgeShape::Gaussian => (-4.6 * (1.0 - x) * (1.0 - x)).exp(),
    }
}

fn from_db(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// A phase within half a turn of 0.
fn wrap(ph: f64) -> f64 {
    // Fused, this is exact, as `std::remainder`.
    (-(ph / TAU).round_ties_even()).mul_add(TAU, ph)
}

fn times(v: Cf32, m: Cf32) -> Cf32 {
    [v[0] * m[0] - v[1] * m[1], v[0] * m[1] + v[1] * m[0]]
}

/// Xorshift: the same numbers as in C++.
struct Random(u64);
impl Random {
    /// 0 up to 1.
    fn uniform(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}
/// Gaussian noise of deviation 1.
struct Gauss {
    rng: Random,
    spare: Option<f64>,
}
impl Gauss {
    fn next(&mut self) -> f64 {
        if let Some(v) = self.spare.take() {
            return v;
        }
        let u1 = self.rng.uniform().max(1e-300);
        let (sin, cos) = (TAU * self.rng.uniform()).sin_cos();
        let r = (-2.0 * u1.ln()).sqrt();
        self.spare = Some(r * sin);
        r * cos
    }
}

/// The same pulse times (or repeats of a playback).
fn same_schedule(a: &WaveformParams, b: &WaveformParams) -> bool {
    let key = |p: &WaveformParams| {
        let pri = (p.mode, p.rate, p.pri, p.pri_pattern, p.jitter_pct, p.seed);
        (pri, p.burst_pulses, p.burst_gap, p.play_loop, p.play_gap)
    };
    key(a) == key(b) && a.stagger == b.stagger
}
/// The same recordings (after another change, the chain starts again).
fn same_chain(a: &WaveformParams, b: &WaveformParams) -> bool {
    let same = |(x, y): (&ChainItem, &ChainItem)| {
        x.path == y.path && x.fp == y.fp && (x.file_rate, x.start, x.len) == (y.file_rate, y.start, y.len)
    };
    a.mode == b.mode && a.rate == b.rate && a.chain.len() == b.chain.len() && a.chain.iter().zip(&b.chain).all(same)
}
/// The same sweep (after a change, the period starts again).
fn same_sweep(a: &WaveformParams, b: &WaveformParams) -> bool {
    let key = |p: &WaveformParams| {
        let f = (p.f_sweep, p.f_from, p.f_to, p.sweep_period, p.f_step, p.f_dwell);
        (p.mode, p.rate, f, p.a_sweep, p.a_from, p.a_to)
    };
    key(a) == key(b)
}

/// What a pulse is made of.
#[derive(Clone, Default)]
enum Template {
    #[default]
    None,
    Pulse(Arc<Vec<Cf32>>),
    Wave(Arc<Wave>),
}
impl Template {
    fn samples(&self) -> &[Cf32] {
        match self {
            Template::None => &[],
            Template::Pulse(p) => p,
            Template::Wave(w) => &w.samples,
        }
    }
    fn len(&self) -> i64 {
        self.samples().len() as i64
    }
}

/// A pulse, a repeat of a playback, a sweep period, or an item of a chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Event {
    /// Samples from the start of the stream.
    pub start: i64,
    pub len: i64,
    /// Chain: which item, and which of its repeats.
    pub item: Option<(usize, i32)>,
}

/// Where a chain is.
#[derive(Default)]
struct ChainState {
    waves: Vec<Arc<Wave>>,
    /// The item that plays next, and which of its repeats.
    next: usize,
    rep: i32,
    /// Passes that have started.
    passes: i32,
    /// Passes whose last item has started.
    done: i32,
    /// The item that plays now.
    current: Option<usize>,
    /// The last pass is scheduled: the sample after its last gap.
    end: Option<i64>,
    /// Where the next item would have started, for a loop count that grows.
    resume: f64,
}

pub struct SigGen {
    p: WaveformParams,
    pending: Option<WaveformParams>,
    /// The center frequency of the stream; `None` = always that of the waveform.
    tune_fc: Option<f64>,
    /// Samples generated.
    n: i64,
    /// The phase of the carrier (radians).
    ph: f64,
    amp: f64,
    /// The carrier offset in use (an item's or a swept pulse's own).
    offset: f64,
    /// The level that the SNR refers to.
    noise_amp: f64,
    template: Template,
    error: String,

    /// Where the next pulse starts, with a fraction.
    next_start: f64,
    /// The start of the pulse that plays.
    playing: Option<i64>,
    /// Where the last pulse was due, not rounded (this keeps PRIs with a fraction exact).
    last_due: Option<f64>,
    burst_count: i32,
    stagger_at: usize,
    jitter: Random,
    events: Vec<Event>,
    /// CW: the position in the sweep period.
    sweep_n: i64,
    /// Pulsed: the sample where the sweep period started.
    sweep_t0: i64,
    chain: ChainState,
    gauss: Gauss,
}

impl SigGen {
    /// `tune_fc`: the center frequency of the stream. The signal is at `fc` + `offset`,
    /// so a receiver tuned to another frequency gets it shifted. `None` = always at `fc`
    /// (files, and a transmitter that follows it).
    pub fn new(p: &WaveformParams, tune_fc: Option<f64>) -> SigGen {
        let mut g = SigGen {
            p: p.clone(),
            pending: None,
            tune_fc,
            n: 0,
            ph: p.phase_deg.to_radians(),
            amp: 1.0,
            offset: 0.0,
            noise_amp: 1.0,
            template: Template::None,
            error: String::new(),
            next_start: 0.0,
            playing: None,
            last_due: None,
            burst_count: 0,
            stagger_at: 0,
            jitter: Self::jitter_of(p),
            events: Vec::new(),
            sweep_n: 0,
            sweep_t0: 0,
            chain: ChainState::default(),
            gauss: Gauss { rng: Random(0x9e37_79b9_7f4a_7c15), spare: None },
        };
        g.apply(p.clone());
        g
    }
    fn jitter_of(p: &WaveformParams) -> Random {
        Random(0x9e37_79b9_7f4a_7c15 ^ u64::from(p.seed).wrapping_mul(0xbf58_476d_1ce4_e5b9))
    }

    /// CW and playback change at once (CW with a continuous phase), pulsed waveforms after
    /// the pulse that plays, and a chain with other recordings after its item.
    pub fn set_params(&mut self, p: &WaveformParams) {
        if p != self.pending.as_ref().unwrap_or(&self.p) {
            self.pending = Some(p.clone());
        }
    }
    pub fn set_tuning(&mut self, fc: Option<f64>) {
        self.tune_fc = fc;
    }
    pub fn params(&self) -> &WaveformParams {
        &self.p
    }
    /// Why a recording could not be loaded (then the output is silent), or "".
    pub fn error(&self) -> &str {
        &self.error
    }
    pub fn position(&self) -> i64 {
        self.n
    }
    /// What started in the last `generate`.
    pub fn events(&self) -> &[Event] {
        &self.events
    }
    /// Chain: the passes that have started, with the one that plays.
    pub fn chain_passes(&self) -> i32 {
        self.chain.passes
    }
    /// Where a finite chain ends; `None` while it goes on. Silence follows.
    pub fn end_sample(&self) -> Option<i64> {
        self.chain.end
    }
    pub fn finished(&self) -> bool {
        self.chain.end.is_some_and(|end| self.n >= end)
    }

    fn shift(&self) -> f64 {
        self.tune_fc.map_or(0.0, |fc| self.p.fc - fc)
    }

    fn apply(&mut self, p: WaveformParams) {
        let old = std::mem::replace(&mut self.p, p);
        let p = &self.p;
        self.amp = from_db(p.amp_db);
        self.noise_amp = self.amp;
        self.offset = p.offset;
        self.ph += (p.phase_deg - old.phase_deg).to_radians();
        if p.seed != old.seed {
            self.jitter = Self::jitter_of(p);
        }
        if !same_sweep(&old, p) {
            (self.sweep_n, self.sweep_t0) = (0, self.n);
        }
        if p.sweeping() && p.a_sweep != SweepShape::Off {
            self.noise_amp = from_db(p.a_from.max(p.a_to));
        }
        if p.mode == GenMode::Pulsed && p.sweeping() {
            self.sweep_pulse(); // until the next pulse takes its own
        }
        if self.p.mode == GenMode::Chain {
            return self.apply_chain(&old);
        }
        self.chain = ChainState { passes: self.chain.passes, done: self.chain.done, ..Default::default() };
        self.error.clear();
        let same = match self.p.mode {
            GenMode::Cw => {
                self.template = Template::None;
                self.playing = None;
                return;
            }
            GenMode::Playback => {
                let loaded = playback::load(&self.p, &never);
                let new = match loaded {
                    Ok(w) => {
                        self.amp /= w.peak; // the peak of the recording plays at the set level
                        Template::Wave(w)
                    }
                    Err(e) => {
                        self.error = e;
                        Template::None
                    }
                };
                let same = match (&self.template, &new) {
                    (Template::Wave(a), Template::Wave(b)) => Arc::ptr_eq(a, b),
                    (a, b) => matches!((a, b), (Template::None, Template::None)),
                };
                self.template = new;
                same
            }
            _ => {
                self.template = Template::Pulse(Arc::new(self.pulse()));
                false
            }
        };
        if !same {
            self.playing = None;
            if self.p.mode == GenMode::Playback {
                self.last_due = None; // a new recording starts from its start
            }
        }
        match self.last_due {
            None => self.next_start = (self.p.start_delay * self.p.rate).max(self.n as f64),
            Some(due) => {
                // Only after a change of the times: scheduling takes the next stagger or
                // jitter PRI, so another change would skip one.
                if !same_schedule(&old, &self.p) {
                    if self.p.burst_pulses > 0 && self.burst_count >= self.p.burst_pulses {
                        self.burst_count = 0;
                    }
                    self.schedule_after(due);
                }
                self.next_start = self.next_start.max(self.n as f64);
            }
        }
    }

    fn apply_chain(&mut self, old: &WaveformParams) {
        // The items normally come from the cache: the window loads them first.
        self.error.clear();
        let load = |(i, c): (usize, &ChainItem)| {
            playback::load(&self.p.for_item(c), &never).map_err(|e| format!("item {}: {e}", i + 1))
        };
        let waves = if self.p.chain.is_empty() {
            Err("the chain is empty".into())
        } else {
            self.p.chain.iter().enumerate().map(load).collect()
        };
        self.chain.waves = waves.unwrap_or_else(|e| {
            self.error = e;
            Vec::new()
        });
        // The SNR refers to the loudest item.
        let level = |(w, c): (&Arc<Wave>, &ChainItem)| if c.keep_level { w.peak } else { from_db(c.amp_db) };
        let loudest = self.chain.waves.iter().zip(&self.p.chain).map(level).fold(0.0, f64::max);
        self.noise_amp = if loudest > 0.0 { loudest } else { 1.0 };

        let now = self.n as f64;
        if !same_chain(old, &self.p) || self.chain.waves.is_empty() || self.last_due.is_none() {
            // Other recordings, or none played yet: from the first item.
            let was_chain = old.mode == GenMode::Chain && self.last_due.is_some();
            self.chain = ChainState { waves: std::mem::take(&mut self.chain.waves), ..Default::default() };
            self.playing = None;
            self.template = Template::None;
            if !was_chain {
                self.last_due = None;
                self.next_start = self.p.start_delay * self.p.rate;
            } else if self.next_start >= NEVER {
                self.next_start = now; // a finished chain plays again
            }
            self.next_start = self.next_start.max(now);
            return;
        }
        // The same recordings. A larger loop count brings a chain that was ending back.
        let c = &mut self.chain;
        if c.end.is_some() && (self.p.chain_loops == 0 || c.done < self.p.chain_loops) {
            c.end = None;
            self.next_start = c.resume.max(now);
        }
        if let Some(i) = c.current {
            self.set_item(i); // its offset and level change at once
        }
    }

    /// The carrier offset and the gain of the item that plays.
    fn set_item(&mut self, i: usize) {
        let c = &self.p.chain[i];
        self.offset = c.offset;
        self.amp = if c.keep_level { 1.0 } else { from_db(c.amp_db) / self.chain.waves[i].peak };
    }

    fn can_apply_now(&self, new: &WaveformParams) -> bool {
        if self.playing.is_none() {
            return true;
        }
        match self.p.mode {
            GenMode::Pulsed => false,
            GenMode::Chain if new.mode == GenMode::Chain => same_chain(&self.p, new),
            _ => true,
        }
    }

    /// The template of a pulse.
    fn pulse(&self) -> Vec<Cf32> {
        let p = &self.p;
        let len = ((p.pw * p.rate).round() as i64).max(1);
        let l = len as f64;
        let edges = if p.edge == EdgeShape::Rect { (0.0, 0.0) } else { (p.rise * p.rate, p.fall * p.rate) };
        let b = p.chirp_bw;
        let code = barker_code(p.barker_len).filter(|_| p.intra == IntraMod::Barker);
        let mut ph = 0.0;
        let sample = |k: i64| {
            let x = k as f64 + 0.5; // the center of the sample
            let mut env = 1.0;
            if edges.0 > 0.0 && x < edges.0 {
                env = edge_shape(p.edge, x / edges.0);
            }
            if edges.1 > 0.0 && x > l - edges.1 {
                env = edge_shape(p.edge, (l - x) / edges.1).min(env);
            }
            let u = x / l;
            let f = match p.intra {
                IntraMod::LfmUp => -b / 2.0 + b * u,
                IntraMod::LfmDown => b / 2.0 - b * u,
                IntraMod::LfmTriangle if u < 0.5 => -b / 2.0 + 2.0 * b * u,
                IntraMod::LfmTriangle => b / 2.0 - 2.0 * b * (u - 0.5),
                IntraMod::None | IntraMod::Barker => 0.0,
            };
            if code.is_some_and(|c| c[((k * c.len() as i64 / len) as usize).min(c.len() - 1)] == b'-') {
                env = -env;
            }
            ph += TAU * f / p.rate;
            let v = Complex32::cis(ph as f32);
            [env as f32 * v.re, env as f32 * v.im]
        };
        (0..len).map(sample).collect()
    }

    fn next_pri(&mut self) -> f64 {
        let p = &self.p;
        match p.pri_pattern {
            PriPattern::Stagger if !p.stagger.is_empty() => {
                self.stagger_at += 1;
                p.stagger[(self.stagger_at - 1) % p.stagger.len()]
            }
            PriPattern::Jitter => p.pri * madd64(p.jitter_pct / 100.0, 2.0 * self.jitter.uniform() - 1.0, 1.0),
            _ => p.pri,
        }
    }

    /// `start`: where the last pulse was due, not rounded, so that no rounding adds up.
    fn schedule_after(&mut self, start: f64) {
        let len = self.template.len() as f64;
        let rate = self.p.rate;
        match self.p.mode {
            GenMode::Chain => {
                let c = &mut self.chain;
                let Some(item) = c.current.and_then(|i| self.p.chain.get(i)) else { return };
                let next = madd64(item.gap_after, rate, start + len);
                c.rep += 1;
                if c.rep >= item.repeats.max(1) {
                    c.rep = 0;
                    c.next += 1;
                    if c.next >= self.p.chain.len() {
                        c.next = 0;
                        c.done += 1;
                    }
                }
                let loops = self.p.chain_loops;
                self.next_start = next;
                if c.next == 0 && c.rep == 0 && loops > 0 && c.done >= loops {
                    // The last pass: the output ends after the gap of this item.
                    (c.end, c.resume) = (Some(next.round() as i64), next);
                    self.next_start = NEVER;
                }
            }
            GenMode::Playback if self.p.play_loop => self.next_start = madd64(self.p.play_gap, rate, start + len),
            GenMode::Playback => self.next_start = NEVER,
            GenMode::Cw | GenMode::Pulsed => {
                // A count of 0 right after a pulse: it was the last one of a burst.
                let gap = if self.p.burst_pulses > 0 && self.burst_count == 0 { self.p.burst_gap } else { 0.0 };
                let next = madd64(self.next_pri() + gap, rate, start);
                // Never over the pulse that plays (for the rounding of gaps of one sample).
                self.next_start = next.max(start + len + 1.0);
            }
        }
    }

    fn phase_noise(&self) -> f64 {
        if self.p.linewidth > 0.0 {
            (TAU * self.p.linewidth / self.p.rate).sqrt()
        } else {
            0.0
        }
    }

    /// The carrier, times the template from its sample `from` on (`None`: alone).
    fn carrier(&mut self, out: &mut [Cf32], from: Option<usize>) {
        let rate = self.p.rate;
        let f0 = self.offset + self.shift();
        // A receiver tuned away from the signal does not get it (and no alias of it).
        let amp = if f0.abs() < rate / 2.0 { self.amp } else { 0.0 };
        let drift = if self.p.mode == GenMode::Cw { self.p.drift_hz_per_sec } else { 0.0 };
        let sigma = self.phase_noise();
        let template = from.map(|from| &self.template.samples()[from..]);
        for (k, block) in out.chunks_mut(256).enumerate() {
            let at = self.n + (k * 256) as i64;
            let inc = TAU * (f0 + drift * at as f64 / rate) / rate;
            if sigma == 0.0 {
                // From the exact phase in each block.
                rotate(block, Complex64::from_polar(amp, self.ph), inc);
                self.ph += inc * block.len() as f64;
            } else {
                for o in block.iter_mut() {
                    let v = Complex32::from_polar(amp as f32, self.ph as f32);
                    *o = [v.re, v.im];
                    self.ph += inc + sigma * self.gauss.next();
                }
            }
            if let Some(t) = template {
                block.iter_mut().zip(&t[k * 256..]).for_each(|(o, &t)| *o = times(*o, t));
            }
            self.ph = wrap(self.ph);
        }
    }

    /// The CW sweep: while the frequency and the level (in dB) are linear in time, a
    /// rotation whose step rotates too gives the exact quadratic phase. The parts end at
    /// the period, the turn of a triangle, and each step.
    fn sweep(&mut self, out: &mut [Cf32]) {
        let p = &self.p;
        let rate = p.rate;
        let base = self.shift();
        let sigma = self.phase_noise();
        let (f_sweep, a_sweep) = (p.f_sweep != SweepShape::Off, p.a_sweep != SweepShape::Off);
        let period = p.sweep_samples();
        let turn = (period + 1) / 2;
        let turns = p.f_sweep == SweepShape::Triangle || p.a_sweep == SweepShape::Triangle;
        let dwell = (p.f_sweep == SweepShape::Stepped).then(|| p.dwell_samples());
        let mut k = 0;
        while k < out.len() {
            if self.sweep_n >= period {
                self.sweep_n = 0;
            }
            let at = self.sweep_n;
            let now = self.n + k as i64;
            if at == 0 {
                self.events.push(Event { start: now, len: period, item: None });
            }
            let mut end = if turns && at < turn { turn } else { period };
            if let Some(d) = dwell {
                end = end.min((at / d + 1) * d);
            }
            let b = (out.len() - k).min(256).min((end - at) as usize);
            // The frequency (Hz) and the level (dB) of the first sample, and their steps.
            let step = |f: &dyn Fn(i64) -> f64| (f(at), if b > 1 { f(at + 1) - f(at) } else { 0.0 });
            let (f0, df) = if f_sweep {
                step(&|k| p.sweep_offset_at(k))
            } else {
                (p.offset + p.drift_hz_per_sec * now as f64 / rate, p.drift_hz_per_sec / rate)
            };
            let f0 = f0 + base;
            let (a0, da) = if a_sweep { step(&|k| p.sweep_level_at(k)) } else { (p.amp_db, 0.0) };
            let n = b as f64;
            let in_band = f0.abs() < rate / 2.0 && (f0 + df * (n - 1.0)).abs() < rate / 2.0;
            let amp = if in_band { from_db(a0) } else { 0.0 };
            let r = from_db(da);
            let (inc, d_inc) = (TAU * f0 / rate, TAU * df / rate);
            let part = &mut out[k..k + b];
            if sigma == 0.0 {
                let (z, w) = (Complex64::from_polar(amp, self.ph), Complex64::from_polar(r, inc));
                rotate_faster(part, z, w, Complex64::cis(d_inc));
                self.ph += inc * n + d_inc * n * (n - 1.0) / 2.0;
            } else {
                let mut a = amp;
                for (j, o) in part.iter_mut().enumerate() {
                    let v = Complex32::from_polar(a as f32, self.ph as f32);
                    *o = [v.re, v.im];
                    self.ph += inc + d_inc * j as f64 + sigma * self.gauss.next();
                    a *= r;
                }
            }
            self.ph = wrap(self.ph);
            self.sweep_n += b as i64;
            k += b;
        }
    }

    /// Jumps to sample `k` of the sweep period. Pulsed: the next pulse starts `pulse_in`
    /// samples from now, at `k`.
    pub fn seek_sweep(&mut self, k: i64, pulse_in: i64) {
        self.sweep_n = k.rem_euclid(self.p.sweep_samples());
        if self.p.mode == GenMode::Pulsed {
            let start = self.n + pulse_in.max(0);
            self.sweep_t0 = start - self.sweep_n;
            self.playing = None;
            self.next_start = start as f64;
        }
    }

    /// A pulse takes the frequency and the level of the sweep at its first sample.
    fn sweep_pulse(&mut self) {
        let k = (self.n - self.sweep_t0).rem_euclid(self.p.sweep_samples());
        if self.p.f_sweep != SweepShape::Off {
            self.offset = self.p.sweep_offset_at(k);
        }
        if self.p.a_sweep != SweepShape::Off {
            self.amp = from_db(self.p.sweep_level_at(k));
        }
    }

    /// Silence: the carrier goes on.
    fn silence(&mut self, out: &mut [Cf32]) {
        out.fill([0.0; 2]);
        let m = out.len() as f64;
        let rate = self.p.rate;
        self.ph += TAU * (self.offset + self.shift()) / rate * m;
        if self.p.linewidth > 0.0 {
            self.ph += (TAU * self.p.linewidth / rate * m).sqrt() * self.gauss.next();
        }
        self.ph = wrap(self.ph);
    }

    fn impair(&mut self, out: &mut [Cf32]) {
        let p = &self.p;
        let iq = p.iq_gain_db != 0.0 || p.iq_phase_deg != 0.0;
        if !p.noise && !iq && p.dc_i == 0.0 && p.dc_q == 0.0 {
            return;
        }
        let gain = from_db(p.iq_gain_db) as f32;
        let (sin, cos) = p.iq_phase_deg.to_radians().sin_cos();
        let (sin, cos) = (sin as f32, cos as f32);
        let sigma = if p.noise { self.noise_amp * (10f64.powf(-p.snr_db / 10.0) / 2.0).sqrt() } else { 0.0 };
        let dc = [p.dc_i as f32, p.dc_q as f32];
        for o in out {
            let [mut re, mut im] = *o;
            if iq {
                im = gain * (cos * im + sin * re);
            }
            if sigma > 0.0 {
                re += (sigma * self.gauss.next()) as f32;
                im += (sigma * self.gauss.next()) as f32;
            }
            *o = [re + dc[0], im + dc[1]];
        }
    }

    /// The next `out.len()` samples.
    pub fn generate(&mut self, out: &mut [Cf32]) {
        self.events.clear();
        if let Some(p) = self.pending.take() {
            if self.can_apply_now(&p) {
                self.apply(p);
            } else {
                self.pending = Some(p);
            }
        }
        let mut i = 0;
        while i < out.len() {
            let rest = &mut out[i..];
            let done = self.part(rest);
            i += done;
            self.n += done as i64;
            if self.playing.is_some_and(|start| self.n >= start + self.template.len()) {
                self.playing = None;
                if let Some(p) = self.pending.take() {
                    self.apply(p);
                }
            }
        }
        self.impair(out);
    }

    /// The first samples of `out`, up to the next change. Returns how many.
    fn part(&mut self, out: &mut [Cf32]) -> usize {
        if self.p.mode == GenMode::Cw {
            if self.p.sweeping() {
                self.sweep(out);
            } else {
                self.carrier(out, None);
            }
            return out.len();
        }
        let chain = self.p.mode == GenMode::Chain;
        if if chain { self.chain.waves.is_empty() } else { self.template.len() == 0 } {
            self.silence(out); // no recording
            return out.len();
        }
        if let Some(start) = self.playing {
            let from = (self.n - start) as usize;
            let m = out.len().min(self.template.samples().len() - from);
            self.carrier(&mut out[..m], Some(from));
            return m;
        }
        let wait = (self.next_start.round() as i64).max(self.n) - self.n;
        if wait > 0 {
            let m = out.len().min(usize::try_from(wait).unwrap_or(usize::MAX));
            self.silence(&mut out[..m]);
            return m;
        }
        // On time: the exact position. Late (after a change): from here on.
        let due = if self.next_start.round() as i64 == self.n { self.next_start } else { self.n as f64 };
        self.last_due = Some(due);
        self.playing = Some(self.n);
        let mut item = None;
        if chain {
            let i = self.chain.next.min(self.chain.waves.len() - 1);
            item = Some((i, self.chain.rep));
            self.chain.passes += i32::from(i == 0 && self.chain.rep == 0);
            self.chain.current = Some(i);
            self.template = Template::Wave(self.chain.waves[i].clone());
            self.set_item(i);
        } else if self.p.mode == GenMode::Pulsed && self.p.sweeping() {
            self.sweep_pulse();
        }
        self.events.push(Event { start: self.n, len: self.template.len(), item });
        self.burst_count += 1;
        if self.p.burst_pulses > 0 && self.burst_count >= self.p.burst_pulses {
            self.burst_count = 0;
        }
        self.schedule_after(due);
        0
    }
}

/// Rotations run in this many lanes, each `LANES` samples a step.
const LANES: usize = 4;

/// `z`, times `w` after each sample, which itself turns by `dw`.
fn rotate_faster(out: &mut [Cf32], mut z: Complex64, mut w: Complex64, dw: Complex64) {
    // The first samples of the lanes, and the factors after them.
    let (mut zs, mut ws) = ([z; LANES], [w; 2 * LANES]);
    for k in 0..2 * LANES {
        if k < LANES {
            zs[k] = z;
            z *= w;
        }
        ws[k] = w;
        w *= dw;
    }
    let steps: [Complex64; LANES] = std::array::from_fn(|k| ws[k..k + LANES].iter().product());
    let (mut re, mut im) = (zs.map(|z| z.re), zs.map(|z| z.im));
    let (mut wr, mut wi) = (steps.map(|w| w.re), steps.map(|w| w.im));
    let d = dw.powu((LANES * LANES) as u32);
    for part in out.chunks_mut(LANES) {
        for ((o, re), im) in part.iter_mut().zip(&re).zip(&im) {
            *o = [*re as f32, *im as f32];
        }
        for k in 0..LANES {
            (re[k], im[k]) = (re[k] * wr[k] - im[k] * wi[k], re[k] * wi[k] + im[k] * wr[k]);
            (wr[k], wi[k]) = (wr[k] * d.re - wi[k] * d.im, wr[k] * d.im + wi[k] * d.re);
        }
    }
}

/// `z`, turned by `inc` more in each sample.
fn rotate(out: &mut [Cf32], z: Complex64, inc: f64) {
    let (mut re, mut im) = ([0f64; LANES], [0f64; LANES]);
    for k in 0..LANES {
        let v = z * Complex64::cis(inc * k as f64);
        (re[k], im[k]) = (v.re, v.im);
    }
    let w = Complex64::cis(inc * LANES as f64);
    for part in out.chunks_mut(LANES) {
        for ((o, re), im) in part.iter_mut().zip(&re).zip(&im) {
            *o = [*re as f32, *im as f32];
        }
        for k in 0..LANES {
            (re[k], im[k]) = (re[k] * w.re - im[k] * w.im, re[k] * w.im + im[k] * w.re);
        }
    }
}
