//! Signal Hound BB60 receivers, through bb_api of the Signal Hound SDK. Made for the BB60D;
//! the BB60C and the BB60A work too: 9 kHz to 6.4 GHz, I/Q at 40 MS/s divided by a power of 2,
//! up to 27 MHz of bandwidth.
//!
//! The BB60 has no gain: a reference level (the strongest input to expect, in dBm) selects the
//! attenuator and the amplifier, unless both are set by hand. Settings count only from the
//! start of the stream, so a retune or another level stops the stream and starts it again. The
//! retune is marked between the old samples and the new ones.
use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bstr::BString;
use wvt_common::num::fmt_si;
use wvt_common::{log_debug, log_error, log_info};
use wvt_io::format::SampleFormat;

use crate::device::{
    bb_max_bandwidth, check_sample_rate, snap_sample_rate, AtomicF64, Device, DeviceInfo, GainRange, Sink,
    StreamConfig, BB_BASE_RATE,
};

/// `bbStatus`: 0, a negative error or a positive warning.
type Status = c_int;
const CONNECTION_ERROR: Status = -14;
const ADC_OVERFLOW: Status = 2;

const MAX_DEVICES: usize = 8;
const BB60A: c_int = 1;
const BB60C: c_int = 2;
const BB60D: c_int = 3;
const DATA_16SC: c_int = 1;
const STREAMING: u32 = 4;
const STREAM_IQ: u32 = 0;
/// Port 1 takes a 10 MHz reference. The BB60A and the BB60C have the same settings.
const BB60C_REF_IN: u32 = 0x8;
const BB60D_REF_IN: u32 = 1;

// As in bb_api.h, version 5.
extern "C" {
    /// Both lists have room for `MAX_DEVICES`.
    fn bbGetSerialNumberList2(serials: *mut c_int, types: *mut c_int, count: *mut c_int) -> Status;
    fn bbOpenDevice(device: *mut c_int) -> Status;
    fn bbOpenDeviceBySerialNumber(device: *mut c_int, serial: c_int) -> Status;
    fn bbCloseDevice(device: c_int) -> Status;
    fn bbGetSerialNumber(device: c_int, serial: *mut u32) -> Status;
    fn bbGetDeviceType(device: c_int, kind: *mut c_int) -> Status;
    fn bbConfigureIO(device: c_int, port1: u32, port2: u32) -> Status;
    fn bbConfigureIQDataType(device: c_int, kind: c_int) -> Status;
    fn bbConfigureIQCenter(device: c_int, hz: f64) -> Status;
    fn bbConfigureRefLevel(device: c_int, dbm: f64) -> Status;
    fn bbConfigureGainAtten(device: c_int, gain: c_int, atten: c_int) -> Status;
    fn bbConfigureIQ(device: c_int, decimation: c_int, bandwidth: f64) -> Status;
    fn bbInitiate(device: c_int, mode: u32, flag: u32) -> Status;
    fn bbAbort(device: c_int) -> Status;
    fn bbQueryIQParameters(device: c_int, rate: *mut f64, bandwidth: *mut f64) -> Status;
    /// Waits for `count` samples.
    fn bbGetIQUnpacked(
        device: c_int,
        samples: *mut c_void,
        count: c_int,
        triggers: *mut c_int,
        trigger_count: c_int,
        purge: c_int,
        remaining: *mut c_int,
        loss: *mut c_int,
        sec: *mut c_int,
        nano: *mut c_int,
    ) -> Status;
    fn bbGetErrorString(status: Status) -> *const c_char;
}

/// The API's text for a status.
fn status_text(s: Status) -> Option<String> {
    // SAFETY: the API gives a constant text or null.
    let p = unsafe { bbGetErrorString(s) };
    // SAFETY: as above.
    (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
}
/// The status as a result; `what` failed.
fn check(s: Status, what: impl FnOnce() -> String) -> Result<Status, String> {
    if s >= 0 {
        return Ok(s);
    }
    let text = status_text(s).filter(|t| !t.is_empty()).unwrap_or_else(|| format!("error {s}"));
    Err(format!("{}: {text}", what()))
}
fn type_name(kind: c_int) -> &'static str {
    match kind {
        BB60A => "BB60A",
        BB60C => "BB60C",
        BB60D => "BB60D",
        _ => "BB60",
    }
}

