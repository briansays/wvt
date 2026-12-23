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
    /// One of [`drivers`].
    pub driver: String,
    /// rtlsdr: an index or a serial number; zmq: the stream address. Empty: the first device,
    /// or the default address.
    pub args: String,
    /// zmq: the message format.
    pub format: StreamFormat,
    pub fc: f64,
    pub rate: f64,
    pub agc: bool,
    /// dB; bb: the reference level in dBm.
    pub gain: f64,
    /// uhd: "RX2", "TX/RX"...; skiq: the RF port. Empty = the device's default.
    pub antenna: BString,
    /// Of the analog or the I/Q filter; 0 = automatic.
    pub bandwidth: f64,
    /// uhd: the receive channel.
    pub channel: i32,
    /// uhd: the clock and time source; empty = the default.
    pub reference: BString,
    /// rtlsdr
    pub bias_tee: bool,
    /// rtlsdr: 0 off, 1 the I branch, 2 the Q branch.
    pub direct_sampling: i32,
    /// rtlsdr: the frequency correction.
    pub ppm: i32,
    /// bb: -1 automatic, 0 to 3 = 0, 10, 20, 30 dB.
    pub bb_atten: i32,
    /// bb: -1 automatic, 0 to 3.
    pub bb_amp: i32,
    /// bb: a 10 MHz reference on port 1; skiq: the external reference clock.
    pub ext_ref: bool,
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
            antenna: BString::default(),
            bandwidth: 0.0,
            channel: 0,
            reference: BString::default(),
            bias_tee: false,
            direct_sampling: 0,
            ppm: 0,
            bb_atten: -1,
            bb_amp: -1,
            ext_ref: false,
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

/// The gains that a device takes.
#[derive(Debug, Clone, PartialEq)]
pub struct GainRange {
    pub min: f64,
    pub max: f64,
    pub step: f64,
    /// All of them, when the device has only these.
    pub steps: Vec<f64>,
    /// It has automatic gain.
    pub agc: bool,
    /// The BB60 has a reference level instead.
    pub label: &'static str,
    pub unit: &'static str,
}
impl Default for GainRange {
    fn default() -> Self {
        GainRange { min: 0.0, max: 50.0, step: 1.0, steps: Vec::new(), agc: true, label: "Gain", unit: "dB" }
    }
}

/// What an open device can do. Empty texts and lists, and ranges of 0, are not known.
#[derive(Debug, Clone, PartialEq)]
pub struct Caps {
    /// The model.
    pub product: String,
    /// It is on USB, not on the network or in the computer.
    pub usb: bool,
    /// The number of receive channels.
    pub channels: i32,
    /// The values for [`StreamConfig::antenna`].
    pub antennas: Vec<String>,
    /// The values for [`StreamConfig::reference`].
    pub refs: Vec<String>,
    // The lowest and the highest value.
    pub freq: (f64, f64),
    pub rate: (f64, f64),
    pub bandwidth: (f64, f64),
}
impl Default for Caps {
    fn default() -> Self {
        let none = (0.0, 0.0);
        let (product, antennas, refs) = Default::default();
        Caps { product, usb: false, channels: 1, antennas, refs, freq: none, rate: none, bandwidth: none }
    }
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
    fn start(&self, sink: Box<dyn Sink>) -> Result<(), String>;
    fn stop(&self);

    fn set_center_freq(&self, hz: f64) -> Result<(), String>;
    fn set_gain(&self, agc: bool, db: f64) -> Result<(), String>;

