//! The C functions of rust/cpp/gpu_shim.cpp.
use std::ffi::{c_char, c_int, c_void, CStr};
use std::marker::PhantomData;
use std::ptr::NonNull;

use wvt_io::format::{Cf32, FormatParams, SampleFormat};
use wvt_io::iq_file::IqFile;

use crate::{CancelFn, ChanJob, Failure, Info, Limits, SpecJob, Status};
use wvt_common::progress::Progress;

pub const BUILT: bool = true;
pub const NAME: &str = if cfg!(target_os = "macos") { "Metal" } else { "CUDA" };

#[repr(C)]
struct RawInfo {
    available: c_int,
    device: c_int,
    backend: [c_char; 16],
    name: [c_char; 256],
    model: [c_char; 128],
    version: [c_char; 128],
    reason: [c_char; 1024],
}
#[repr(C)]
struct RawFormat {
    fmt: c_int,
    header: i64,
    swap_iq: c_int,
    big_endian: c_int,
}
#[repr(C)]
struct RawFile {
    data: *const u8,
    size: u64,
    samples: i64,
    format: RawFormat,
}
#[repr(C)]
struct RawCall {
    ctx: *mut c_void,
    read: unsafe extern "C" fn(*mut c_void, i64, i64, *mut f32),
    cancelled: unsafe extern "C" fn(*mut c_void) -> c_int,
    progress: unsafe extern "C" fn(*mut c_void, i64),
    oom: c_int,
    err: [c_char; 1024],
}
#[repr(C)]
struct RawSpec {
    s0: f64,
    hop: f64,
    rows: c_int,
    avg: c_int,
    n: c_int,
    cols: c_int,
    win: *const f32,
    norm: f32,
}
#[repr(C)]
struct RawChan {
    in_start: i64,
    out_len: i64,
    frac: f64,
    h: *const f32,
    decim: c_int,
    taps: c_int,
}
#[repr(C)]
#[derive(Default)]
struct RawLimits {
    spec_budget: f64,
    spec_min_input: f64,
    live_max_rate: f64,
    live_min_input: f64,
    chan_min_macs: f64,
    fft_min_points: f64,
    fft_min_size: c_int,
}
/// GpuLiveImpl of the C++ code.
#[repr(C)]
struct RawLive {
    _private: [u8; 0],
}

extern "C" {
    fn wvt_gpu_probe(device: c_int, out: *mut RawInfo);
    fn wvt_gpu_list(out: *mut c_char, size: usize);
    fn wvt_gpu_limits(out: *mut RawLimits);
    fn wvt_gpu_spectrogram(f: *const RawFile, s: *const RawSpec, lin: *mut f32, c: *mut RawCall) -> c_int;
    fn wvt_gpu_channelize(f: *const RawFile, s: *const RawChan, y: *mut f32, c: *mut RawCall) -> c_int;
    fn wvt_gpu_fft(data: *mut f32, n: c_int, batch: c_int, inverse: c_int, c: *mut RawCall) -> c_int;
    fn wvt_gpu_live_create() -> *mut RawLive;
    fn wvt_gpu_live_destroy(live: *mut RawLive);
    fn wvt_gpu_live_run(
        live: *mut RawLive,
        raw: *const u8,
        f: *const RawFormat,
        n: c_int,
        frames: c_int,
        win: *const f32,
        pw: *mut f32,
        c: *mut RawCall,
    ) -> c_int;
}

