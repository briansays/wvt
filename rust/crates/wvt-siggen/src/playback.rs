//! Recordings to play, resampled to the output rate, and their cache.
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bstr::BString;
use wvt_common::num::fmt_si;
use wvt_dsp::engine::CancelFn;
use wvt_dsp::parallel::parallel_chunks;
use wvt_dsp::Cf32;
use wvt_io::format::FormatParams;
use wvt_io::iq_file::IqFile;

use crate::params::WaveformParams;

/// 32 Mi samples (256 MB as floats).
pub const MAX_PLAY_SAMPLES: i64 = 1 << 25;
/// The cache keeps every loaded waveform, up to this many samples in all (1 GiB as
/// floats). Over it, the least recently used ones that nothing else holds go.
pub const CACHE_BUDGET: usize = 1 << 27;

/// A segment of a recording at the output rate.
#[derive(Debug, Default)]
pub struct Wave {
    pub samples: Vec<Cf32>,
    /// The largest |sample| of the segment as recorded: it plays at the set level.
    pub peak: f64,
    /// The largest |sample| after resampling (the ringing of the filter can add a little).
    pub out_peak: f64,
    /// Of the whole file, at its own rate.
    pub file_samples: i64,
    pub file_rate: f64,
}

#[derive(Clone, PartialEq)]
struct Key {
    path: BString,
    fp: FormatParams,
    file_rate: f64,
    rate: f64,
    segment: (f64, f64),
}
impl Key {
    fn of(p: &WaveformParams) -> Key {
        Key {
            path: p.play_path.clone(),
            fp: p.play_fp,
            file_rate: p.play_file_rate(),
            rate: p.rate,
            segment: (p.play_start, p.play_len),
        }
    }
}
struct Cache {
    /// The least recently used first.
    waves: Vec<(Key, Arc<Wave>)>,
    budget: usize,
}
static CACHE: Mutex<Cache> = Mutex::new(Cache { waves: Vec::new(), budget: CACHE_BUDGET });
/// One load at a time, so that others wait for it and do not repeat it.
static LOADING: Mutex<()> = Mutex::new(());

fn cache() -> MutexGuard<'static, Cache> {
    CACHE.lock().unwrap_or_else(PoisonError::into_inner)
}
impl Cache {
    fn samples(&self) -> usize {
        self.waves.iter().map(|w| w.1.samples.len()).sum()
    }
    fn get(&mut self, key: &Key) -> Option<Arc<Wave>> {
        let at = self.waves.iter().position(|w| w.0 == *key)?;
        let w = self.waves.remove(at);
        self.waves.push(w);
        self.waves.last().map(|w| w.1.clone())
    }
    fn add(&mut self, key: Key, w: Arc<Wave>) {
        self.waves.push((key, w));
        // Not the new one.
        let mut i = 0;
        while self.samples() > self.budget && i + 1 < self.waves.len() {
            if Arc::strong_count(&self.waves[i].1) == 1 {
                self.waves.remove(i);
            } else {
                i += 1;
            }
        }
    }
}

/// The waveform for `p` if it is loaded. Never waits for a load.
pub fn cached(p: &WaveformParams) -> Option<Arc<Wave>> {
    cache().get(&Key::of(p))
}
/// Empties the cache, so that the next load reads the file again.
pub fn forget() {
    cache().waves.clear();
}
pub fn cache_samples() -> usize {
    cache().samples()
}
/// For tests; `None` = the default.
pub fn set_cache_budget(samples: Option<usize>) {
    cache().budget = samples.unwrap_or(CACHE_BUDGET);
}

/// Loads the segment that `p` selects. The preview, the streams and the file output
/// share it. "cancelled" is the error of a cancelled load.
pub fn load(p: &WaveformParams, cancelled: CancelFn) -> Result<Arc<Wave>, String> {
    let key = Key::of(p);
    if let Some(w) = cache().get(&key) {
        return Ok(w);
    }
    let _one = LOADING.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(w) = cache().get(&key) {
        return Ok(w);
    }
    let w = Arc::new(read(p, cancelled)?);
    cache().add(key, w.clone());
    Ok(w)
}

