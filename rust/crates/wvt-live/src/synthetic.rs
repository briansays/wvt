//! The devices without hardware: a simulator with a few signals, and a receiver that
//! hears the signal generator. Both make their samples in real time.
use std::f64::consts::TAU;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bstr::BString;
use wvt_common::num::fmt_si;
use wvt_io::format::{Cf32, SampleFormat};
use wvt_siggen::bus::{bus, BusGen};

use crate::device::{AtomicF64, Device, GainRange, Sink, StreamConfig};

struct Controls {
    fc: AtomicF64,
    agc: AtomicBool,
    gain: AtomicF64,
    quit: AtomicBool,
}
impl Controls {
    /// The factor for the gain; 30 dB is 1.
    fn scale(&self) -> f64 {
        if self.agc.load(Relaxed) {
            1.0
        } else {
            10f64.powf((self.gain.get() - 30.0) / 20.0)
        }
    }
}

/// Makes the samples of a [`Synthetic`] device.
trait Source: Send {
    /// Appends `n` packed samples.
    fn generate(&mut self, c: &Controls, n: usize, out: &mut Vec<u8>);
    /// The device skipped `n` samples.
    fn skip(&mut self, n: i64);
}

pub struct Synthetic {
    rate: f64,
    fmt: SampleFormat,
    description: &'static str,
    /// The gap text when the computer is too slow.
    late: &'static str,
    /// The generator loopback: warns when the signal is outside the band.
    loopback: bool,
    controls: Arc<Controls>,
    make: Box<dyn Fn() -> Box<dyn Source> + Send + Sync>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

pub fn simulator(cfg: &StreamConfig) -> Synthetic {
    let (rate, fc) = (cfg.rate, cfg.fc);
    let mut d = Synthetic::new(cfg, move || Box::new(Simulator::new(rate, fc)));
    d.fmt = SampleFormat::Ci16;
    d.description = "wvt simulator";
    d.late = "simulator could not keep up";
    d.loopback = false;
    d
}
pub fn generator_loopback(cfg: &StreamConfig) -> Synthetic {
    let (rate, fc) = (cfg.rate, cfg.fc);
    Synthetic::new(cfg, move || {
        Box::new(Loopback { gen: BusGen::new(bus(), rate, Some(fc)), noise: Noise(0x2545_f491), buf: Vec::new() })
    })
}

impl Synthetic {
    fn new(cfg: &StreamConfig, make: impl Fn() -> Box<dyn Source> + Send + Sync + 'static) -> Synthetic {
        Synthetic {
            rate: cfg.rate,
            fmt: SampleFormat::Cf32,
            description: "signal generator loopback",
            late: "signal generator could not keep up",
            loopback: true,
            controls: Arc::new(Controls {
                fc: AtomicF64::new(cfg.fc),
                agc: AtomicBool::new(cfg.agc),
                gain: AtomicF64::new(cfg.gain),
                quit: AtomicBool::new(false),
            }),
            make: Box::new(make),
            thread: Mutex::default(),
        }
    }
}

/// Delivers blocks of 10 ms at the sample rate.
fn run(c: &Controls, rate: f64, late: &str, mut src: Box<dyn Source>, mut sink: Box<dyn Sink>) {
    let block = ((rate / 100.0) as usize).max(64);
    let period = Duration::from_secs_f64(block as f64 / rate);
    let mut buf = Vec::new();
    let mut deadline = Instant::now();
    while !c.quit.load(Relaxed) {
        buf.clear();
        src.generate(c, block, &mut buf);
        sink.data(&buf);
        deadline += period;
        let now = Instant::now();
        let behind = now.saturating_duration_since(deadline);
        if behind > Duration::from_millis(200) {
            // Skip ahead, as a real device overflows.
            let lost = (behind.as_secs_f64() * rate) as i64;
            src.skip(lost);
            sink.gap(Some(lost), late);
            deadline = now;
        }
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
    }
}

impl Device for Synthetic {
    fn start(&self, sink: Box<dyn Sink>) -> Result<(), String> {
        self.stop();
        self.controls.quit.store(false, Relaxed);
        let (c, rate, late, src) = (self.controls.clone(), self.rate, self.late, (self.make)());
        let thread = std::thread::spawn(move || run(&c, rate, late, src, sink));
        *self.thread.lock().unwrap_or_else(PoisonError::into_inner) = Some(thread);
        Ok(())
    }
    fn stop(&self) {
        self.controls.quit.store(true, Relaxed);
        if let Some(t) = self.thread.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let _ = t.join();
        }
    }
    fn set_center_freq(&self, hz: f64) -> Result<(), String> {
        self.controls.fc.set(hz);
        Ok(())
    }
    fn set_gain(&self, agc: bool, db: f64) -> Result<(), String> {
        self.controls.agc.store(agc, Relaxed);
        self.controls.gain.set(db);
        Ok(())
    }
    fn center_freq(&self) -> f64 {
        self.controls.fc.get()
    }
    fn sample_rate(&self) -> f64 {
        self.rate
    }
    fn format(&self) -> SampleFormat {
        self.fmt
    }
    fn gain(&self) -> f64 {
        self.controls.gain.get()
    }
    fn gain_range(&self) -> GainRange {
        GainRange { max: 60.0, ..Default::default() }
    }
    fn description(&self) -> BString {
        self.description.into()
    }
    fn notes(&self) -> Option<String> {
        let p = self.loopback.then(|| bus().get().0)?;
        let (f, fc) = (p.fc + p.offset, self.controls.fc.get());
        if (f - fc).abs() < self.rate / 2.0 {
            return None;
        }
        Some(format!(
            "the generator's signal ({}) is outside the received band: tune to it, or set the generator's center to {}",
            fmt_si(f, "Hz", 9),
            fmt_si(fc, "Hz", 9)
        ))
    }
}
impl Drop for Synthetic {
    fn drop(&mut self) {
        self.stop();
    }
}

