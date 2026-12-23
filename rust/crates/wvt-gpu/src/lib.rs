//! Signal processing on the GPU (issues #3 and #21): Metal on Apple, CUDA on NVIDIA, with the
//! kernels of the C++ program. In a build without the feature `gpu`, and until [`init`], every
//! call says [`Status::Unavailable`], and the callers use their code for the CPU.
#[cfg(feature = "gpu")]
mod backend;
#[cfg(not(feature = "gpu"))]
#[path = "stub.rs"]
mod backend;

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use wvt_common::progress::Progress;
use wvt_common::{log_debug, log_info, log_warn};
use wvt_io::format::{Cf32, FormatParams};
use wvt_io::iq_file::IqFile;

/// Returns true when the job has to stop.
pub type CancelFn<'a> = &'a (dyn Fn() -> bool + Sync);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Auto,
    On,
    Off,
}
impl Mode {
    pub fn name(self) -> &'static str {
        ["auto", "on", "off"][self as usize]
    }
    pub fn parse(s: &[u8]) -> Option<Mode> {
        match s.to_ascii_lowercase().as_slice() {
            b"auto" => Some(Mode::Auto),
            b"on" | b"1" | b"yes" | b"true" => Some(Mode::On),
            b"off" | b"0" | b"no" | b"false" => Some(Mode::Off),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Info {
    /// The build has a GPU backend.
    pub built: bool,
    /// "CUDA" or "Metal"; empty without one.
    pub backend: String,
    /// A usable GPU was found.
    pub available: bool,
    pub device: i32,
    /// "NVIDIA GeForce RTX 4070 (compute 8.9, 12.0 GB)"
    pub name: String,
    /// "GeForce RTX 4070", for the status bar.
    pub model: String,
    /// "CUDA runtime 12.4, driver 12.6"
    pub version: String,
    /// Why it is not available.
    pub reason: String,
}

/// The work limits of the backend, from its benchmarks. Smaller jobs are faster on the CPU: the
/// GPU has a fixed cost for each call.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    /// Waterfall: the FFT input samples of a view (the CPU has 256e6).
    pub spec_budget: f64,
    /// Waterfall: smaller views stay on the CPU.
    pub spec_min_input: f64,
    /// Live, automatic averaging: samples/s (the CPU has 20e6).
    pub live_max_rate: f64,
    /// Live: smaller rows stay on the CPU.
    pub live_min_input: f64,
    /// Channel filter: smaller jobs (multiply-adds) stay on the CPU.
    pub chan_min_macs: f64,
    /// FFTs of the analysis: batches with fewer points, and shorter ones, stay on the CPU.
    pub fft_min_points: f64,
    pub fft_min_size: usize,
}
impl Default for Limits {
    fn default() -> Limits {
        Limits {
            spec_budget: 2e9,
            spec_min_input: 0.0,
            live_max_rate: 100e6,
            live_min_input: 0.0,
            chan_min_macs: 2e7,
            fft_min_points: 1048576.0,
            fft_min_size: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub why: String,
    pub out_of_memory: bool,
}
/// What came of a call. Unless it is `Done` or `Cancelled`, the caller uses the CPU.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Done,
    Cancelled,
    /// No GPU, switched off, or this path failed a short time ago.
    Unavailable,
    Failed(Failure),
}

// ---------------------------------------------------------------------------
// The jobs
// ---------------------------------------------------------------------------
/// `rows` rows of `avg` FFTs of size `n` (a power of two). Each row's powers are
/// summed over its FFTs, fftshifted, scaled by `norm / avg` and max-pooled to
/// `cols` columns. Samples outside the file are zero.
pub struct SpecJob<'a> {
    pub file: &'a IqFile,
    pub fp: FormatParams,
    /// The first row start and the row spacing, in samples.
    pub s0: f64,
    pub hop: f64,
    pub rows: usize,
    pub avg: usize,
    pub n: usize,
    pub cols: usize,
    pub win: &'a [f32],
    pub norm: f32,
    /// Gets the FFTs done.
    pub progress: Option<&'a Progress>,
}

/// Mixes the input down by `frac` cycles per sample (the phase comes from the
/// absolute sample index), then y\[j\] = sum over m of h\[m\] x\[in_start + j decim + m\].
pub struct ChanJob<'a> {
    pub file: &'a IqFile,
    pub fp: FormatParams,
    pub in_start: i64,
    pub decim: usize,
    pub frac: f64,
    pub h: &'a [f32],
    /// Gets the outputs done.
    pub progress: Option<&'a Progress>,
}

// ---------------------------------------------------------------------------
// When to use the GPU
// ---------------------------------------------------------------------------
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

static INFO: Mutex<Option<Info>> = Mutex::new(None);
static ENABLED: AtomicBool = AtomicBool::new(false);
static TEST_LIMITS: Mutex<Option<Limits>> = Mutex::new(None);

