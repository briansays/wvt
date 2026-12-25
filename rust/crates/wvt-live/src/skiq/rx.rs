//! The receiver. The card streams blocks of 16-bit I/Q, each with an RF timestamp that counts
//! samples: a jump between two blocks is lost samples. A retune does not stop the stream, but
//! on an AD9361 card the timestamp jumps then (also when the transmitter retunes or starts), so
//! the timestamps are not checked for a moment after it.
use std::ffi::c_int;
use std::ptr::null;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use bstr::{BString, ByteSlice};
use wvt_common::num::fmt_si;
use wvt_common::{log_debug, log_error, log_info};
use wvt_io::format::SampleFormat;

use super::api::*;
use super::{
    bandwidth, check, config_name, list_ports, lock, needs_dual, now, part_info, port_name, reference_error, round,
    Card, Port, User, Users, Way, HANDLES, LONG_AGO,
};
use crate::device::{check_sample_rate, AtomicF64, Caps, Device, GainRange, Sink, StreamConfig};

/// The advice of the SDK's manual for a receive that waits.
const TIMEOUT_US: i32 = 25_000;
/// The timestamps are not checked this long after a retune.
const SETTLE: f64 = 0.5;

/// The receiver's part of the card.
struct Seat {
    card: Arc<Card>,
    taken: bool,
}
impl Drop for Seat {
    fn drop(&mut self) {
        if self.taken {
            lock(&self.card.users).rx = None;
        }
    }
}

/// What the receiving thread uses too.
struct Shared {
    seat: Seat,
    hdl: c_int,
    resolution: i32,
    /// The FPGA gives Q before I.
    swap: bool,
    /// A receive waits for samples; the USB transport cannot.
    blocking: bool,
    rate: f64,
    tune_at: AtomicF64,
    overload_at: AtomicF64,
    quit: AtomicBool,
    fatal: Mutex<Option<String>>,
}

pub(crate) struct SkiqRx {
    shared: Arc<Shared>,
    ports: Vec<Port>,
    limits: Channel,
    gains: Gains,
    notes: Vec<String>,
    fc: AtomicF64,
    gain: Mutex<f64>,
    stream: Mutex<Option<JoinHandle<()>>>,
}

/// The gain index of a card; 0 dB is the lowest one.
#[derive(Debug, Clone, Copy)]
struct Gains {
    min: u8,
    max: u8,
    step: f64,
    agc: bool,
}
impl Gains {
    fn index(&self, db: f64) -> u8 {
        if !db.is_finite() {
            return self.min;
        }
        let i = i64::from(self.min).saturating_add(round(db / self.step));
        i.clamp(self.min.into(), self.max.max(self.min).into()) as u8
    }
    fn db(&self, index: u8) -> f64 {
        (f64::from(index) - f64::from(self.min)) * self.step
    }
}

/// The samples that were lost between two blocks. Negative: the timestamp went back. The
/// counter starts again at 2^64.
fn lost_samples(expected: u64, got: u64) -> i64 {
    got.wrapping_sub(expected) as i64
}
/// Adds samples of the card: `swap` exchanges I and Q, and the resolution moves to 16 bits, so
/// that the full scale is the same for each card.
fn convert(from: &[i16], to: &mut Vec<i16>, resolution: i32, swap: bool) {
    let shift = (16 - resolution).clamp(0, 15);
    if swap {
        to.extend(from.chunks_exact(2).flat_map(|p| [p[1] << shift, p[0] << shift]));
    } else {
        to.extend(from.iter().map(|v| v << shift));
    }
}
fn bytes(samples: &[i16]) -> &[u8] {
    // SAFETY: the same memory, and a byte can have each value.
    unsafe { std::slice::from_raw_parts(samples.as_ptr().cast(), size_of_val(samples)) }
}