/// About a unit Gaussian: the sum of four uniform numbers.
struct Noise(u32);
impl Noise {
    fn next(&mut self) -> f32 {
        let mut s = 0f32;
        for _ in 0..4 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            s += (self.0 & 0xff_ffff) as f32 * (1.0 / 16_777_216.0);
        }
        (s - 2.0) * 1.732_050_8
    }
}

struct Loopback {
    gen: BusGen,
    noise: Noise,
    buf: Vec<Cf32>,
}
impl Source for Loopback {
    fn generate(&mut self, c: &Controls, n: usize, out: &mut Vec<u8>) {
        self.buf.resize(n, [0.0; 2]);
        self.gen.set_tuning(Some(c.fc.get()));
        self.gen.generate(&mut self.buf);
        let scale = c.scale() as f32;
        for s in &self.buf {
            let noise = [self.noise.next(), self.noise.next()];
            for (v, n) in s.iter().zip(noise) {
                out.extend_from_slice(&(v * scale + n * 1e-5).to_ne_bytes());
            }
        }
    }
    // The generator goes on where it was.
    fn skip(&mut self, _: i64) {}
}

/// FM, AM, FSK bursts, a chirp, a weak tone and noise, at fixed absolute frequencies
/// around the center frequency at the start, so that a retune moves them.
pub struct Simulator {
    rate: f64,
    anchor: f64,
    /// The offsets are for 2 MS/s; this scales them to the rate.
    k: f64,
    n: i64,
    fm: f64,
    am: f64,
    fsk: f64,
    chirp: f64,
    cw: f64,
    noise: Noise,
}
fn polar(r: f32, phase: f64) -> Cf32 {
    let p = phase as f32;
    [r * p.cos(), r * p.sin()]
}
impl Simulator {
    pub fn new(rate: f64, fc: f64) -> Simulator {
        let k = (rate / 2e6).clamp(0.1, 5.0);
        let noise = Noise(0x1234_5678);
        Simulator { rate, anchor: fc, k, n: 0, fm: 0.0, am: 0.0, fsk: 0.0, chirp: 0.0, cw: 0.0, noise }
    }
    /// Appends `count` ci16 samples at the center frequency `fc`, times `scale`.
    pub fn generate(&mut self, fc: f64, scale: f64, count: usize, out: &mut Vec<u8>) {
        let (fs, k, anchor) = (self.rate, self.k, self.anchor);
        let step = |f: f64| TAU * (f - fc) / fs;
        let scale = scale * 16384.0;
        let (s_fm, s_am, s_cw) = (step(anchor + 300e3 * k), step(anchor - 250e3 * k), step(anchor + 100e3 * k));
        for _ in 0..count {
            let t = self.n as f64 / fs;
            let mut s = [0f32; 2];
            let mut add = |v: Cf32| s = [s[0] + v[0], s[1] + v[1]];
            // A 1 kHz tone, 50 kHz (scaled) deviation, a slow fade
            self.fm += s_fm + TAU * 50e3 * k * (TAU * 1000.0 * t).sin() / fs;
            add(polar((0.2 * (0.75 + 0.25 * (TAU * 0.5 * t).cos())) as f32, self.fm));
            // A 400 Hz tone, 60 % depth
            self.am += s_am;
            add(polar((0.15 * (1.0 + 0.6 * (TAU * 400.0 * t).sin())) as f32, self.am));
            // Bursts: 60 ms every 250 ms, 5 kBd
            if t % 0.25 < 0.06 {
                let symbol = (t * 5000.0) as i64;
                let up = (symbol.wrapping_mul(2_654_435_761) >> 7) & 1 != 0;
                self.fsk += step(anchor + 650e3 * k + (if up { 20e3 } else { -20e3 }) * k);
                add(polar(0.12, self.fsk));
            }
            // Across 90 % of the band, 0.4 s out of every 2 s
            let tc = t % 2.0;
            if (1.0..1.4).contains(&tc) {
                self.chirp += step(anchor - 0.45 * fs + 0.9 * fs * (tc - 1.0) / 0.4);
                add(polar(0.08, self.chirp));
            }
            self.cw += s_cw;
            add(polar(0.003, self.cw));
            add([self.noise.next() * 0.0015, self.noise.next() * 0.0015]);
            for v in s {
                let v = (f64::from(v) * scale).round().clamp(-32767.0, 32767.0) as i16;
                out.extend_from_slice(&v.to_ne_bytes());
            }
            self.n += 1;
        }
        // Small numbers stay precise as f32. (Fused, this is the exact remainder.)
        for p in [&mut self.fm, &mut self.am, &mut self.fsk, &mut self.chirp, &mut self.cw] {
            *p = (-TAU).mul_add((*p / TAU).round_ties_even(), *p);
        }
    }
}
impl Source for Simulator {
    fn generate(&mut self, c: &Controls, n: usize, out: &mut Vec<u8>) {
        Simulator::generate(self, c.fc.get(), c.scale(), n, out);
    }
    fn skip(&mut self, n: i64) {
        self.n += n;
    }
}
