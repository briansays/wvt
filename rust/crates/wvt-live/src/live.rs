//! The live engine: the open device, the ring that it fills, the recorder, the publisher,
//! and a thread that turns the newest samples into spectrum rows.
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bstr::BString;
use wvt_common::num::fmt_si;
use wvt_common::sample_ring::SampleRing;
use wvt_common::{log_debug, log_info, log_warn};
use wvt_dsp::density::{DensityGrid, DensityImage};
use wvt_dsp::fft::Fft;
use wvt_dsp::filter::{make_window, WindowType};
use wvt_io::format::{decode, FormatParams, SampleFormat};
use wvt_io::recorder::{self, RecordConfig, RecordSource, Recorder};
use wvt_net::wire::Info;

use crate::device::{self, Caps, Device, GainRange, Sink, StreamConfig};
use crate::publish::{self, PublishConfig, PublishSource, Publisher};

/// If nobody takes the rows, only the newest stay.
const MAX_PENDING_ROWS: usize = 4096;
/// Averaging covers at most this many samples per second (a limit for the CPU time).
const MAX_ANALYZE_RATE: f64 = 20e6;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiveParams {
    /// A power of two.
    pub nfft: usize,
    pub window: WindowType,
    /// FFTs averaged per row, up to 64; `None` = all new samples.
    pub avg: Option<usize>,
    /// More bins than this are max-pooled.
    pub max_cols: usize,
    pub rows_per_sec: f64,
    /// Collect the persistence spectrum from each FFT.
    pub density: bool,
    /// Old FFTs fade with this time constant (s); 0 = they stay.
    pub density_decay: f64,
    /// The height of a cell (dB).
    pub density_step: f64,
}
impl Default for LiveParams {
    fn default() -> Self {
        LiveParams {
            nfft: 2048,
            window: WindowType::BlackmanHarris,
            avg: None,
            max_cols: 2048,
            rows_per_sec: 30.0,
            density: false,
            density_decay: 2.0,
            density_step: 0.5,
        }
    }
}

/// The part of the stream that a row stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub s0: i64,
    pub s1: i64,
    /// The FFTs averaged in it.
    pub ffts: i64,
}

/// Rows since the last call. `gen` changes when the meaning of the rows changes (the
/// columns, the frequency, the rate).
#[derive(Debug, Clone, Default)]
pub struct LiveRows {
    pub gen: u64,
    pub cols: usize,
    /// The frequency range of the columns, absolute.
    pub f0: f64,
    pub f1: f64,
    /// `cols` values of linear power for each row, the oldest first.
    pub lin: Vec<f32>,
    pub spans: Vec<Span>,
}

#[derive(Debug, Clone, Default)]
pub struct Stats {
    pub description: BString,
    pub notes: Option<String>,
    pub error: Option<String>,
    pub fc: f64,
    pub rate: f64,
    pub fmt: SampleFormat,
    pub gain: f64,
    /// The fraction of the samples that went into FFTs.
    pub analyzed: f64,
    /// The last row was computed on the GPU.
    pub gpu: bool,
    /// Measured seconds between rows.
    pub row_period: f64,
    pub received: i64,
    /// The known number of lost samples.
    pub dropped: i64,
    pub gap_events: i64,
}

struct Rows {
    params: LiveParams,
    gen: u64,
    pending: LiveRows,
    /// Until somebody takes it.
    density: Option<DensityImage>,
    analyzed: f64,
    row_period: f64,
    gpu: bool,
}

/// What a device thread needs to mark a retune.
#[derive(Default)]
struct Marks {
    record: Option<recorder::RetuneMark>,
    publish: Option<publish::RetuneMark>,
}

type Wake = Arc<dyn Fn() + Send + Sync>;

struct Shared {
    /// After each row.
    wake: Option<Wake>,
    dev: Arc<dyn Device>,
    ring: Arc<SampleRing>,
    quit: AtomicBool,
    /// Rows use only samples from here on (after a retune).
    fresh_from: Arc<AtomicI64>,
    rows: Mutex<Rows>,
    density_reset: AtomicBool,
}