/// The handle and the port for a name, "" = handle A1 on the port of the card. A transmitter on
/// the card keeps its port configuration and its channel mode. `true`: it is a TRX port.
fn select_port(
    card: &Card,
    users: &mut Users,
    handles: usize,
    ports: &[Port],
    name: &[u8],
) -> Result<(c_int, bool), String> {
    let selected = (!name.is_empty()).then(|| {
        Port::find(ports, name).ok_or_else(|| {
            let list = if ports.is_empty() { String::new() } else { format!(" (ports: {})", Port::list(ports)) };
            format!("Sidekiq {} has no receive port '{}'{list}", card.part(), name.as_bstr())
        })
    });
    let port = selected.transpose()?;
    let what = || port.map_or("the default port".into(), Port::label);
    let hdl = port.map_or(0, |p| p.hdl);
    let trx = port.map_or(users.config == CONFIG_TRX, |p| p.trx);
    let dual = needs_dual(hdl);
    if let Some(tx) = &users.tx {
        if trx {
            return Err(format!(
                "{} cannot receive while the Sidekiq transmits (a TRX port does one at a time): choose a fixed \
                 receive port, or stop the transmitter",
                what()
            ));
        }
        if users.config != CONFIG_FIXED {
            return Err(format!(
                "the Sidekiq transmits in the {} RF port configuration: {} needs the fixed one",
                config_name(users.config),
                what()
            ));
        }
        if dual && !tx.dual {
            return Err(format!(
                "receive handle {} needs the dual channel mode, but the Sidekiq transmits in the single mode: \
                 receive on A1 or B1, or stop the transmitter",
                HANDLES[hdl as usize]
            ));
        }
    }
    // SAFETY: the card is open, here and below.
    unsafe {
        if handles > 1 && !users.tx.as_ref().is_some_and(|t| t.dual) {
            let r = skiq_write_chan_mode(card.num, if dual { MODE_DUAL } else { MODE_SINGLE });
            if dual {
                check(r, || format!("cannot select the dual channel mode for handle {}", HANDLES[hdl as usize]))?;
            }
        }
        let Some(port) = port else { return Ok((hdl, trx)) };
        if card.fixed_ok && card.trx_ok && users.tx.is_none() {
            let config = if port.trx { CONFIG_TRX } else { CONFIG_FIXED };
            check(skiq_write_rf_port_config(card.num, config), || {
                format!("cannot select the RF port configuration for {}", what())
            })?;
            users.config = config;
        }
        if port.trx {
            check(skiq_write_rf_port_operation(card.num, false), || format!("cannot set {} to receive", what()))?;
        }
        check(skiq_write_rx_rf_port_for_hdl(card.num, hdl, port.rf), || {
            format!("cannot select receive port {}", what())
        })?;
    }
    Ok((hdl, trx))
}