fn read(p: &WaveformParams, cancelled: CancelFn) -> Result<Wave, String> {
    if p.play_path.is_empty() {
        return Err("no recording chosen".into());
    }
    let rate = p.play_file_rate();
    if !(rate > 0.0 && p.rate > 0.0) {
        return Err("sample rates must be positive".into());
    }
    if p.play_fp.header_bytes < 0 {
        return Err("the header size can't be negative".into());
    }
    let f = IqFile::open(&p.play_path)?;
    let in_file = f.num_samples(&p.play_fp);
    let seconds = |n: i64| fmt_si(n as f64 / rate, "s", 6);
    let s0 = (p.play_start * rate).round() as i64;
    if s0 >= in_file {
        let long = seconds(in_file);
        return Err(format!("the segment starts after the end of the recording ({long} long)"));
    }
    let mut n = in_file - s0;
    if p.play_len > 0.0 {
        n = n.min((p.play_len * rate).round() as i64);
    }
    if n < 1 {
        return Err("the segment is empty".into());
    }
    let ratio = rate / p.rate;
    if n > MAX_PLAY_SAMPLES || n as f64 / ratio > MAX_PLAY_SAMPLES as f64 {
        return Err(format!(
            "the segment is too long to play ({}; up to {} at either rate): choose a shorter segment",
            seconds(n),
            fmt_si(MAX_PLAY_SAMPLES as f64, "S", 6)
        ));
    }
    let stopped = || Err("cancelled".to_string());
    let mut x = vec![[0f32; 2]; n as usize];
    for (part, s) in x.chunks_mut(1 << 20).zip((s0..).step_by(1 << 20)) {
        if cancelled() {
            return stopped();
        }
        f.read(&p.play_fp, s, part);
    }
    // Garbage in a file of floats.
    x.iter_mut().filter(|v| !(v[0].is_finite() && v[1].is_finite())).for_each(|v| *v = [0.0; 2]);
    let top = |x: &[Cf32]| f64::from(x.iter().fold(0f32, |m, v| m.max(v[0].hypot(v[1]))));
    // The level goes by the recording itself, so resampling does not change the gain.
    let peak = top(&x);
    let samples = if (ratio - 1.0).abs() < 1e-9 {
        x
    } else {
        let Some(y) = resample(&x, ratio, cancelled) else { return stopped() };
        y
    };
    if samples.is_empty() || !(peak > 0.0) {
        return Err("the segment is silent (all zeros)".into());
    }
    Ok(Wave { out_peak: top(&samples), samples, peak, file_samples: in_file, file_rate: rate })
}

fn bessel_i0(x: f64) -> f64 {
    let (mut s, mut t) = (1.0, 1.0);
    for k in 1..60 {
        let r = x / (2.0 * f64::from(k));
        t *= r * r;
        s += t;
        if t < 1e-14 * s {
            break;
        }
    }
    s
}

/// Resamples by any ratio (input rate / output rate): a Kaiser-windowed sinc (a stop
/// band of about 80 dB), from a table of its phases with linear interpolation.
fn resample(x: &[Cf32], ratio: f64, cancelled: CancelFn) -> Option<Vec<Cf32>> {
    const PHASES: usize = 256;
    let pi = std::f64::consts::PI;
    let stretch = ratio.max(1.0); // a lower rate needs a longer filter
    let cutoff = 0.45 / stretch; // cycles for each input sample
    let side = (32.0 * stretch).ceil() as usize; // taps on each side
    let taps = 2 * side;
    let beta = 8.0;
    let top = bessel_i0(beta);
    let mut table = vec![0f32; (PHASES + 1) * taps];
    for (i, o) in table.iter_mut().enumerate() {
        // The distance from the output instant, in input samples.
        let u = (i / taps) as f64 / PHASES as f64 + (side as f64 - 1.0) - (i % taps) as f64;
        let r = u / side as f64;
        let w = if r.abs() < 1.0 { bessel_i0(beta * (1.0 - r * r).sqrt()) / top } else { 0.0 };
        let a = 2.0 * cutoff * u;
        let sinc = if a == 0.0 { 1.0 } else { (pi * a).sin() / (pi * a) };
        *o = (2.0 * cutoff * sinc * w) as f32;
    }
    let mut y = vec![[0f32; 2]; (x.len() as f64 / ratio).floor() as usize];
    let stop = AtomicBool::new(false);
    parallel_chunks(&mut y, 4096, 1, |first, part| {
        let mut h = vec![0f32; taps];
        for (blk, out) in part.chunks_mut(4096).enumerate() {
            if stop.load(Relaxed) || cancelled() {
                stop.store(true, Relaxed);
                return;
            }
            for (m, o) in (((first + blk) * 4096)..).zip(out) {
                let t = m as f64 * ratio;
                let i0 = t.floor();
                let phase = (t - i0) * PHASES as f64;
                let ph = (phase as usize).min(PHASES - 1);
                let a = (phase - ph as f64) as f32;
                let (h0, h1) = table[ph * taps..][..2 * taps].split_at(taps);
                h.iter_mut().zip(h0).zip(h1).for_each(|((h, h0), h1)| *h = h0 + a * (h1 - h0));
                // Without the taps before the first sample and after the last.
                let k0 = i0 as i64 - (side as i64 - 1);
                let skip = (-k0).max(0) as usize;
                *o = dot(&x[(k0 + skip as i64) as usize..], &h[skip..]);
            }
        }
    });
    (!stop.into_inner()).then_some(y)
}
/// The sum of the products, as far as both go.
fn dot(x: &[Cf32], h: &[f32]) -> Cf32 {
    const LANES: usize = 8;
    let n = x.len().min(h.len());
    let (x, h) = (&x[..n], &h[..n]);
    let mut acc = [[0f32; 2]; LANES];
    for (x, h) in x.chunks_exact(LANES).zip(h.chunks_exact(LANES)) {
        for k in 0..LANES {
            acc[k][0] += x[k][0] * h[k];
            acc[k][1] += x[k][1] * h[k];
        }
    }
    let end = n - n % LANES;
    let rest = x[end..].iter().zip(&h[end..]).map(|(x, h)| [x[0] * h, x[1] * h]);
    acc.into_iter().chain(rest).fold([0.0; 2], |s, v| [s[0] + v[0], s[1] + v[1]])
}
