//! The radios for the C++ program (`rust/cpp/radio.cpp`).
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Arc;

use bstr::BString;
use wvt_live::device::{self, Device, DeviceInfo, Sink, StreamConfig};

use crate::net_abi::{error, finish, flat};
use crate::wire::{In, Wire};
use crate::{answer, guard, slice, WvtBuf};

/// The device of a C++ object.
pub struct Radio(Arc<dyn Device>);

impl Wire for StreamConfig {
    fn put(&self, _: &mut Vec<u8>) {
        unreachable!("only C++ sends it")
    }
    fn get(i: &mut In) -> Option<Self> {
        Some(StreamConfig {
            driver: i.get()?,
            args: i.get()?,
            fc: i.get()?,
            rate: i.get()?,
            agc: i.get()?,
            gain: i.get()?,
            antenna: i.get()?,
            bandwidth: i.get()?,
            channel: i.get()?,
            reference: i.get()?,
            bias_tee: i.get()?,
            direct_sampling: i.get()?,
            ppm: i.get()?,
            bb_atten: i.get()?,
            bb_amp: i.get()?,
            ext_ref: i.get()?,
            ..Default::default()
        })
    }
}

/// Where C++ takes the stream, on the thread of the device.
#[repr(C)]
pub struct WvtSink {
    context: *mut c_void,
    data: unsafe extern "C" fn(*mut c_void, samples: *const u8, bytes: usize),
    /// `lost` < 0: the number is unknown.
    gap: unsafe extern "C" fn(*mut c_void, lost: i64, why: *const u8, len: usize),
    retune: unsafe extern "C" fn(*mut c_void, fc: f64),
}
// SAFETY: the caller of `wvt_rust_radio_start` promises that the functions can run on the
// thread of the device.
unsafe impl Send for WvtSink {}
impl Sink for WvtSink {
    fn data(&mut self, samples: &[u8]) {
        // SAFETY: as above; the samples stay during the call.
        unsafe { (self.data)(self.context, samples.as_ptr(), samples.len()) }
    }
    fn gap(&mut self, lost: Option<i64>, why: &str) {
        // SAFETY: as above.
        unsafe { (self.gap)(self.context, lost.unwrap_or(-1), why.as_ptr(), why.len()) }
    }
    fn retune(&mut self, fc: f64) {
        // SAFETY: as above.
        unsafe { (self.retune)(self.context, fc) }
    }
}

/// Null: `why` tells the reason.
///
/// # Safety
/// `config` points to `len` bytes; `why` can be written.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_radio_open(config: *const u8, len: usize, why: *mut WvtBuf) -> *mut Radio {
    // SAFETY: the caller's promise.
    let mut i = In(unsafe { slice(config, len) });
    let r = guard(|| match i.get::<StreamConfig>() {
        Some(cfg) if i.0.is_empty() => device::open_driver(&cfg),
        _ => Err("internal error: the device settings do not fit".into()),
    });
    match flat(r) {
        Ok(d) => Box::into_raw(Box::new(Radio(d))),
        Err(e) => {
            // SAFETY: the caller's promise.
            unsafe { why.write(error(&e)) };
            null_mut()
        }
    }
}
/// Stops it too.
///
/// # Safety
/// `d` came from `wvt_rust_radio_open` and nothing uses it any more.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_radio_close(d: *mut Radio) {
    // SAFETY: the caller's promise.
    let d = unsafe { Box::from_raw(d) };
    let _ = guard(|| {
        d.0.stop();
        drop(d);
    });
}
/// # Safety
/// `d` is an open radio, `why` can be written, and the functions of `sink` can be called from
/// another thread until the radio stops.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_radio_start(d: *const Radio, sink: WvtSink, why: *mut WvtBuf) -> bool {
    // SAFETY: the caller's promise.
    let d = unsafe { &*d };
    let r = flat(guard(|| d.0.start(Box::new(sink))));
    // SAFETY: the caller's promise.
    unsafe { finish(r, &mut (), why) }
}
/// # Safety
/// `d` is an open radio.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_radio_stop(d: *const Radio) {
    // SAFETY: the caller's promise.
    let d = unsafe { &*d };
    let _ = guard(|| d.0.stop());
}
/// # Safety
/// `d` is an open radio, `why` can be written.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_radio_tune(d: *const Radio, hz: f64, why: *mut WvtBuf) -> bool {
    // SAFETY: the caller's promise.
    let d = unsafe { &*d };
    let r = flat(guard(|| d.0.set_center_freq(hz)));
    // SAFETY: the caller's promise.
    unsafe { finish(r, &mut (), why) }
}
/// # Safety
/// `d` is an open radio, `why` can be written.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_radio_gain(d: *const Radio, agc: bool, db: f64, why: *mut WvtBuf) -> bool {
    // SAFETY: the caller's promise.
    let d = unsafe { &*d };
    let r = flat(guard(|| d.0.set_gain(agc, db)));
    // SAFETY: the caller's promise.
    unsafe { finish(r, &mut (), why) }
}
/// # Safety
/// `d` is an open radio.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_radio_fc(d: *const Radio) -> f64 {
    // SAFETY: the caller's promise.
    unsafe { &*d }.0.center_freq()
}
/// # Safety
/// `d` is an open radio.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_radio_rate(d: *const Radio) -> f64 {
    // SAFETY: the caller's promise.
    unsafe { &*d }.0.sample_rate()
}
/// # Safety
/// `d` is an open radio.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_radio_format(d: *const Radio) -> i32 {
    // SAFETY: the caller's promise.
    unsafe { &*d }.0.format() as i32
}
/// # Safety
/// `d` is an open radio.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_radio_marks_retunes(d: *const Radio) -> bool {
    // SAFETY: the caller's promise.
    unsafe { &*d }.0.marks_retunes()
}
/// The description, the notes and the reason why the stream stopped.
///
/// # Safety
/// `d` is an open radio.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_radio_texts(d: *const Radio) -> WvtBuf {
    // SAFETY: the caller's promise.
    let d = &*unsafe { &*d }.0;
    message(|o| (d.description(), d.notes().unwrap_or_default(), d.fatal_error().unwrap_or_default()).put(o))
}
/// # Safety
/// `d` is an open radio.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_radio_gains(d: *const Radio) -> WvtBuf {
    // SAFETY: the caller's promise.
    let g = unsafe { &*d }.0.gain_range();
    message(|o| ((g.min, g.max, g.step), g.steps, g.agc, g.unit == "dBm").put(o))
}
/// The attached devices of a driver.
///
/// # Safety
/// `driver` points to `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_radio_list(driver: *const u8, len: usize) -> WvtBuf {
    // SAFETY: the caller's promise.
    let driver = BString::from(unsafe { slice(driver, len) }).to_string();
    let list = guard(|| device::attached(&driver)).unwrap_or_default();
    message(|o| {
        list.len().put(o);
        for DeviceInfo { driver, args, label, product, serial } in list {
            [driver, args, label, product, serial].put(o);
        }
    })
}
fn message(write: impl FnOnce(&mut Vec<u8>)) -> WvtBuf {
    let mut b = Vec::new();
    write(&mut b);
    answer(0, &b)
}
