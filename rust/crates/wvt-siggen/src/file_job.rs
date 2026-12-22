//! Writes a waveform to a file as fast as the disk allows, through the same recorder as
//! the live view.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use bstr::{BString, ByteSlice};
use wvt_common::num::fmt_si;
use wvt_common::sample_ring::SampleRing;
use wvt_common::{log_debug, log_info, os};
use wvt_dsp::engine::never;
use wvt_io::format::{encode, SampleFormat};
use wvt_io::recorder::{self, RecordConfig, RecordSource, Recorder};

use crate::generator::{Event, SigGen};
use crate::params::{GenMode, WaveformParams};
use crate::playback;

/// What the events of a waveform are called.
pub fn event_name(p: &WaveformParams) -> &'static str {
    match p.mode {
        GenMode::Cw => "sweep",
        GenMode::Pulsed => "pulse",
        GenMode::Playback => "play",
        GenMode::Chain => "pass",
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Length {
    Seconds(f64),
    /// This many PRIs, repeats of a playback, sweep periods, or passes of a chain.
    Events(i64),
}
#[derive(Debug, Clone)]
pub struct FileGenConfig {
    /// (`cf32` is not used: `fmt` is the output format.)
    pub rec: RecordConfig,
    pub fmt: SampleFormat,
    pub length: Length,
    /// An annotation for each event.
    pub annotate: bool,
}
impl Default for FileGenConfig {
    fn default() -> Self {
        let rec = RecordConfig::default();
        FileGenConfig { rec, fmt: SampleFormat::Cf32, length: Length::Seconds(1.0), annotate: false }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Status {
    pub active: bool,
    /// 0 to 1.
    pub progress: f64,
    /// Why it failed, or "".
    pub error: String,
    pub rec: recorder::Status,
}

/// Loads every recording that the waveform needs, so that the threads of the streams
/// find them in the cache.
pub fn preload(p: &WaveformParams) -> Result<(), String> {
    match p.mode {
        GenMode::Playback => playback::load(p, &never).map(drop),
        GenMode::Chain => p.chain.iter().enumerate().try_for_each(|(i, c)| {
            playback::load(&p.for_item(c), &never).map(drop).map_err(|e| format!("item {}: {e}", i + 1))
        }),
        GenMode::Cw | GenMode::Pulsed => Ok(()),
    }
}

struct Shared {
    rec: Mutex<Recorder>,
    ring: Arc<SampleRing>,
    active: AtomicBool,
    cancel: AtomicBool,
    /// The bits of an f64.
    progress: AtomicU64,
    error: Mutex<String>,
}
impl Shared {
    fn rec(&self) -> MutexGuard<'_, Recorder> {
        self.rec.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A file that is written on its own thread. Dropping it stops the thread; the file
/// keeps what was written.
pub struct FileGenJob {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}
impl FileGenJob {
    pub fn start(p: &WaveformParams, cfg: &FileGenConfig) -> Result<FileGenJob, String> {
        let length = Self::prepare(p, cfg)?;
        let ring = Arc::new(SampleRing::new((32 << 20) / cfg.fmt.bytes() as i64, cfg.fmt.bytes()));
        let mut rec = cfg.rec.clone();
        rec.cf32 = false;
        if rec.description.is_empty() {
            rec.description = format!("wvt signal generator: {}", p.describe()).into();
        }
        rec.extra_global = [b"\"wvt:siggen\": ".as_slice(), &p.to_json()].concat().into();
        let hw = "wvt signal generator".into();
        let src = RecordSource { fmt: cfg.fmt, rate: p.rate, fc: p.fc, hw, start_at: None };
        let mut recorder = Recorder::default();
        recorder.start(ring.clone(), src, rec)?;
        let long = match length {
            Length::Events(n) => format!("{n} {}s", event_name(p)),
            Length::Seconds(s) => fmt_si(s, "s", 5),
        };
        let rate = fmt_si(p.rate, "S/s", 6);
        log_info!("siggen", "generating {} at {rate}, {long} to a file, format {}", p.describe(), cfg.fmt.name());
        let shared = Arc::new(Shared {
            rec: Mutex::new(recorder),
            ring,
            active: AtomicBool::new(true),
            cancel: AtomicBool::new(false),
            progress: AtomicU64::new(0),
            error: Mutex::default(),
        });
        let run = Run { p: p.clone(), length, annotate: cfg.annotate, fmt: cfg.fmt, shared: shared.clone() };
        let thread = std::thread::spawn(move || run.run());
        Ok(FileGenJob { shared, thread: Some(thread) })
    }

    /// Checks the parameters and loads the recordings. Returns the length to write.
    fn prepare(p: &WaveformParams, cfg: &FileGenConfig) -> Result<Length, String> {
        let checked = p.check();
        let bad = match (checked.errors.first(), cfg.length) {
            (Some(e), _) => Some(e.as_str()),
            (_, Length::Events(_)) if p.mode == GenMode::Cw && !p.sweeping() => {
                Some("a pulse count needs pulsed mode, playback or a sweep")
            }
            (_, Length::Seconds(s)) if !(s > 0.0) => Some("length must be positive"),
            _ => None,
        };
        if let Some(e) = bad {
            log_debug!("siggen", "file generation rejected: {e}");
            return Err(e.into());
        }
        if let Err(e) = preload(p) {
            let what = if p.mode == GenMode::Chain { "chain" } else { "playback file" };
            log_debug!("siggen", "{what}: {e}");
            return Err(e);
        }
        if p.mode == GenMode::Playback && !p.play_loop && matches!(cfg.length, Length::Events(_)) {
            // Played once: the file ends with the recording.
            let samples = playback::load(p, &never)?.samples.len() as f64;
            return Ok(Length::Seconds(((p.start_delay * p.rate).round() + samples) / p.rate));
        }
        Ok(cfg.length)
    }

    /// Stops it early and waits for its end.
    pub fn cancel(&mut self) {
        self.shared.cancel.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
    pub fn status(&self) -> Status {
        let s = &self.shared;
        // First: the rest is final when it is not active.
        let active = s.active.load(std::sync::atomic::Ordering::Acquire);
        Status {
            active,
            progress: f64::from_bits(s.progress.load(Relaxed)),
            error: s.error.lock().unwrap_or_else(PoisonError::into_inner).clone(),
            rec: s.rec().status(),
        }
    }
}
impl Drop for FileGenJob {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct Run {
    p: WaveformParams,
    length: Length,
    annotate: bool,
    fmt: SampleFormat,
    shared: Arc<Shared>,
}
impl Run {
    fn label(&self, e: &Event, count: i64) -> BString {
        let Some((i, rep)) = e.item else {
            let what = if self.p.mode == GenMode::Playback { "playback" } else { event_name(&self.p) };
            return format!("{what} {count}").into();
        };
        let c = &self.p.chain[i];
        let mut s = format!("{}: ", i + 1).into_bytes();
        s.extend_from_slice(os::base_name(&c.path));
        if c.repeats > 1 {
            s.extend_from_slice(format!(" ({}/{})", rep + 1, c.repeats).as_bytes());
        }
        s.into()
    }

    fn run(self) {
        const CHUNK: usize = 1 << 16;
        let s = &*self.shared;
        let mut gen = SigGen::new(&self.p, None);
        let mut buf = vec![[0f32; 2]; CHUNK];
        let mut raw = Vec::new();
        let (total, events) = match self.length {
            Length::Events(n) => (None, n),
            Length::Seconds(t) => (Some(((t * self.p.rate).round() as i64).max(1)), 0),
        };
        let (mut done, mut count) = (0i64, 0i64);
        let mut finished = false;
        while !finished && !s.cancel.load(Relaxed) {
            if !s.rec().active() {
                break; // the recorder failed: the disk is full, ...
            }
            if s.ring.gate_room() < CHUNK as i64 {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
            let mut n = total.map_or(CHUNK as i64, |t| (t - done).min(CHUNK as i64));
            gen.generate(&mut buf[..n as usize]);
            for e in gen.events() {
                // A chain counts its passes, and marks every item.
                let counts = e.item.is_none_or(|i| i == (0, 0));
                if counts && total.is_none() && count == events {
                    // The one after the last: it marks the end of the last PRI.
                    n = e.start - done;
                    finished = true;
                    break;
                }
                count += i64::from(counts);
                if self.annotate {
                    s.rec().annotate(e.start, e.len, self.label(e, count).as_bstr());
                }
            }
            if let Some(end) = gen.end_sample().filter(|&end| end <= done + n) {
                n = (end - done).max(0);
                finished = true;
            }
            raw.clear();
            encode(self.fmt, &buf[..n as usize], &mut raw);
            s.ring.push(&raw);
            done += n;
            finished |= total.is_some_and(|t| done >= t);
            let progress = total.map_or(count as f64 / events as f64, |t| done as f64 / t as f64);
            s.progress.store(progress.to_bits(), Relaxed);
        }
        s.rec().stop(); // writes what is in the ring, then the final metadata
        let rec = s.rec().status();
        let error = if rec.failed {
            rec.stop_reason
        } else if s.cancel.load(Relaxed) && !finished {
            "cancelled".into()
        } else {
            String::new()
        };
        let result = if error.is_empty() { "done" } else { &error };
        log_info!("siggen", "file generation {result}: {done} samples, {count} pulses");
        *s.error.lock().unwrap_or_else(PoisonError::into_inner) = error;
        s.active.store(false, std::sync::atomic::Ordering::Release);
    }
}
