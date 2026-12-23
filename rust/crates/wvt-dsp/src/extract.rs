//! Exports a time range of a file, and optionally a frequency band, to a new SigMF,
//! BLUE or raw file (issue #18).
//!
//! Full band: the raw bytes of the range are copied unchanged (same format, rate and
//! center frequency). With a band: the band center is mixed to 0 Hz (the phase from
//! the absolute sample index), low-pass filtered with the band as the passband and
//! decimated to fs / D.
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bstr::{BStr, BString};
use regex::bytes::Regex;
use wvt_common::json::{number, quote};
use wvt_common::num::{fmt_si, trimmed};
use wvt_common::sample_ring::SampleRing;
use wvt_common::{log_debug, log_info, log_warn, os};
use wvt_io::container::{BlueLayout, FileContainer};
use wvt_io::format::{encode, FormatParams, SampleFormat};
use wvt_io::iq_file::IqFile;
use wvt_io::meta::SigmfAnnotation;
use wvt_io::recorder::{
    file_sample_format, output_data_path, output_meta_path, output_overhead_bytes, OutputName, RecordConfig,
    RecordSource, Recorder, StartTime,
};
use wvt_io::sigmf_annotate::replace_annotations;

use crate::engine::{channelize_cpu, ChanJob, Source};
use crate::filter::design_lowpass;
use crate::suppress::{self, Suppressor};
use crate::Cf32;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ExtractConfig {
    pub src: Source,
    /// The samples \[s0, s1).
    pub s0: i64,
    pub s1: i64,
    /// The range must be in this one (the loaded segment); `None` = the file.
    pub limit: Option<(i64, i64)>,
    /// Absolute Hz, in any order; `None` = the full band.
    pub band: Option<(f64, f64)>,
    /// The output of a band as ci16 instead of cf32.
    pub ci16: bool,
    pub container: FileContainer,
    pub blue: BlueLayout,
    /// The output path; a known extension is removed.
    pub path: BString,
    /// Replace existing output files.
    pub overwrite: bool,
    /// The time of the file's sample 0 (s since 1970).
    pub source_start: Option<f64>,
    /// These boxes are suppressed in the copy (full band only, issue #161). The
    /// samples that no changed STFT frame covers are copied as bytes; SigMF output
    /// gets an annotation for each box.
    pub suppress: Vec<suppress::Box>,
    pub suppress_params: suppress::Params,
}

/// What an export would write.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ExtractPlan {
    /// The band width, and the output center frequency (Hz).
    pub bw: f64,
    pub center: f64,
    /// Band center - fc (Hz).
    pub offset: f64,
    pub decim: usize,
    pub taps: usize,
    /// Of the filter, in cycles per input sample.
    pub cutoff: f64,
    /// The output sample rate.
    pub rate: f64,
    pub fmt: SampleFormat,
    /// Output samples, and data bytes.
    pub samples: i64,
    pub bytes: f64,
    pub base: BString,
    pub data_path: BString,
    /// Empty unless SigMF.
    pub meta_path: BString,
    /// An output file exists already.
    pub exists: bool,
    /// Free space where it goes.
    pub free_bytes: Option<u64>,
}

/// "x.sigmf-data", "x.cs16", ... -> "x"
fn strip_ext(path: &[u8]) -> &[u8] {
    const EXTS: [&str; 25] = [
        ".sigmf-data",
        ".sigmf-meta",
        ".sigmf",
        ".cf32",
        ".fc32",
        ".cf64",
        ".fc64",
        ".cs16",
        ".ci16",
        ".sc16",
        ".cs8",
        ".ci8",
        ".sc8",
        ".cu8",
        ".u8",
        ".cs32",
        ".ci32",
        ".sc32",
        ".raw",
        ".iq",
        ".bin",
        ".dat",
        ".cfile",
        ".tmp",
        ".blue",
    ];
    let ends = |e: &&&str| path.len() > e.len() && path[path.len() - e.len()..].eq_ignore_ascii_case(e.as_bytes());
    EXTS.iter().find(ends).map_or(path, |e| &path[..path.len() - e.len()])
}

/// Free bytes in the folder of `path`, or in the nearest folder above it that exists.
fn free_space(path: &[u8]) -> Option<u64> {
    let mut dir = os::dir_name(path);
    loop {
        if let Some(n) = os::free_bytes(dir) {
            return Some(n);
        }
        if os::is_root(dir) || os::last_sep(dir).is_none() {
            return None;
        }
        dir = os::dir_name(dir);
    }
}

