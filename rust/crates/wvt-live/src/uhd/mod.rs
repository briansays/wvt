//! USRP radios, through UHD's C API: the B2xx on USB, and the N3xx, X3xx and X4xx on the
//! network. The limits (frequency, rate, gain, bandwidth, antennas, channels) come from the
//! device. One channel at a time.
//!
//! A program can open a device only once, so the receiver and the transmitter share its handle:
//! the first one opens it, the last one closes it.
mod api;
mod rx;
mod tx;

use std::ffi::{c_char, CStr, CString};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};

use bstr::{BStr, BString, ByteSlice};
use wvt_common::num::fmt_si;
use wvt_common::{log_debug, log_info, log_warn};

use crate::device::{DeviceInfo, GainRange};
use api::*;
pub(crate) use rx::UhdRx;
pub(crate) use tx::UhdTx;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
/// For the library, up to the first 0.
fn c_text(s: &[u8]) -> CString {
    CString::new(s.split(|b| *b == 0).next().unwrap_or_default()).unwrap_or_default()
}
/// The text in a buffer that the library filled; it can be full, without a 0 at the end.
fn buffer_text(b: &[u8]) -> String {
    b[..b.find_byte(0).unwrap_or(b.len())].to_str_lossy().into_owned()
}

/// `what` failed: adds the last error of UHD, on one line.
fn failed(what: impl std::fmt::Display) -> String {
    let mut b = [0u8; 1024];
    // SAFETY: the buffer has this size.
    unsafe { uhd_get_last_error(b.as_mut_ptr().cast(), b.len()) };
    let text = buffer_text(&b);
    let space = |c: char| c.is_ascii_whitespace() || c == '\x0b';
    let words: Vec<&str> = text.split(space).filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        what.to_string()
    } else {
        format!("{what}: {}", words.join(" "))
    }
}
fn check(r: Error, what: impl FnOnce() -> String) -> Result<(), String> {
    if r == 0 {
        Ok(())
    } else {
        Err(failed(what()))
    }
}

/// An object of UHD, which frees it.
struct Object {
    h: Handle,
    free: unsafe extern "C" fn(*mut Handle) -> Error,
}
// SAFETY: the objects of UHD belong to no thread. `Object` is not `Sync`.
unsafe impl Send for Object {}
impl Object {
    fn new(
        make: impl FnOnce(*mut Handle) -> Error,
        free: unsafe extern "C" fn(*mut Handle) -> Error,
    ) -> Option<Object> {
        let mut h = null_mut();
        (make(&mut h) == 0).then_some(Object { h, free })
    }
}
impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: from the function that belongs to `free`, once.
        unsafe { (self.free)(&mut self.h) };
    }
}

/// The list that a call of UHD gives; empty when it fails.
fn list(get: impl FnOnce(*mut Handle) -> Error) -> Vec<String> {
    // SAFETY: the handle can be written, here and below.
    let Some(mut v) = Object::new(|h| unsafe { uhd_string_vector_make(h) }, uhd_string_vector_free) else {
        return Vec::new();
    };
    if get(&mut v.h) != 0 {
        return Vec::new();
    }
    let mut n = 0;
    // SAFETY: the list is open.
    unsafe { uhd_string_vector_size(v.h, &mut n) };
    let at = |i| {
        let mut b = [0u8; 256];
        // SAFETY: as above; the buffer has this size.
        unsafe { uhd_string_vector_at(v.h, i, b.as_mut_ptr().cast(), b.len()) };
        buffer_text(&b)
    };
    (0..n).map(at).collect()
}
/// The lowest value, the highest one, and the step of a range; `None` when the call fails.
fn range(get: impl FnOnce(Handle) -> Error) -> Option<(f64, f64, f64)> {
    // SAFETY: the handle can be written.
    let m = Object::new(|h| unsafe { uhd_meta_range_make(h) }, uhd_meta_range_free)?;
    if get(m.h) != 0 {
        return None;
    }
    let (mut min, mut max, mut step) = (0.0, 0.0, 1.0);
    // SAFETY: the range is open; the values can be written.
    unsafe {
        uhd_meta_range_start(m.h, &mut min);
        uhd_meta_range_stop(m.h, &mut max);
        uhd_meta_range_step(m.h, &mut step);
    }
    Some((min, max, step))
}
fn span(get: impl FnOnce(Handle) -> Error) -> (f64, f64) {
    range(get).map_or((0.0, 0.0), |r| (r.0, r.1))
}
fn gain_range(get: impl FnOnce(Handle) -> Error, agc: bool) -> GainRange {
    let (min, max, step) = range(get).unwrap_or((0.0, 0.0, 1.0));
    GainRange { min, max, step, agc, ..Default::default() }
}
fn within(v: f64, g: &GainRange) -> f64 {
    v.max(g.min).min(g.max)
}