/// An open stream.
struct Running {
    shared: Arc<Shared>,
    marks: Arc<Mutex<Marks>>,
    thread: JoinHandle<()>,
}

#[derive(Default)]
pub struct LiveEngine {
    params: LiveParams,
    wake: Option<Wake>,
    cfg: StreamConfig,
    running: Option<Running>,
    recorder: Recorder,
    publisher: Publisher,
    gen: u64,
    gain_changes: u64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Fills the ring from the device thread.
struct RingSink {
    ring: Arc<SampleRing>,
    fresh_from: Arc<AtomicI64>,
    marks: Arc<Mutex<Marks>>,
}
impl Sink for RingSink {
    fn data(&mut self, samples: &[u8]) {
        self.ring.push(samples);
    }
    fn gap(&mut self, lost: Option<i64>, why: &str) {
        self.ring.note_gap(lost, why);
    }
    fn retune(&mut self, fc: f64) {
        mark_retune(&self.ring, &self.fresh_from, &self.marks, fc);
    }
}
fn mark_retune(ring: &SampleRing, fresh_from: &AtomicI64, marks: &Mutex<Marks>, fc: f64) {
    let at = ring.written();
    fresh_from.store(at, Release);
    let m = lock(marks);
    if let Some(r) = &m.record {
        r.note(fc);
    }
    if let Some(p) = &m.publish {
        p.note(at, fc);
    }
}

impl LiveEngine {
    /// `wake` runs after each new row, on the thread that makes them.
    pub fn new(params: LiveParams, wake: impl Fn() + Send + Sync + 'static) -> LiveEngine {
        let mut e = LiveEngine::default();
        e.params = params;
        e.wake = Some(Arc::new(wake));
        e
    }

    /// Opens the device and starts the stream. An engine that publishes does so again, with
    /// a new stream ID.
    pub fn start(&mut self, cfg: &StreamConfig) -> Result<(), String> {
        let republish = self.publisher.config().filter(|_| self.publisher.active()).cloned();
        self.stop();
        let dev = device::open(cfg)?;
        self.cfg = cfg.clone();
        // About 2 s of samples, between 16 MB and 1 GB.
        let bps = dev.format().bytes() as i64;
        let bytes = ((2.0 * dev.sample_rate()) as i64).saturating_mul(bps).clamp(16 << 20, 1 << 30);
        let ring = Arc::new(SampleRing::new(bytes / bps, bps as usize));
        let (fresh_from, marks) = (Arc::new(AtomicI64::new(0)), Arc::<Mutex<Marks>>::default());
        dev.start(Box::new(RingSink { ring: ring.clone(), fresh_from: fresh_from.clone(), marks: marks.clone() }))?;
        log_debug!("live", "stream started");
        log_debug!(
            "live",
            "sample ring {} ({})",
            fmt_si(bytes as f64, "B", 4),
            fmt_si((bytes / bps) as f64 / dev.sample_rate(), "s", 3)
        );
        self.gen += 1;
        let rows = Rows {
            params: self.params,
            gen: self.gen,
            pending: LiveRows::default(),
            density: None,
            analyzed: 1.0,
            gpu: false,
            row_period: 0.0,
        };
        let shared = Arc::new(Shared {
            wake: self.wake.clone(),
            dev,
            ring,
            quit: AtomicBool::new(false),
            fresh_from,
            rows: Mutex::new(rows),
            density_reset: AtomicBool::new(false),
        });
        let worker = shared.clone();
        let thread = std::thread::spawn(move || worker.spectrum_loop());
        self.running = Some(Running { shared, marks, thread });
        if let Some(p) = republish {
            if let Err(e) = self.start_publishing(p) {
                log_warn!("live", "cannot publish again after the restart: {e}");
            }
        }
        Ok(())
    }