    // The values after the device changed the request to what it can do.
    fn center_freq(&self) -> f64;
    fn sample_rate(&self) -> f64;
    fn format(&self) -> SampleFormat;
    /// dB
    fn gain(&self) -> f64;
    fn gain_range(&self) -> GainRange;
    fn description(&self) -> BString;
    fn caps(&self) -> Caps {
        Caps::default()
    }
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
    &[
        "sim",
        "siggen",
        #[cfg(feature = "rtlsdr")]
        "rtlsdr",
        #[cfg(feature = "uhd")]
        "uhd",
        #[cfg(feature = "bb60")]
        "bb",
        #[cfg(feature = "skiq")]
        "skiq",
        "zmq",
    ]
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
    let want = |driver: &str| only.is_none_or(|o| o == driver);
    let mut all: Vec<DeviceInfo> = Vec::new();
    // A radio that is not there has an entry too: to start it tells what is wrong.
    for driver in drivers().iter().filter(|d| want(d)) {
        let Some(name) = radio_name(driver) else { continue };
        let found = attached(driver);
        let why = if found.is_empty() { why_none(driver) } else { "" };
        let none = DeviceInfo { driver: driver.to_string(), label: format!("{name} ({why})"), ..Default::default() };
        all.extend(if found.is_empty() { vec![none] } else { found });
    }
    let others = [
        entry("zmq", &a, &format!("ZMQ stream ({a})")),
        entry("sim", "", "Simulator (synthetic test signals)"),
        entry("siggen", "", "Signal generator loopback"),
    ];
    all.extend(others.into_iter().filter(|d| want(&d.driver)));
    all
}
fn why_none(_driver: &str) -> &'static str {
    #[cfg(all(windows, feature = "rtlsdr"))]
    if _driver == "rtlsdr" && crate::usb_driver::stick_lacks_driver() {
        return "connected, but it has no WinUSB driver";
    }
    "none detected"
}
fn radio_name(driver: &str) -> Option<&'static str> {
    match driver {
        "rtlsdr" => Some("RTL-SDR"),
        "uhd" => Some("USRP"),
        "bb" => Some("Signal Hound BB60"),
        "skiq" => Some("Sidekiq"),
        _ => None,
    }
}
/// The devices of a radio driver that are there now.
pub fn attached(driver: &str) -> Vec<DeviceInfo> {
    match driver {
        #[cfg(feature = "rtlsdr")]
        "rtlsdr" => crate::rtlsdr::enumerate(),
        #[cfg(feature = "uhd")]
        "uhd" => crate::uhd::enumerate(),
        #[cfg(feature = "bb60")]
        "bb" => crate::bb60::enumerate(),
        #[cfg(feature = "skiq")]
        "skiq" => crate::skiq::enumerate(),
        _ => Vec::new(),
    }
}

/// The I/Q rate of a BB60 before the decimation.
pub(crate) const BB_BASE_RATE: f64 = 40e6;
/// The bb_api for macOS decimates by 128 at most.
const BB_MAX_DECIMATION: u32 = if cfg!(target_os = "macos") { 128 } else { 8192 };

/// Checks a rate against what the driver can do; gives a warning for one that often loses
/// samples. The limit of a USRP or a Sidekiq depends on the model, which only `open` knows.
pub fn check_sample_rate(driver: &str, rate: f64) -> Result<Option<String>, String> {
    if !(rate > 0.0) {
        return Err("sample rate must be positive".into());
    }
    let above = |limit: f64, warning: &str| (rate > limit).then(|| warning.to_string());
    match driver {
        // The limits of the resampler in the RTL2832U.
        "rtlsdr" => {
            if !(rate > 225e3 && rate <= 300e3 || rate > 900e3 && rate <= 3.2e6) {
                let got = fmt_si(rate, "S/s", 4);
                return Err(format!("RTL-SDR sample rate must be 225-300 kS/s or 0.9-3.2 MS/s (got {got})"));
            }
            Ok(above(2.4e6, "RTL-SDR rates above 2.4 MS/s often drop samples"))
        }
        "uhd" if rate > 500e6 => Err("USRP sample rate is limited to 500 MS/s".into()),
        "uhd" => Ok(above(100e6, "rates above 100 MS/s need a 10 GbE (or faster) link and a fast host")),
        "bb" => {
            let lo = BB_BASE_RATE / f64::from(BB_MAX_DECIMATION);
            if rate > BB_BASE_RATE * 1.001 || rate < lo * 0.999 {
                return Err(format!(
                    "BB60 sample rate must be 40 MS/s divided by a power of 2, from {} to 40 MS/s",
                    fmt_si(lo, "S/s", 4)
                ));
            }
            Ok(above(10e6, "BB60 rates above 10 MS/s need a fast CPU (the API filters on the host)"))
        }
        "skiq" if rate > 250e6 => Err("Sidekiq sample rate is limited to 250 MS/s".into()),
        "skiq" => Ok(above(61.44e6, "recording above 61.44 MS/s needs a fast NVMe disk (4 bytes per sample)")),
        "sim" | "siggen" if rate > 20e6 => {
            let what = if driver == "sim" { "simulator" } else { "loopback" };
            Err(format!("{what} sample rate is limited to 20 MS/s"))
        }
        _ => Ok(None),
    }
}