pub(crate) fn enumerate() -> Vec<DeviceInfo> {
    let (mut serials, mut types, mut n) = ([0; MAX_DEVICES], [0; MAX_DEVICES], 0);
    // SAFETY: the lists have the room that the API wants.
    if unsafe { bbGetSerialNumberList2(serials.as_mut_ptr(), types.as_mut_ptr(), &mut n) } < 0 {
        return Vec::new();
    }
    let one = |(serial, kind): (c_int, c_int)| DeviceInfo {
        driver: "bb".into(),
        args: serial.to_string(),
        label: format!("Signal Hound {} (serial {serial})", type_name(kind)),
        product: type_name(kind).into(),
        serial: serial.to_string(),
    };
    serials.into_iter().zip(types).take(n.max(0) as usize).map(one).collect()
}

/// An open device; closed on drop.
struct Handle(c_int);
impl Handle {
    fn open(args: &str) -> Result<Handle, String> {
        let mut dev = -1;
        let s = if args.is_empty() {
            // SAFETY: `dev` can be written.
            unsafe { bbOpenDevice(&mut dev) }
        } else {
            let serial = args.parse::<i64>().ok().filter(|n| *n > 0);
            let serial =
                serial.ok_or_else(|| format!("BB60 device argument must be a serial number (got '{args}')"))?;
            // SAFETY: as above.
            unsafe { bbOpenDeviceBySerialNumber(&mut dev, serial as c_int) }
        };
        let what =
            || format!("cannot open BB60{}", if args.is_empty() { "".into() } else { format!(" serial {args}") });
        check(s, what).map(|_| Handle(dev)).map_err(|e| {
            e + " (is it on a USB 3 port? in use by Spike or another program? on Linux, is the udev rule installed? \
                 on macOS, is libusb installed?)"
        })
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the device is open.
        unsafe { bbCloseDevice(self.0) };
    }
}

/// What the receiving thread uses too.
struct Shared {
    dev: Handle,
    quit: AtomicBool,
    texts: Mutex<Texts>,
}
#[derive(Default)]
struct Texts {
    notes: Vec<String>,
    fatal: Option<String>,
    overload: Option<Instant>,
}

pub(crate) struct Bb60 {
    shared: Arc<Shared>,
    description: String,
    open_notes: Vec<String>,
    decimation: c_int,
    bandwidth: f64,
    amp: c_int,
    atten: c_int,
    fc: AtomicF64,
    level: AtomicF64,
    rate: AtomicF64,
    /// The stream. Its thread gives the sink back. The lock is held during each change.
    stream: Mutex<Option<JoinHandle<Box<dyn Sink>>>>,
}
type Stream<'a> = MutexGuard<'a, Option<JoinHandle<Box<dyn Sink>>>>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
fn ms(from: Instant) -> f64 {
    from.elapsed().as_secs_f64() * 1e3
}
const LEVELS: (f64, f64) = (-130.0, 20.0);

impl Bb60 {
    pub fn open(cfg: &StreamConfig) -> Result<Bb60, String> {
        let dev = Handle::open(&cfg.args)?;
        let (mut kind, mut serial) = (0, 0);
        // SAFETY: the device is open, here and below; the values can be written.
        unsafe {
            bbGetDeviceType(dev.0, &mut kind);
            bbGetSerialNumber(dev.0, &mut serial);
        }
        let mut description = format!("Signal Hound {}", type_name(kind));
        if serial != 0 {
            description += &format!(" serial {serial}");
        }
        log_info!("bb", "opened {description}");

        if cfg.ext_ref {
            let port1 = if kind == BB60D { BB60D_REF_IN } else { BB60C_REF_IN };
            // SAFETY: as above.
            check(unsafe { bbConfigureIO(dev.0, port1, 0) }, || "cannot select the external 10 MHz reference".into())?;
            log_info!("bb", "external 10 MHz reference on port 1");
        }
        // Half the bytes of cf32 on the way to the ring and in recordings.
        // SAFETY: as above.
        check(unsafe { bbConfigureIQDataType(dev.0, DATA_16SC) }, || "cannot select 16-bit I/Q".into())?;

        let mut notes = Vec::new();
        let rate = snap_sample_rate("bb", cfg.rate);
        let decimation = ((BB_BASE_RATE / rate).round() as c_int).max(1);
        if (rate - cfg.rate).abs() > 1.0 {
            notes.push(format!("rate set to {} (40 MS/s / 2^n)", fmt_si(rate, "S/s", 6)));
        }
        let widest = bb_max_bandwidth(decimation);
        let mut bandwidth = if cfg.bandwidth > 0.0 { cfg.bandwidth } else { widest };
        if bandwidth > widest {
            bandwidth = widest;
            notes.push(format!("bandwidth limited to {} at this rate", fmt_si(bandwidth, "Hz", 4)));
        }
        check_freq(cfg.fc)?;
        let texts = Texts { notes: notes.clone(), ..Default::default() }; // to show before the start too
        let d = Bb60 {
            shared: Arc::new(Shared { dev, quit: AtomicBool::new(false), texts: Mutex::new(texts) }),
            description,
            open_notes: notes,
            decimation,
            bandwidth,
            amp: cfg.bb_amp.clamp(-1, 3),
            atten: cfg.bb_atten.clamp(-1, 3),
            fc: AtomicF64::new(cfg.fc),
            level: AtomicF64::new(cfg.gain.clamp(LEVELS.0, LEVELS.1)),
            rate: AtomicF64::new(rate),
            stream: Mutex::default(),
        };
        d.configure()?;
        Ok(d)
    }