    pub fn stop(&mut self) {
        self.recorder.stop();
        self.publisher.stop();
        let Some(r) = self.running.take() else { return };
        self.gen = lock(&r.shared.rows).gen;
        r.shared.quit.store(true, Release);
        r.thread.thread().unpark();
        let _ = r.thread.join();
        let (dev, ring) = (&r.shared.dev, &r.shared.ring);
        dev.stop();
        log_info!(
            "live",
            "stream stopped: {} received, {} samples lost in {} gaps{}",
            fmt_si(ring.written() as f64, "S", 4),
            ring.dropped_device(),
            ring.device_gap_events(),
            dev.fatal_error().map_or(String::new(), |e| format!(", error: {e}"))
        );
    }

    pub fn running(&self) -> bool {
        self.running.is_some()
    }
    pub fn config(&self) -> &StreamConfig {
        &self.cfg
    }
    /// For other readers of the stream (audio).
    pub fn ring(&self) -> Option<Arc<SampleRing>> {
        self.running.as_ref().map(|r| r.shared.ring.clone())
    }
    /// The stream position from which the samples have the current frequency.
    pub fn fresh_from(&self) -> i64 {
        self.running.as_ref().map_or(0, |r| r.shared.fresh_from.load(Acquire))
    }
    /// Of the open device.
    pub fn caps(&self) -> Option<Caps> {
        self.running.as_ref().map(|r| r.shared.dev.caps())
    }
    pub fn gain_range(&self) -> Option<GainRange> {
        self.running.as_ref().map(|r| r.shared.dev.gain_range())
    }
    /// The number of gains that `set_gain` set.
    pub fn gain_changes(&self) -> u64 {
        self.gain_changes
    }

    fn open(&self) -> Result<&Running, String> {
        self.running.as_ref().ok_or_else(|| "no device is streaming".into())
    }
    pub fn set_center_freq(&mut self, hz: f64) -> Result<(), String> {
        let r = self.open()?;
        let s = &r.shared;
        s.dev
            .set_center_freq(hz)
            .inspect_err(|e| log_debug!("live", "retune to {} failed: {e}", fmt_si(hz, "Hz", 9)))?;
        let fc = s.dev.center_freq();
        log_info!("live", "tuned to {}", fmt_si(fc, "Hz", 9));
        if !s.dev.marks_retunes() {
            mark_retune(&s.ring, &s.fresh_from, &r.marks, fc);
        }
        lock(&s.rows).gen += 1;
        self.cfg.fc = hz;
        Ok(())
    }
    pub fn set_gain(&mut self, agc: bool, db: f64) -> Result<(), String> {
        let dev = &self.open()?.shared.dev;
        dev.set_gain(agc, db).inspect_err(|e| log_debug!("live", "gain change failed: {e}"))?;
        log_info!("live", "gain {}", if agc { "auto".into() } else { fmt_si(db, "dB", 4) });
        (self.cfg.agc, self.cfg.gain) = (agc, db);
        self.gain_changes += 1;
        self.publisher.set_gain(agc, db);
        Ok(())
    }

    /// Also while it streams.
    pub fn set_params(&mut self, p: LiveParams) {
        if p == self.params {
            return;
        }
        let columns = (p.nfft, p.max_cols) != (self.params.nfft, self.params.max_cols);
        self.params = p;
        let avg = p.avg.map_or("auto".into(), |a| a.to_string());
        log_debug!(
            "live",
            "spectrum: FFT {}, avg {avg}, {:.0} rows/s, window {}, {} columns",
            p.nfft,
            p.rows_per_sec,
            p.window.name(),
            p.max_cols
        );
        if let Some(r) = &self.running {
            let mut rows = lock(&r.shared.rows);
            rows.params = p;
            rows.gen += u64::from(columns);
        }
    }

