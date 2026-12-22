//! The data of the preview plots in the generator window.
use wvt_common::log_debug;
use wvt_common::num::fmt_si;
use wvt_dsp::engine::CancelFn;
use wvt_dsp::fft::Fft;
use wvt_dsp::filter::{make_window, WindowType};
use wvt_dsp::Cf32;

use crate::generator::{Event, SigGen};
use crate::params::{GenMode, WaveformParams};
use crate::playback::{self, Wave, CACHE_BUDGET, MAX_PLAY_SAMPLES};

/// The points of a curve in time, at most (about).
const MAX_POINTS: i64 = 2000;
const NFFT: usize = 4096;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PreviewReq {
    pub p: WaveformParams,
    /// Pulsed: several PRIs, not one pulse.
    pub train: bool,
}

/// A recording as it plays.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Loaded {
    /// The segment at the output rate, and the whole file.
    pub seconds: f64,
    pub file_seconds: f64,
    /// The recorded peak (dBFS).
    pub peak_db: f64,
    /// The peak of the output (dBFS): resampling can add a little to the set level.
    pub out_peak_db: f64,
    pub samples: i64,
}
impl Loaded {
    fn new(w: &Wave, rate: f64, level_db: Option<f64>) -> Loaded {
        let db = |v: f64| 20.0 * v.log10();
        let samples = w.samples.len() as i64;
        Loaded {
            seconds: samples as f64 / rate,
            file_seconds: w.file_samples as f64 / w.file_rate,
            peak_db: db(w.peak),
            out_peak_db: level_db.unwrap_or(db(w.peak)) + db(w.out_peak / w.peak),
            samples,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Preview {
    pub req: PreviewReq,
    /// The envelope over the time from the start (s). `i` and `q` only when each sample has
    /// its own point.
    pub t: Vec<f64>,
    pub mag: Vec<f64>,
    pub i: Vec<f64>,
    pub q: Vec<f64>,
    /// One period of a sweep: s, absolute Hz, dBFS.
    pub sweep_t: Vec<f64>,
    pub sweep_f: Vec<f64>,
    pub sweep_db: Vec<f64>,
    /// Absolute Hz, dBFS in a bin.
    pub f: Vec<f64>,
    pub db: Vec<f64>,
    /// The width of a bin (Hz).
    pub rbw: f64,
    /// The spectrum is the maximum (a sweep), not the mean.
    pub hold: bool,
    /// Why there is no preview, or "".
    pub error: String,
    /// Playback.
    pub play: Option<Loaded>,
    /// Chain: each item (or why it is not loaded), and the plays of one pass.
    pub items: Vec<Result<Loaded, String>>,
    pub plays: Vec<Event>,
    pub pass_seconds: f64,
}

/// `None` when cancelled.
pub fn compute(r: &PreviewReq, cancelled: CancelFn) -> Option<Preview> {
    let mut res = Preview { req: r.clone(), ..Default::default() };
    if r.p.mode == GenMode::Chain {
        chain(r.p.clone(), &mut res, cancelled)?;
        return Some(res);
    }
    let p = &r.p;
    let rate = p.rate;
    if p.mode == GenMode::Playback {
        match playback::load(p, cancelled) {
            Ok(w) => res.play = Some(Loaded::new(&w, rate, Some(p.amp_db))),
            Err(_) if cancelled() => return None,
            Err(e) => {
                log_debug!("siggen", "preview: {e}");
                res.error = e;
                return Some(res);
            }
        }
    }
    let play_len = res.play.as_ref().map_or(0, |l| l.samples);

    if p.sweeping() {
        // From the parameters: a long sweep costs nothing.
        let period = p.sweep_samples();
        let points = period.min(MAX_POINTS);
        for j in 0..=points {
            let k = ((j as f64 * period as f64 / points as f64) as i64).min(period - 1);
            res.sweep_t.push(k as f64 / rate);
            res.sweep_f.push(p.fc + p.sweep_offset_at(k));
            res.sweep_db.push(p.sweep_level_at(k));
        }
    }
    let round = |v: f64| v.round() as i64;
    let (start_delay, n) = match p.mode {
        // A CW sweep has only its curves.
        GenMode::Cw if p.sweeping() => (0.0, 0),
        // About 10 cycles.
        GenMode::Cw if p.offset != 0.0 => (p.start_delay, round(10.0 * rate / p.offset.abs()).clamp(64, 4096)),
        GenMode::Cw => (p.start_delay, 1024),
        // The whole recording, and the gap before it repeats.
        GenMode::Playback => {
            let gap = if p.play_loop { round(p.play_gap * rate) } else { play_len / 20 };
            (0.0, play_len.saturating_add(gap).min(MAX_PLAY_SAMPLES + (8 << 20)))
        }
        _ => {
            let bursts = 2.0 * (f64::from(p.burst_pulses) * p.mean_pri() + p.burst_gap);
            let (delay, span) = match (r.train, p.burst_pulses > 0) {
                (false, _) => (0.2 * p.pw, 1.4 * p.pw), // one pulse with some silence around it
                (true, true) => (0.0, bursts),
                (true, false) => (0.0, 8.0 * p.mean_pri()),
            };
            (delay, round(span * rate).clamp(16, 4 << 20))
        }
    };
    if n > 0 {
        let mut g = SigGen::new(&WaveformParams { start_delay, ..p.clone() }, None);
        let mut env = Envelope::new(n, rate);
        let mut buf = vec![[0f32; 2]; 65536];
        let mut left = n;
        while left > 0 {
            if cancelled() {
                return None;
            }
            let m = left.min(buf.len() as i64) as usize;
            g.generate(&mut buf[..m]);
            if env.per == 1 {
                res.i.extend(buf[..m].iter().map(|v| f64::from(v[0])));
                res.q.extend(buf[..m].iter().map(|v| f64::from(v[1])));
            }
            env.add(&buf[..m]);
            left -= m as i64;
        }
        (res.t, res.mag) = (env.t, env.mag);
    }

    // The spectrum: the mean of the blocks; of a sweep, the maximum of blocks over one period.
    let mut g = SigGen::new(&WaveformParams { start_delay: 0.0, ..p.clone() }, None);
    let size = NFFT as i64;
    res.hold = p.sweeping();
    let blocks = if res.hold {
        // Up to 1024: a sweep over the whole band then moves at most 4 bins from block to
        // block, inside the main lobe of the window, so the band shows filled.
        ((p.sweep_samples() + size - 1) / size).clamp(64, 1024)
    } else {
        let least = match p.mode {
            GenMode::Pulsed => round(16.0 * p.mean_pri() * rate),
            GenMode::Playback => play_len,
            _ => 0,
        };
        least.clamp(32 * size, 2 << 20) / size
    };
    let mut s = Spectrum::new(res.hold);
    let mut block = vec![[0f32; 2]; NFFT];
    for b in 0..blocks {
        if cancelled() {
            return None;
        }
        if res.hold {
            // Pulsed: a pulse in the middle of each block, at that point of the sweep.
            let k = (b as f64 * p.sweep_samples() as f64 / blocks as f64) as i64;
            g.seek_sweep(k, size / 2 - round(p.pw * rate) / 2);
        }
        g.generate(&mut block);
        s.add(&mut block);
    }
    s.finish(&mut res);
    Some(res)
}

/// The largest magnitude in each part of a signal, so that short pulses stay visible.
struct Envelope {
    rate: f64,
    /// Samples in a part.
    per: i64,
    done: i64,
    peak: f32,
    t: Vec<f64>,
    mag: Vec<f64>,
}
impl Envelope {
    fn new(n: i64, rate: f64) -> Envelope {
        let per = ((n + MAX_POINTS - 1) / MAX_POINTS).max(1);
        Envelope { rate, per, done: 0, peak: 0.0, t: Vec::new(), mag: Vec::new() }
    }
    fn add(&mut self, x: &[Cf32]) {
        for v in x {
            self.peak = self.peak.max(v[0].hypot(v[1]));
            self.done += 1;
            if self.done % self.per == 0 {
                self.t.push((self.done - self.per) as f64 / self.rate);
                self.mag.push(self.peak.into());
                self.peak = 0.0;
            }
        }
    }
}

struct Spectrum {
    hold: bool,
    blocks: i64,
    window: Vec<f32>,
    fft: std::sync::Arc<Fft>,
    acc: Vec<f64>,
}
impl Spectrum {
    fn new(hold: bool) -> Spectrum {
        let window = make_window(WindowType::BlackmanHarris, NFFT);
        Spectrum { hold, blocks: 0, window, fft: Fft::get(NFFT), acc: vec![0.0; NFFT] }
    }
    fn add(&mut self, x: &mut [Cf32]) {
        x.iter_mut().zip(&self.window).for_each(|(v, w)| *v = v.map(|v| v * w));
        self.fft.forward(x);
        self.blocks += 1;
        for (a, v) in self.acc.iter_mut().zip(x) {
            let p = f64::from(v[0] * v[0] + v[1] * v[1]);
            *a = if self.hold { a.max(p) } else { *a + p };
        }
    }
    /// A tone of full scale is 0 dBFS.
    fn finish(self, res: &mut Preview) {
        let (rate, fc) = (res.req.p.rate, res.req.p.fc);
        let sum: f64 = self.window.iter().map(|&w| f64::from(w)).sum();
        let blocks = if self.hold { 1 } else { self.blocks.max(1) };
        let scale = 1.0 / (blocks as f64 * sum * sum);
        let half = NFFT / 2;
        res.f = (0..NFFT).map(|j| fc + (j as f64 - half as f64) * rate / NFFT as f64).collect();
        let shifted = self.acc[half..].iter().chain(&self.acc[..half]);
        res.db = shifted.map(|p| 10.0 * (p * scale + 1e-20).log10()).collect();
        res.rbw = rate / NFFT as f64;
    }
}

/// Every item, then one pass in time and its mean spectrum. `None` when cancelled.
fn chain(mut p: WaveformParams, res: &mut Preview, cancelled: CancelFn) -> Option<()> {
    let rate = p.rate;
    let mut pass = 0.0; // samples
    let mut total = 0;
    for (i, c) in p.chain.iter().enumerate() {
        let w = playback::load(&p.for_item(c), cancelled);
        if cancelled() {
            return None;
        }
        let item = w.map(|w| Loaded::new(&w, rate, (!c.keep_level).then_some(c.amp_db)));
        match &item {
            Ok(l) => {
                total += l.samples;
                pass += f64::from(c.repeats.max(1)) * (l.samples as f64 + c.gap_after * rate);
            }
            Err(e) if res.error.is_empty() => res.error = format!("item {}: {e}", i + 1),
            Err(_) => {}
        }
        res.items.push(item);
    }
    if p.chain.is_empty() {
        res.error = "the chain is empty".into();
    }
    if total > CACHE_BUDGET as i64 && res.error.is_empty() {
        let (has, most) = (fmt_si(total as f64, "S", 6), fmt_si(CACHE_BUDGET as f64, "S", 6));
        res.error = format!("the chain holds {has}, more than the {most} that can be loaded at once");
    }
    if !res.error.is_empty() {
        return Some(());
    }
    res.pass_seconds = pass / rate;

    // Without the start delay and the loop limit.
    (p.start_delay, p.chain_loops) = (0.0, 0);
    let n = (pass.round() as i64).min(MAX_PLAY_SAMPLES + (8 << 20));
    let stride = (n / NFFT as i64 / 512).max(1); // up to 512 blocks (about) in the spectrum
    let mut g = SigGen::new(&p, None);
    let mut env = Envelope::new(n, rate);
    let mut s = Spectrum::new(false);
    let mut buf = vec![[0f32; 2]; 16 * NFFT];
    let mut done = 0;
    while done < n {
        if cancelled() {
            return None;
        }
        let m = (n - done).min(buf.len() as i64) as usize;
        g.generate(&mut buf[..m]);
        res.plays.extend_from_slice(g.events());
        env.add(&buf[..m]);
        for (b, block) in buf[..m].chunks_exact_mut(NFFT).enumerate() {
            if (done / NFFT as i64 + b as i64) % stride == 0 {
                s.add(block);
            }
        }
        done += m as i64;
    }
    (res.t, res.mag) = (env.t, env.mag);
    s.finish(res);
    Some(())
}
