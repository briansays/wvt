//! RTL-SDR receivers, through librtlsdr 0.6 or newer. Made for the RTL-SDR Blog v3: an R820T2
//! tuner (24 to 1766 MHz), HF by direct sampling of the Q branch, a bias tee.
use std::ffi::{c_char, c_int, c_uchar, c_void, CStr, CString};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use bstr::BString;
use wvt_common::log_debug;
use wvt_common::num::fmt_si;
use wvt_io::format::SampleFormat;

use crate::device::{check_sample_rate, AtomicF64, Device, DeviceInfo, GainRange, Sink, StreamConfig};

/// `rtlsdr_dev_t`
type Raw = c_void;
type ReadCallback = unsafe extern "C" fn(buf: *mut c_uchar, len: u32, ctx: *mut c_void);

// As in rtl-sdr.h. The functions give 0, or a negative number for an error.
extern "C" {
    fn rtlsdr_get_device_count() -> u32;
    fn rtlsdr_get_device_name(index: u32) -> *const c_char;
    /// Each text has room for 256 bytes.
    fn rtlsdr_get_device_usb_strings(
        index: u32,
        maker: *mut c_char,
        product: *mut c_char,
        serial: *mut c_char,
    ) -> c_int;
    fn rtlsdr_get_index_by_serial(serial: *const c_char) -> c_int;
    fn rtlsdr_open(dev: *mut *mut Raw, index: u32) -> c_int;
    fn rtlsdr_close(dev: *mut Raw) -> c_int;
    fn rtlsdr_set_center_freq(dev: *mut Raw, freq: u32) -> c_int;
    fn rtlsdr_get_center_freq(dev: *mut Raw) -> u32;
    fn rtlsdr_set_freq_correction(dev: *mut Raw, ppm: c_int) -> c_int;
    /// The enum starts at 0 = unknown.
    fn rtlsdr_get_tuner_type(dev: *mut Raw) -> c_int;
    /// The number of gains; writes them, in tenths of a dB, when `gains` is not null.
    fn rtlsdr_get_tuner_gains(dev: *mut Raw, gains: *mut c_int) -> c_int;
    fn rtlsdr_set_tuner_gain(dev: *mut Raw, gain: c_int) -> c_int;
    fn rtlsdr_set_tuner_gain_mode(dev: *mut Raw, manual: c_int) -> c_int;
    fn rtlsdr_set_sample_rate(dev: *mut Raw, rate: u32) -> c_int;
    fn rtlsdr_get_sample_rate(dev: *mut Raw) -> u32;
    fn rtlsdr_set_direct_sampling(dev: *mut Raw, on: c_int) -> c_int;
    fn rtlsdr_reset_buffer(dev: *mut Raw) -> c_int;
    /// Returns after `rtlsdr_cancel_async`, or with an error.
    fn rtlsdr_read_async(dev: *mut Raw, cb: ReadCallback, ctx: *mut c_void, buf_num: u32, buf_len: u32) -> c_int;
    fn rtlsdr_cancel_async(dev: *mut Raw) -> c_int;
    fn rtlsdr_set_bias_tee(dev: *mut Raw, on: c_int) -> c_int;
}

const TUNERS: [&str; 7] = ["unknown tuner", "E4000", "FC0012", "FC0013", "FC2580", "R820T", "R828D"];

struct UsbStrings {
    maker: BString,
    product: BString,
    serial: BString,
}
fn usb_strings(index: u32) -> UsbStrings {
    let mut b = [[0 as c_char; 256]; 3];
    let [maker, product, serial] = &mut b;
    // SAFETY: each text has the room that librtlsdr wants.
    unsafe { rtlsdr_get_device_usb_strings(index, maker.as_mut_ptr(), product.as_mut_ptr(), serial.as_mut_ptr()) };
    let [maker, product, serial] = b.map(|t| {
        // Up to the NUL; all of it if there is none.
        t.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect::<Vec<u8>>().into()
    });
    UsbStrings { maker, product, serial }
}
fn device_count() -> u32 {
    // SAFETY: no arguments.
    unsafe { rtlsdr_get_device_count() }
}
fn index_by_serial(serial: &[u8]) -> Option<u32> {
    let s = CString::new(serial).ok()?;
    // SAFETY: a text with a NUL at its end.
    u32::try_from(unsafe { rtlsdr_get_index_by_serial(s.as_ptr()) }).ok()
}

