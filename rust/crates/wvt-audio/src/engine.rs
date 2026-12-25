//! Plays a channel of a file or of a live stream, and can write it to a WAV file. A
//! thread reads the samples and demodulates them into a ring that the sound card empties.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bstr::{BStr, BString};
use wvt_common::num::fmt_si;
use wvt_common::sample_ring::SampleRing;
use wvt_common::{log_debug, log_info};
use wvt_dsp::engine::Source;
use wvt_dsp::Cf32;
use wvt_io::format::{decode, FormatParams, SampleFormat};
use wvt_io::iq_file::IqFile;
use wvt_io::wav::WavWriter;

use crate::demod::{AudioDemod, AudioParams};
use crate::output::{AudioOut, Controls};
use crate::ring::AudioRing;
use crate::RATE;

/// Whether a session needs the sound card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output<'a> {
    /// The named device ("" = that of the system), or no session.
    Require(&'a str),
    /// Also without it, to record to a WAV file.
    Optional(&'a str),
    None,
}

#[derive(Debug, Clone, Default)]
pub struct Stats {
    pub live: bool,
    pub paused: bool,
    /// A file played to its end.
    pub finished: bool,
    /// The name of the device that plays.
    pub device: Option<String>,
    pub error: String,
    /// File: the input sample that is heard now.
    pub pos: Option<f64>,
    /// The power of the channel (dBFS).
    pub channel_db: f32,
    pub squelch_open: bool,
    /// The peak of the output since the last call (dBFS).
    pub peak_db: f32,
    pub underruns: i64,
    pub resyncs: i64,
    /// From the demodulator to the speaker (s).
    pub latency: f64,
    /// Live: the correction for the drift of the clocks.
    pub ppm: f64,
    /// The time of the demodulation for each second of audio.
    pub load: f64,
    pub if_rate: f64,
    pub wav: Option<Wav>,
    pub wav_error: String,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Wav {
    pub path: BString,
    pub seconds: f64,
}

#[derive(Default)]
struct State {
    params: AudioParams,
    paused: bool,
    looped: bool,
    finished: bool,
    /// The part of the file to play.
    range: (i64, i64),
    seek: Option<i64>,
    /// Positions in the audio ring and the input sample there, for the playhead.
    map: VecDeque<(i64, f64)>,
    error: String,
    channel_db: f32,
    squelch_open: bool,
    resyncs: i64,
    ppm: f64,
    if_rate: f64,
    busy: f64,
    produced: f64,
    load: f64,
}

#[derive(Default)]
struct WavState {
    file: Option<WavWriter>,
    error: String,
}

/// What the thread and the callers share during a session.
struct Shared {
    fs: f64,
    ring: Arc<AudioRing>,
    controls: Arc<Controls>,
    /// A sound card empties the ring.
    playing: bool,
    /// The samples that the ring should hold.
    target: usize,
    quit: AtomicBool,
    /// Live: the samples before this are from another tuning.
    fresh: AtomicI64,
    state: Mutex<State>,
    changed: Condvar,
    wav: Mutex<WavState>,
}
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a session reads.
enum Input {
    File(Arc<IqFile>, FormatParams),
    Live(Arc<SampleRing>, SampleFormat),
}

struct Session {
    live: Option<Arc<SampleRing>>,
    out: Option<AudioOut>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}
impl Session {
    fn latency(&self) -> f64 {
        self.out.as_ref().map_or(0.0, AudioOut::latency)
    }
}

type Wake = Arc<dyn Fn() + Send + Sync>;

/// Dropping it stops the session.
pub struct AudioEngine {
    /// Called when a file has played to its end.
    wake: Wake,
    controls: Arc<Controls>,
    session: Option<Session>,
}
impl Default for AudioEngine {
    fn default() -> Self {
        AudioEngine::new(|| {})
    }
}
impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

impl AudioEngine {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> AudioEngine {
        AudioEngine { wake: Arc::new(wake), controls: Arc::default(), session: None }
    }

    /// Plays the samples from `from` to `range.1` of a file, then `range` again and again
    /// if `looped`.
    pub fn start_file(
        &mut self,
        src: &Source,
        range: (i64, i64),
        from: i64,
        looped: bool,
        p: &AudioParams,
        output: Output,
    ) -> Result<(), String> {
        self.stop();
        let file = src.file.clone().filter(|_| src.fs > 0.0).ok_or_else(|| {
            log_debug!("audio", "no file loaded");
            "no file loaded"
        })?;
        if range.1 <= range.0 {
            return Err("the play range is empty".into());
        }
        let state = State { range, looped, seek: Some(from.clamp(range.0, range.1)), ..Default::default() };
        self.start(Input::File(file, src.fp), src.fs, state, p, output)
    }

    /// Plays a live stream.
    pub fn start_live(
        &mut self,
        ring: Arc<SampleRing>,
        fmt: SampleFormat,
        fs: f64,
        p: &AudioParams,
        output: Output,
    ) -> Result<(), String> {
        self.stop();
        if !(fs > 0.0) {
            return Err("no device is streaming".into());
        }
        self.start(Input::Live(ring, fmt), fs, State::default(), p, output)
    }

    fn start(&mut self, input: Input, fs: f64, state: State, p: &AudioParams, output: Output) -> Result<(), String> {
        let live = match &input {
            Input::Live(ring, _) => Some(ring.clone()),
            Input::File(..) => None,
        };
        let device = match output {
            Output::Require(d) | Output::Optional(d) => Some(d),
            Output::None => None,
        };
        log_info!(
            "audio",
            "{} audio: {}, {} wide at {:+.0} Hz offset, input {}, output {}",
            if live.is_some() { "live" } else { "file" },
            p.mode.name(),
            fmt_si(p.bw, "Hz", 4),
            p.offset,
            fmt_si(fs, "S/s", 6),
            device.map_or("none", |d| if d.is_empty() { "default device" } else { d })
        );
        let on = |v| if v { "on" } else { "off" };
        log_debug!(
            "audio",
            "agc {}, gain {:.1} dB, de-emphasis {}, squelch {} ({:.1} dBFS), BFO {:.0} Hz",
            on(p.agc),
            p.gain_db,
            p.deemphasis.name(),
            on(p.squelch),
            p.squelch_db,
            p.bfo
        );
        let target = (if live.is_some() { 0.15 } else { 0.1 } * f64::from(RATE)) as usize;
        self.controls.restart(target);
        let ring = Arc::new(AudioRing::new(RATE as usize)); // about 1.4 s
        let mut error = String::new();
        let out = match device.map(|d| AudioOut::open(d, ring.clone(), self.controls.clone())) {
            None => None,
            Some(Ok(out)) => {
                let ms = out.latency() * 1e3;
                log_debug!("audio", "playing on '{}', latency {ms:.0} ms", out.name());
                Some(out)
            }
            Some(Err(e)) => {
                log_debug!("audio", "output: {e}");
                if matches!(output, Output::Require(_)) {
                    return Err(e);
                }
                error = e;
                None
            }
        };
        let state = State { params: *p, error, channel_db: -200.0, squelch_open: true, ..state };
        let shared = Arc::new(Shared {
            fs,
            ring,
            controls: self.controls.clone(),
            playing: out.is_some(),
            target,
            quit: AtomicBool::new(false),
            fresh: AtomicI64::new(0),
            state: Mutex::new(state),
            changed: Condvar::new(),
            wav: Mutex::default(),
        });
        let (s, wake) = (shared.clone(), self.wake.clone());
        let thread = std::thread::spawn(move || match input {
            Input::File(file, fp) => s.run_file(&file, &fp, &*wake),
            Input::Live(ring, fmt) => s.run_live(&ring, fmt),
        });
        self.session = Some(Session { live, out, shared, thread: Some(thread) });
        Ok(())
    }

    pub fn stop(&mut self) {
        let Some(mut s) = self.session.take() else { return };
        s.shared.quit.store(true, Relaxed);
        s.shared.changed.notify_all();
        if let Some(t) = s.thread.take() {
            let _ = t.join();
        }
        let resyncs = lock(&s.shared.state).resyncs;
        log_info!("audio", "audio stopped: {} underruns, {resyncs} resyncs", self.controls.underruns());
        s.shared.stop_wav();
    }
    pub fn running(&self) -> bool {
        self.session.is_some()
    }
    /// The stream that plays, for a live session.
    pub fn live_ring(&self) -> Option<&Arc<SampleRing>> {
        self.session.as_ref()?.live.as_ref()
    }

    /// Changes the state of the session, if there is one.
    fn change(&self, f: impl FnOnce(&mut State)) {
        if let Some(s) = &self.session {
            f(&mut lock(&s.shared.state));
            s.shared.changed.notify_all();
        }
    }
    pub fn set_params(&self, p: &AudioParams) {
        self.change(|s| {
            if s.params.mode != p.mode {
                log_debug!("audio", "mode {}", p.mode.name());
            }
            s.params = *p;
        });
    }
    pub fn set_volume(&self, db: f64, mute: bool) {
        self.controls.set_volume(10f64.powf(db / 20.0) as f32, mute);
    }
    pub fn set_paused(&self, on: bool) {
        self.change(|s| s.paused = on);
        self.controls.set_paused(on);
    }
    pub fn set_loop(&self, on: bool) {
        self.change(|s| {
            s.looped = on;
            s.finished &= !on;
        });
    }
    /// File: goes on from an input sample.
    pub fn seek(&self, sample: i64) {
        self.change(|s| s.seek = Some(sample.max(0)));
    }
    /// Live: the samples before this position of the ring are from another tuning.
    pub fn note_fresh(&self, pos: i64) {
        if let Some(s) = &self.session {
            s.shared.fresh.store(pos, Relaxed);
        }
    }

    /// Also writes the audio of the session to a file.
    pub fn start_wav(&self, path: &BStr) -> Result<(), String> {
        let s = self.session.as_ref().ok_or("no audio is playing")?;
        let mut w = lock(&s.shared.wav);
        w.error.clear();
        let file = WavWriter::create(path, RATE).inspect_err(|e| log_debug!("audio", "WAV: {e}"))?;
        log_info!("audio", "writing WAV {path}");
        w.file = Some(file);
        Ok(())
    }
    pub fn stop_wav(&self) {
        if let Some(s) = &self.session {
            s.shared.stop_wav();
        }
    }

    /// `None` without a session.
    pub fn stats(&self) -> Option<Stats> {
        let session = self.session.as_ref()?;
        let s = &session.shared;
        let latency = session.latency();
        let peak = self.controls.take_peak();
        let wav = lock(&s.wav);
        let mut st = lock(&s.state);
        Some(Stats {
            live: session.live.is_some(),
            paused: st.paused,
            finished: st.finished,
            device: session.out.as_ref().map(|o| o.name().to_string()),
            error: if st.error.is_empty() { self.controls.error() } else { st.error.clone() },
            pos: st.heard(s.ring.read_pos() - (latency * f64::from(RATE)) as i64, s.fs),
            channel_db: st.channel_db,
            squelch_open: st.squelch_open,
            peak_db: if peak > 0.0 { 20.0 * peak.log10() } else { -200.0 },
            underruns: self.controls.underruns(),
            resyncs: st.resyncs,
            latency: s.ring.fill() as f64 / f64::from(RATE) + latency,
            ppm: st.ppm,
            load: st.load,
            if_rate: st.if_rate,
            wav: wav.file.as_ref().map(|w| Wav { path: w.path().into(), seconds: w.seconds() }),
            wav_error: wav.error.clone(),
        })
    }
}

impl State {
    /// The input sample at a position of the audio ring.
    fn heard(&mut self, pos: i64, fs: f64) -> Option<f64> {
        while self.map.len() >= 2 && self.map[1].0 <= pos {
            self.map.pop_front();
        }
        let &(at, input) = self.map.front()?;
        Some(input + (pos - at) as f64 * fs / f64::from(RATE))
    }
    fn mark(&mut self, pos: i64, input: f64) {
        self.map.push_back((pos, input));
        while self.map.len() > 4096 {
            self.map.pop_front();
        }
    }
}

impl Shared {
    fn stop_wav(&self) {
        if let Some(w) = lock(&self.wav).file.take() {
            log_info!("audio", "WAV closed: {} ({:.3} s)", w.path(), w.seconds());
        }
    }
    /// Samples in a block: about 10 ms.
    fn block(&self) -> i64 {
        ((self.fs * 0.01) as i64).clamp(1024, 1 << 20)
    }
    fn quitting(&self) -> bool {
        self.quit.load(Relaxed)
    }
    /// Waits for a change, not longer than `ms`.
    fn wait(&self, ms: u64, until: impl Fn(&State) -> bool) {
        let go_on = |s: &mut State| !self.quitting() && !until(s);
        let _ = self.changed.wait_timeout_while(lock(&self.state), Duration::from_millis(ms), go_on);
    }

    /// Demodulates the samples up to the input sample `end`.
    fn produce(&self, d: &mut AudioDemod, x: &[Cf32], end: i64, audio: &mut Vec<f32>) {
        let start = Instant::now();
        audio.clear();
        d.process(x, audio);
        let busy = start.elapsed().as_secs_f64();
        if self.playing {
            self.ring.push(audio);
        }
        {
            let mut s = lock(&self.state);
            s.mark(self.ring.written(), end as f64);
            s.channel_db = d.channel_db();
            s.squelch_open = d.squelch_open();
            s.if_rate = d.if_rate();
            s.busy += busy;
            s.produced += x.len() as f64 / self.fs;
            if s.produced >= 0.5 {
                s.load = s.busy / s.produced;
                (s.busy, s.produced) = (0.0, 0.0);
            }
        }
        let mut w = lock(&self.wav);
        if let Some(Err(e)) = w.file.as_mut().map(|f| f.write(audio)) {
            log_debug!("audio", "WAV write failed: {e}");
            *w = WavState { file: None, error: e };
        }
    }

    fn run_file(&self, file: &IqFile, fp: &FormatParams, wake: &(dyn Fn() + Send + Sync)) {
        let mut d = AudioDemod::new(self.fs, RATE.into(), &lock(&self.state).params);
        let (mut x, mut audio) = (Vec::new(), Vec::new());
        let mut at = 0;
        while !self.quitting() {
            let (paused, looped, range);
            {
                let mut s = lock(&self.state);
                d.set_params(&s.params);
                (paused, looped, range) = (s.paused, s.looped, s.range);
                if let Some(to) = s.seek.take() {
                    at = to.clamp(range.0, range.1);
                    d.reset();
                    self.ring.skip_to(self.ring.written());
                    s.finished = false;
                    s.map.clear();
                    s.mark(self.ring.written(), at as f64);
                    self.controls.set_draining(false);
                    self.controls.reprime();
                }
            }
            let ended = at >= range.1 && !looped;
            if paused || ended || self.ring.fill() >= self.target {
                if ended {
                    self.controls.set_draining(true);
                    if self.ring.fill() == 0 && !std::mem::replace(&mut lock(&self.state).finished, true) {
                        wake();
                    }
                }
                self.wait(5, |s| s.seek.is_some());
                continue;
            }
            if at >= range.1 {
                at = range.0;
            }
            x.resize(self.block().min(range.1 - at) as usize, [0.0; 2]);
            file.read(fp, at, &mut x);
            at += x.len() as i64;
            self.produce(&mut d, &x, at, &mut audio);
        }
    }

    fn run_live(&self, input: &SampleRing, fmt: SampleFormat) {
        let mut d = AudioDemod::new(self.fs, RATE.into(), &lock(&self.state).params);
        let block = self.block();
        let fp = FormatParams { fmt, ..Default::default() };
        let mut raw = vec![0; block as usize * input.bytes_per_sample()];
        let mut x = vec![[0f32; 2]; block as usize];
        let mut audio = Vec::new();
        let mut at = input.written();
        let mut drift = Drift { fill: self.target as f64, sum: 0.0 };
        while !self.quitting() {
            d.set_params(&lock(&self.state).params);
            let fresh = self.fresh.load(Relaxed);
            if at < fresh {
                at = fresh;
                d.reset();
            }
            let behind = input.written() - at;
            if behind < block {
                self.wait(2, |_| false);
                continue;
            }
            // Too far behind (a slow computer, or a break): from the newest samples on.
            let late = behind > ((self.fs * 0.5) as i64).max(4 * block) || behind > input.capacity() * 3 / 4;
            if late || !input.read(at, &mut raw) {
                at = input.written() - block;
                d.reset();
                lock(&self.state).resyncs += 1;
                continue;
            }
            decode(&fp, &raw, &mut x);
            at += block;
            self.produce(&mut d, &x, at, &mut audio);
            if self.playing {
                self.follow(&mut d, &mut drift, block as f64 / self.fs);
            }
        }
    }

    /// The radio and the sound card have their own clocks: changes the ratio of the
    /// resampler a little, so that the ring stays as full as it should be.
    fn follow(&self, d: &mut AudioDemod, drift: &mut Drift, dt: f64) {
        let (fill, target) = (self.ring.fill() as f64, self.target as f64);
        drift.fill += (fill - drift.fill) * dt.min(1.0);
        let e = (drift.fill - target) / f64::from(RATE); // seconds
        drift.sum = (drift.sum + e * dt).clamp(-3.0, 3.0);
        let trim = (-(0.02 * e + 0.002 * drift.sum)).clamp(-0.005, 0.005);
        d.set_ratio_trim(trim);
        let mut s = lock(&self.state);
        s.ppm = trim * 1e6;
        if fill > target + 0.3 * f64::from(RATE) {
            self.ring.skip_to(self.ring.written() - self.target as i64);
            drift.fill = target;
            s.resyncs += 1;
        }
    }
}

/// How full the ring is on average, and the sum of its errors.
struct Drift {
    fill: f64,
    sum: f64,
}
