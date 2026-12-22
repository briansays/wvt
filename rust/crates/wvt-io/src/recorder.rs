//! Writes a live sample stream to disk as SigMF, as a BLUE file (issue #133),
//! or as a bare raw file whose name carries the rate and the frequency. A
//! thread drains the [`SampleRing`] through its lossless gate; samples that
//! were lost before it become SigMF annotations.
use crate::bluefile::{self as blue, Header, Keyword};
use crate::container::{BlueLayout, FileContainer};
use crate::format::{decode, FormatParams, SampleFormat};
use bstr::{BStr, BString};
use std::fs::File;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use wvt_common::num::trimmed;
use wvt_common::os::{self, error_text, expand_home, to_path};
use wvt_common::sample_ring::SampleRing;
use wvt_common::{json, log_debug, log_info, log_warn, time};

pub const MAX_ANNOTATIONS: usize = 10_000;
const MAX_GAP_LOGS: usize = 50;

/// The time of the first sample.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum StartTime {
    #[default]
    Now,
    /// Seconds since 1970, UTC.
    At(f64),
    /// No core:datetime.
    Unknown,
}

#[derive(Debug, Clone)]
pub enum OutputName {
    /// A path prefix, "~/wvt-recordings/wvt". `_YYYYMMDD_HHMMSS_<fc>_<rate>`
    /// and the extension are added. Missing folders are made.
    Prefix(BString),
    /// The path without its extension.
    Exact(BString),
}

#[derive(Debug, Clone)]
pub struct RecordConfig {
    pub name: OutputName,
    pub container: FileContainer,
    /// For a BLUE file.
    pub blue: BlueLayout,
    /// Convert to complex float32 instead of the native format.
    pub cf32: bool,
    pub max_seconds: Option<f64>,
    pub max_bytes: Option<f64>,
    pub description: BString,
    pub start_time: StartTime,
    /// More "global" members for the SigMF metadata, as JSON text:
    /// `"ns:key": value` pairs with commas between them.
    pub extra_global: BString,
}