fn known((min, max): (f64, f64)) -> bool {
    max > 0.0 && max >= min
}
fn range_text(r: (f64, f64), unit: &str) -> Option<String> {
    known(r).then(|| format!("{} - {}", fmt_si(r.0, unit, 4), fmt_si(r.1, unit, 4)))
}
fn join(all: &[String]) -> String {
    if all.is_empty() {
        "?".into()
    } else {
        all.join(", ")
    }
}

/// "type=b200,serial=31A2B3C": names and values.
fn parse_args(args: &str) -> impl Iterator<Item = (&str, &str)> {
    args.split(',').filter(|kv| !kv.is_empty()).map(|kv| kv.split_once('=').unwrap_or((kv, "")))
}

/// A line of a device search.
fn device_info(found: &str) -> DeviceInfo {
    let get = |name| parse_args(found).filter(|kv| kv.0 == name).last().map_or("", |kv| kv.1);
    let (kind, address, serial, name) = (get("type"), get("addr"), get("serial"), get("name"));
    let product = [get("product"), kind, "USRP"].into_iter().find(|p| !p.is_empty()).unwrap_or_default();
    // A network device by its address, because UHD would search every interface for a serial
    // number.
    let args = match (address, serial) {
        ("", "") => found.to_string(),
        ("", s) => format!("serial={s}"),
        (a, _) => format!("addr={a}"),
    };
    let numbered = if serial.is_empty() { String::new() } else { format!("serial {serial}") };
    let detail: Vec<&str> = [address, &numbered, name].into_iter().filter(|d| !d.is_empty()).collect();
    let detail = if detail.is_empty() { String::new() } else { format!(" ({})", detail.join(", ")) };
    DeviceInfo {
        driver: "uhd".into(),
        args,
        label: format!("USRP {product}{detail}"),
        product: product.into(),
        serial: serial.into(),
    }
}

/// A search and an open both look for the devices, one at a time.
static FIND: Mutex<()> = Mutex::new(());

/// USB and network devices. The search on the network takes about half a second.
pub(crate) fn enumerate() -> Vec<DeviceInfo> {
    let _one = lock(&FIND);
    // SAFETY: the text ends with a 0, and the handle is open.
    let found = list(|v| unsafe { uhd_usrp_find(c"".as_ptr(), v) });
    let info = |f: &String| {
        let d = device_info(f);
        log_debug!("uhd", "found {f} -> {}", d.args);
        d
    };
    found.iter().map(info).collect()
}

#[derive(Default)]
struct Open {
    usrp: Weak<Usrp>,
    /// Handles that are not freed yet: a new one must wait for them.
    alive: u32,
}
static OPEN: Mutex<Open> = Mutex::new(Open { usrp: Weak::new(), alive: 0 });
static CLOSED: Condvar = Condvar::new();

/// The open device.
struct Usrp {
    h: Handle,
    args: String,
    serial: String,
    product: String,
    /// The clock and time source that was set.
    reference: Mutex<BString>,
    /// The B2xx: on USB, and one clock gives the rates of both ways.
    usb: bool,
    rx_users: AtomicU32,
    tx_users: AtomicU32,
}
// SAFETY: a multi_usrp can be used from several threads: one receives, one sends, and others
// change the settings.
unsafe impl Send for Usrp {}
// SAFETY: as above.
unsafe impl Sync for Usrp {}
impl Drop for Usrp {
    fn drop(&mut self) {
        // SAFETY: the last user is gone.
        unsafe { uhd_usrp_free(&mut self.h) };
        lock(&OPEN).alive -= 1;
        CLOSED.notify_all();
    }
}