    /// Sends the settings to the API. The device does not stream now.
    fn configure(&self) -> Result<(), String> {
        let dev = self.shared.dev.0;
        let (fc, level) = (self.fc.get(), self.level.get());
        let (fc_text, bandwidth) = (fmt_si(fc, "Hz", 9), fmt_si(self.bandwidth, "Hz", 4));
        let rate = fmt_si(self.rate.get(), "S/s", 6);
        // SAFETY: the device is open.
        unsafe {
            check(bbConfigureIQCenter(dev, fc), || format!("cannot tune to {fc_text}"))?;
            let what = || format!("cannot set reference level {}", fmt_si(level, "dBm", 4));
            check(bbConfigureRefLevel(dev, level), what)?;
            let what = || "cannot set the amplifier / attenuator".into();
            check(bbConfigureGainAtten(dev, self.amp, self.atten), what)?;
            let what = || format!("cannot set I/Q rate {rate}, bandwidth {bandwidth}");
            check(bbConfigureIQ(dev, self.decimation, self.bandwidth), what)?;
        }
        log_debug!(
            "bb",
            "configured: {fc_text}, {rate} (decimation {}), bandwidth {bandwidth}, reference level {level:.1} dBm, \
             amp {}, atten {}",
            self.decimation,
            self.amp,
            self.atten
        );
        Ok(())
    }

    fn start_stream(&self, stream: &mut Stream, sink: Box<dyn Sink>) -> Result<(), String> {
        let t0 = Instant::now();
        let dev = self.shared.dev.0;
        // SAFETY: the device is open.
        let s = check(unsafe { bbInitiate(dev, STREAMING, STREAM_IQ) }, || "cannot start I/Q streaming".into())?;
        let mut notes = self.open_notes.clone();
        if s > 0 {
            notes.extend(status_text(s));
        }
        let (mut rate, mut bandwidth) = (0.0, 0.0);
        // SAFETY: as above; the values can be written.
        if unsafe { bbQueryIQParameters(dev, &mut rate, &mut bandwidth) } == 0 && rate > 0.0 {
            if (rate - self.rate.get()).abs() > 1.0 {
                notes.push(format!("BB60 streams at {}", fmt_si(rate, "S/s", 6)));
            }
            self.rate.set(rate);
        }
        notes.extend(check_sample_rate("bb", self.rate.get()).ok().flatten());
        lock(&self.shared.texts).notes = notes;
        log_debug!(
            "bb",
            "streaming started in {:.0} ms ({}, filter {})",
            ms(t0),
            fmt_si(rate, "S/s", 6),
            fmt_si(bandwidth, "Hz", 4)
        );
        self.shared.quit.store(false, Release);
        let (shared, rate) = (self.shared.clone(), self.rate.get());
        **stream = Some(std::thread::spawn(move || receive(&shared, rate, sink)));
        Ok(())
    }
    /// Gives the sink of the stream that ran.
    fn stop_stream(&self, stream: &mut Stream) -> Option<Box<dyn Sink>> {
        let t = stream.take()?;
        self.shared.quit.store(true, Release);
        let sink = t.join().ok();
        // SAFETY: the device is open, and no other thread reads from it now.
        unsafe { bbAbort(self.shared.dev.0) };
        sink
    }
    /// Changes the frequency or the level, which needs a new start of the stream. After an
    /// error the old setting comes back, and the stream goes on.
    fn change(&self, mut stream: Stream, setting: &AtomicF64, v: f64) -> Result<(), String> {
        let t0 = Instant::now();
        let retune = std::ptr::eq(setting, &self.fc);
        let sink = self.stop_stream(&mut stream);
        let old = setting.get();
        setting.set(v);
        let mut done = self.configure();
        if done.is_err() {
            setting.set(old);
            let _ = self.configure();
        }
        if let Some(mut sink) = sink {
            // All the old samples are there, and none of the new ones.
            if done.is_ok() && retune {
                sink.retune(self.fc.get());
            }
            if let Err(e) = self.start_stream(&mut stream, sink) {
                lock(&self.shared.texts).fatal = Some(e.clone());
                return done.and(Err(e));
            }
        }
        let what = if retune { "retune" } else { "reference level" };
        log_debug!("bb", "{what} applied in {:.0} ms (stream restarted)", ms(t0));
        std::mem::replace(&mut done, Ok(()))
    }
}

