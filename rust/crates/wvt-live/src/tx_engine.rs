//! Transmits the waveform on the bus of the generator and follows its changes, inside the
//! limits: the command line and the window both transmit through this.
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::Relaxed};
use std::sync::Arc;

use bstr::BString;
use wvt_common::num::{fmt_f, fmt_si};
use wvt_common::{log_debug, log_info, log_warn};
use wvt_siggen::bus::{Bus, BusGen};
use wvt_siggen::file_job::preload;
use wvt_siggen::params::WaveformParams;
use wvt_siggen::tx_limits::TxLimits;

use crate::device::GainRange;
use crate::transmit::{self, Transmitter, TxConfig, TxStats};

#[derive(Debug, Clone)]
pub struct Stats {
    pub description: BString,
    pub notes: Option<String>,
    pub error: Option<String>,
    pub antenna: BString,
    pub fc: f64,
    pub rate: f64,
    pub gain: f64,
    pub range: GainRange,
    pub tx: TxStats,
    /// A chain with an end is over: time to stop.
    pub finished: bool,
    pub chain_passes: i32,
}

#[derive(Default)]
struct Chain {
    passes: AtomicI32,
    finished: AtomicBool,
}

/// It transmits from `start` until it is dropped.
pub struct TxEngine {
    tx: Arc<dyn Transmitter>,
    chain: Arc<Chain>,
    limits: TxLimits,
}

/// Notes in the log why something did not happen.
fn refused(what: &'static str) -> impl Fn(String) -> String {
    move |e| {
        log_debug!("tx", "{what}: {e}");
        e
    }
}

impl TxEngine {
    /// The waveform is the one on the bus now, at the rate of `cfg`.
    pub fn start(bus: &'static Bus, cfg: &TxConfig, limits: &TxLimits) -> Result<TxEngine, String> {
        let p = WaveformParams { rate: cfg.rate, ..bus.get().0 };
        if let Some(e) = p.check().errors.into_iter().next() {
            return Err(refused("rejected")(e));
        }
        let allowed = |gain, fc, rate| limits.check_gain(gain).and_then(|()| limits.check_freq(fc, rate));
        allowed(cfg.gain, cfg.fc, cfg.rate).map_err(refused("outside the limits"))?;
        // Now, because the thread that transmits has no time for it.
        preload(&p).map_err(refused("playback file"))?;
        let tx = transmit::open(cfg).map_err(refused("open failed"))?;
        // The device rounds the settings.
        allowed(tx.gain(), tx.center_freq(), tx.sample_rate()).map_err(refused("outside the limits after setup"))?;

        // The device is on the frequency of the generator: no shift.
        let mut gen = BusGen::new(bus, tx.sample_rate(), None);
        let chain = Arc::new(Chain::default());
        let progress = chain.clone();
        let fill = move |out: &mut [[f32; 2]]| {
            gen.generate(out);
            progress.passes.store(gen.chain_passes(), Relaxed);
            progress.finished.store(gen.finished(), Relaxed);
        };
        tx.start(Box::new(fill)).map_err(refused("start failed"))?;
        log_info!(
            "tx",
            "transmitting {} on {} at {}, {}, gain {} dB",
            p.describe(),
            tx.description(),
            fmt_si(tx.center_freq(), "Hz", 9),
            fmt_si(tx.sample_rate(), "S/s", 6),
            fmt_f(tx.gain(), 2)
        );
        if let Some(n) = tx.notes() {
            log_warn!("tx", "{n}");
        }
        Ok(TxEngine { tx, chain, limits: limits.clone() })
    }

    pub fn set_center_freq(&self, hz: f64) -> Result<(), String> {
        self.limits.check_freq(hz, self.tx.sample_rate()).map_err(refused("retune refused"))?;
        self.tx.set_center_freq(hz).map_err(refused("retune failed"))?;
        log_info!("tx", "transmitter tuned to {}", fmt_si(self.tx.center_freq(), "Hz", 9));
        Ok(())
    }

    pub fn set_gain(&self, db: f64) -> Result<(), String> {
        self.limits.check_gain(db).map_err(refused("gain change refused"))?;
        let before = self.tx.gain();
        self.tx.set_gain(db).map_err(refused("gain change failed"))?;
        if let Err(e) = self.limits.check_gain(self.tx.gain()) {
            // The device rounded it up.
            let _ = self.tx.set_gain(before);
            return Err(refused("gain change refused")(e));
        }
        log_info!("tx", "transmit gain {} dB", fmt_f(self.tx.gain(), 2));
        Ok(())
    }

    pub fn stats(&self) -> Stats {
        Stats {
            description: self.tx.description(),
            notes: self.tx.notes(),
            error: self.tx.fatal_error(),
            antenna: self.tx.antenna(),
            fc: self.tx.center_freq(),
            rate: self.tx.sample_rate(),
            gain: self.tx.gain(),
            range: self.tx.gain_range(),
            tx: self.tx.stats(),
            finished: self.chain.finished.load(Relaxed),
            chain_passes: self.chain.passes.load(Relaxed),
        }
    }
}

impl Drop for TxEngine {
    fn drop(&mut self) {
        self.tx.stop();
        let s = self.tx.stats();
        let error = self.tx.fatal_error().map_or(String::new(), |e| format!("; error: {e}"));
        log_info!(
            "tx",
            "transmitter stopped: {} samples sent, {} underflows, {} lost packets, {} time errors{error}",
            s.sent,
            s.underflows,
            s.sequence_errors,
            s.time_errors
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_come_before_the_device() {
        static BUS: std::sync::LazyLock<Bus> = std::sync::LazyLock::new(Bus::default);
        let bus: &'static Bus = &BUS;
        let limits = TxLimits { max_gain: Some(30.0), allow: vec![(902e6, 928e6)], none: false };
        let start = |c: TxConfig| TxEngine::start(bus, &c, &limits).err().unwrap();
        let ok = TxConfig { driver: "no such".into(), ..Default::default() };
        assert!(start(TxConfig { gain: 40.0, ..ok.clone() }).contains("above the limit of 30.00 dB"));
        assert!(start(TxConfig { fc: 950e6, ..ok.clone() }).contains("not inside an allowed band"));
        assert!(start(TxConfig { rate: 0.0, ..ok.clone() }).contains("rate"));
        assert!(start(ok).starts_with("no transmitter driver 'no such'"));
    }
}