/// "<dir>/<source name>_<t0>s_<fc>MHz_<rate>Sps": a name that `guess_meta` can read
/// back. `rate` and `fc` are the output values.
pub fn default_path(source: &[u8], t0: f64, fc: f64, rate: f64) -> BString {
    // guess_meta takes the first rate and frequency in a name, so drop the source's.
    static RATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?-u)_?\d+(?:\.\d+)?\s*[kKmMgG]?\s*(?:sps|SPS|Sps|S/s|msps|Msps|MSps|ksps|kSps)")
            .expect("a valid pattern")
    });
    static FC: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?-u)_?\d+(?:\.\d+)?\s*[kKmMgG][hH][zZ]").expect("a valid pattern"));
    let name = strip_ext(os::base_name(source));
    let name = RATE.replace_all(name, &b""[..]);
    let name = FC.replace_all(&name, &b""[..]);
    let name = if name.is_empty() { &b"extract"[..] } else { &name };
    let (rate, unit) = if rate >= 1e6 { (rate / 1e6, "MSps") } else { (rate / 1e3, "kSps") };
    let tail = format!("_{}s_{}MHz_{}{unit}", trimmed(t0, 0), trimmed(fc / 1e6, 0), trimmed(rate, 0));
    os::join(os::dir_name(source), [name, tail.as_bytes()].concat())
}

fn ordered((a, b): (f64, f64)) -> (f64, f64) {
    (a.min(b), a.max(b))
}

/// The checks and the numbers, without writing anything. `Err`: why it cannot run.
pub fn plan(c: &ExtractConfig) -> Result<ExtractPlan, String> {
    let s = &c.src;
    let file = s.file.as_ref().ok_or("no file is open")?;
    let fs = s.fs;
    if !(fs > 0.0) {
        return Err("the sample rate is not set".into());
    }
    let n = file.num_samples(&s.fp);
    let (l0, l1) = c.limit.unwrap_or((0, n));
    let l0 = l0.clamp(0, n);
    let l1 = l1.clamp(l0, n);
    if c.s1 <= c.s0 {
        return Err("the end must be after the start".into());
    }
    if c.s0 < l0 || c.s1 > l1 {
        return Err(format!(
            "the range must be inside the {} ({} to {})",
            if l0 > 0 || l1 < n { "loaded segment" } else { "file" },
            fmt_si(l0 as f64 / fs, "s", 6),
            fmt_si(l1 as f64 / fs, "s", 6)
        ));
    }
    if !c.suppress.is_empty() && c.band.is_some() {
        return Err("suppression exports the full band; turn on Full band".into());
    }
    let mut p = ExtractPlan { decim: 1, ..Default::default() };
    if let Some(band) = c.band {
        let (lo, hi) = ordered(band);
        p.bw = hi - lo;
        let tol = fs * 1e-9;
        if !(p.bw > 0.0) {
            return Err("the band needs a width".into());
        }
        let (min, max) = (s.fc - fs / 2.0, s.fc + fs / 2.0);
        if lo < min - tol || hi > max + tol {
            let (min, max) = (fmt_si(min, "Hz", 9), fmt_si(max, "Hz", 9));
            return Err(format!("the band must be inside the capture ({min} to {max})"));
        }
        if p.bw > 0.8 * fs {
            return Err("the band is wider than 80 % of the sample rate; use Full band".into());
        }
        if p.bw < fs / 1e5 {
            return Err(format!("the band must be at least {} wide (fs / 100 000)", fmt_si(fs / 1e5, "Hz", 4)));
        }
        // The band is the passband; 25 % of it on each side is the transition band.
        // fs / D >= 1.25 BW keeps the aliased transition band out of the passband.
        let transition = 0.25 * p.bw;
        p.decim = ((fs / (1.25 * p.bw)).floor() as usize).max(1);
        p.taps = (5.5 * fs / transition).ceil() as usize | 1; // Blackman: transition ~ 5.5 fs / N
        p.cutoff = (0.5 * p.bw + 0.5 * transition) / fs;
        p.center = 0.5 * (lo + hi);
        p.offset = p.center - s.fc;
        p.rate = fs / p.decim as f64;
        p.fmt = if c.ci16 { SampleFormat::Ci16 } else { SampleFormat::Cf32 };
        p.samples = (c.s1 - c.s0 + p.decim as i64 - 1) / p.decim as i64;
    } else {
        (p.bw, p.center, p.rate, p.fmt, p.samples) = (fs, s.fc, fs, s.fp.fmt, c.s1 - c.s0);
    }
    let sample_bytes = file_sample_format(c.container, p.fmt).bytes() as f64;
    p.bytes = p.samples as f64 * sample_bytes + output_overhead_bytes(c.container) as f64;

    p.base = strip_ext(&os::expand_home(&c.path)).into();
    if p.base.last().is_none_or(|&b| os::is_sep(b)) {
        return Err("choose an output file name".into());
    }
    p.data_path = output_data_path(&p.base, c.container, p.fmt);
    p.meta_path = output_meta_path(&p.base, c.container);
    if os::same_file(&p.data_path, file.path()) {
        return Err("the output would replace the source file".into());
    }
    let exists = |f: &BString| !f.is_empty() && os::to_path(f).exists();
    p.exists = exists(&p.data_path) || exists(&p.meta_path);
    p.free_bytes = free_space(&p.base);
    if let Some(free) = p.free_bytes.map(|v| v as f64).filter(|free| p.bytes + 1e6 > *free) {
        let (need, free) = (fmt_si(p.bytes, "B", 3), fmt_si(free, "B", 3));
        return Err(format!("not enough disk space: the export needs {need}, {free} is free"));
    }
    Ok(p)
}