/// The rates of a driver that has only some, the highest first: the BB60 has 40 MS/s divided
/// by a power of 2.
pub fn supported_rates(driver: &str) -> Vec<f64> {
    if driver != "bb" {
        return Vec::new();
    }
    let n = BB_MAX_DECIMATION.ilog2();
    (0..=n).map(|k| BB_BASE_RATE / f64::from(1 << k)).collect()
}
/// The nearest rate that the driver supports, on a logarithmic scale.
pub fn snap_sample_rate(driver: &str, rate: f64) -> f64 {
    if !(rate > 0.0) {
        return rate;
    }
    let off = |r: &f64| (r / rate).ln().abs();
    supported_rates(driver).into_iter().min_by(|a, b| off(a).total_cmp(&off(b))).unwrap_or(rate)
}
/// The widest I/Q filter of the BB60 at a decimation.
pub fn bb_max_bandwidth(decimation: i32) -> f64 {
    // The bb_api manual, "I/Q Filtering and Bandwidth Limitations"
    const TABLE: [f64; 14] = [27e6, 17.8e6, 8e6, 3.75e6, 2e6, 1e6, 500e3, 250e3, 140e3, 65e3, 30e3, 15e3, 8e3, 4e3];
    TABLE[(decimation.max(1).ilog2() as usize).min(13)]
}

/// Opens and sets up a device; it does not stream yet.
pub fn open(cfg: &StreamConfig) -> Result<Arc<dyn Device>, String> {
    log_info!(
        "device",
        "opening {}{}{}: {} at {}, gain {}, antenna {}, bandwidth {}",
        cfg.driver,
        if cfg.args.is_empty() { "" } else { ":" },
        cfg.args,
        fmt_si(cfg.rate, "S/s", 6),
        fmt_si(cfg.fc, "Hz", 9),
        if cfg.agc { "auto".into() } else { fmt_si(cfg.gain, "dB", 4) },
        if cfg.antenna.is_empty() { "default".into() } else { cfg.antenna.to_string() },
        if cfg.bandwidth > 0.0 { fmt_si(cfg.bandwidth, "Hz", 4) } else { "auto".into() }
    );
    if cfg.driver == "rtlsdr" {
        let bias_tee = if cfg.bias_tee { "on" } else { "off" };
        let (direct, ppm) = (cfg.direct_sampling, cfg.ppm);
        log_debug!("device", "rtlsdr options: bias-tee {bias_tee}, direct sampling {direct}, ppm {ppm}");
    }
    if cfg.driver == "uhd" {
        let reference = if cfg.reference.is_empty() { "default".into() } else { cfg.reference.to_string() };
        log_debug!("device", "uhd options: channel {}, reference {reference}", cfg.channel);
    }
    if cfg.driver == "bb" {
        let reference = if cfg.ext_ref { "on" } else { "off" };
        let (level, atten, amp) = (cfg.gain, cfg.bb_atten, cfg.bb_amp);
        log_debug!(
            "device",
            "bb options: reference level {level:.1} dBm, attenuator {atten}, amplifier {amp}, external reference \
             {reference}"
        );
    }
    if cfg.driver == "skiq" {
        log_debug!("device", "skiq options: external reference {}", if cfg.ext_ref { "on" } else { "off" });
    }
    let warning = check_sample_rate(&cfg.driver, cfg.rate).inspect_err(|e| log_debug!("device", "rejected: {e}"))?;
    if let Some(w) = warning {
        log_debug!("device", "rate check: {w}");
    }
    let dev = open_driver(cfg).inspect_err(|e| log_debug!("device", "open failed: {e}"))?;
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

/// The part of [`open`] that is the driver's, without the checks of the rate and the log lines.
pub fn open_driver(cfg: &StreamConfig) -> Result<Arc<dyn Device>, String> {
    match cfg.driver.as_str() {
        "sim" => Ok(Arc::new(synthetic::simulator(cfg))),
        "siggen" => Ok(Arc::new(synthetic::generator_loopback(cfg))),
        "zmq" => receive::NetworkDevice::open(cfg).map(|d| Arc::new(d) as _),
        #[cfg(feature = "rtlsdr")]
        "rtlsdr" => crate::rtlsdr::RtlSdr::open(cfg).map(|d| Arc::new(d) as _),
        #[cfg(feature = "uhd")]
        "uhd" => crate::uhd::UhdRx::open(cfg).map(|d| Arc::new(d) as _),
        #[cfg(feature = "bb60")]
        "bb" => crate::bb60::Bb60::open(cfg).map(|d| Arc::new(d) as _),
        #[cfg(feature = "skiq")]
        "skiq" => crate::skiq::SkiqRx::open(cfg).map(|d| Arc::new(d) as _),
        d if ["rtlsdr", "uhd", "bb", "skiq"].contains(&d) => {
            Err(format!("this wvt was built without {d} support (see Live devices in docs/MANUAL.md)"))
        }
        d => Err(format!("unknown device driver '{d}' (use sim, siggen, rtlsdr, uhd, bb, skiq or zmq)")),
    }
}
