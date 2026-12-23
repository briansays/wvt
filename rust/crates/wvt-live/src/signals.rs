//! Signals on a live stream: feeds the rows of a [`LiveEngine`] to a detector, and starts
//! and stops a recording for each signal.
use bstr::BString;
use wvt_common::num::fmt_si;
use wvt_dsp::live_detect::{Action, LiveDetector, SignalOptions, SignalTrigger};
use wvt_io::recorder::{OutputName, RecordConfig};

use crate::live::{LiveEngine, LiveRows};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    None,
    /// A recording started, for the signal that the text describes.
    Started(String),
    /// A recording ended: the file and its length.
    Stopped(BString),
    /// The same, and it was the last one.
    Done(BString),
    /// It waits no longer.
    Failed(String),
}

#[derive(Default)]
pub struct LiveSignals {
    pub options: SignalOptions,
    detector: LiveDetector,
    trigger: SignalTrigger,
    rate: f64,
    // Stream positions
    pos: i64,
    updated_at: i64,
    skip_to: i64,
    gen: u64,
    gain_changes: u64,
    recordings: i32,
    file_no: u32,
}

impl LiveSignals {
    pub fn new(options: SignalOptions) -> LiveSignals {
        LiveSignals { options, ..Default::default() }
    }
    pub fn arm(&mut self) {
        self.trigger.arm(self.pos);
        self.recordings = 0;
    }
    /// It waits for a signal, or records one.
    pub fn armed(&self) -> bool {
        self.trigger.armed()
    }
    /// Ends the recording of a signal too.
    pub fn disarm(&mut self, live: &mut LiveEngine) {
        if self.trigger.recording() {
            live.stop_recording();
        }
        self.trigger.disarm();
    }
    pub fn recording(&self) -> bool {
        self.trigger.recording()
    }
    /// The recordings that ended.
    pub fn recordings(&self) -> i32 {
        self.recordings
    }
    pub fn detector(&self) -> &LiveDetector {
        &self.detector
    }

    /// Forgets the signals, and learns the noise again.
    pub fn reset(&mut self) {
        self.detector.reset();
        self.updated_at = self.pos;
    }
    /// The rows from [`LiveEngine::take_rows`], at `rate` samples per second.
    /// `gain_changes`: from the engine.
    pub fn add_rows(&mut self, r: &LiveRows, gain_changes: u64, rate: f64) {
        let (Some(first), Some(last)) = (r.spans.first(), r.spans.last()) else { return };
        if first.s1 < self.pos {
            // Another stream (the device started again): the positions start from 0.
            (self.pos, self.skip_to, self.updated_at) = (0, 0, 0);
            self.detector.reset();
            if self.trigger.armed() {
                self.trigger.arm(0);
            }
        }
        if r.gen != self.gen || rate != self.rate {
            self.reset();
        }
        (self.gen, self.rate) = (r.gen, rate);
        if gain_changes != self.gain_changes {
            // The level of the noise steps, which is not a signal. The rows until the new
            // gain is in the samples do not count.
            self.gain_changes = gain_changes;
            self.reset();
            self.skip_to = last.s1 + (0.3 * rate) as i64;
        }
        for (s, lin) in r.spans.iter().zip(r.lin.chunks_exact(r.cols)) {
            self.pos = s.s1;
            if s.s0 >= self.skip_to {
                self.detector.add(lin, r.f0, r.f1, s.s0, s.s1, s.ffts);
            }
        }
    }

    /// Finds the signals in the band again when there are 0.2 s of new rows. True when it did.
    pub fn update(&mut self, band: (f64, f64), keep_rows: i64) -> bool {
        if ((self.pos - self.updated_at) as f64) < 0.2 * self.rate || self.detector.rows() == 0 {
            return false;
        }
        self.updated_at = self.pos;
        self.detector.update(&self.options.detect, self.rate, band, keep_rows);
        true
    }

    /// After `update` was true: starts or stops a recording. The name gets "_sigNNNN", so
    /// that two recordings in one second have their own names.
    pub fn poll(&mut self, live: &mut LiveEngine, cfg: &RecordConfig) -> Event {
        let was = self.trigger.recording();
        let active = live.recorder().active();
        let signals = self.detector.signals();
        match self.trigger.poll(signals, self.pos, self.rate, &self.options.trigger, active) {
            Action::Start { signal: s, at } => {
                self.file_no += 1;
                let mut name = match &cfg.name {
                    OutputName::Prefix(p) | OutputName::Exact(p) if !p.is_empty() => p.clone(),
                    _ => "wvt".into(),
                };
                name.extend_from_slice(format!("_sig{:04}", self.file_no).as_bytes());
                let cfg = RecordConfig { name: OutputName::Prefix(name), ..cfg.clone() };
                if let Err(e) = live.start_recording(cfg, Some(at)) {
                    self.trigger.disarm();
                    return Event::Failed(e);
                }
                let (f, bw, snr) = (fmt_si(s.f_center, "Hz", 9), fmt_si(s.bw(), "Hz", 4), fmt_si(s.snr_db, "dB", 3));
                return Event::Started(format!("signal at {f}, {bw} wide, SNR {snr}"));
            }
            Action::Stop => live.stop_recording(),
            Action::None => {}
        }
        if !was || self.trigger.recording() {
            return Event::None;
        }
        // The recording ended: after the signal, at its limit, or with an error.
        let st = live.recorder().status();
        if st.failed {
            self.trigger.disarm();
            return Event::Failed(st.stop_reason);
        }
        let mut what = st.data_path;
        what.extend_from_slice(format!(" ({})", fmt_si(st.seconds, "s", 4)).as_bytes());
        self.recordings += 1;
        if self.options.count > 0 && self.recordings >= self.options.count {
            self.trigger.disarm();
            return Event::Done(what);
        }
        Event::Stopped(what)
    }
}