/// How an export ended.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Outcome {
    #[default]
    Running,
    /// The files are complete.
    Done,
    /// By [`ExtractJob::cancel`]; the files were deleted.
    Cancelled,
    Failed(String),
}
impl Outcome {
    pub fn is_done(&self) -> bool {
        *self == Outcome::Done
    }
}

#[derive(Debug, Clone, Default)]
pub struct Status {
    pub outcome: Outcome,
    /// 0 to 1.
    pub progress: f64,
    pub samples: i64,
    pub bytes: u64,
    /// Integer values that were clipped (ci16 band output, or a suppressed copy).
    pub clipped: i64,
    /// The boxes in the range (with suppress).
    pub suppressed: usize,
    /// The time taken.
    pub seconds: f64,
    /// The filter ran on the GPU.
    pub gpu: bool,
}

/// What the thread and the callers share.
struct Shared {
    cfg: ExtractConfig,
    plan: ExtractPlan,
    ring: Arc<SampleRing>,
    cancel: AtomicBool,
    /// The bits of an f64.
    progress: AtomicU64,
    clipped: AtomicI64,
    suppressed: AtomicUsize,
    gpu: AtomicBool,
    end: Mutex<Status>,
}

/// An export in its own thread. Dropping it cancels it.
pub struct ExtractJob {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}
impl Drop for ExtractJob {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl ExtractJob {
    pub fn start(c: ExtractConfig) -> Result<ExtractJob, String> {
        let plan = plan(&c)?;
        let s = &c.src;
        let file = s.file.as_ref().ok_or("no file is open")?;
        if plan.exists {
            if !c.overwrite {
                return Err(format!("{} exists", plan.data_path));
            }
            remove_output(&plan);
        }
        let bps = plan.fmt.bytes();
        let ring = Arc::new(SampleRing::new((32 << 20) / bps as i64, bps));
        let source =
            RecordSource { fmt: plan.fmt, rate: plan.rate, fc: plan.center, hw: "wvt extract".into(), start_at: None };
        let name = BStr::new(os::base_name(file.path()));
        let (t0, t1) = (c.s0 as f64 / s.fs, c.s1 as f64 / s.fs);
        let range = format!("{} to {}", fmt_si(t0, "s", 9), fmt_si(t1, "s", 9));
        let band = c.band.map(ordered);
        let band_text = match band {
            None => "full band".to_string(),
            Some((lo, hi)) => format!("{} to {}", fmt_si(lo, "Hz", 9), fmt_si(hi, "Hz", 9)),
        };
        let mut description = BString::from(b"Extract of ");
        description.extend_from_slice(name);
        description.extend_from_slice(format!(": {range}, {band_text}").as_bytes());
        if !c.suppress.is_empty() {
            description.extend_from_slice(format!(", {} signals suppressed", c.suppress.len()).as_bytes());
        }
        let mut rec = Recorder::default();
        let cfg = RecordConfig {
            name: OutputName::Exact(plan.base.clone()),
            container: c.container,
            blue: c.blue,
            description,
            start_time: match c.source_start {
                Some(t) if t > 0.0 => StartTime::At(t + t0),
                _ => StartTime::Unknown,
            },
            extra_global: provenance(&c, &plan, file.path()),
            ..Default::default()
        };
        rec.start(ring.clone(), source, cfg)?;
        let how = match band {
            None => ", copy".to_string(),
            Some(_) => format!(", decimation {}, {} taps", plan.decim, plan.taps),
        };
        log_info!(
            "extract",
            "export {name}, {range}, {band_text} -> {} ({}, {} at {}, {}{how})",
            plan.data_path,
            plan.fmt.name(),
            fmt_si(plan.rate, "S/s", 6),
            fmt_si(plan.center, "Hz", 9),
            fmt_si(plan.bytes, "B", 4)
        );
        let shared = Arc::new(Shared {
            cfg: c,
            plan,
            ring,
            cancel: AtomicBool::new(false),
            progress: AtomicU64::new(0),
            clipped: AtomicI64::new(0),
            suppressed: AtomicUsize::new(0),
            gpu: AtomicBool::new(false),
            end: Mutex::default(),
        });
        let job = shared.clone();
        let thread = std::thread::Builder::new().name("export".into()).spawn(move || job.run(rec));
        Ok(ExtractJob { shared, thread: Some(thread.map_err(|e| format!("cannot start a thread: {e}"))?) })
    }
    /// Stops the job and deletes what it wrote (nothing when it has ended). Waits
    /// for the thread.
    pub fn cancel(&mut self) {
        self.shared.cancel.store(true, Relaxed);
        self.join();
    }
    /// Waits for the end.
    pub fn wait(&mut self) -> Status {
        self.join();
        self.status()
    }
    fn join(&mut self) {
        if self.thread.take().is_some_and(|t| t.join().is_err()) {
            self.shared.lock().outcome = Outcome::Failed("the export stopped".into());
        }
    }
    pub fn plan(&self) -> &ExtractPlan {
        &self.shared.plan
    }
    pub fn status(&self) -> Status {
        let s = &self.shared;
        Status {
            progress: f64::from_bits(s.progress.load(Relaxed)),
            clipped: s.clipped.load(Relaxed),
            suppressed: s.suppressed.load(Relaxed),
            gpu: s.gpu.load(Relaxed),
            ..s.lock().clone()
        }
    }
}

fn remove_output(p: &ExtractPlan) {
    for f in [&p.data_path, &p.meta_path] {
        if !f.is_empty() {
            let _ = std::fs::remove_file(os::to_path(f));
        }
    }
}

/// "wvt:extract": where the samples come from, for the metadata.
fn provenance(c: &ExtractConfig, p: &ExtractPlan, source: &BStr) -> BString {
    let mut out = BString::from(b"\"wvt:extract\": {\"source\": ");
    out.extend_from_slice(&quote(source));
    let mut add = |s: String| out.extend_from_slice(s.as_bytes());
    add(format!(
        ", \"sample_start\": {}, \"sample_count\": {}, \"source_sample_rate\": {}, \"source_frequency\": {}",
        c.s0,
        c.s1 - c.s0,
        number(c.src.fs),
        number(c.src.fc)
    ));
    if let Some((lo, hi)) = c.band.map(ordered) {
        add(format!(
            ", \"band\": [{}, {}], \"decimation\": {}, \"taps\": {}, \"cutoff\": {}, \
             \"filter\": \"Blackman windowed sinc\"",
            number(lo),
            number(hi),
            p.decim,
            p.taps,
            number(p.cutoff)
        ));
    }
    if !c.suppress.is_empty() {
        let s = &c.suppress_params;
        let full = s.attenuation_db >= suppress::FULL_DB;
        add(format!(
            ", \"suppress\": {{\"boxes\": {}, \"attenuation_db\": {}, \"margin_s\": {}, \"margin_hz\": {}, \
             \"ramp_s\": {}, \"ramp_hz\": {}, \"noise_fill\": {}, \"nfft\": {}}}",
            c.suppress.len(),
            if full { "\"full\"".into() } else { number(s.attenuation_db) },
            number(s.margin_s),
            number(s.margin_hz),
            number(s.ramp_s),
            number(s.ramp_hz),
            s.noise_fill,
            s.nfft
        ));
    }
    add("}".into());
    out
}

/// The bytes of samples in the standard order: little-endian, I before Q.
fn standard_order(raw: &mut [u8], fp: &FormatParams) {
    let half = fp.fmt.bytes() / 2;
    if fp.big_endian && half > 1 {
        raw.chunks_exact_mut(half).for_each(<[u8]>::reverse);
    }
    if fp.swap_iq {
        for s in raw.chunks_exact_mut(2 * half) {
            let (i, q) = s.split_at_mut(half);
            i.swap_with_slice(q);
        }
    }
}

/// The values over `limit`.
fn count_over(y: &[Cf32], limit: f32) -> i64 {
    y.iter().map(|v| i64::from(v[0].abs() > limit) + i64::from(v[1].abs() > limit)).sum()
}
/// The |value| over which an integer format clips.
fn clip_limit(f: SampleFormat) -> Option<f32> {
    match f {
        SampleFormat::Ci16 => Some(32767.5 / 32768.0),
        SampleFormat::Ci8 => Some(127.5 / 128.0),
        SampleFormat::Ci32 => Some(1.0),
        SampleFormat::Cu8 => Some(128.0 / 127.5),
        SampleFormat::Cf32 | SampleFormat::Cf64 => None,
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Status> {
        self.end.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }
    fn done_to(&self, part: i64, all: i64) {
        self.progress.store((part as f64 / all as f64).to_bits(), Relaxed);
    }
    /// Puts samples into the ring, waiting while the writer catches up. False when
    /// the job has to stop.
    fn push(&self, rec: &Recorder, raw: &[u8]) -> bool {
        let piece = (self.ring.capacity() / 4).max(1) as usize * self.ring.bytes_per_sample();
        for part in raw.chunks(piece) {
            let n = (part.len() / self.ring.bytes_per_sample()) as i64;
            loop {
                if self.cancelled() || !rec.active() {
                    return false;
                }
                if self.ring.gate_room() >= n {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            self.ring.push(part);
        }
        true
    }
    /// Writes a block of the file, starting at sample `pos`, as it is.
    fn copy(&self, rec: &Recorder, file: &IqFile, pos: i64, n: i64, tmp: &mut Vec<u8>) -> bool {
        let fp = &self.cfg.src.fp;
        let bps = fp.fmt.bytes();
        let from = fp.header_bytes as usize + pos as usize * bps;
        let Some(raw) = file.data().get(from..from + n as usize * bps) else { return false };
        if !fp.big_endian && !fp.swap_iq {
            return self.push(rec, raw);
        }
        // Byte and I/Q swaps only, so nothing is lost.
        tmp.clear();
        tmp.extend_from_slice(raw);
        standard_order(tmp, fp);
        self.push(rec, tmp)
    }
    /// Copies the range; the blocks that a box comes near go through the suppressor
    /// and are encoded in the source's format.
    fn full_band(&self, rec: &Recorder, file: &IqFile) -> bool {
        let c = &self.cfg;
        let cancelled = || self.cancelled();
        let sup =
            (!c.suppress.is_empty()).then(|| Suppressor::new(&c.src, &c.suppress, &c.suppress_params, &cancelled));
        if let Some(s) = &sup {
            self.suppressed.store(s.boxes_in(c.s0, c.s1), Relaxed);
        }
        let block = if sup.is_some() { 1 << 18 } else { 1 << 20 };
        let (mut y, mut tmp) = (Vec::new(), Vec::new());
        for pos in (c.s0..c.s1).step_by(block) {
            let n = (block as i64).min(c.s1 - pos);
            let ok = match sup.as_ref().filter(|s| s.touches(pos, n)) {
                None => self.copy(rec, file, pos, n, &mut tmp),
                Some(s) => {
                    y.resize(n as usize, [0f32; 2]);
                    s.read(pos, &mut y, &cancelled) && {
                        if let Some(limit) = clip_limit(self.plan.fmt) {
                            self.clipped.fetch_add(count_over(&y, limit), Relaxed);
                        }
                        tmp.clear();
                        encode(self.plan.fmt, &y, &mut tmp);
                        self.push(rec, &tmp)
                    }
                }
            };
            if !ok {
                return false;
            }
            self.done_to(pos + n - c.s0, c.s1 - c.s0);
        }
        true
    }
    fn band(&self, rec: &Recorder, file: &IqFile) -> bool {
        /// Each output chunk reads about this many input samples (plus the filter length).
        const CHUNK_INPUT: usize = 4 << 20;
        let (c, p) = (&self.cfg, &self.plan);
        let cancelled = || self.cancelled();
        let h = design_lowpass(p.taps, p.cutoff);
        let chunk = (CHUNK_INPUT / p.decim).max(1) as i64;
        let mut y = vec![[0f32; 2]; chunk.min(p.samples) as usize];
        let mut raw = Vec::new();
        for j0 in (0..p.samples).step_by(chunk as usize) {
            let y = &mut y[..chunk.min(p.samples - j0) as usize];
            let job = ChanJob {
                file,
                fp: c.src.fp,
                // Output j is centered on input sample s0 + j D.
                in_start: c.s0 + j0 * p.decim as i64 - h.len() as i64 / 2,
                decim: p.decim,
                frac: p.offset / c.src.fs,
                h: &h,
                progress: None,
            };
            match wvt_gpu::channelize(&job, y, &cancelled) {
                wvt_gpu::Status::Done => self.gpu.store(true, Relaxed),
                wvt_gpu::Status::Cancelled => return false,
                _ if channelize_cpu(&job, y, &cancelled, true) => {}
                _ => return false,
            }
            if let Some(limit) = clip_limit(p.fmt) {
                self.clipped.fetch_add(count_over(y, limit), Relaxed);
            }
            raw.clear();
            encode(p.fmt, y, &mut raw);
            if !self.push(rec, &raw) {
                return false;
            }
            self.done_to(j0 + y.len() as i64, p.samples);
        }
        true
    }
    fn run(&self, mut rec: Recorder) {
        let start = Instant::now();
        let (c, p) = (&self.cfg, &self.plan);
        let ok = match &c.src.file {
            Some(f) if c.band.is_some() => self.band(&rec, f),
            Some(f) => self.full_band(&rec, f),
            None => false,
        };
        rec.stop();
        let r = rec.status();
        let seconds = start.elapsed().as_secs_f64();
        let outcome = if self.cancelled() {
            remove_output(p);
            log_info!("extract", "export cancelled; {} deleted", p.data_path);
            Outcome::Cancelled
        } else if r.failed || !ok {
            let why = if r.stop_reason.is_empty() { "the export stopped".into() } else { r.stop_reason };
            log_debug!("extract", "export failed: {why}"); // the caller shows and logs it
            Outcome::Failed(why)
        } else {
            let size = fmt_si(r.bytes as f64, "B", 4);
            let side = if self.gpu.load(Relaxed) { " (filter on the GPU)" } else { "" };
            log_info!("extract", "export done: {}, {} samples, {size} in {seconds:.2} s{side}", p.data_path, r.samples);
            let clipped = self.clipped.load(Relaxed);
            if clipped > 0 && c.suppress.is_empty() {
                log_warn!("extract", "{clipped} ci16 values were clipped; use cf32 to keep them");
            } else if clipped > 0 {
                log_warn!("extract", "{clipped} values were clipped by the noise fill or the filter ripple");
            }
            self.annotate();
            Outcome::Done
        };
        *self.lock() = Status { outcome, samples: r.samples, bytes: r.bytes, seconds, ..Status::default() };
    }
    /// The suppressed boxes as annotations, in samples of the new file.
    fn annotate(&self) {
        let c = &self.cfg;
        let n = c.s1 - c.s0;
        let sample = |t: f64| ((t * c.src.fs).round() as i64).saturating_sub(c.s0).clamp(0, n);
        let list: Vec<SigmfAnnotation> = c
            .suppress
            .iter()
            .map(|b| (sample(b.t0), sample(b.t1), b))
            .filter(|(a, e, _)| e > a)
            .map(|(a, e, b)| SigmfAnnotation {
                start: a,
                count: Some(e - a),
                band: Some((b.f_lo, b.f_hi)),
                label: "suppressed".into(),
                ..Default::default()
            })
            .collect();
        if list.is_empty() || self.plan.meta_path.is_empty() {
            return;
        }
        if let Err(e) = replace_annotations(&self.plan.meta_path, suppress::GENERATOR.as_bytes(), &list) {
            log_warn!("extract", "the suppressed signals are not in the metadata: {e}");
        }
    }
}