/// One kind of job. After a failure (not out of memory) it uses the CPU for a while, then tries
/// the GPU again: after 1 s, and twice as long after each failure in a row, up to 60 s. A
/// success, [`init`] and [`set_enabled`] end the wait.
struct Path {
    name: &'static str,
    state: Mutex<State>,
}
struct State {
    /// In a row, without those for memory.
    failures: u32,
    retry_at: Option<Instant>,
    memory_logged: bool,
    note: String,
}
impl State {
    const NEW: State = State { failures: 0, retry_at: None, memory_logged: false, note: String::new() };
}
static SPEC: Path = Path::new("waterfall");
static LIVE: Path = Path::new("live spectrum");
static CHAN: Path = Path::new("channel filter");
static FFT: Path = Path::new("analysis FFT");
static PATHS: [&Path; 4] = [&SPEC, &LIVE, &CHAN, &FFT];

impl Path {
    const fn new(name: &'static str) -> Path {
        Path { name, state: Mutex::new(State::NEW) }
    }
    fn usable(&self) -> bool {
        enabled() && lock(&self.state).retry_at.is_none_or(|t| Instant::now() >= t)
    }
    /// The job, unless the path waits after a failure.
    fn run(&self, job: impl FnOnce() -> Status) -> Status {
        if !self.usable() {
            return Status::Unavailable;
        }
        // To test the fallback.
        let forced = std::env::var_os("WVT_GPU_FORCE_FAIL").is_some_and(|v| !v.is_empty() && v != "0");
        let done = if forced {
            Status::Failed(Failure { why: "forced by WVT_GPU_FORCE_FAIL".into(), out_of_memory: false })
        } else {
            job()
        };
        self.note(&done);
        done
    }
    fn note(&self, done: &Status) {
        let name = self.name;
        let mut s = lock(&self.state);
        match done {
            Status::Done if s.failures > 0 => {
                let n = s.failures;
                *s = State { memory_logged: s.memory_logged, ..State::NEW };
                log_info!("gpu", "{name} is back on the GPU after {n} failed {}", if n == 1 { "try" } else { "tries" });
            }
            Status::Failed(Failure { why, out_of_memory: true }) => {
                // Smaller jobs may still fit, so the path stays on.
                s.note = format!("{name}: the GPU ran out of memory; large jobs use the CPU ({why})");
                if std::mem::replace(&mut s.memory_logged, true) {
                    log_debug!("gpu", "{name}: out of memory again ({why})");
                } else {
                    log_warn!("gpu", "{name}: the GPU is out of memory ({why}); such jobs use the CPU");
                }
            }
            Status::Failed(Failure { why, .. }) => {
                s.failures += 1;
                let (n, wait) = (s.failures, retry_after(s.failures));
                s.retry_at = Some(Instant::now() + wait);
                let wait = wait.as_secs();
                s.note = format!("{name}: uses the CPU after an error, tries the GPU again in {wait} s ({why})");
                if n == 1 {
                    log_warn!(
                        "gpu",
                        "{name} on the GPU failed: {why}; it uses the CPU and tries the GPU again in {wait} s"
                    );
                } else {
                    log_debug!("gpu", "{name} on the GPU failed again ({n} in a row): {why}; next try in {wait} s");
                }
            }
            _ => {}
        }
    }
}
fn retry_after(failures: u32) -> Duration {
    Duration::from_secs((1 << failures.saturating_sub(1).min(6)).min(60))
}
fn reset_paths() {
    PATHS.iter().for_each(|p| *lock(&p.state) = State::NEW);
}

/// Once, at the start of the program. `device`: `None` is the best one. `Auto` and `Off` always
/// succeed; `On` fails when no GPU can be used. The result is in the log.
pub fn init(mode: Mode, device: Option<u32>) -> Result<(), String> {
    ENABLED.store(false, SeqCst);
    reset_paths();
    let info = match mode {
        // Without a look at the driver.
        Mode::Off => Info {
            built: backend::BUILT,
            backend: backend::NAME.into(),
            reason: "switched off (--gpu off or WVT_GPU=off)".into(),
            ..Default::default()
        },
        _ => backend::probe(device),
    };
    *lock(&INFO) = Some(info.clone());
    if info.available {
        ENABLED.store(true, SeqCst);
        log_info!("gpu", "using {} GPU {}: {}, {}", info.backend, info.device, info.name, info.version);
    } else if mode == Mode::On {
        return Err(format!("--gpu on, but no GPU can be used: {}", info.reason));
    } else {
        log_info!("gpu", "GPU not used: {}", info.reason);
    }
    Ok(())
}
pub fn info() -> Info {
    let none = || Info {
        built: backend::BUILT,
        backend: backend::NAME.into(),
        reason: "not initialized".into(),
        ..Default::default()
    };
    lock(&INFO).clone().unwrap_or_else(none)
}
/// Available, and not switched off.
pub fn enabled() -> bool {
    ENABLED.load(SeqCst)
}
/// The switch of the window. On: the paths that failed try the GPU at once.
pub fn set_enabled(on: bool) {
    let on = on && info().available;
    if ENABLED.swap(on, SeqCst) != on {
        log_info!("gpu", "GPU processing {}", if on { "on" } else { "off" });
        if on {
            reset_paths();
        }
    }
}
/// A line for each GPU, or one that says why there is none.
pub fn list_devices() -> Vec<String> {
    backend::list()
}
/// A line for each path that uses the CPU after an error. Empty when all is well.
pub fn fallback_notes() -> String {
    let notes: Vec<String> = PATHS.iter().map(|p| lock(&p.state).note.clone()).filter(|n| !n.is_empty()).collect();
    notes.join("\n")
}
pub fn limits() -> Limits {
    let test = *lock(&TEST_LIMITS);
    test.unwrap_or_else(backend::limits)
}
/// For tests; `None`: those of the backend again.
#[doc(hidden)]
pub fn set_limits_for_test(l: Option<Limits>) {
    *lock(&TEST_LIMITS) = l;
}