impl Usrp {
    /// The open device, unless `args` names another serial number; else opens it.
    fn acquire(args: &str) -> Result<Arc<Usrp>, String> {
        let mut open = lock(&OPEN);
        if let Some(u) = open.usrp.upgrade() {
            // Without the lock: if this is the last reference, its drop takes it.
            drop(open);
            let serial = parse_args(args).filter(|kv| kv.0 == "serial").last();
            if args == u.args || serial.is_none_or(|kv| kv.1 == u.serial) {
                log_debug!("uhd", "sharing the open USRP {} for '{args}'", u.serial);
                return Ok(u);
            }
            return Err(format!("USRP {} is already open in this wvt (one USRP at a time)", u.serial));
        }
        while open.alive > 0 {
            open = CLOSED.wait(open).unwrap_or_else(PoisonError::into_inner);
        }
        log_info!("uhd", "opening USRP '{args}' (loading the FPGA image can take a few seconds)");
        let mut h = null_mut();
        let made = {
            let _one = lock(&FIND);
            // SAFETY: the handle can be written; the text ends with a 0.
            unsafe { uhd_usrp_make(&mut h, c_text(args.as_bytes()).as_ptr()) }
        };
        check(made, || format!("cannot open USRP '{args}'")).map_err(|e| {
            format!(
                "{e} (USB: is it plugged in, with FPGA images from uhd_images_downloader and, on Linux, UHD's udev \
                 rule? network: is addr= right, and does uhd_find_devices see it?)"
            )
        })?;
        open.alive += 1;
        let mut serial = String::new();
        let mut info = RxInfo::default();
        let mut name = [0u8; 128];
        // SAFETY: the device is open, the values can be written, and the buffer has this size.
        // The texts of `info` are valid until they are freed.
        unsafe {
            if uhd_usrp_get_rx_info(h, 0, &mut info) == 0 {
                if !info.mboard_serial.is_null() {
                    serial = CStr::from_ptr(info.mboard_serial).to_string_lossy().into_owned();
                }
                uhd_usrp_rx_info_free(&mut info);
            }
            if uhd_usrp_get_mboard_name(h, 0, name.as_mut_ptr().cast(), name.len()) != 0 {
                name[0] = 0;
            }
        }
        let product = buffer_text(&name);
        let usb = product.starts_with("B2");
        log_info!("uhd", "USRP {product} open, serial {serial} ({})", if usb { "USB" } else { "network" });
        let u = Arc::new(Usrp {
            h,
            args: args.into(),
            serial,
            product,
            reference: Mutex::default(),
            usb,
            rx_users: AtomicU32::new(0),
            tx_users: AtomicU32::new(0),
        });
        open.usrp = Arc::downgrade(&u);
        Ok(u)
    }

    /// The clock and time source belong to the device: both ways have the same.
    fn set_reference(&self, name: &BStr) -> Result<(), String> {
        let mut now = lock(&self.reference);
        if name.is_empty() || *now == name {
            return Ok(());
        }
        let c = c_text(name);
        // SAFETY: the device is open, here and below; the text ends with a 0.
        check(unsafe { uhd_usrp_set_clock_source(self.h, c.as_ptr(), 0) }, || {
            format!("cannot use clock source '{name}'")
        })?;
        // Not every device has the same time sources.
        // SAFETY: as above.
        if unsafe { uhd_usrp_set_time_source(self.h, c.as_ptr(), 0) } != 0 {
            log_warn!("uhd", "{}", failed(format_args!("time source '{name}' not set")));
        }
        *now = name.into();
        log_info!("uhd", "clock and time reference: {name}");
        Ok(())
    }