impl SkiqRx {
    pub fn open(cfg: &StreamConfig) -> Result<SkiqRx, String> {
        let card = Card::acquire(&cfg.args)?;
        let mut users = lock(&card.users);
        let (num, part) = (card.num, card.params.part);
        if users.rx.is_some() {
            return Err(format!(
                "{} is open already (wvt receives from one Sidekiq handle at a time)",
                card.description
            ));
        }
        let (handles, ports) = list_ports(&card, Way::Receive);
        let mut notes = Vec::new();

        // Another reference clock starts all the RF parts again, so it comes first.
        if cfg.ext_ref && users.tx.is_some() {
            notes.push("reference clock: as the transmitter set it".into());
        } else if cfg.ext_ref {
            // SAFETY: the card is open, here and below.
            match unsafe { skiq_write_ref_clock_select(num, REF_EXTERNAL) } {
                0 => log_info!("skiq", "external reference clock"),
                r => return Err(reference_error(part, r)),
            }
        }
        // The default is Q before I. An FPGA that keeps it: the host swaps them.
        // SAFETY: as above.
        let swap = unsafe { skiq_write_iq_order_mode(num, ORDER_IQ) } != 0;
        if swap {
            log_debug!("skiq", "the FPGA keeps Q/I order: wvt swaps the samples");
        }

        let (hdl, trx) = select_port(&card, &mut users, handles, &ports, &cfg.antenna)?;
        let mut rf = PORT_UNKNOWN;
        // SAFETY: as above; `rf` can be written.
        let port = match unsafe { skiq_read_rx_rf_port_for_hdl(num, hdl, &mut rf) } {
            0 if rf != PORT_UNKNOWN => format!("port {}", port_name(rf)),
            _ => "default port".into(),
        };
        // A handle without parameters has those of A1: with a wrong resolution the samples
        // would have a wrong level.
        let rx = &card.params.rx;
        let limits = if rx[hdl as usize].rate_max > 0 { rx[hdl as usize] } else { rx[0] };
        let resolution = if (1..=16).contains(&limits.resolution) { limits.resolution } else { 12 };
        let (rate_min, rate_max) = (f64::from(limits.rate_min), f64::from(limits.rate_max));
        let (from, to) = (fmt_si(rate_min, "S/s", 4), fmt_si(rate_max, "S/s", 4));
        log_info!(
            "skiq",
            "opened {}, handle {}, {port}: {resolution}-bit I/Q, {from} to {to}, {} to {}",
            card.description,
            HANDLES[hdl as usize],
            fmt_si(limits.lo_min as f64, "Hz", 4),
            fmt_si(limits.lo_max as f64, "Hz", 4)
        );

        if rate_max > 0.0 && (cfg.rate < rate_min * 0.999 || cfg.rate > rate_max * 1.001) {
            let (part, got) = (card.part(), fmt_si(cfg.rate, "S/s", 4));
            return Err(format!("Sidekiq {part} sample rate must be {from} to {to} (got {got})"));
        }
        // One sample clock for both: another rate would change the transmitter's too.
        if let Some(tx) = users.tx.filter(|tx| (cfg.rate - tx.rate).abs() > 1.0) {
            return Err(format!(
                "the Sidekiq is transmitting at {}: receive must use the same rate (one sample clock)",
                fmt_si(tx.rate, "S/s", 9)
            ));
        }
        let wide = bandwidth(cfg.bandwidth, cfg.rate);
        // SAFETY: as above.
        check(unsafe { skiq_write_rx_sample_rate_and_bandwidth(num, hdl, cfg.rate.round() as u32, wide) }, || {
            let bandwidth = fmt_si(wide.into(), "Hz", 4);
            format!("cannot set sample rate {}, bandwidth {bandwidth}", fmt_si(cfg.rate, "S/s", 6))
        })?;
        let (mut got_rate, mut got_wide, mut actual_wide, mut actual) = (0, 0, 0, 0.0);
        // SAFETY: as above; the values can be written.
        let r = unsafe {
            let (rate, wide) = (&mut got_rate, &mut got_wide);
            skiq_read_rx_sample_rate_and_bandwidth(num, hdl, rate, &mut actual, wide, &mut actual_wide)
        };
        let rate = if r == 0 && actual > 0.0 { actual } else { cfg.rate };
        if (rate - cfg.rate).abs() > 1.0 {
            notes.push(format!("rate set to {}", fmt_si(rate, "S/s", 7)));
        }
        notes.extend(check_sample_rate("skiq", rate).ok().flatten());
        let wide = if actual_wide > 0 { actual_wide } else { wide };
        log_debug!("skiq", "rate {}, bandwidth {}", fmt_si(rate, "S/s", 7), fmt_si(wide.into(), "Hz", 4));

        let mut d = SkiqRx {
            shared: Arc::new(Shared {
                seat: Seat { card: card.clone(), taken: false },
                hdl,
                resolution,
                swap,
                blocking: false,
                rate,
                tune_at: AtomicF64::new(LONG_AGO),
                overload_at: AtomicF64::new(LONG_AGO),
                quit: AtomicBool::new(false),
                fatal: Mutex::default(),
            }),
            ports,
            limits,
            gains: Gains { min: 0, max: 0, step: part_info(part).1, agc: false },
            notes,
            fc: AtomicF64::new(0.0),
            gain: Mutex::new(0.0),
            stream: Mutex::default(),
        };
        d.set_center_freq(cfg.fc)?;

        let (mut min, mut max) = (0, 0);
        // SAFETY: as above.
        unsafe {
            if skiq_read_rx_gain_index_range(num, hdl, &mut min, &mut max) == 0 && max >= min {
                (d.gains.min, d.gains.max) = (min, max);
            }
            // Not each card has automatic gain: this tells.
            d.gains.agc = skiq_write_rx_gain_mode(num, hdl, GAIN_AUTO) == 0;
        }
        let Gains { min, max, step, agc } = d.gains;
        let yes = if agc { "yes" } else { "no" };
        log_debug!("skiq", "gain index {min}-{max}, {step:.1} dB per step, automatic gain {yes}");
        d.set_gain(cfg.agc && agc, cfg.gain)?;
        if cfg.agc && !agc {
            d.notes.push("no automatic gain on this card: manual gain".into());
        }

        // To wait in the library takes less of the processor than to ask again and again.
        let mut t = NO_WAIT;
        // SAFETY: as above; `t` can be written.
        let blocking = unsafe {
            let set = skiq_set_rx_transfer_timeout(num, TIMEOUT_US) == 0;
            let known = skiq_get_rx_transfer_timeout(num, &mut t) == 0;
            set && !(known && [NO_WAIT, WAIT_NOT_SUPPORTED].contains(&t))
        };
        let shared = Arc::get_mut(&mut d.shared).expect("no thread has it yet");
        shared.blocking = blocking;
        // It was not streaming when it tuned.
        shared.tune_at.set(LONG_AGO);
        users.rx = Some(User { rate, trx, dual: needs_dual(hdl) });
        shared.seat.taken = true;
        Ok(d)
    }

