//! The C ABI of the Rust port (`rust/cpp/wvt_rust.h`). It exists only as long
//! as C++ and Rust modules are linked together, until the cutover.
pub mod analysis_ops;
mod dsp_ops;
mod net_abi;
mod net_ops;
mod net_wire;
mod ops;
mod radio_abi;
mod siggen_ops;
pub mod wire;

use bstr::BStr;
use ops::Failure;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::{null_mut, slice_from_raw_parts_mut};
use std::sync::atomic::AtomicBool;
use std::sync::OnceLock;
use wvt_common::log::{self, Level};
use wvt_io::format::{decode, encode, Cf32, FormatParams, SampleFormat};
use wvt_io::iq_file::IqFile;

/// An answer. Free it with `wvt_rust_free`.
#[repr(C)]
pub struct WvtBuf {
    /// A byte for the outcome (0 = the result follows, 1 = an error text, 2 =
    /// a mistake in wvt, with a text), then the message.
    data: *mut u8,
    len: usize,
}

fn answer(outcome: u8, message: &[u8]) -> WvtBuf {
    let b: Box<[u8]> = [&[outcome], message].concat().into();
    WvtBuf { len: b.len(), data: Box::into_raw(b).cast() }
}

/// # Safety
/// `p` points to `len` values that nothing changes during `'a`, or `len` is 0.
unsafe fn slice<'a, T>(p: *const T, len: usize) -> &'a [T] {
    if len == 0 {
        return &[];
    }
    // SAFETY: as this function's own rule.
    unsafe { std::slice::from_raw_parts(p, len) }
}

/// # Safety
/// `p` points to `len` values that nothing else uses during `'a`, or `len` is 0.
unsafe fn slice_mut<'a, T>(p: *mut T, len: usize) -> &'a mut [T] {
    if len == 0 {
        return &mut [];
    }
    // SAFETY: as this function's own rule.
    unsafe { std::slice::from_raw_parts_mut(p, len) }
}

/// A panic must not go through C++ code. It is a bug in wvt, and the panic
/// message is already on stderr.
fn guard<T>(f: impl FnOnce() -> T) -> Result<T, &'static [u8]> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|_| &b"a Rust module panicked"[..])
}

/// # Safety
/// `request` points to `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_call(op: u32, request: *const u8, len: usize) -> WvtBuf {
    // SAFETY: the caller's promise.
    let request = unsafe { slice(request, len) };
    match guard(|| ops::call(op, request)) {
        Ok(Ok(message)) => answer(0, &message),
        Ok(Err(Failure::Error(e))) => answer(1, e.as_bytes()),
        Ok(Err(Failure::BadRequest)) => answer(2, format!("bad request for Rust function {op}").as_bytes()),
        Err(e) => answer(2, e),
    }
}

/// # Safety
/// `b` came from this library and was not freed before.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_free(b: WvtBuf) {
    // SAFETY: `answer` made it from a boxed slice of this length.
    drop(unsafe { Box::from_raw(slice_from_raw_parts_mut(b.data, b.len)) });
}

type LogFn = extern "C" fn(level: i32, part: *const u8, part_len: usize, text: *const u8, text_len: usize);
static LOG: OnceLock<LogFn> = OnceLock::new();

/// Sends the log lines of the Rust modules to C++. The first call counts.
#[no_mangle]
pub extern "C" fn wvt_rust_set_log(f: LogFn) {
    fn forward(level: Level, part: &str, text: &str) {
        if let Some(f) = LOG.get() {
            f(level as i32, part.as_ptr(), part.len(), text.as_ptr(), text.len());
        }
    }
    if LOG.set(f).is_ok() {
        log::set_forward(Some(forward));
    }
}

/// How to read samples, with plain C types.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WvtFormat {
    fmt: i32,
    swap_iq: bool,
    big_endian: bool,
    header_bytes: i64,
}

impl WvtFormat {
    fn params(self) -> FormatParams {
        // A number that is no format reads as cf32, as in C++.
        let fmt = SampleFormat::ALL.get(self.fmt as usize).copied().unwrap_or_default();
        FormatParams { fmt, header_bytes: self.header_bytes, swap_iq: self.swap_iq, big_endian: self.big_endian }
    }
}

/// # Safety
/// `src` holds `count` packed samples of the format, and `out` has room for `count` complex floats.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_decode(f: WvtFormat, src: *const u8, count: usize, out: *mut Cf32) {
    let fp = f.params();
    // SAFETY: the caller's promise. std::complex<float> is two floats.
    let (src, out) = unsafe { (slice(src, count * fp.fmt.bytes()), slice_mut(out, count)) };
    let _ = guard(|| decode(&fp, src, out));
}