    /// The persistence spectrum, when it changed since the last call. It counts each FFT of
    /// the new samples, whatever the rows average.
    pub fn take_density(&self) -> Option<DensityImage> {
        let mut rows = lock(&self.running.as_ref()?.shared.rows);
        let gen = rows.gen;
        rows.density.take().filter(|d| d.gen == gen)
    }
    pub fn reset_density(&self) {
        if let Some(r) = &self.running {
            r.shared.density_reset.store(true, Release);
        }
    }
    pub fn take_rows(&self) -> LiveRows {
        let Some(r) = &self.running else { return LiveRows::default() };
        let mut rows = lock(&r.shared.rows);
        let empty = LiveRows { gen: rows.gen, ..Default::default() };
        let out = std::mem::replace(&mut rows.pending, empty.clone());
        // Rows from before the latest change are stale.
        if out.gen == rows.gen {
            out
        } else {
            empty
        }
    }
    /// `None`: no device is open.
    pub fn stats(&self) -> Option<Stats> {
        let s = &*self.running.as_ref()?.shared;
        let (dev, ring) = (&s.dev, &s.ring);
        let rows = lock(&s.rows);
        Some(Stats {
            description: dev.description(),
            notes: dev.notes(),
            error: dev.fatal_error(),
            fc: dev.center_freq(),
            rate: dev.sample_rate(),
            fmt: dev.format(),
            gain: dev.gain(),
            analyzed: rows.analyzed,
            gpu: rows.gpu,
            row_period: rows.row_period,
            received: ring.written(),
            dropped: ring.dropped_device(),
            gap_events: ring.device_gap_events(),
        })
    }

    /// `start_at`: the stream position to start from, when the ring still has it (a
    /// recording that starts before its trigger); `None` = now.
    pub fn start_recording(&mut self, cfg: RecordConfig, start_at: Option<i64>) -> Result<(), String> {
        let r = self.running.as_ref().ok_or("no device is streaming")?;
        let s = &r.shared;
        let src = RecordSource {
            fmt: s.dev.format(),
            rate: s.dev.sample_rate(),
            fc: s.dev.center_freq(),
            hw: s.dev.description(),
            // Nothing from before a retune
            start_at: start_at.map(|p| p.max(s.fresh_from.load(Acquire))),
        };
        self.recorder.start(s.ring.clone(), src, cfg)?;
        lock(&r.marks).record = self.recorder.retune_mark();
        Ok(())
    }
    pub fn stop_recording(&mut self) {
        self.recorder.stop();
    }
    pub fn recorder(&self) -> &Recorder {
        &self.recorder
    }