fn text(s: &[c_char]) -> String {
    // SAFETY: c_char and u8 have the same layout.
    let bytes = unsafe { std::slice::from_raw_parts(s.as_ptr().cast::<u8>(), s.len()) };
    CStr::from_bytes_until_nul(bytes).map(|t| t.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn probe(device: Option<u32>) -> Info {
    let mut r = RawInfo {
        available: 0,
        device: -1,
        backend: [0; 16],
        name: [0; 256],
        model: [0; 128],
        version: [0; 128],
        reason: [0; 1024],
    };
    // SAFETY: the C++ code fills the struct, whose texts it ends with a zero.
    unsafe { wvt_gpu_probe(device.and_then(|d| d.try_into().ok()).unwrap_or(-1), &mut r) };
    Info {
        built: true,
        backend: text(&r.backend),
        available: r.available != 0,
        device: r.device,
        name: text(&r.name),
        model: text(&r.model),
        version: text(&r.version),
        reason: text(&r.reason),
    }
}
pub fn list() -> Vec<String> {
    let mut out: Vec<c_char> = vec![0; 1 << 14];
    // SAFETY: it writes at most this many bytes, with a zero at the end.
    unsafe { wvt_gpu_list(out.as_mut_ptr(), out.len()) };
    text(&out).lines().map(String::from).collect()
}
pub fn limits() -> Limits {
    let mut r = RawLimits::default();
    // SAFETY: it fills the struct.
    unsafe { wvt_gpu_limits(&mut r) };
    Limits {
        spec_budget: r.spec_budget,
        spec_min_input: r.spec_min_input,
        live_max_rate: r.live_max_rate,
        live_min_input: r.live_min_input,
        chan_min_macs: r.chan_min_macs,
        fft_min_points: r.fft_min_points,
        fft_min_size: r.fft_min_size.max(0) as usize,
    }
}

/// What the C++ code calls back while a job runs.
struct Caller<'a> {
    file: Option<(&'a IqFile, FormatParams)>,
    cancelled: CancelFn<'a>,
    progress: Option<&'a Progress>,
}
/// # Safety
/// `ctx` is the `Caller` of the job that runs, and `out` has room for `count` samples.
unsafe extern "C" fn read(ctx: *mut c_void, start: i64, count: i64, out: *mut f32) {
    // SAFETY: see above; a Cf32 is two floats.
    let (c, out) = unsafe {
        let len = usize::try_from(count).unwrap_or(0);
        (&*ctx.cast::<Caller>(), std::slice::from_raw_parts_mut(out.cast::<Cf32>(), len))
    };
    if let Some((file, fp)) = &c.file {
        file.read(fp, start, out);
    }
}
/// # Safety
/// `ctx` is the `Caller` of the job that runs.
unsafe extern "C" fn cancelled(ctx: *mut c_void) -> c_int {
    // SAFETY: see above.
    let c = unsafe { &*ctx.cast::<Caller>() };
    (c.cancelled)().into()
}
/// # Safety
/// `ctx` is the `Caller` of the job that runs.
unsafe extern "C" fn progress(ctx: *mut c_void, n: i64) {
    // SAFETY: see above.
    let c = unsafe { &*ctx.cast::<Caller>() };
    if let Some(p) = c.progress {
        p.add(n);
    }
}

fn never() -> bool {
    false
}
/// Runs a job, and reads what it says about itself.
fn call(caller: &Caller, job: impl FnOnce(*mut RawCall) -> c_int) -> Status {
    let ctx = std::ptr::from_ref(caller).cast_mut().cast::<c_void>();
    let mut c = RawCall { ctx, read, cancelled, progress, oom: 0, err: [0; 1024] };
    match job(&mut c) {
        0 => Status::Done,
        1 => Status::Cancelled,
        2 => Status::Unavailable,
        _ => Status::Failed(Failure { why: text(&c.err), out_of_memory: c.oom != 0 }),
    }
}
fn format(fp: &FormatParams) -> RawFormat {
    let fmt = SampleFormat::ALL.iter().position(|f| *f == fp.fmt).unwrap_or(0) as c_int;
    RawFormat { fmt, header: fp.header_bytes, swap_iq: fp.swap_iq.into(), big_endian: fp.big_endian.into() }
}
/// `None` for a file without samples: there is nothing to give to the GPU.
fn file(f: &IqFile, fp: &FormatParams) -> Option<RawFile> {
    let samples = f.num_samples(fp);
    (samples > 0).then(|| RawFile { data: f.data().as_ptr(), size: f.size_bytes(), samples, format: format(fp) })
}
fn int(v: usize) -> Option<c_int> {
    v.try_into().ok()
}

pub fn spectrogram(j: &SpecJob, lin: &mut [f32], cancelled: CancelFn) -> Status {
    let sizes = (int(j.rows), int(j.avg), int(j.n), int(j.cols), file(j.file, &j.fp));
    let (Some(rows), Some(avg), Some(n), Some(cols), Some(f)) = sizes else { return Status::Unavailable };
    assert!(lin.len() == j.rows * j.cols && j.win.len() == j.n);
    let s = RawSpec { s0: j.s0, hop: j.hop, rows, avg, n, cols, win: j.win.as_ptr(), norm: j.norm };
    let caller = Caller { file: Some((j.file, j.fp)), cancelled, progress: j.progress };
    // SAFETY: the file stays mapped, and the slices have the sizes that the job says.
    call(&caller, |c| unsafe { wvt_gpu_spectrogram(&f, &s, lin.as_mut_ptr(), c) })
}
pub fn channelize(j: &ChanJob, y: &mut [Cf32], cancelled: CancelFn) -> Status {
    let sizes = (int(j.decim), int(j.h.len()), file(j.file, &j.fp));
    let (Some(decim), Some(taps), Some(f)) = sizes else { return Status::Unavailable };
    let s = RawChan { in_start: j.in_start, out_len: y.len() as i64, frac: j.frac, h: j.h.as_ptr(), decim, taps };
    let caller = Caller { file: Some((j.file, j.fp)), cancelled, progress: j.progress };
    // SAFETY: the file stays mapped, and the slices have the sizes that the job says.
    call(&caller, |c| unsafe { wvt_gpu_channelize(&f, &s, y.as_mut_ptr().cast(), c) })
}
pub fn fft_batch(d: &mut [Cf32], n: usize, inverse: bool, cancelled: CancelFn) -> Status {
    let (Some(size), Some(batch)) = (int(n), int(d.len() / n)) else { return Status::Unavailable };
    let caller = Caller { file: None, cancelled, progress: None };
    // SAFETY: `d` has `batch` transforms of `n` points.
    call(&caller, |c| unsafe { wvt_gpu_fft(d.as_mut_ptr().cast(), size, batch, inverse.into(), c) })
}

/// The queue and the buffers of one thread. It stays on that thread.
pub struct Live(NonNull<RawLive>, PhantomData<*mut ()>);
impl Live {
    pub fn new() -> Option<Live> {
        // SAFETY: it has no conditions.
        NonNull::new(unsafe { wvt_gpu_live_create() }).map(|p| Live(p, PhantomData))
    }
    pub fn run(&mut self, raw: &[u8], fp: &FormatParams, win: &[f32], pw: &mut [f32]) -> Status {
        let n = win.len();
        let frames = raw.len() / (n * fp.fmt.bytes()).max(1);
        assert!(pw.len() == n);
        let (Some(size), Some(frames)) = (int(n), int(frames)) else { return Status::Unavailable };
        let (f, caller) = (format(fp), Caller { file: None, cancelled: &never, progress: None });
        // SAFETY: `raw` has `frames` times `n` samples, and `win` and `pw` have `n` values.
        call(&caller, |c| unsafe {
            wvt_gpu_live_run(self.0.as_ptr(), raw.as_ptr(), &f, size, frames, win.as_ptr(), pw.as_mut_ptr(), c)
        })
    }
}
impl Drop for Live {
    fn drop(&mut self) {
        // SAFETY: made by `wvt_gpu_live_create`, and destroyed only here.
        unsafe { wvt_gpu_live_destroy(self.0.as_ptr()) }
    }
}
