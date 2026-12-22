//! What a transmitter is, and the ones that this program has.
use std::sync::Arc;

use bstr::BString;
use wvt_common::log_info;
use wvt_common::num::fmt_si;

use crate::device::GainRange;

#[derive(Debug, Clone)]
pub struct TxConfig {
    /// "uhd" or "skiq"
    pub driver: String,
    /// uhd: the device arguments, empty = the first USRP; skiq: a serial number or "#N", empty =
    /// the open card, else the first free one.
    pub args: String,
    /// uhd: empty = the first one of the channel; skiq: the port, as "J1 (TX A1)" or "J1 (TRX
    /// A1)", empty = the default port of handle A1.
    pub antenna: BString,
    pub fc: f64,
    pub rate: f64,
    /// dB; skiq: above the most attenuation.
    pub gain: f64,
    /// Of the analog filter; 0 = automatic.
    pub bandwidth: f64,
    /// uhd: the transmit channel.
    pub channel: i32,
    /// The clock (and time) source, empty = the default; skiq: only "external".
    pub reference: BString,
}
impl Default for TxConfig {
    fn default() -> Self {
        TxConfig {
            driver: "uhd".into(),
            args: String::new(),
            antenna: BString::default(),
            fc: 915e6,
            rate: 1e6,
            gain: 0.0,
            bandwidth: 0.0,
            channel: 0,
            reference: BString::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TxStats {
    /// The samples that the device took.
    pub sent: i64,
    /// The host was late.
    pub underflows: i64,
    /// Packets lost between the host and the device.
    pub sequence_errors: i64,
    pub time_errors: i64,
}

/// Fills the block with samples up to 1.
pub type Fill = Box<dyn FnMut(&mut [[f32; 2]]) + Send>;

/// An open transmitter. It sends from `start` until `stop`, which ends the burst so that
/// nothing goes out any more. Dropping it stops it.
pub trait Transmitter: Send + Sync {
    /// `fill` runs on the thread of the device.
    fn start(&self, fill: Fill) -> Result<(), String>;
    fn stop(&self);

    fn set_center_freq(&self, hz: f64) -> Result<(), String>;
    fn set_gain(&self, db: f64) -> Result<(), String>;

    fn center_freq(&self) -> f64;
    fn sample_rate(&self) -> f64;
    fn gain(&self) -> f64;
    fn gain_range(&self) -> GainRange;
    fn description(&self) -> BString;
    /// The transmit port in use.
    fn antenna(&self) -> BString;
    /// A warning to show, not an error.
    fn notes(&self) -> Option<String>;
    /// Why it stopped by itself.
    fn fatal_error(&self) -> Option<String>;
    fn stats(&self) -> TxStats;
}

pub fn drivers() -> &'static [&'static str] {
    &[
        #[cfg(feature = "uhd")]
        "uhd",
        #[cfg(feature = "skiq")]
        "skiq",
    ]
}

/// Opens and sets up a transmitter; it does not send yet.
pub fn open(cfg: &TxConfig) -> Result<Arc<dyn Transmitter>, String> {
    let (rate, fc) = (fmt_si(cfg.rate, "S/s", 6), fmt_si(cfg.fc, "Hz", 9));
    log_info!("tx", "opening transmitter {}:{} at {rate}, {fc}", cfg.driver, cfg.args);
    if !(cfg.rate > 0.0) {
        return Err("transmit sample rate must be positive".into());
    }
    #[cfg(feature = "uhd")]
    if cfg.driver == "uhd" && cfg.rate > 500e6 {
        return Err("USRP sample rate is limited to 500 MS/s".into());
    }
    #[cfg(feature = "skiq")]
    if cfg.driver == "skiq" && cfg.rate > 250e6 {
        return Err("Sidekiq sample rate is limited to 250 MS/s".into());
    }
    open_driver(cfg)
}

/// The part of [`open`] that is the driver's.
pub fn open_driver(cfg: &TxConfig) -> Result<Arc<dyn Transmitter>, String> {
    match cfg.driver.as_str() {
        #[cfg(feature = "skiq")]
        "skiq" => crate::skiq::SkiqTx::open(cfg).map(|t| Arc::new(t) as _),
        #[cfg(feature = "uhd")]
        "uhd" => crate::uhd::UhdTx::open(cfg).map(|t| Arc::new(t) as _),
        #[cfg(not(feature = "uhd"))]
        "uhd" => Err("this wvt was built without UHD support, so it can't transmit with a USRP (see the manual: \
                      Live devices)"
            .into()),
        #[cfg(not(feature = "skiq"))]
        "skiq" => Err("this wvt was built without the Sidekiq SDK, so it can't transmit with a Sidekiq (see the \
                       manual: Live devices)"
            .into()),
        d => Err(format!("no transmitter driver '{d}' (use uhd or skiq)")),
    }
}