    pub fn start_publishing(&mut self, cfg: PublishConfig) -> Result<(), String> {
        let r = self.running.as_ref().ok_or("no device is streaming")?;
        let dev = &r.shared.dev;
        let src = PublishSource {
            fmt: dev.format(),
            rate: dev.sample_rate(),
            fc: dev.center_freq(),
            gain: self.cfg.gain,
            agc: self.cfg.agc,
            info: Info { driver: self.cfg.driver.as_str().into(), description: dev.description() },
        };
        self.publisher.start(r.shared.ring.clone(), src, cfg)?;
        lock(&r.marks).publish = self.publisher.retune_mark();
        Ok(())
    }
    pub fn stop_publishing(&mut self) {
        self.publisher.stop();
    }
    pub fn publisher(&self) -> &Publisher {
        &self.publisher
    }
}
impl Drop for LiveEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Shared {
    fn spectrum_loop(&self) {
        let (dev, ring) = (&self.dev, &self.ring);
        let bps = ring.bytes_per_sample();
        let fp = FormatParams { fmt: dev.format(), ..Default::default() };
        let mut window: Option<Window> = None;
        let mut density: Option<Density> = None;

        let (mut raw, mut seg, mut one, mut pw) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut gpu = wvt_gpu::LiveSpectrum::default();
        let mut side = None; // of the last row, to log a change
        let mut last_end = ring.written();
        let (mut last_row, mut next) = (Instant::now(), Instant::now());
        let mut problems =
            Problems { gaps: ring.device_gap_events(), lost: ring.dropped_device(), ..Default::default() };
        while !self.quit.load(Acquire) {
            let wait = next.saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                std::thread::park_timeout(wait);
                continue;
            }
            problems.log(ring, &**dev);
            let (p, gen) = {
                let rows = lock(&self.rows);
                (rows.params, rows.gen)
            };
            next = (next + Duration::from_secs_f64(1.0 / p.rows_per_sec.clamp(1.0, 200.0))).max(Instant::now());
            let n = if p.nfft.is_power_of_two() { p.nfft } else { 2048 };
            let (len, cols) = (n as i64, n.min(p.max_cols.max(16)));

            let w = ring.written();
            let new = w - last_end;
            if new < len {
                continue;
            }
            // Automatic averaging covers every new sample, up to the rate of the CPU or the GPU.
            let max_frames = |rate: f64| ((rate / p.rows_per_sec / n as f64) as i64).max(1);
            let fresh = self.fresh_from.load(Acquire);
            let since_retune = (w - fresh) / len;
            let frames_for = |rate| {
                let frames = p.avg.map_or((new / len).clamp(1, max_frames(rate)), |a| a.clamp(1, 64) as i64);
                frames.min(since_retune) // nothing from before a retune
            };
            let limits = wvt_gpu::limits();
            let mut try_gpu = wvt_gpu::live_usable();
            let mut why = match (try_gpu, wvt_gpu::enabled()) {
                (true, _) => "the GPU call failed",
                (_, true) => "waiting after a GPU error",
                _ => "the GPU is off or not available",
            };
            let mut frames = frames_for(if try_gpu { limits.live_max_rate } else { MAX_ANALYZE_RATE });
            if try_gpu && ((frames * len) as f64) < limits.live_min_input {
                (try_gpu, why) = (false, "row below the GPU minimum"); // the CPU is faster
                frames = frames_for(MAX_ANALYZE_RATE);
            }
            if frames < 1 {
                continue;
            }
            // The density counts all the new FFTs, also when the row averages only a few.
            let counted =
                if p.density { (new / len).min(since_retune).clamp(0, max_frames(MAX_ANALYZE_RATE)) } else { 0 };
            let total = frames.max(counted);
            raw.resize((len * total) as usize * bps, 0);
            if !ring.read(w - len * total, &mut raw) {
                continue;
            }

            if window.as_ref().is_none_or(|w| (w.kind, w.shape.len()) != (p.window, n)) {
                window = Some(Window::new(p.window, n));
            }
            let Some(win) = &window else { continue };
            if self.density_reset.swap(false, AcqRel) {
                density = None;
            }
            let made_for = (gen, fresh, p.window, cols, p.density_step);
            if counted > 0 && density.as_ref().is_none_or(|d| d.made_for != made_for) {
                density = Some(Density { made_for, grid: DensityGrid::new(cols, p.density_step) });
            }
            if let Some(d) = density.as_mut().filter(|_| counted > 0 && p.density_decay > 0.0) {
                d.grid.decay((-(new as f64) / dev.sample_rate().max(1.0) / p.density_decay).exp());
            }
            seg.resize(n, [0f32; 2]);
            pw.clear();
            pw.resize(n, 0f32);
            let block = n * bps;
            let averaged = &raw[(total - frames) as usize * block..];
            let on_gpu = try_gpu && gpu.run(averaged, &fp, &win.shape, &mut pw) == wvt_gpu::Status::Done;
            if !on_gpu {
                pw.fill(0.0);
            }
            if side != Some(on_gpu) {
                side = Some(on_gpu);
                if on_gpu {
                    log_debug!("live", "spectrum rows on the GPU (FFT {n}, {frames} FFTs per row)");
                } else {
                    log_debug!("live", "spectrum rows on the CPU: {why} (FFT {n}, {frames} FFTs per row)");
                }
            }
            // The GPU gives the sum of the FFTs: those of the density run here all the same.
            // After a failure this one row may be larger than the limit of the CPU.
            let skip = if on_gpu { total - counted } else { 0 };
            for (k, block) in (0..total).zip(raw.chunks_exact(block)).skip(skip as usize) {
                decode(&fp, block, &mut seg);
                for (s, w) in seg.iter_mut().zip(&win.shape) {
                    *s = [s[0] * w, s[1] * w];
                }
                win.fft.forward(&mut seg);
                // The negative frequencies are the second half.
                one.clear();
                one.extend(seg[n / 2..].iter().chain(&seg[..n / 2]).map(|s| s[0] * s[0] + s[1] * s[1]));
                if !on_gpu && k >= total - frames {
                    pw.iter_mut().zip(&one).for_each(|(p, v)| *p += v);
                }
                if let Some(d) = density.as_mut().filter(|_| k >= total - counted) {
                    d.grid.add(&one, win.norm);
                }
            }
            let need = len * frames;
            let norm = win.norm / frames as f32;

            let (rate, fc) = (dev.sample_rate(), dev.center_freq());
            let bin = rate / n as f64;
            let half = (n / 2) as f64;
            let (f0, f1) = (fc + (-half - 0.5) * bin, fc + (half - 0.5) * bin);
            let image = density.as_ref().filter(|_| counted > 0).map(|d| DensityImage { gen, ..d.grid.image(f0, f1) });
            let now = Instant::now();
            let mut rows = lock(&self.rows);
            let part = need.min(new) as f64 / new as f64;
            rows.gpu = on_gpu;
            rows.analyzed = rows.analyzed * 0.9 + part * 0.1;
            let dt = (now - last_row).as_secs_f64();
            rows.row_period = if rows.row_period > 0.0 { rows.row_period * 0.9 + dt * 0.1 } else { dt };
            // A row for the settings before a retune is of no use after it.
            if gen == rows.gen {
                let o = &mut rows.pending;
                if o.gen != gen || o.cols != cols {
                    *o = LiveRows { gen, cols, ..Default::default() };
                }
                (o.f0, o.f1) = (f0, f1);
                if o.spans.len() >= MAX_PENDING_ROWS {
                    o.lin.drain(..cols);
                    o.spans.remove(0);
                }
                o.lin.extend(pw.chunks_exact(n / cols).map(|c| c.iter().fold(0f32, |m, v| m.max(*v)) * norm));
                let s0 = last_end.max((w - need).min(fresh));
                o.spans.push(Span { s0, s1: w, ffts: frames });
                if image.is_some() {
                    rows.density = image;
                }
            }
            drop(rows);
            last_end = w;
            last_row = now;
            if let Some(wake) = &self.wake {
                wake();
            }
        }
    }
}