/// "" is the first device; else a serial number, or an index. Serial numbers come first: many
/// v3 units have "00000001".
fn resolve_index(args: &str) -> Result<u32, String> {
    let count = device_count();
    if count == 0 {
        #[cfg(windows)]
        if crate::usb_driver::stick_lacks_driver() {
            return Err("the RTL-SDR is plugged in, but Windows has no WinUSB driver for it: install that one time \
                        with Zadig (zadig.akeo.ie), then scan again"
                .into());
        }
        return Err("no RTL-SDR found (is it plugged in? on Linux, is dvb_usb_rtl28xxu blacklisted?)".into());
    }
    if args.is_empty() {
        return Ok(0);
    }
    let by_index = || args.parse().ok().filter(|i| *i < count);
    index_by_serial(args.as_bytes())
        .or_else(by_index)
        .ok_or_else(|| format!("no RTL-SDR with serial or index '{args}'"))
}

pub(crate) fn enumerate() -> Vec<DeviceInfo> {
    let one = |i: u32| {
        let UsbStrings { mut product, serial, .. } = usb_strings(i);
        if product.is_empty() {
            // SAFETY: librtlsdr gives a constant text.
            product = unsafe { CStr::from_ptr(rtlsdr_get_device_name(i)) }.to_bytes().into();
        }
        let mut label = format!("RTL-SDR #{i} {product}");
        if !serial.is_empty() {
            label += &format!(" (serial {serial})");
        }
        // The serial number when it is unique: it stays the same in another USB port.
        let unique = !serial.is_empty() && index_by_serial(&serial) == Some(i);
        DeviceInfo {
            driver: "rtlsdr".into(),
            args: if unique { serial.to_string() } else { i.to_string() },
            label,
            product: "RTL-SDR".into(),
            serial: serial.to_string(),
        }
    };
    (0..device_count()).map(one).collect()
}

/// An open device; closed on drop.
struct Handle {
    dev: *mut Raw,
    bias_tee: AtomicBool,
}
// SAFETY: librtlsdr takes calls from any thread. Programs tune and set the gain while
// another thread is in rtlsdr_read_async, and end that from outside; `RtlSdr::control` keeps
// the calls that change the device apart from each other.
unsafe impl Send for Handle {}
// SAFETY: as above.
unsafe impl Sync for Handle {}
impl Handle {
    fn open(index: u32) -> Option<Handle> {
        let mut dev = null_mut();
        // SAFETY: `dev` can be written.
        let r = unsafe { rtlsdr_open(&mut dev, index) };
        (r == 0 && !dev.is_null()).then(|| Handle { dev, bias_tee: AtomicBool::new(false) })
    }
    /// A function that sets a value.
    fn set<T>(&self, f: unsafe extern "C" fn(*mut Raw, T) -> c_int, v: T) -> c_int {
        // SAFETY: the device is open as long as this struct is there.
        unsafe { f(self.dev, v) }
    }
    fn get<T>(&self, f: unsafe extern "C" fn(*mut Raw) -> T) -> T {
        // SAFETY: as above.
        unsafe { f(self.dev) }
    }
    /// The steps of the tuner, in dB.
    fn gains(&self) -> Vec<f64> {
        let n = self.set(rtlsdr_get_tuner_gains, null_mut());
        let mut g = vec![0; n.max(0) as usize];
        if !g.is_empty() {
            self.set(rtlsdr_get_tuner_gains, g.as_mut_ptr());
        }
        g.into_iter().map(|v| f64::from(v) / 10.0).collect()
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        if self.bias_tee.load(Relaxed) {
            self.set(rtlsdr_set_bias_tee, 0); // the amplifier does not stay powered
        }
        self.get(rtlsdr_close);
    }
}

/// What the reading thread uses too.
struct Shared {
    handle: Handle,
    stopping: AtomicBool,
    finished: AtomicBool,
    fatal: Mutex<Option<String>>,
}