    fn stop_stream(&self, stream: &mut Option<JoinHandle<()>>) {
        let Some(t) = stream.take() else { return };
        let s = &self.shared;
        s.quit.store(true, Release);
        // SAFETY: the card is open. This also ends a receive that waits.
        unsafe { skiq_stop_rx_streaming(s.seat.card.num, s.hdl) };
        let _ = t.join();
    }
    fn check_freq(&self, hz: f64) -> Result<(), String> {
        let (lo, hi) = (self.limits.lo_min as f64, self.limits.lo_max as f64);
        if hi > 0.0 && (hz < lo || hz > hi) {
            return Err(format!(
                "Sidekiq {} cannot tune to {} (range {} - {})",
                self.shared.seat.card.part(),
                fmt_si(hz, "Hz", 9),
                fmt_si(lo, "Hz", 4),
                fmt_si(hi, "Hz", 4)
            ));
        }
        if !(hz > 0.0) {
            return Err("center frequency must be positive".into());
        }
        Ok(())
    }
}

fn receive(s: &Shared, mut sink: Box<dyn Sink>) {
    let card = &s.seat.card;
    // About 20 ms for each delivery.
    let chunk = (s.rate * 0.02).clamp(4096.0, 4_194_304.0) as usize;
    let mut buf: Vec<i16> = Vec::new();
    let (mut next, mut overrun, mut errors, mut polled) = (None, false, 0, LONG_AGO);
    while !s.quit.load(Acquire) {
        let (mut hdl, mut data, mut count, mut timestamp, mut overload) = (s.hdl, null(), 0, 0, false);
        // SAFETY: the card streams until this thread has ended; the values can be written.
        let r = unsafe { wvt_skiq_receive(card.num, &mut hdl, &mut data, &mut count, &mut timestamp, &mut overload) };
        let t = now();
        match r {
            RX_SUCCESS => {
                errors = 0;
                if hdl != s.hdl || count == 0 {
                    continue;
                }
                // SAFETY: the block has `count` I/Q pairs until the next receive.
                let samples = unsafe { std::slice::from_raw_parts(data, count as usize * 2) };
                let settled = t - s.tune_at.get().max(card.slip_at.get()) > SETTLE;
                let lost = next.filter(|_| settled).map_or(0, |next| lost_samples(next, timestamp));
                const SLOW: &str = "Sidekiq overrun (host too slow)";
                if lost > 0 {
                    sink.gap(Some(lost), if overrun { SLOW } else { "Sidekiq sample loss" });
                } else if overrun {
                    sink.gap(None, SLOW);
                }
                overrun = false;
                next = Some(timestamp.wrapping_add(count.into()));
                if overload {
                    s.overload_at.set(t);
                }
                convert(samples, &mut buf, s.resolution, s.swap);
                if buf.len() >= chunk * 2 {
                    sink.data(bytes(&buf));
                    buf.clear();
                }
            }
            RX_NO_DATA if s.blocking => {}
            RX_NO_DATA => std::thread::sleep(Duration::from_micros(500)),
            // The timestamp of the next block tells how many.
            RX_OVERRUN => overrun = true,
            _ => {
                if s.quit.load(Acquire) {
                    break;
                }
                errors += 1;
                if errors >= 10 {
                    let e = format!("Sidekiq stopped streaming (receive error {r}; card removed?)");
                    log_error!("skiq", "{e}");
                    *lock(&s.fatal) = Some(e);
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        // On USB the blocks do not tell an overload.
        if t - polled > 0.5 {
            polled = t;
            let mut o = 0;
            // SAFETY: as above.
            if unsafe { skiq_read_rx_overload_state(card.num, s.hdl, &mut o) } == 0 && o != 0 {
                s.overload_at.set(t);
            }
        }
    }
}

impl Device for SkiqRx {
    fn start(&self, sink: Box<dyn Sink>) -> Result<(), String> {
        let mut stream = lock(&self.stream);
        self.stop_stream(&mut stream);
        let s = &self.shared;
        *lock(&s.fatal) = None;
        // SAFETY: the card is open.
        check(unsafe { skiq_start_rx_streaming(s.seat.card.num, s.hdl) }, || "cannot start Sidekiq streaming".into())?;
        log_debug!("skiq", "streaming started ({} receive)", if s.blocking { "blocking" } else { "polled" });
        s.quit.store(false, Release);
        let shared = s.clone();
        *stream = Some(std::thread::spawn(move || receive(&shared, sink)));
        Ok(())
    }
    fn stop(&self) {
        self.stop_stream(&mut lock(&self.stream));
    }
    fn set_center_freq(&self, hz: f64) -> Result<(), String> {
        self.check_freq(hz)?;
        let (s, t0) = (&*self.shared, now());
        let card = s.seat.card.num;
        s.tune_at.set(t0);
        // SAFETY: the card is open, here and below.
        let r = unsafe { skiq_write_rx_LO_freq(card, s.hdl, hz.round() as u64) };
        s.tune_at.set(now());
        check(r, || format!("cannot tune to {}", fmt_si(hz, "Hz", 9)))?;
        let (mut whole, mut actual) = (0, 0.0);
        // SAFETY: as above; the values can be written.
        let known = unsafe { skiq_read_rx_LO_freq(card, s.hdl, &mut whole, &mut actual) } == 0 && actual > 0.0;
        self.fc.set(if known { actual } else { hz });
        log_debug!("skiq", "tuned to {} in {:.0} ms", fmt_si(self.fc.get(), "Hz", 9), (now() - t0) * 1e3);
        Ok(())
    }
    fn set_gain(&self, agc: bool, db: f64) -> Result<(), String> {
        let mut gain = lock(&self.gain);
        let (card, hdl, g) = (self.shared.seat.card.num, self.shared.hdl, &self.gains);
        if agc {
            if !g.agc {
                return Err("this Sidekiq has no automatic gain".into());
            }
            // SAFETY: the card is open, here and below.
            check(unsafe { skiq_write_rx_gain_mode(card, hdl, GAIN_AUTO) }, || "cannot select automatic gain".into())?;
            log_debug!("skiq", "automatic gain");
            return Ok(());
        }
        // SAFETY: as above.
        check(unsafe { skiq_write_rx_gain_mode(card, hdl, GAIN_MANUAL) }, || "cannot select manual gain".into())?;
        let index = g.index(db);
        // SAFETY: as above.
        check(unsafe { skiq_write_rx_gain(card, hdl, index) }, || format!("cannot set gain index {index}"))?;
        *gain = g.db(index);
        log_debug!("skiq", "gain {:.1} dB (index {index} of {}-{})", *gain, g.min, g.max);
        Ok(())
    }
    fn center_freq(&self) -> f64 {
        self.fc.get()
    }
    fn sample_rate(&self) -> f64 {
        self.shared.rate
    }
    fn format(&self) -> SampleFormat {
        SampleFormat::Ci16
    }
    fn gain(&self) -> f64 {
        *lock(&self.gain)
    }
    fn gain_range(&self) -> GainRange {
        let g = &self.gains;
        GainRange { min: 0.0, max: g.db(g.max), step: g.step, agc: g.agc, ..Default::default() }
    }
    fn description(&self) -> BString {
        self.shared.seat.card.description.as_str().into()
    }
    fn caps(&self) -> Caps {
        let (card, l) = (&self.shared.seat.card, &self.limits);
        Caps {
            product: card.part(),
            usb: card.params.xport == XPORT_USB,
            antennas: self.ports.iter().map(Port::label).collect(),
            freq: (l.lo_min as f64, l.lo_max as f64),
            rate: (l.rate_min.into(), l.rate_max.into()),
            ..Default::default()
        }
    }
    fn notes(&self) -> Option<String> {
        let mut all = self.notes.clone();
        if now() - self.shared.overload_at.get() < 1.0 {
            all.push("RF overload (input above 0 dBm)".into());
        }
        (!all.is_empty()).then(|| all.join("; "))
    }
    fn fatal_error(&self) -> Option<String> {
        lock(&self.shared.fatal).clone()
    }
}
impl Drop for SkiqRx {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gains() {
        let m2 = Gains { min: 0, max: 76, step: 1.0, agc: true };
        assert_eq!([30.0, 30.4, -5.0, 100.0, f64::NAN].map(|db| m2.index(db)), [30, 30, 0, 76, 0]);
        let x4 = Gains { min: 195, max: 255, step: 0.5, agc: false };
        assert_eq!([0.0, 30.0, 10.2, 50.0, -1.0].map(|db| x4.index(db)), [195, 255, 215, 255, 195]);
        assert_eq!(x4.db(215), 10.0);
    }

    #[test]
    fn timestamps() {
        let gaps = [(1000, 1000), (1000, 2018), (u64::MAX - 99, 900), (5000, 4000)];
        assert_eq!(gaps.map(|(a, b)| lost_samples(a, b)), [0, 1018, 1000, -1000]);
    }

    #[test]
    fn samples() {
        let converted = |from: &[i16], resolution, swap| {
            let mut to = Vec::new();
            convert(from, &mut to, resolution, swap);
            to
        };
        assert_eq!(converted(&[2047, -2048, 1, -1], 12, false), [32752, -32768, 16, -16]);
        assert_eq!(converted(&[100, -200, 7, 9], 12, true), [-3200, 1600, 144, 112]);
        assert_eq!(converted(&[32767, -32768, 5, -5], 16, false), [32767, -32768, 5, -5]);
        assert_eq!(bytes(&[1, -2]), [1i16.to_ne_bytes(), (-2i16).to_ne_bytes()].concat());
    }
}