// ---------------------------------------------------------------------------
// The calls
// ---------------------------------------------------------------------------
/// [`spectrogram`] would try the GPU.
pub fn spectrogram_usable() -> bool {
    SPEC.usable()
}
/// Fills `lin` (rows x cols) with linear powers.
pub fn spectrogram(j: &SpecJob, lin: &mut [f32], cancelled: CancelFn) -> Status {
    SPEC.run(|| backend::spectrogram(j, lin, cancelled))
}
pub fn channel_usable() -> bool {
    CHAN.usable()
}
pub fn channelize(j: &ChanJob, y: &mut [Cf32], cancelled: CancelFn) -> Status {
    if y.is_empty() || j.h.is_empty() {
        return Status::Unavailable;
    }
    CHAN.run(|| backend::channelize(j, y, cancelled))
}
pub fn fft_usable() -> bool {
    FFT.usable()
}
/// The FFTs of `n` points (a power of two) in `d`, one after the other, in place: forward (e^-i)
/// or inverse (e^+i), not scaled.
pub fn fft_batch(d: &mut [Cf32], n: usize, inverse: bool, cancelled: CancelFn) -> Status {
    if n < 2 || !n.is_power_of_two() || d.is_empty() || d.len() % n != 0 {
        return Status::Unavailable;
    }
    FFT.run(|| backend::fft_batch(d, n, inverse, cancelled))
}
pub fn live_usable() -> bool {
    LIVE.usable()
}
/// The rows of a live spectrum. The thread that makes the rows has one: it keeps its queue and
/// its buffers between them. After a failure it starts with new ones.
#[derive(Default)]
pub struct LiveSpectrum(Option<backend::Live>);
impl LiveSpectrum {
    /// `raw`: packed samples in the format `fp`, some times as many as the window has values.
    /// `pw` gets the fftshifted powers of the FFTs, summed.
    pub fn run(&mut self, raw: &[u8], fp: &FormatParams, win: &[f32], pw: &mut [f32]) -> Status {
        let done = LIVE.run(|| {
            if self.0.is_none() {
                self.0 = backend::Live::new();
            }
            self.0.as_mut().map_or(Status::Unavailable, |l| l.run(raw, fp, win, pw))
        });
        if matches!(&done, Status::Failed(f) if !f.out_of_memory) {
            self.0 = None;
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes() {
        for m in [Mode::Auto, Mode::On, Mode::Off] {
            assert_eq!(Mode::parse(m.name().to_uppercase().as_bytes()), Some(m));
        }
        assert_eq!(
            (Mode::parse(b"yes"), Mode::parse(b"0"), Mode::parse(b"maybe")),
            (Some(Mode::On), Some(Mode::Off), None)
        );
    }

    #[test]
    fn waits() {
        let seconds: Vec<u64> = (1..10).map(|n| retry_after(n).as_secs()).collect();
        assert_eq!(seconds, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
    }

    /// The path of a job without the job.
    #[test]
    fn after_a_failure() {
        static P: Path = Path::new("test");
        let failed = |out_of_memory| Status::Failed(Failure { why: "why".into(), out_of_memory });
        let state = || {
            let s = lock(&P.state);
            (s.failures, s.retry_at.is_some(), s.note.clone())
        };
        P.note(&failed(true));
        assert_eq!(state(), (0, false, "test: the GPU ran out of memory; large jobs use the CPU (why)".into()));
        P.note(&failed(false));
        P.note(&failed(false));
        assert_eq!(state(), (2, true, "test: uses the CPU after an error, tries the GPU again in 2 s (why)".into()));
        P.note(&Status::Cancelled);
        assert_eq!(state().0, 2);
        P.note(&Status::Done);
        assert_eq!(state(), (0, false, String::new()));
        // Nothing runs before `init`.
        assert_eq!(P.run(|| panic!("not enabled")), Status::Unavailable);
    }

    #[cfg(not(feature = "gpu"))]
    #[test]
    fn without_a_backend() {
        assert!(init(Mode::On, None).unwrap_err().ends_with("built without GPU support"));
        assert_eq!((init(Mode::Auto, None), enabled(), info().built), (Ok(()), false, false));
        set_enabled(true);
        assert!(!enabled() && !spectrogram_usable());
        assert_eq!(list_devices(), ["none (built without GPU support)"]);
    }
}