pub(crate) struct RtlSdr {
    shared: Arc<Shared>,
    control: Mutex<()>,
    gains: Vec<f64>,
    fc: AtomicF64,
    gain: AtomicF64,
    rate: f64,
    description: BString,
    notes: Vec<String>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl RtlSdr {
    pub fn open(cfg: &StreamConfig) -> Result<RtlSdr, String> {
        let index = resolve_index(&cfg.args)?;
        let handle = Handle::open(index).ok_or_else(|| {
            format!("cannot open RTL-SDR #{index} (in use by another program, or missing udev permissions?)")
        })?;
        let usb = usb_strings(index);
        let tuner = TUNERS.get(handle.get(rtlsdr_get_tuner_type) as usize).unwrap_or(&TUNERS[0]);
        let mut description = BString::from(format!("RTL-SDR ({tuner})"));
        if !usb.serial.is_empty() {
            description.extend_from_slice(b" serial ");
            description.extend_from_slice(&usb.serial);
        }
        let gains = handle.gains();
        log_debug!(
            "rtlsdr",
            "#{index}: {} {} serial '{}', tuner {tuner}, {} gain steps ({:.1}-{:.1} dB)",
            usb.maker,
            usb.product,
            usb.serial,
            gains.len(),
            gains.first().unwrap_or(&0.0),
            gains.last().unwrap_or(&0.0)
        );

        // -2: it has this value already
        if cfg.ppm != 0 && !matches!(handle.set(rtlsdr_set_freq_correction, cfg.ppm), 0 | -2) {
            return Err("cannot set frequency correction".into());
        }
        let mut notes = Vec::new();
        if cfg.direct_sampling != 0 {
            if handle.set(rtlsdr_set_direct_sampling, cfg.direct_sampling) != 0 {
                return Err("cannot enable direct sampling".into());
            }
            let branch = if cfg.direct_sampling == 1 { "I" } else { "Q" };
            notes.push(format!("direct sampling on the {branch} branch (HF, no tuner gain)"));
        }
        if cfg.bias_tee {
            if handle.set(rtlsdr_set_bias_tee, 1) != 0 {
                return Err("cannot enable the bias-tee".into());
            }
            handle.bias_tee.store(true, Relaxed);
        }
        if handle.set(rtlsdr_set_sample_rate, cfg.rate.round() as u32) != 0 {
            return Err(format!("RTL-SDR rejected sample rate {}", fmt_si(cfg.rate, "S/s", 6)));
        }
        let rate = f64::from(handle.get(rtlsdr_get_sample_rate));
        log_debug!("rtlsdr", "sample rate {:.0} S/s requested, {rate:.0} S/s set", cfg.rate);
        notes.extend(check_sample_rate("rtlsdr", rate).ok().flatten());

        let shared = Shared {
            handle,
            stopping: AtomicBool::new(false),
            finished: AtomicBool::new(true),
            fatal: Mutex::default(),
        };
        let d = RtlSdr {
            shared: Arc::new(shared),
            control: Mutex::default(),
            gains,
            fc: AtomicF64::default(),
            gain: AtomicF64::new(cfg.gain),
            rate,
            description,
            notes,
            thread: Mutex::default(),
        };
        d.set_center_freq(cfg.fc)?;
        d.set_gain(cfg.agc, cfg.gain)?;
        Ok(d)
    }
}

/// What `on_samples` gets.
struct Stream<'a> {
    stopping: &'a AtomicBool,
    sink: Box<dyn Sink>,
}
/// # Safety
/// Only for `rtlsdr_read_async`, with a `Stream` as `ctx`.
unsafe extern "C" fn on_samples(buf: *mut c_uchar, len: u32, ctx: *mut c_void) {
    // SAFETY: `ctx` is the Stream of `read`, which waits for rtlsdr_read_async; librtlsdr calls
    // this on one thread, with `len` bytes.
    let (stream, data) = unsafe { (&mut *ctx.cast::<Stream>(), std::slice::from_raw_parts(buf, len as usize & !1)) };
    if !stream.stopping.load(Acquire) {
        stream.sink.data(data);
    }
}
fn read(s: &Shared, sink: Box<dyn Sink>, buf_len: u32) {
    let mut stream = Stream { stopping: &s.stopping, sink };
    // SAFETY: the device is open, and `stream` stays until the function returns.
    let r = unsafe { rtlsdr_read_async(s.handle.dev, on_samples, (&raw mut stream).cast(), 0, buf_len) };
    if !s.stopping.load(Acquire) {
        let error = if r < 0 { format!(" error {r}") } else { String::new() };
        *lock(&s.fatal) = Some(format!("RTL-SDR stopped streaming (unplugged?){error}"));
    }
    s.finished.store(true, Release);
}