    /// The number of channels, when `channel` is one of them.
    fn channels(&self, channel: i32, transmit: bool) -> Result<usize, String> {
        let (get, way): (unsafe extern "C" fn(_, _) -> _, _) = if transmit {
            (uhd_usrp_get_tx_num_channels, "transmit")
        } else {
            (uhd_usrp_get_rx_num_channels, "receive")
        };
        let mut n = 1usize;
        // SAFETY: the device is open; the value can be written.
        unsafe { get(self.h, &mut n) };
        if usize::try_from(channel).is_ok_and(|c| c < n) {
            return Ok(n);
        }
        let s = if n == 1 { "" } else { "s" };
        Err(format!("this USRP has {n} {way} channel{s} (0 to {}), not {channel}", n as i64 - 1))
    }

    fn describe(&self, channel: usize, channels: usize) -> BString {
        let serial = if self.serial.is_empty() { String::new() } else { format!(" serial {}", self.serial) };
        let channel = if channels > 1 { format!(" channel {channel}") } else { String::new() };
        format!("USRP {}{serial}{channel}", self.product).into()
    }
}

/// Counts a user of the device while it lives.
struct Seat {
    usrp: Arc<Usrp>,
    transmits: bool,
}
impl Seat {
    fn count(&self) -> &AtomicU32 {
        if self.transmits {
            &self.usrp.tx_users
        } else {
            &self.usrp.rx_users
        }
    }
    fn new(usrp: Arc<Usrp>, transmits: bool) -> Seat {
        let s = Seat { usrp, transmits };
        s.count().fetch_add(1, Relaxed);
        s
    }
}
impl Drop for Seat {
    fn drop(&mut self) {
        self.count().fetch_sub(1, Relaxed);
    }
}

type SetFreq = unsafe extern "C" fn(Handle, *mut TuneRequest, usize, *mut TuneResult) -> Error;
/// UHD chooses the LO and the shift in the FPGA.
fn tune(h: Handle, set: SetFreq, hz: f64, channel: usize) -> (Error, TuneResult) {
    let mut request = TuneRequest {
        target_freq: hz,
        rf_freq_policy: TUNE_AUTO,
        rf_freq: 0.0,
        dsp_freq_policy: TUNE_AUTO,
        dsp_freq: 0.0,
        args: c"".as_ptr().cast_mut(),
    };
    let mut result = TuneResult::default();
    // SAFETY: the device is open, and UHD only reads the request.
    let r = unsafe { set(h, &mut request, channel, &mut result) };
    (r, result)
}

type GetStream = unsafe extern "C" fn(Handle, *mut StreamArgs, Handle) -> Error;
/// Connects a streamer to a channel, with 16 bits per number on the wire.
fn connect(h: Handle, get: GetStream, streamer: &Object, cpu_format: &CStr, mut channel: usize) -> Error {
    let text = |s: &CStr| s.as_ptr().cast_mut() as *mut c_char;
    let mut args = StreamArgs {
        cpu_format: text(cpu_format),
        otw_format: text(c"sc16"),
        args: text(c""),
        channel_list: &mut channel,
        n_channels: 1,
    };
    // SAFETY: the device and the streamer are open, and UHD only reads the arguments.
    unsafe { get(h, &mut args, streamer.h) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cases of tools/device_check.cpp.
    #[test]
    fn found_devices() {
        for (found, args, label, serial) in [
            (
                "type=b200,name=MyB205,serial=31A2B3C,product=B205mini",
                "serial=31A2B3C",
                "USRP B205mini (serial 31A2B3C, MyB205)",
                "31A2B3C",
            ),
            (
                "type=x300,addr=192.168.40.2,fpga=HG,name=,serial=3150ABC,product=X310",
                "addr=192.168.40.2",
                "USRP X310 (192.168.40.2, serial 3150ABC)",
                "3150ABC",
            ),
            ("type=usrp2,addr=192.168.10.3", "addr=192.168.10.3", "USRP usrp2 (192.168.10.3)", ""),
            ("type=b200", "type=b200", "USRP b200", ""),
            ("", "", "USRP USRP", ""),
        ] {
            let d = device_info(found);
            assert_eq!((d.args.as_str(), d.label.as_str(), d.serial.as_str()), (args, label, serial), "{found}");
        }
        let all: Vec<_> = parse_args("serial=31A2B3C,,recv_frame_size,a=b=c").collect();
        assert_eq!(all, [("serial", "31A2B3C"), ("recv_frame_size", ""), ("a", "b=c")]);
    }
}
