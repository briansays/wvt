//! What a receiver is, and the devices that this program has.
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;

use bstr::BString;
use wvt_common::num::fmt_si;
use wvt_common::{log_debug, log_info};
use wvt_io::format::SampleFormat;
use wvt_net::format::StreamFormat;
use wvt_net::wire::default_address;

use crate::{receive, synthetic};

#[derive(Debug, Clone)]
pub struct StreamConfig {
    /// "sim" | "siggen" | "zmq"
    pub driver: String,
    /// zmq: the stream address; empty = the default address.
    pub args: String,
    /// zmq: the message format.
    pub format: StreamFormat,
    pub fc: f64,
    pub rate: f64,
    pub agc: bool,
    /// dB
    pub gain: f64,
}
impl Default for StreamConfig {
    fn default() -> Self {
        StreamConfig {
            driver: "sim".into(),
            args: String::new(),
            format: StreamFormat::builtin(),
            fc: 100e6,
            rate: 2.4e6,
            agc: false,
            gain: 30.0,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceInfo {
    /// As in [`StreamConfig`].
    pub driver: String,
    /// The value for [`StreamConfig::args`] that selects this device.
    pub args: String,
    /// For display.
    pub label: String,
    /// The model and the serial number, when the scan knows them.
    pub product: String,
    pub serial: String,
}

/// Where a device delivers its stream, on its own thread.
pub trait Sink: Send {
    /// Whole samples in the device's format.
    fn data(&mut self, samples: &[u8]);
    /// Samples lost before these; `None`: the number is unknown.
    fn gap(&mut self, lost: Option<i64>, why: &str);
    /// The samples that follow have this center frequency (only a device that
    /// [`marks its retunes`](Device::marks_retunes)).
    fn retune(&mut self, fc: f64);
}

/// An open receiver. Dropping it stops it.
pub trait Device: Send + Sync {
    fn start(&self, sink: Box<dyn Sink>);
    fn stop(&self);

    fn set_center_freq(&self, hz: f64) -> Result<(), String>;
    fn set_gain(&self, agc: bool, db: f64) -> Result<(), String>;

    // The values after the device changed the request to what it can do.
    fn center_freq(&self) -> f64;
    fn sample_rate(&self) -> f64;
    fn format(&self) -> SampleFormat;
    /// dB
    fn gain(&self) -> f64;
    fn description(&self) -> BString;
    /// A warning to show, not an error.
    fn notes(&self) -> Option<String> {
        None
    }
    /// Why the stream stopped by itself.
    fn fatal_error(&self) -> Option<String> {
        None
    }
    fn marks_retunes(&self) -> bool {
        false
    }
}

/// A number that two threads use.
#[derive(Default)]
pub(crate) struct AtomicF64(AtomicU64);
impl AtomicF64 {
    pub fn new(v: f64) -> Self {
        AtomicF64(AtomicU64::new(v.to_bits()))
    }
    pub fn get(&self) -> f64 {
        f64::from_bits(self.0.load(Relaxed))
    }
    pub fn set(&self, v: f64) {
        self.0.store(v.to_bits(), Relaxed);
    }
}

pub fn drivers() -> &'static [&'static str] {
    &["sim", "siggen", "zmq"]
}

/// `only`: the devices of this driver.
pub fn enumerate(only: Option<&str>) -> Vec<DeviceInfo> {
    let a = default_address().to_string();
    let entry = |driver: &str, args: &str, label: &str| DeviceInfo {
        driver: driver.into(),
        args: args.into(),
        label: label.into(),
        product: driver.into(),
        serial: String::new(),
    };
    let all = [
        entry("zmq", &a, &format!("ZMQ stream ({a})")),
        entry("sim", "", "Simulator (synthetic test signals)"),
        entry("siggen", "", "Signal generator loopback"),
    ];
    all.into_iter().filter(|d| only.is_none_or(|o| o == d.driver)).collect()
}

fn check_sample_rate(driver: &str, rate: f64) -> Result<(), String> {
    if !(rate > 0.0) {
        return Err("sample rate must be positive".into());
    }
    let what = match driver {
        "sim" => "simulator",
        "siggen" => "loopback",
        _ => return Ok(()),
    };
    if rate > 20e6 {
        return Err(format!("{what} sample rate is limited to 20 MS/s"));
    }
    Ok(())
}

/// Opens and sets up a device; it does not stream yet.
pub fn open(cfg: &StreamConfig) -> Result<Arc<dyn Device>, String> {
    log_info!(
        "device",
        "opening {}{}{}: {} at {}, gain {}, antenna default, bandwidth auto",
        cfg.driver,
        if cfg.args.is_empty() { "" } else { ":" },
        cfg.args,
        fmt_si(cfg.rate, "S/s", 6),
        fmt_si(cfg.fc, "Hz", 9),
        if cfg.agc { "auto".into() } else { fmt_si(cfg.gain, "dB", 4) }
    );
    check_sample_rate(&cfg.driver, cfg.rate).inspect_err(|e| log_debug!("device", "rejected: {e}"))?;
    let dev: Result<Arc<dyn Device>, String> = match cfg.driver.as_str() {
        "sim" => Ok(Arc::new(synthetic::simulator(cfg))),
        "siggen" => Ok(Arc::new(synthetic::generator_loopback(cfg))),
        "zmq" => receive::NetworkDevice::open(cfg).map(|d| Arc::new(d) as _),
        d @ ("rtlsdr" | "uhd" | "bb" | "skiq") => {
            Err(format!("this wvt was built without {d} support (see Live devices in docs/MANUAL.md)"))
        }
        d => Err(format!("unknown device driver '{d}' (use sim, siggen, rtlsdr, uhd, bb, skiq or zmq)")),
    };
    let dev = dev.inspect_err(|e| log_debug!("device", "open failed: {e}"))?;
    let (rate, fc) = (dev.sample_rate(), dev.center_freq());
    log_info!(
        "device",
        "opened {}: {} at {}, {}",
        dev.description(),
        fmt_si(rate, "S/s", 6),
        fmt_si(fc, "Hz", 9),
        dev.format().name()
    );
    if (rate - cfg.rate).abs() > 1e-6 * cfg.rate {
        let (a, b) = (fmt_si(cfg.rate, "S/s", 9), fmt_si(rate, "S/s", 9));
        log_debug!("device", "sample rate {a} requested, device gives {b}");
    }
    if (fc - cfg.fc).abs() > 1.0 {
        let (a, b) = (fmt_si(cfg.fc, "Hz", 12), fmt_si(fc, "Hz", 12));
        log_debug!("device", "center frequency {a} requested, device gives {b}");
    }
    if let Some(n) = dev.notes() {
        log_debug!("device", "notes: {n}");
    }
    Ok(dev)
}