fn check_freq(hz: f64) -> Result<(), String> {
    if (9e3..=6.4e9).contains(&hz) {
        return Ok(());
    }
    Err(format!("BB60 cannot tune to {} (range 9 kHz - 6.4 GHz)", fmt_si(hz, "Hz", 9)))
}

fn receive(s: &Shared, rate: f64, mut sink: Box<dyn Sink>) -> Box<dyn Sink> {
    // About 20 ms for each call, so that a stop or a retune does not wait long.
    let block = ((rate * 0.02) as usize).clamp(1024, 262_144);
    let mut buf = vec![0u8; block * 4];
    // Not the samples from before this start.
    let mut purge = true;
    while !s.quit.load(Acquire) {
        let (mut remaining, mut loss, mut sec, mut nano) = (0, 0, 0, 0);
        // SAFETY: the device streams until this thread has ended; `buf` has room for `block`
        // pairs of 16-bit numbers, and no triggers are asked for.
        let r = unsafe {
            bbGetIQUnpacked(
                s.dev.0,
                buf.as_mut_ptr().cast(),
                block as c_int,
                null_mut(),
                0,
                c_int::from(purge),
                &mut remaining,
                &mut loss,
                &mut sec,
                &mut nano,
            )
        };
        if r < 0 {
            let e = match r {
                CONNECTION_ERROR => "BB60 stopped streaming (unplugged?)".into(),
                _ => check(r, || "BB60 receive failed".into()).unwrap_err(),
            };
            log_error!("bb", "{e}");
            lock(&s.texts).fatal = Some(e);
            break;
        }
        if r == ADC_OVERFLOW {
            lock(&s.texts).overload = Some(Instant::now());
        }
        if s.quit.load(Acquire) {
            break;
        }
        if loss != 0 && !purge {
            sink.gap(None, "BB60 sample loss (USB or host too slow)");
        }
        purge = false;
        sink.data(&buf);
    }
    sink
}

impl Device for Bb60 {
    fn start(&self, sink: Box<dyn Sink>) -> Result<(), String> {
        let mut stream = lock(&self.stream);
        self.stop_stream(&mut stream);
        self.start_stream(&mut stream, sink)
    }
    fn stop(&self) {
        self.stop_stream(&mut lock(&self.stream));
    }
    fn set_center_freq(&self, hz: f64) -> Result<(), String> {
        check_freq(hz)?;
        self.change(lock(&self.stream), &self.fc, hz)
    }
    /// The reference level; there is no automatic one.
    fn set_gain(&self, _: bool, dbm: f64) -> Result<(), String> {
        let (dbm, stream) = (dbm.clamp(LEVELS.0, LEVELS.1), lock(&self.stream));
        if dbm == self.level.get() {
            return Ok(());
        }
        self.change(stream, &self.level, dbm)
    }
    fn center_freq(&self) -> f64 {
        self.fc.get()
    }
    fn sample_rate(&self) -> f64 {
        self.rate.get()
    }
    fn format(&self) -> SampleFormat {
        SampleFormat::Ci16
    }
    fn gain(&self) -> f64 {
        self.level.get()
    }
    fn gain_range(&self) -> GainRange {
        let (min, max) = LEVELS;
        GainRange { min, max, step: 1.0, steps: Vec::new(), agc: false, label: "Ref level", unit: "dBm" }
    }
    fn description(&self) -> BString {
        self.description.as_str().into()
    }
    fn notes(&self) -> Option<String> {
        let t = lock(&self.shared.texts);
        let mut all = t.notes.clone();
        if t.overload.is_some_and(|at| at.elapsed() < Duration::from_secs(1)) {
            all.push("ADC overload: raise the reference level".into());
        }
        (!all.is_empty()).then(|| all.join("; "))
    }
    fn fatal_error(&self) -> Option<String> {
        lock(&self.shared.texts).fatal.clone()
    }
    fn marks_retunes(&self) -> bool {
        true
    }
}
impl Drop for Bb60 {
    fn drop(&mut self) {
        self.stop();
    }
}