impl Device for RtlSdr {
    fn start(&self, sink: Box<dyn Sink>) -> Result<(), String> {
        self.stop();
        let s = self.shared.clone();
        if s.handle.get(rtlsdr_reset_buffer) != 0 {
            return Err("cannot reset the RTL-SDR buffer".into());
        }
        // About 20 ms for each USB transfer, in steps of 16 KiB.
        let want = (self.rate * 2.0 * 0.02) as u32;
        let buf_len = want.next_multiple_of(16384).clamp(16384, 256 * 1024);
        s.finished.store(false, Release);
        log_debug!("rtlsdr", "streaming with {buf_len}-byte USB transfers");
        *lock(&self.thread) = Some(std::thread::spawn(move || read(&s, sink, buf_len)));
        Ok(())
    }
    fn stop(&self) {
        let Some(t) = lock(&self.thread).take() else { return };
        let s = &*self.shared;
        s.stopping.store(true, Release);
        // rtlsdr_cancel_async does nothing before the reading has started: ask until it ends.
        while !s.finished.load(Acquire) && !t.is_finished() {
            s.handle.get(rtlsdr_cancel_async);
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = t.join();
        s.stopping.store(false, Release);
    }
    fn set_center_freq(&self, hz: f64) -> Result<(), String> {
        let _one = lock(&self.control);
        let h = &self.shared.handle;
        if !(0.0..=4.29e9).contains(&hz) || h.set(rtlsdr_set_center_freq, hz.round() as u32) != 0 {
            let hz = fmt_si(hz, "Hz", 9);
            return Err(format!("RTL-SDR cannot tune to {hz} (the v3 covers 24-1766 MHz, HF with direct sampling)"));
        }
        self.fc.set(h.get(rtlsdr_get_center_freq).into());
        Ok(())
    }
    fn set_gain(&self, agc: bool, db: f64) -> Result<(), String> {
        let _one = lock(&self.control);
        let h = &self.shared.handle;
        if h.set(rtlsdr_set_tuner_gain_mode, c_int::from(!agc)) != 0 {
            return Err(if agc { "cannot enable automatic gain" } else { "cannot set manual gain mode" }.into());
        }
        if agc {
            return Ok(());
        }
        let off = |g: &f64| (g - db).abs();
        let best = self.gains.iter().copied().min_by(|a, b| off(a).total_cmp(&off(b))).unwrap_or(db);
        if h.set(rtlsdr_set_tuner_gain, (best * 10.0).round() as c_int) != 0 {
            return Err("cannot set gain".into());
        }
        self.gain.set(best);
        if off(&best) > 0.05 {
            log_debug!("rtlsdr", "gain {db:.1} dB requested, nearest tuner step {best:.1} dB");
        }
        Ok(())
    }
    fn center_freq(&self) -> f64 {
        self.fc.get()
    }
    fn sample_rate(&self) -> f64 {
        self.rate
    }
    fn format(&self) -> SampleFormat {
        SampleFormat::Cu8
    }
    fn gain(&self) -> f64 {
        self.gain.get()
    }
    fn gain_range(&self) -> GainRange {
        GainRange {
            min: *self.gains.first().unwrap_or(&0.0),
            max: *self.gains.last().unwrap_or(&49.6),
            step: 0.1,
            steps: self.gains.clone(),
            ..Default::default()
        }
    }
    fn description(&self) -> BString {
        self.description.clone()
    }
    fn notes(&self) -> Option<String> {
        (!self.notes.is_empty()).then(|| self.notes.join("; "))
    }
    fn fatal_error(&self) -> Option<String> {
        lock(&self.shared.fatal).clone()
    }
}
impl Drop for RtlSdr {
    fn drop(&mut self) {
        self.stop();
    }
}
