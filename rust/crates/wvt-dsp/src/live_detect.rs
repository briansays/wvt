//! Signal detection on a live stream (issue #121): the rows of the live
//! waterfall go through the stages of `detect`, and the signals keep their start
//! when they are on for longer than the rows that the detector holds.
//! `SignalTrigger` decides from them when to record.
//!
//! No UI and no threads: the owner adds the rows and calls `update`.
use wvt_common::num::{fmt_si, parse_si};

use crate::detect::{groups, noise_floor, DetectGrid, GroupParams};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiveDetectParams {
    /// Over the noise floor, in one column.
    pub threshold_db: f64,
    pub min_bw_hz: f64,
    pub min_dur_s: f64,
    /// A signal goes on across a gap up to this; 0 = 2 rows.
    pub gap_s: f64,
}
impl Default for LiveDetectParams {
    fn default() -> Self {
        LiveDetectParams { threshold_db: 10.0, min_bw_hz: 0.0, min_dur_s: 0.0, gap_s: 0.0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LiveSignal {
    /// Rows \[r0, r1), counted from the detector's first row.
    pub r0: i64,
    pub r1: i64,
    /// Stream positions (samples) of the start and the end.
    pub s0: i64,
    pub s1: i64,
    /// Absolute Hz.
    pub f_lo: f64,
    pub f_hi: f64,
    pub f_center: f64,
    /// The largest cell (dBFS), and the mean over the noise floor.
    pub peak_db: f64,
    pub snr_db: f64,
    /// On in the newest rows.
    pub active: bool,
    /// False: it was on when the detector started (or its start was not seen).
    pub start_known: bool,
}
impl LiveSignal {
    pub fn bw(&self) -> f64 {
        self.f_hi - self.f_lo
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Row {
    s0: i64,
    s1: i64,
    ffts: i64,
}

#[derive(Debug, Clone)]
pub struct LiveDetector {
    cols: usize,
    f0: f64,
    f1: f64,
    /// Rows held, rows added.
    cap: i64,
    total: i64,
    /// cap x cols, row r at r % cap.
    hist: Vec<f32>,
    info: Vec<Row>,
    /// Also the ones that are too short to show yet.
    all: Vec<LiveSignal>,
    shown: Vec<LiveSignal>,
    noise_db: f64,
    too_many: bool,
}
impl Default for LiveDetector {
    fn default() -> Self {
        LiveDetector {
            cols: 0,
            f0: 0.0,
            f1: 0.0,
            cap: 1,
            total: 0,
            hist: Vec::new(),
            info: Vec::new(),
            all: Vec::new(),
            shown: Vec::new(),
            noise_db: -200.0,
            too_many: false,
        }
    }
}

fn db(p: f64) -> f64 {
    10.0 * p.max(1e-30).log10()
}

impl LiveDetector {
    /// Rows before the first detection.
    pub const MIN_ROWS: i64 = 8;

    pub fn reset(&mut self) {
        *self = LiveDetector::default();
    }
    /// In start order.
    pub fn signals(&self) -> &[LiveSignal] {
        &self.shown
    }
    pub fn rows(&self) -> i64 {
        self.total
    }
    /// The stream position of the end of the newest row.
    pub fn position(&self) -> i64 {
        if self.total > 0 {
            self.row(self.total - 1).s1
        } else {
            0
        }
    }
    /// dBFS in one column.
    pub fn noise_db(&self) -> f64 {
        self.noise_db
    }
    /// The threshold is in the noise: the list is old.
    pub fn too_many(&self) -> bool {
        self.too_many
    }
    fn row(&self, r: i64) -> &Row {
        &self.info[(r % self.cap) as usize]
    }

    /// One row: the mean power of each column (linear), its band, the stream
    /// positions \[s0, s1) and the number of FFTs averaged in it. A new band or
    /// number of columns starts again.
    pub fn add(&mut self, lin: &[f32], f0: f64, f1: f64, s0: i64, s1: i64, ffts: i64) {
        let cols = lin.len();
        if cols < 2 {
            return;
        }
        if (cols, f0, f1) != (self.cols, self.f0, self.f1) {
            // About 8 s at 30 rows/s, and at most 1 M cells.
            let cap = ((1 << 20) / cols).clamp(64, 256);
            *self = LiveDetector {
                cols,
                f0,
                f1,
                cap: cap as i64,
                hist: vec![0.0; cap * cols],
                info: vec![Row::default(); cap],
                ..Default::default()
            };
        }
        let at = (self.total % self.cap) as usize;
        self.hist[at * cols..][..cols].copy_from_slice(lin);
        self.info[at] = Row { s0, s1, ffts: ffts.max(1) };
        self.total += 1;
    }

    /// Finds the signals from `band.0` to `band.1` (absolute Hz). `rate`: samples
    /// per second. Signals that ended more than `keep_rows` rows ago are dropped.
    pub fn update(&mut self, p: &LiveDetectParams, rate: f64, band: (f64, f64), keep_rows: i64) {
        let n = self.total.min(self.cap);
        let first = self.total - n;
        if n < Self::MIN_ROWS || rate.is_nan() || rate <= 0.0 {
            return;
        }
        let cols = self.cols;
        let mut g = DetectGrid { nfft: cols, cell: Vec::with_capacity(n as usize * cols) };
        for r in first..self.total {
            let at = (r % self.cap) as usize * cols;
            g.cell.extend(self.hist[at..at + cols].iter().map(|&v| f64::from(v)));
        }
        let ffts = (first..self.total).map(|r| self.row(r).ffts).min().unwrap_or(1);
        let col_hz = (self.f1 - self.f0) / cols as f64;
        let ka = (((band.0 - self.f0) / col_hz - 0.5).ceil().max(0.0) as usize).min(cols - 1);
        let kb = (((band.1 - self.f0) / col_hz + 0.5).floor().max(0.0) as usize).clamp(ka + 1, cols);
        // The noise floor is that of the whole band: a narrow band can hold only a signal.
        let noise = noise_floor(&g, 0, cols, ffts);
        self.noise_db = db(noise);
        let mut gp = GroupParams {
            ka,
            kb,
            thr: noise * 10f64.powf(p.threshold_db / 10.0),
            max_runs: 200_000,
            ..Default::default()
        };
        let row_s = (self.row(self.total - 1).s1 - self.row(first).s0) as f64 / n as f64 / rate;
        if p.gap_s > 0.0 && row_s > 0.0 {
            gp.gap_rows = ((p.gap_s / row_s).round() as i64).clamp(1, n);
        }
        let found = groups(&g, &gp, &|| false);
        self.too_many = found.is_err();
        let Ok(found) = found else { return };

        // Rows of only a few FFTs: the noise crosses the threshold now and then
        // in one row, so a signal has 2 rows.
        let min_rows = if ffts < 4 { 2 } else { 1 };
        let mut next = Vec::new();
        let mut claimed = vec![false; self.all.len()];
        for a in found.iter().filter(|a| a.cells >= 3 && a.r1 - a.r0 + 1 >= min_rows) {
            let (k0, k1) = a.band();
            let (r0, r1) = (first + a.r0, first + a.r1 + 1);
            let mut s = LiveSignal {
                r0,
                r1,
                s0: self.row(r0).s0,
                s1: self.row(r1 - 1).s1,
                f_lo: self.f0 + f64::from(k0) * col_hz,
                f_hi: self.f0 + f64::from(k1 + 1) * col_hz,
                f_center: self.f0 + (a.sum_k / a.sum + 0.5) * col_hz,
                peak_db: db(a.peak),
                snr_db: db(a.sum / a.cells as f64 / noise.max(1e-30)),
                active: a.r1 >= n - 1 - gp.gap_rows,
                start_known: a.r0 > gp.gap_rows,
            };
            if !s.start_known {
                // On at the first row held: it is the signal of the last update
                // that was on there in the same band, or its start was not seen.
                let mut best = (0.0, None);
                for (i, o) in self.all.iter().enumerate() {
                    let overlap = s.f_hi.min(o.f_hi) - s.f_lo.max(o.f_lo) + f64::from(gp.gap_bins) * col_hz;
                    if o.r0 <= s.r0 && o.r1 >= s.r0 - gp.gap_rows && overlap > best.0 {
                        best = (overlap, Some(i));
                    }
                }
                if let Some(i) = best.1 {
                    let o = &self.all[i];
                    // It ended, and its start leaves the rows held: keep it as it was.
                    if !o.active && s.r1 <= o.r1 && o.r0 < first {
                        continue;
                    }
                    claimed[i] = true;
                    (s.r0, s.s0, s.start_known) = (o.r0, o.s0, o.start_known);
                }
            }
            next.push(s);
        }
        // Signals that began before the rows held and that no group goes on with: they ended.
        for (o, claimed) in self.all.iter().zip(claimed) {
            if !claimed && o.r0 < first {
                next.push(LiveSignal { active: false, ..*o });
            }
        }
        next.retain(|s| s.r1 >= self.total - keep_rows.max(n));
        next.sort_by(|x, y| x.r0.cmp(&y.r0).then(x.f_lo.total_cmp(&y.f_lo)));
        let show = |s: &&LiveSignal| s.bw() >= p.min_bw_hz && (s.s1 - s.s0) as f64 / rate >= p.min_dur_s;
        self.shown = next.iter().filter(show).copied().collect();
        self.all = next;
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TriggerParams {
    /// Record from this long before the signal ...
    pub before_s: f64,
    /// ... to this long after the last one.
    pub after_s: f64,
}
impl Default for TriggerParams {
    fn default() -> Self {
        TriggerParams { before_s: 0.25, after_s: 1.0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    None,
    Start {
        /// Where the recording starts (a stream position).
        at: i64,
        signal: LiveSignal,
    },
    Stop,
}

/// When to record: a signal that starts after `arm` starts a recording, and the
/// recording ends `after_s` after the last signal that started since then.
/// Signals that were on before do not count. Then it waits for the next signal.
#[derive(Debug, Clone, Default)]
pub struct SignalTrigger {
    armed: bool,
    recording: bool,
    arm_at: i64,
    last_on: i64,
}
impl SignalTrigger {
    /// `now` is a stream position.
    pub fn arm(&mut self, now: i64) {
        *self = SignalTrigger { armed: true, arm_at: now, ..Default::default() };
    }
    pub fn disarm(&mut self) {
        self.armed = false;
        self.recording = false;
    }
    pub fn armed(&self) -> bool {
        self.armed
    }
    /// Its own recording.
    pub fn recording(&self) -> bool {
        self.recording
    }
    /// `now`: the end of the newest row. `rec_active`: a recording runs, its own
    /// or another one (then it waits).
    pub fn poll(&mut self, sig: &[LiveSignal], now: i64, rate: f64, p: &TriggerParams, rec_active: bool) -> Action {
        if !self.armed {
            return Action::None;
        }
        let arm_at = self.arm_at;
        let mut counted = sig.iter().filter(|s| s.start_known && s.s0 >= arm_at);
        let end = |s: &LiveSignal| if s.active { now } else { s.s1 };
        if self.recording {
            if !rec_active {
                // It ended by itself (the time limit) or the user stopped it: a
                // signal that is still on does not start another one.
                self.recording = false;
                self.arm_at = now;
                return Action::None;
            }
            self.last_on = counted.map(end).fold(self.last_on, i64::max);
            if (now - self.last_on) as f64 <= p.after_s * rate {
                return Action::None;
            }
            self.recording = false;
            self.arm_at = self.last_on;
            return Action::Stop;
        }
        if rec_active {
            self.arm_at = now;
            return Action::None;
        }
        let Some(s) = counted.next() else { return Action::None };
        self.last_on = s.s1.max(end(s));
        self.recording = true;
        Action::Start { at: (s.s0 - (p.before_s * rate).round() as i64).max(0), signal: *s }
    }
}

/// The settings of --signal-opt.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SignalOptions {
    pub detect: LiveDetectParams,
    pub trigger: TriggerParams,
    /// Recordings; 0 = no limit.
    pub count: i32,
}
impl SignalOptions {
    /// Sets "threshold=12,min-bw=5k,min-duration=20m,gap=0.1,before=0.5,after=2,count=3".
    /// The keys before a bad one stay set.
    pub fn set(&mut self, list: &[u8]) -> Result<(), String> {
        for kv in list.split(|&c| c == b',').filter(|kv| !kv.is_empty()) {
            let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
            let pair = kv.iter().position(|&c| c == b'=').map(|q| (&kv[..q], parse_si(&kv[q + 1..])));
            let Some((key, Some(v))) = pair.filter(|p| p.1.is_some_and(f64::is_finite)) else {
                return Err(format!("'{}' is not KEY=NUMBER", text(kv)));
            };
            let (to, lo, hi) = match key {
                b"threshold" => (&mut self.detect.threshold_db, 3.0, 100.0),
                b"min-bw" => (&mut self.detect.min_bw_hz, 0.0, 1e12),
                b"min-duration" => (&mut self.detect.min_dur_s, 0.0, 3600.0),
                b"gap" => (&mut self.detect.gap_s, 0.0, 60.0),
                b"before" => (&mut self.trigger.before_s, 0.0, 60.0),
                b"after" => (&mut self.trigger.after_s, 0.0, 3600.0),
                b"count" => {
                    if !(0.0..=1e6).contains(&v) || v.fract() != 0.0 {
                        return Err("count wants a whole number from 0 (no limit) to 1000000".into());
                    }
                    self.count = v as i32;
                    continue;
                }
                _ => {
                    return Err(format!(
                        "unknown key '{}' (threshold, min-bw, min-duration, gap, before, after, count)",
                        text(key)
                    ))
                }
            };
            if !(lo..=hi).contains(&v) {
                return Err(format!("{} wants {} to {}", text(key), fmt_si(lo, "", 4), fmt_si(hi, "", 4)));
            }
            *to = v;
        }
        Ok(())
    }
}