/// # Safety
/// `src` holds `count` complex floats, and `out` has room for `count` packed samples of the format.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_encode(fmt: i32, src: *const Cf32, count: usize, out: *mut u8) {
    let fmt = WvtFormat { fmt, swap_iq: false, big_endian: false, header_bytes: 0 }.params().fmt;
    // SAFETY: the caller's promise.
    let (src, out) = unsafe { (slice(src, count), slice_mut(out, count * fmt.bytes())) };
    let _ = guard(|| {
        let mut b = Vec::new();
        for (src, out) in src.chunks(4096).zip(out.chunks_mut(4096 * fmt.bytes())) {
            b.clear();
            encode(fmt, src, &mut b);
            out.copy_from_slice(&b);
        }
    });
}

/// What the C++ class keeps of an open file.
#[repr(C)]
pub struct WvtIqFile {
    /// Null: the file did not open, and `error` says why.
    handle: *mut IqFile,
    data: *const u8,
    size: u64,
    data_end: u64,
    error: WvtBuf,
}

/// # Safety
/// `path` points to `len` bytes. `truncated` is a C++ `std::atomic<bool>` that
/// stays in place until `wvt_rust_iq_close`.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_iq_open(path: *const u8, len: usize, truncated: *const AtomicBool) -> WvtIqFile {
    // SAFETY: the caller's promise. The flag is used only by the IqFile, so not after the close.
    let (path, truncated) = unsafe { (slice(path, len), &*truncated) };
    match guard(|| IqFile::open_with_flag(path, truncated)) {
        Ok(Ok(f)) => {
            let (data, size, data_end) = (f.data().as_ptr(), f.size_bytes(), f.data_end());
            let error = WvtBuf { data: null_mut(), len: 0 };
            WvtIqFile { handle: Box::into_raw(Box::new(f)), data, size, data_end, error }
        }
        failed => {
            let error = match failed {
                Ok(Err(e)) => answer(1, e.as_bytes()),
                _ => answer(2, format!("cannot open '{}'", BStr::new(path)).as_bytes()),
            };
            WvtIqFile { handle: null_mut(), data: null_mut(), size: 0, data_end: 0, error }
        }
    }
}

/// # Safety
/// `f` came from `wvt_rust_iq_open` and nothing uses it any more.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_iq_close(f: *mut IqFile) {
    if !f.is_null() {
        // SAFETY: the caller's promise.
        drop(unsafe { Box::from_raw(f) });
    }
}

/// # Safety
/// `f` is an open file.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_iq_num_samples(f: *const IqFile, fp: WvtFormat) -> i64 {
    // SAFETY: the caller's promise.
    unsafe { &*f }.num_samples(&fp.params())
}

/// # Safety
/// `f` is an open file, and `out` has room for `count` complex floats.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_iq_read(f: *const IqFile, fp: WvtFormat, start: i64, count: usize, out: *mut Cf32) {
    // SAFETY: the caller's promise.
    let (f, out) = unsafe { (&*f, slice_mut(out, count)) };
    let _ = guard(|| f.read(&fp.params(), start, out));
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire::Wire;
    use wvt_common::json::Json;
    use wvt_io::session::Session;
    use wvt_siggen::params::WaveformParams;

    fn call(op: u32, request: impl Wire) -> (u8, Vec<u8>) {
        let mut b = Vec::new();
        request.put(&mut b);
        // SAFETY: a slice of this test; the answer is copied, then freed once.
        unsafe {
            let a = wvt_rust_call(op, b.as_ptr(), b.len());
            let copy = slice(a.data, a.len).to_vec();
            wvt_rust_free(a);
            (copy[0], copy[1..].to_vec())
        }
    }

    #[test]
    fn calls() {
        let (ok, m) = call(1, String::from("{\"a\": [1, null]}"));
        let v: Json = wire::In(&m).get().unwrap();
        assert_eq!((ok, wvt_common::json::write(&v).to_string()), (0, "{\"a\": [1, null]}".into()));
        let (failed, m) = call(1, String::from("{"));
        assert!(failed == 1 && m.ends_with(b"at line 1:2"), "{}", BStr::new(&m));
        assert_eq!(call(1, true).0, 2, "a message that is too short");
        assert_eq!(call(999, true).0, 2);
    }

    #[test]
    fn structs_round_trip() {
        fn check<T: Wire + PartialEq + std::fmt::Debug>(v: T) {
            let mut b = Vec::new();
            v.put(&mut b);
            let mut i = wire::In(&b);
            assert_eq!(i.get::<T>().unwrap(), v);
            assert!(i.0.is_empty());
            assert!((0..b.len()).step_by(7).all(|n| wire::In(&b[..n]).get::<T>().is_none()));
        }
        check(Session::default());
        check(WaveformParams::default());
        check(wvt_io::bluefile::Header::default());
        check(wvt_io::meta::FileMeta { rate: Some(1.0), annotations: vec![Default::default()], ..Default::default() });
    }
}