/// What the FFTs of one size need.
struct Window {
    kind: WindowType,
    shape: Vec<f32>,
    fft: Arc<Fft>,
    /// A sine at full scale is 1 (of one FFT).
    norm: f32,
}
impl Window {
    fn new(kind: WindowType, n: usize) -> Window {
        let shape = make_window(kind, n);
        let sum: f64 = shape.iter().map(|v| f64::from(*v)).sum();
        Window { kind, shape, fft: Fft::get(n), norm: (1.0 / (sum * sum)) as f32 }
    }
}
/// The persistence spectrum starts again when one of these changes: the generation, the
/// last retune, the window, the columns and the step.
struct Density {
    made_for: (u64, i64, WindowType, usize, f64),
    grid: DensityGrid,
}

/// Logs new device gaps, at most every 5 s (the device thread must not log), and why the
/// device stopped.
#[derive(Default)]
struct Problems {
    gaps: i64,
    lost: i64,
    last: Option<Instant>,
    fatal: bool,
}
impl Problems {
    fn log(&mut self, ring: &SampleRing, dev: &dyn Device) {
        let gaps = ring.device_gap_events();
        if gaps != self.gaps && self.last.is_none_or(|t| t.elapsed() >= Duration::from_secs(5)) {
            let lost = ring.dropped_device();
            let (g, l) = (gaps - self.gaps, lost - self.lost);
            log_warn!("live", "device dropped samples: {g} gaps, {l} samples since the last report");
            *self = Problems { gaps, lost, last: Some(Instant::now()), ..*self };
        }
        if !self.fatal {
            if let Some(e) = dev.fatal_error() {
                log_info!("live", "device stopped streaming: {e}");
                self.fatal = true;
            }
        }
    }
}
