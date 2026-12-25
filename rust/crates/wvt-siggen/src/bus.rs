//! The waveform that the streams follow: the generator window puts it on the bus, and
//! the loopback device and the transmitter take the changes from there.
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering::*};
use std::sync::{Mutex, MutexGuard, PoisonError};

use wvt_dsp::Cf32;

use crate::generator::SigGen;
use crate::params::WaveformParams;

#[derive(Default)]
pub struct Bus {
    p: Mutex<WaveformParams>,
    version: AtomicU64,
    passes: AtomicI32,
    finished: AtomicBool,
}

/// The one of the program.
pub fn bus() -> &'static Bus {
    static BUS: std::sync::LazyLock<Bus> = std::sync::LazyLock::new(Bus::default);
    &BUS
}

impl Bus {
    fn lock(&self) -> MutexGuard<'_, WaveformParams> {
        self.p.lock().unwrap_or_else(PoisonError::into_inner)
    }
    pub fn publish(&self, p: &WaveformParams) {
        let mut now = self.lock();
        if *now != *p {
            *now = p.clone();
            self.version.fetch_add(1, Release);
        }
    }
    /// The waveform and its version.
    pub fn get(&self) -> (WaveformParams, u64) {
        let p = self.lock();
        (p.clone(), self.version())
    }
    pub fn version(&self) -> u64 {
        self.version.load(Acquire)
    }
    /// The progress of the chain in the stream that follows the bus.
    pub fn chain_passes(&self) -> i32 {
        self.passes.load(Relaxed)
    }
    pub fn chain_finished(&self) -> bool {
        self.finished.load(Relaxed)
    }
}

/// A generator that follows a bus. The rate stays that of the stream: a device cannot
/// change it while it runs.
pub struct BusGen {
    bus: &'static Bus,
    rate: f64,
    version: u64,
    gen: SigGen,
}
impl BusGen {
    pub fn new(bus: &'static Bus, rate: f64, tune_fc: Option<f64>) -> BusGen {
        let (p, version) = bus.get();
        BusGen { bus, rate, version, gen: SigGen::new(&WaveformParams { rate, ..p }, tune_fc) }
    }
    pub fn set_tuning(&mut self, fc: Option<f64>) {
        self.gen.set_tuning(fc);
    }
    pub fn generate(&mut self, out: &mut [Cf32]) {
        if self.bus.version() != self.version {
            let (p, version) = self.bus.get();
            self.version = version;
            self.gen.set_params(&WaveformParams { rate: self.rate, ..p });
        }
        self.gen.generate(out);
        self.bus.passes.store(self.gen.chain_passes(), Relaxed);
        self.bus.finished.store(self.gen.finished(), Relaxed);
    }
    pub fn chain_passes(&self) -> i32 {
        self.gen.chain_passes()
    }
    pub fn finished(&self) -> bool {
        self.gen.finished()
    }
}