impl Default for RecordConfig {
    fn default() -> Self {
        RecordConfig {
            name: OutputName::Prefix("~/wvt-recordings/wvt".into()),
            container: FileContainer::SigMf,
            blue: BlueLayout::Stream,
            cf32: false,
            max_seconds: None,
            max_bytes: None,
            description: BString::default(),
            start_time: StartTime::Now,
            extra_global: BString::default(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RecordSource {
    /// The format of the ring.
    pub fmt: SampleFormat,
    pub rate: f64,
    pub fc: f64,
    /// The device, for core:hw.
    pub hw: BString,
    /// The ring position of the first sample, up to half the ring back. `None` = now.
    pub start_at: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct Status {
    pub active: bool,
    pub data_path: BString,
    /// Empty unless SigMF.
    pub meta_path: BString,
    /// Why the recording ended (a limit, an error, ...).
    pub stop_reason: String,
    /// It ended because of an error.
    pub failed: bool,
    pub samples: i64,
    pub bytes: u64,
    pub seconds: f64,
    /// The known number of lost samples.
    pub dropped: i64,
    pub gaps: usize,
    /// 0 to 1: how far the writer is behind.
    pub ring_fill: f32,
}

struct Capture {
    start: i64,
    fc: f64,
    datetime: String,
}

#[derive(Default)]
struct Annotation {
    start: i64,
    /// 0 = a point in time
    count: i64,
    label: BString,
    comment: String,
}

/// What the writer thread and the callers share.
#[derive(Default)]
struct State {
    stop_reason: String,
    failed: bool,
    captures: Vec<Capture>,
    annotations: Vec<Annotation>,
    /// Calls of `annotate`, for the limit.
    extra_annotations: usize,
    meta_dirty: bool,
    samples: i64,
    dropped: i64,
    bytes: u64,
    /// In a BLUE file.
    retunes: u32,
}

impl State {
    fn gaps(&self) -> usize {
        self.annotations.len() - self.extra_annotations.min(MAX_ANNOTATIONS)
    }
}

struct Job {
    ring: Arc<SampleRing>,
    src: RecordSource,
    cfg: RecordConfig,
    data_path: BString,
    meta_path: BString,
    /// The format of the samples in the file.
    out_fmt: SampleFormat,
    /// BLUE has no cu8: the samples are written as ci8 (minus 128).
    to_ci8: bool,
    /// The ring position of the first sample.
    start: i64,
    /// The first gap of the ring that can be in the recording.
    first_gap: usize,
    max_samples: Option<i64>,
    /// Time of the first sample, seconds since 1970.
    start_time: Option<f64>,
    active: AtomicBool,
    stop_requested: AtomicBool,
    stop_at: AtomicI64,
    state: Mutex<State>,
}

/// Closes the gate again when a start fails.
struct GateGuard<'a>(Option<&'a SampleRing>);
impl Drop for GateGuard<'_> {
    fn drop(&mut self) {
        if let Some(r) = self.0 {
            r.close_gate();
        }
    }
}

/// ISO 8601 UTC with milliseconds, as core:datetime wants.
fn iso_time(t: f64) -> String {
    let s = t.floor();
    let ms = (((t - s) * 1000.0) as u32).min(999);
    let c = time::utc(s as i64);
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{ms:03}Z", c.year, c.month, c.day, c.hour, c.minute, c.second)
}

fn sigmf_type(f: SampleFormat) -> String {
    match f {
        SampleFormat::Cu8 | SampleFormat::Ci8 => f.short().into(),
        _ => format!("{}_le", f.short()),
    }
}

/// The extension of a raw recording, ".cs16".
pub fn raw_file_ext(f: SampleFormat) -> &'static str {
    match f {
        SampleFormat::Cu8 => ".cu8",
        SampleFormat::Ci8 => ".cs8",
        SampleFormat::Ci16 => ".cs16",
        SampleFormat::Ci32 => ".cs32",
        SampleFormat::Cf64 => ".cf64",
        SampleFormat::Cf32 => ".cf32",
    }
}

/// The format of the samples in the file: cu8 becomes ci8 in a BLUE file.
pub fn file_sample_format(c: FileContainer, f: SampleFormat) -> SampleFormat {
    if c == FileContainer::Blue && f == SampleFormat::Cu8 {
        SampleFormat::Ci8
    } else {
        f
    }
}

/// "<base>.sigmf-data", "<base>.tmp" or "<base>.cs16"
pub fn output_data_path(base: &[u8], c: FileContainer, f: SampleFormat) -> BString {
    let ext = match c {
        FileContainer::SigMf => ".sigmf-data",
        FileContainer::Blue => ".tmp",
        FileContainer::Raw => raw_file_ext(f),
    };
    [base, ext.as_bytes()].concat().into()
}

/// "<base>.sigmf-meta", or empty unless SigMF.
pub fn output_meta_path(base: &[u8], c: FileContainer) -> BString {
    if c == FileContainer::SigMf {
        [base, b".sigmf-meta"].concat().into()
    } else {
        BString::default()
    }
}

/// Bytes in an output file besides the samples: the BLUE header and keywords (about).
pub fn output_overhead_bytes(c: FileContainer) -> i64 {
    if c == FileContainer::Blue {
        2 * blue::HEADER_BYTES as i64
    } else {
        0
    }
}

#[derive(Default)]
pub struct Recorder {
    /// The recording that runs, or the last one.
    job: Option<Arc<Job>>,
    thread: Option<JoinHandle<()>>,
}

/// Marks the retunes of the device in a recording, from any thread.
#[derive(Clone)]
pub struct RetuneMark(Arc<Job>);
impl RetuneMark {
    /// Starts a new SigMF capture segment at the current stream position. A
    /// BLUE file keeps its first frequency and counts the retunes.
    pub fn note(&self, fc: f64) {
        let job = &*self.0;
        if !job.active.load(Acquire) {
            return;
        }
        let mut s = job.lock();
        match job.cfg.container {
            FileContainer::Raw => {}
            FileContainer::Blue => {
                s.retunes += 1;
                if s.retunes == 1 {
                    log_warn!(
                        "record",
                        "retune to {fc:.0} Hz: a BLUE file keeps only its first frequency (retunes are counted in WVT_RETUNES)"
                    );
                }
            }
            FileContainer::SigMf => {
                // About: the retune takes effect a few USB buffers after this point.
                let start = (job.ring.written() - job.start).max(0);
                if s.captures.last().is_some_and(|c| c.start >= start) {
                    s.captures.pop();
                }
                s.captures.push(Capture { start, fc, datetime: iso_time(time::now()) });
                s.meta_dirty = true;
                log_debug!("record", "retune to {fc:.0} Hz at sample {start}: new capture segment");
            }
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Recorder {
    /// Never replaces a file: it fails if the data or the metadata file exists.
    pub fn start(&mut self, ring: Arc<SampleRing>, src: RecordSource, cfg: RecordConfig) -> Result<(), String> {
        self.stop();
        if let (FileContainer::Blue, BlueLayout::Frames(n)) = (cfg.container, cfg.blue) {
            if !(1..=BlueLayout::MAX_FRAME).contains(&n) {
                let max = BlueLayout::MAX_FRAME;
                return Err(format!("BLUE type 2000: the frame size must be 1 to {max} samples"));
            }
        }
        let (job, file) = Job::new(ring, src, cfg).inspect_err(|e| log_debug!("record", "start failed: {e}"))?;
        let job = Arc::new(job);
        let worker = Arc::clone(&job);
        self.thread = Some(std::thread::spawn(move || worker.run(file)));
        self.job = Some(job);
        Ok(())
    }

    /// Writes everything received up to now, then closes the files.
    pub fn stop(&mut self) {
        let Some(thread) = self.thread.take() else { return };
        if let Some(job) = &self.job {
            job.stop_at.store(job.ring.written(), Release);
            job.stop_requested.store(true, Release);
        }
        if thread.join().is_err() {
            if let Some(job) = &self.job {
                job.ring.close_gate();
                let mut s = job.lock();
                s.failed = true;
                s.stop_reason = "internal error: the writer stopped".into();
                job.active.store(false, Release);
            }
        }
    }

    fn running(&self) -> Option<&Job> {
        self.job.as_deref().filter(|j| j.active.load(Acquire))
    }
    pub fn active(&self) -> bool {
        self.running().is_some()
    }
    pub fn container(&self) -> Option<FileContainer> {
        self.job.as_ref().map(|j| j.cfg.container)
    }

    /// See [`RetuneMark::note`].
    pub fn note_retune(&self, fc: f64) {
        if let Some(m) = self.retune_mark() {
            m.note(fc);
        }
    }
    /// For the thread of a device that marks its retunes.
    pub fn retune_mark(&self) -> Option<RetuneMark> {
        self.job.clone().map(RetuneMark)
    }

    /// Adds a SigMF annotation at ring position `at`. Ignored for the other
    /// containers, outside the recording, and over [`MAX_ANNOTATIONS`].
    pub fn annotate(&self, at: i64, count: i64, label: &BStr) {
        let Some(job) = self.running().filter(|j| j.sigmf()) else { return };
        let mut s = job.lock();
        if at < job.start || s.extra_annotations >= MAX_ANNOTATIONS {
            return;
        }
        s.extra_annotations += 1;
        s.annotations.push(Annotation { start: at - job.start, count, label: label.into(), comment: String::new() });
        s.meta_dirty = true;
    }

    pub fn status(&self) -> Status {
        let Some(job) = &self.job else { return Status::default() };
        let s = job.lock();
        let active = job.active.load(Acquire);
        let behind = job.ring.written() - (job.start + s.samples);
        Status {
            active,
            data_path: job.data_path.clone(),
            meta_path: job.meta_path.clone(),
            stop_reason: s.stop_reason.clone(),
            failed: s.failed,
            samples: s.samples,
            bytes: s.bytes,
            seconds: job.seconds(s.samples),
            dropped: s.dropped,
            gaps: s.gaps(),
            ring_fill: if active { behind as f32 / job.ring.capacity() as f32 } else { 0.0 },
        }
    }
}

impl Job {
    /// Creates the files, with the metadata of an empty recording.
    fn new(ring: Arc<SampleRing>, src: RecordSource, cfg: RecordConfig) -> Result<(Job, File), String> {
        let sigmf = cfg.container == FileContainer::SigMf;
        let is_blue = cfg.container == FileContainer::Blue;
        let out_fmt = file_sample_format(cfg.container, if cfg.cf32 { SampleFormat::Cf32 } else { src.fmt });

        // From here on the producer keeps the samples from `start` (they can
        // be older than now).
        let written = ring.written();
        let start = src.start_at.map_or(written, |at| at.clamp((written - ring.capacity() / 2).max(0), written));
        ring.open_gate(start);
        // A recording from now on leaves out the gaps so far. For an earlier
        // start, handle_gaps leaves out the ones before it.
        let first_gap = if src.start_at.is_none() { ring.gap_count() } else { 0 };
        let gate_ring = Arc::clone(&ring);
        let mut gate = GateGuard(Some(&gate_ring));

        // <prefix>_YYYYMMDD_HHMMSS_<fc>MHz_<rate>MSps, a name that guess_meta reads
        let now = time::now();
        let base = match &cfg.name {
            OutputName::Exact(p) => expand_home(p),
            OutputName::Prefix(p) => {
                let mut b = expand_home(if p.is_empty() { b"wvt" } else { p });
                let rate = if src.rate >= 1e6 {
                    trimmed(src.rate / 1e6, 0) + "MSps"
                } else {
                    trimmed(src.rate / 1e3, 0) + "kSps"
                };
                let stamp = time::utc(now as i64).stamp();
                b.extend_from_slice(format!("_{stamp}_{}MHz_{rate}", trimmed(src.fc / 1e6, 3)).as_bytes());
                b
            }
        };
        os::make_dirs(os::dir_part(&base))?;
        let data_path = output_data_path(&base, cfg.container, out_fmt);
        let meta_path = output_meta_path(&base, cfg.container);
        let create = |p: &BString| os::create_new(p).map_err(|e| format!("cannot create '{p}': {}", error_text(&e)));
        let mut file = create(&data_path)?;
        let remove = |p: &BString| {
            let _ = std::fs::remove_file(to_path(p)); // the first error is the one to report
        };
        // Claim the metadata name too: write_meta renames over it, which would
        // replace a .sigmf-meta left from an older recording (issue #47).
        if sigmf {
            create(&meta_path).inspect_err(|_| remove(&data_path))?;
        }

        let before = if src.rate > 0.0 { (written - start) as f64 / src.rate } else { 0.0 }; // s
        let start_time = match cfg.start_time {
            StartTime::Now => Some(now - before),
            StartTime::At(t) => Some(t),
            StartTime::Unknown => None,
        };
        let bytes = out_fmt.bytes() as f64;
        let by_time = cfg.max_seconds.map(|s| (s * src.rate).round() as i64);
        let by_size = cfg.max_bytes.map(|b| (b / bytes) as i64);
        let first = Capture { start: 0, fc: src.fc, datetime: start_time.map_or(String::new(), iso_time) };
        let job = Job {
            to_ci8: !cfg.cf32 && out_fmt != src.fmt,
            max_samples: by_time.into_iter().chain(by_size).filter(|&n| n > 0).min(),
            ring,
            src,
            cfg,
            data_path,
            meta_path,
            out_fmt,
            start,
            first_gap,
            start_time,
            active: AtomicBool::new(true),
            stop_requested: AtomicBool::new(false),
            stop_at: AtomicI64::new(0),
            state: Mutex::new(State { captures: vec![first], ..State::default() }),
        };
        // BLUE: 512 bytes for the header first, so the samples start after it.
        let mut written = Ok(());
        if is_blue {
            written = file
                .write_all(&[0; blue::HEADER_BYTES])
                .map_err(|e| format!("cannot write '{}': {}", job.data_path, error_text(&e)))
                .and_then(|()| job.write_blue_header(&file, false));
        } else if sigmf {
            written = job.write_meta();
        }
        written.inspect_err(|_| {
            remove(&job.data_path);
            if sigmf {
                remove(&job.meta_path);
            }
        })?;
        job.log_start();
        gate.0 = None; // the writer closes it
        Ok((job, file))
    }

    fn log_start(&self) {
        if self.to_ci8 {
            log_info!("record", "BLUE has no cu8 format: the samples are written as ci8 (CB), minus 128");
        }
        let layout = match (self.cfg.container, self.cfg.blue) {
            (FileContainer::Blue, BlueLayout::Stream) => " type 1000".into(),
            (FileContainer::Blue, BlueLayout::Frames(n)) => format!(" type 2000, {n}-sample frames"),
            _ => String::new(),
        };
        let limit = |v: Option<f64>, keep, unit| {
            v.map_or(String::new(), |v| format!(", stop after {} {unit}", trimmed(v, keep)))
        };
        log_info!(
            "record",
            "record start: {}{layout}, {}{}{}, {}",
            self.cfg.container.label(),
            self.out_fmt.name(),
            limit(self.cfg.max_seconds, 3, "s"),
            limit(self.cfg.max_bytes, 0, "B"),
            self.data_path
        );
    }

    fn sigmf(&self) -> bool {
        self.cfg.container == FileContainer::SigMf
    }
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn seconds(&self, samples: i64) -> f64 {
        if self.src.rate > 0.0 {
            samples as f64 / self.src.rate
        } else {
            0.0
        }
    }

    /// The writer thread.
    fn run(&self, file: File) {
        let mut gaps = Gaps { cursor: self.first_gap, logged: 0 };
        let mut max_fill = 0f32;
        let copied = self.copy(&file, &mut gaps, &mut max_fill);
        self.ring.close_gate();
        self.handle_gaps(&mut gaps, true);

        // The files are finished as far as possible after an error too; the first error is the reason.
        let mut result = copied;
        if self.cfg.container == FileContainer::Blue && result.is_ok() {
            result = self.write_blue_header(&file, true).and(result);
        }
        let closed = os::close(file).map_err(|e| format!("close failed: {}", error_text(&e)));
        result = result.and_then(|r| closed.map(|()| r));
        if self.sigmf() {
            let meta = self.write_meta();
            result = result.and_then(|r| meta.map(|()| r));
        }
        let mut s = self.lock();
        s.failed = result.is_err();
        s.stop_reason = result.map_or_else(|e| e, str::to_string);
        log_info!(
            "record",
            "recording {}{}: {}, {:.3} s, {} bytes, {} gaps, {} samples lost",
            if s.failed { "failed: " } else { "" },
            s.stop_reason,
            self.data_path,
            self.seconds(s.samples),
            s.bytes,
            s.gaps(),
            s.dropped
        );
        log_debug!("record", "writer lag high-water mark: {:.1}% of the ring", max_fill * 100.0);
        self.active.store(false, Release);
    }

    /// Copies the ring to the file until a limit or a stop. Returns why it ended.
    fn copy(&self, mut file: &File, gaps: &mut Gaps, max_fill: &mut f32) -> Result<&'static str, String> {
        let bps = self.ring.bytes_per_sample();
        let chunk = ((4 << 20) / bps).max(4096);
        let mut raw = vec![0u8; chunk * bps];
        let mut floats = vec![[0f32; 2]; if self.cfg.cf32 { chunk } else { 0 }];
        let mut packed = Vec::new();
        let fp = FormatParams { fmt: self.src.fmt, ..FormatParams::default() };
        let limit = self.max_samples.map(|n| self.start + n);
        let mut pos = self.start;
        let mut last_meta = Instant::now();
        let mut meta_warned = false;
        loop {
            let stopping = self.stop_requested.load(Acquire);
            let mut end = self.ring.written();
            if stopping {
                end = end.min(self.stop_at.load(Acquire));
            }
            end = limit.map_or(end, |l| end.min(l));
            let n = (end - pos).min(chunk as i64);
            if n <= 0 {
                if limit.is_some_and(|l| pos >= l) {
                    return Ok("limit reached");
                }
                if stopping {
                    return Ok("stopped");
                }
                self.handle_gaps(gaps, false);
                std::thread::sleep(Duration::from_millis(5));
            } else {
                let block = &mut raw[..n as usize * bps];
                if !self.ring.read(pos, block) {
                    return Err("internal error: samples overwritten before they were written to disk".into());
                }
                let bytes = if self.cfg.cf32 {
                    let floats = &mut floats[..n as usize];
                    decode(&fp, block, floats);
                    packed.clear();
                    crate::format::encode(SampleFormat::Cf32, floats, &mut packed);
                    &packed[..]
                } else {
                    if self.to_ci8 {
                        block.iter_mut().for_each(|b| *b ^= 0x80); // cu8 -> ci8: x - 128
                    }
                    block
                };
                file.write_all(bytes).map_err(|e| format!("write failed: {}", error_text(&e)))?;
                *max_fill = max_fill.max((self.ring.written() - pos) as f32 / self.ring.capacity() as f32);
                pos += n;
                self.ring.advance_gate(pos);
                {
                    let mut s = self.lock();
                    s.samples = pos - self.start;
                    s.bytes = s.samples as u64 * self.out_fmt.bytes() as u64;
                }
                self.handle_gaps(gaps, false);
            }
            // So that a file cut short still opens: the data size in a BLUE
            // header about once a second, the SigMF metadata when it changed.
            let (every, what) = match self.cfg.container {
                FileContainer::Blue => (1, "BLUE header"),
                FileContainer::SigMf if self.lock().meta_dirty => (2, "metadata"),
                _ => continue,
            };
            if last_meta.elapsed() > Duration::from_secs(every) {
                let done = if self.sigmf() { self.write_meta() } else { self.write_blue_header(file, false) };
                if let (Err(e), false) = (done, meta_warned) {
                    log_warn!("record", "{what} update failed (retrying): {e}");
                    meta_warned = true;
                }
                last_meta = Instant::now();
            }
        }
    }

    fn handle_gaps(&self, g: &mut Gaps, all: bool) {
        let new = self.ring.take_gaps(&mut g.cursor, all);
        if new.is_empty() {
            return;
        }
        let mut s = self.lock();
        for gap in new {
            let start = gap.at - self.start;
            if start < 0 || self.max_samples.is_some_and(|m| start >= m) {
                continue;
            }
            let comment = match gap.lost {
                Some(n) => format!("{n} samples dropped: {}", gap.why),
                None => format!("samples dropped (count unknown): {}", gap.why),
            };
            g.logged += 1;
            if g.logged <= MAX_GAP_LOGS {
                let last = if g.logged == MAX_GAP_LOGS { " (further gaps are not logged one by one)" } else { "" };
                log_debug!("record", "gap at sample {start}: {comment}{last}");
            }
            s.annotations.push(Annotation { start, comment, ..Annotation::default() });
            s.dropped += gap.lost.unwrap_or(0);
            s.meta_dirty = true;
        }
    }

    fn write_meta(&self) -> Result<(), String> {
        let mut j = Vec::new();
        {
            let mut s = self.lock();
            let fmt = if self.cfg.cf32 { SampleFormat::Cf32 } else { self.src.fmt };
            macro_rules! put {
                ($($a:tt)*) => { write!(j, $($a)*).expect("a Vec takes every write") };
            }
            put!("{{\n  \"global\": {{\n    \"core:datatype\": \"{}\",\n", sigmf_type(fmt));
            put!("    \"core:sample_rate\": {},\n", json::number(self.src.rate));
            put!("    \"core:version\": \"1.0.0\",\n    \"core:recorder\": \"wvt\",\n");
            for (key, text) in [("core:hw", &self.src.hw), ("core:description", &self.cfg.description)] {
                if !text.is_empty() {
                    put!("    \"{key}\": ");
                    json::quote_into(text, &mut j);
                    put!(",\n");
                }
            }
            if !self.cfg.extra_global.is_empty() {
                put!("    ");
                j.extend_from_slice(&self.cfg.extra_global);
                put!(",\n");
            }
            put!("    \"core:num_channels\": 1\n  }},\n  \"captures\": [");
            let comma = |i: usize| if i > 0 { "," } else { "" };
            for (i, c) in s.captures.iter().enumerate() {
                let fc = json::number(c.fc);
                put!("{}\n    {{\"core:sample_start\": {}, \"core:frequency\": {fc}", comma(i), c.start);
                if !c.datetime.is_empty() {
                    put!(", \"core:datetime\": \"{}\"", c.datetime);
                }
                put!("}}");
            }
            put!("\n  ],\n  \"annotations\": [");
            s.annotations.sort_by_key(|a| a.start); // SigMF wants them in this order
            for (i, a) in s.annotations.iter().enumerate() {
                put!("{}\n    {{\"core:sample_start\": {}", comma(i), a.start);
                if a.count > 0 {
                    put!(", \"core:sample_count\": {}", a.count);
                }
                for (key, text) in [("core:label", &a.label[..]), ("core:comment", a.comment.as_bytes())] {
                    if !text.is_empty() {
                        put!(", \"{key}\": ");
                        json::quote_into(text, &mut j);
                    }
                }
                put!("}}");
            }
            put!("{}", if s.annotations.is_empty() { "]\n}\n" } else { "\n  ]\n}\n" });
            s.meta_dirty = false;
        }
        os::replace_file(&self.meta_path, &j)
    }

    /// The BLUE header with the sample count so far; with `last`, also the
    /// extended header (keywords) after the samples.
    fn write_blue_header(&self, file: &File, last: bool) -> Result<(), String> {
        let (samples, keys) = {
            let s = self.lock();
            (s.samples, if last { self.blue_keywords(&s) } else { Vec::new() })
        };
        let data_bytes = samples as u64 * self.out_fmt.bytes() as u64;
        let mut h = Header {
            format: blue::format_code(self.out_fmt).ok_or("BLUE has no code for this sample format")?,
            data_size: data_bytes as f64,
            timecode: self.start_time.map_or(0.0, |t| t - blue::EPOCH_1950),
            xdelta: if self.src.rate > 0.0 { 1.0 / self.src.rate } else { 0.0 },
            ..Header::default()
        };
        if let BlueLayout::Frames(n) = self.cfg.blue {
            h.kind = 2000;
            h.subsize = n;
            h.ydelta = f64::from(n) * h.xdelta;
        }
        let write = |at: u64, b: &[u8], what: &str| {
            os::write_at(file, at, b)
                .map_err(|e| format!("cannot write the BLUE {what} '{}': {}", self.data_path, error_text(&e)))
        };
        if last {
            // The extended header goes after the samples, at the next 512-byte block.
            let end = blue::HEADER_BYTES as u64 + data_bytes;
            let at = end.next_multiple_of(blue::HEADER_BYTES as u64);
            if let Ok(block) = i32::try_from(at / blue::HEADER_BYTES as u64) {
                let k = blue::serialize_keywords(&keys);
                let mut ext = vec![0; (at - end) as usize];
                ext.extend_from_slice(&k);
                write(end, &ext, "keywords to")?;
                (h.ext_start, h.ext_size) = (block, k.len() as i32);
            } else {
                log_warn!("record", "BLUE: the file is too large for an extended header; the keywords are not written");
            }
            if let BlueLayout::Frames(n) = self.cfg.blue {
                let rest = samples % i64::from(n);
                if rest != 0 {
                    log_info!("record", "BLUE type 2000: the last frame has {rest} of {n} samples");
                }
            }
        }
        write(0, &h.serialize(), "header of")
    }

    fn blue_keywords(&self, s: &State) -> Vec<Keyword> {
        let mut k = vec![Keyword::number("RF_FREQ", self.src.fc), Keyword::text("RECORDER", "wvt")];
        if !self.src.hw.is_empty() {
            k.push(Keyword::text("HW", self.src.hw.clone()));
        }
        if !self.cfg.description.is_empty() {
            k.push(Keyword::text("DESCRIPTION", self.cfg.description.clone()));
        }
        if !self.cfg.extra_global.is_empty() {
            k.push(Keyword::text("WVT_META", [b"{", &self.cfg.extra_global[..], b"}"].concat()));
        }
        if self.to_ci8 {
            k.push(Keyword::text("WVT_SOURCE_FORMAT", "cu8 (written as ci8: minus 128)"));
        }
        k.push(Keyword::number("WVT_GAPS", s.gaps() as f64));
        k.push(Keyword::number("WVT_DROPPED", s.dropped as f64));
        if s.retunes > 0 {
            k.push(Keyword::number("WVT_RETUNES", f64::from(s.retunes)));
        }
        k
    }
}

struct Gaps {
    cursor: usize,
    logged: usize,
}
