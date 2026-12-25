//! The transmitter: one handle in the immediate mode. `skiq_transmit` waits until the FPGA
//! takes the block, so the thread runs at the sample rate. Before the start and after the stop
//! the card has the most attenuation, because the LO can leak.
use std::ffi::{c_int, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, Ordering::*};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use bstr::{BString, ByteSlice};
use wvt_common::num::fmt_si;
use wvt_common::{log_debug, log_error, log_info, log_warn};

use super::api::*;
use super::{
    bandwidth, check, config_name, list_ports, lock, needs_dual, now, port_name, reference_error, round, Card, Port,
    User, Users, Way, HANDLES, LONG_AGO,
};
use crate::device::{AtomicF64, GainRange};
use crate::transmit::{Fill, Transmitter, TxConfig, TxStats};

/// The transmitter's part of the card.
struct Seat {
    card: Arc<Card>,
    taken: bool,
    trx: bool,
}
impl Drop for Seat {
    fn drop(&mut self) {
        // Not always: `open` may have the lock.
        if !self.trx && !self.taken {
            return;
        }
        let mut users = lock(&self.card.users);
        if self.trx {
            // SAFETY: the card is open. The port receives again.
            unsafe { skiq_write_rf_port_operation(self.card.num, false) };
        }
        if self.taken {
            users.tx = None;
        }
    }
}

/// The memory that the library sends from. Only the transmitting thread uses it.
struct Block {
    block: *mut c_void,
    data: *mut i16,
    samples: usize,
}
// SAFETY: the memory belongs to no thread.
unsafe impl Send for Block {}
impl Block {
    fn new(samples: usize) -> Option<Block> {
        let mut data = null_mut();
        // SAFETY: `data` can be written.
        let block = unsafe { wvt_skiq_tx_block_new(samples as u32, &mut data) };
        (!block.is_null()).then_some(Block { block, data, samples })
    }
    fn data(&mut self) -> &mut [i16] {
        // SAFETY: the block has room for `samples` I/Q pairs, which it had set to 0.
        unsafe { std::slice::from_raw_parts_mut(self.data, self.samples * 2) }
    }
}
impl Drop for Block {
    fn drop(&mut self) {
        // SAFETY: from `wvt_skiq_tx_block_new`, once.
        unsafe { wvt_skiq_tx_block_free(self.block) };
    }
}

/// What the transmitting thread uses too.
struct Shared {
    block: Mutex<Option<Block>>,
    hdl: c_int,
    resolution: i32,
    /// The FPGA wants Q before I.
    swap: bool,
    quit: AtomicBool,
    sent: AtomicI64,
    underruns: AtomicI64,
    fatal: Mutex<Option<String>>,
    /// The last, so that the card closes after the rest.
    seat: Seat,
}

pub(crate) struct SkiqTx {
    /// The stream. The lock is held during each change.
    stream: Mutex<Option<JoinHandle<()>>>,
    shared: Arc<Shared>,
    port: String,
    notes: Vec<String>,
    lo: (f64, f64),
    /// Quarters of a dB.
    range: (i32, i32),
    attenuation: AtomicI32,
    rate: f64,
    fc: AtomicF64,
    block: usize,
}

/// The attenuation in quarters of a dB for a gain, which counts from the most attenuation: 0 dB
/// is the lowest power.
fn attenuation(gain: f64, (min, max): (i32, i32)) -> i32 {
    let max = max.max(min);
    if !gain.is_finite() {
        return max;
    }
    i64::from(max).saturating_sub(round(gain * 4.0)).clamp(min.into(), max.into()) as i32
}
fn gain_db(attenuation: i32, (_, max): (i32, i32)) -> f64 {
    f64::from(max - attenuation) / 4.0
}
/// Samples up to 1 in the resolution of the card; `swap` writes Q first.
fn convert(from: &[[f32; 2]], to: &mut [i16], resolution: i32, swap: bool) {
    let full = ((1 << (resolution.clamp(2, 16) - 1)) - 1) as f32;
    // A value that is not a number becomes 0.
    let one = |v: f32| (v.clamp(-1.0, 1.0) * full).round() as i16;
    for (&[i, q], to) in from.iter().zip(to.chunks_exact_mut(2)) {
        let (i, q) = (one(i), one(q));
        to.copy_from_slice(&if swap { [q, i] } else { [i, q] });
    }
}
/// The samples of a block for a rate: about 4 ms. With its header of 4 words, a block is a
/// multiple of 256 words.
fn block_samples(rate: f64) -> usize {
    let want = if rate.is_finite() && rate > 0.0 { rate * 0.004 } else { 0.0 };
    round((want + 4.0) / 256.0).clamp(1, 64) as usize * 256 - 4
}

/// The handle and the port for a name, "" = handle A1 on the port of the card. A receiver on
/// the card keeps its port configuration and its channel mode, and it needs a TRX port for
/// itself.
fn select_port(seat: &mut Seat, users: &mut Users, name: &[u8]) -> Result<(c_int, String), String> {
    let card = seat.card.clone();
    let (handles, ports) = list_ports(&card, Way::Transmit);
    let list = if ports.is_empty() { String::new() } else { format!(" (ports: {})", Port::list(&ports)) };
    let selected = (!name.is_empty()).then(|| {
        let e = || format!("Sidekiq {} has no transmit port '{}'{list}", card.part(), name.as_bstr());
        Port::find(&ports, name).ok_or_else(e)
    });
    let port = selected.transpose()?;
    let what = port.map_or("the default transmit port".into(), Port::label);
    let hdl = port.map_or(0, |p| p.hdl);
    let handle = HANDLES[hdl as usize];
    let need = port.map_or(users.config, |p| if p.trx { CONFIG_TRX } else { CONFIG_FIXED });
    seat.trx = need == CONFIG_TRX;
    let dual = needs_dual(hdl);
    // SAFETY: the card is open, here and below.
    unsafe {
        if let Some(rx) = &users.rx {
            if rx.trx {
                return Err(
                    "the live view receives on a TRX port, so the Sidekiq cannot transmit: receive on a fixed port"
                        .into(),
                );
            }
            if seat.trx {
                return Err(format!(
                    "{what} cannot transmit while the live view receives (a TRX port does one at a time): choose a \
                     fixed transmit port{list}"
                ));
            }
            if need != users.config {
                return Err(format!(
                    "the live view receives in the {} RF port configuration: {what} needs the {} one",
                    config_name(users.config),
                    config_name(need)
                ));
            }
            if dual && !rx.dual {
                return Err(format!(
                    "transmit handle {handle} needs the dual channel mode, but the live view receives in the single \
                     mode: transmit on A1 or B1, or stop the live view"
                ));
            }
        } else {
            if port.is_some() && card.fixed_ok && card.trx_ok && need != users.config {
                let r = skiq_write_rf_port_config(card.num, need);
                check(r, || format!("cannot select the RF port configuration for {what}"))?;
                users.config = need;
            }
            if handles > 1 || dual {
                let r = skiq_write_chan_mode(card.num, if dual { MODE_DUAL } else { MODE_SINGLE });
                if dual {
                    check(r, || format!("cannot select the dual channel mode for TX handle {handle}"))?;
                }
            }
        }
        if let Some(p) = port {
            let r = skiq_write_tx_rf_port_for_hdl(card.num, hdl, p.rf);
            check(r, || format!("cannot select transmit port {what}"))?;
        }
        if seat.trx {
            check(skiq_write_rf_port_operation(card.num, true), || format!("cannot set {what} to transmit"))?;
        }
        if let Some(p) = port {
            return Ok((hdl, p.label()));
        }
        let mut rf = PORT_UNKNOWN;
        if skiq_read_tx_rf_port_for_hdl(card.num, hdl, &mut rf) == 0 && rf != PORT_UNKNOWN {
            let p = Port { hdl, rf, name: port_name(rf), trx: seat.trx, tx: !seat.trx };
            return Ok((hdl, p.label()));
        }
    }
    Ok((hdl, "default".into()))
}

impl SkiqTx {
    pub fn open(cfg: &TxConfig) -> Result<SkiqTx, String> {
        let card = Card::acquire(&cfg.args)?;
        // Before the lock, which its drop takes.
        let mut seat = Seat { card: card.clone(), taken: false, trx: false };
        let mut users = lock(&card.users);
        let (num, part) = (card.num, card.params.part);
        if users.tx.is_some() {
            return Err(format!("{} transmits already", card.description));
        }
        if let Some(rx) = users.rx.filter(|rx| (cfg.rate - rx.rate).abs() > 1.0) {
            return Err(format!(
                "the Sidekiq is receiving at {}: transmit must use the same rate (one sample clock)",
                fmt_si(rx.rate, "S/s", 9)
            ));
        }
        let mut notes = Vec::new();
        match cfg.reference.as_slice() {
            b"" | b"internal" => {}
            b"external" if users.rx.is_some() => notes.push("reference clock: as the live view set it".into()),
            // SAFETY: the card is open, here and below.
            b"external" => match unsafe { skiq_write_ref_clock_select(num, REF_EXTERNAL) } {
                0 => log_info!("skiq", "transmit: external reference clock"),
                r => return Err(reference_error(part, r)),
            },
            other => {
                let got = other.as_bstr();
                return Err(format!("Sidekiq reference must be internal or external (got '{got}')"));
            }
        }
        // One order for both ways.
        // SAFETY: as above.
        let swap = unsafe { skiq_write_iq_order_mode(num, ORDER_IQ) } != 0;
        if swap {
            log_debug!("skiq", "transmit: the FPGA keeps Q/I order: wvt swaps the samples");
        }
        let (hdl, port) = select_port(&mut seat, &mut users, &cfg.antenna)?;

        // A handle without parameters has those of A1.
        let tx = &card.params.tx;
        let limits = if tx[hdl as usize].rate_max > 0 { &tx[hdl as usize] } else { &tx[0] };
        let mut bits = limits.resolution as u8;
        if !(1..=16).contains(&bits) {
            // SAFETY: as above; the value can be written.
            unsafe { skiq_read_tx_iq_resolution(num, &mut bits) };
        }
        let resolution = if (1..=16).contains(&bits) { bits.into() } else { 12 };
        let mut range = (limits.att_min, limits.att_max);
        if range.1 <= range.0 {
            range = (0, 359); // of the AD9361
            log_warn!("skiq", "the card gives no transmit attenuation range: wvt assumes 0-89.75 dB");
        }
        // SAFETY: as above. The card is quiet until the start.
        unsafe { skiq_write_tx_attenuation(num, hdl, range.1 as u16) };

        let (rate_min, rate_max) = (f64::from(limits.rate_min), f64::from(limits.rate_max));
        if rate_max > 0.0 && (cfg.rate < rate_min * 0.999 || cfg.rate > rate_max * 1.001) {
            return Err(format!(
                "Sidekiq {} transmit rate must be {} to {} (got {})",
                card.part(),
                fmt_si(rate_min, "S/s", 4),
                fmt_si(rate_max, "S/s", 4),
                fmt_si(cfg.rate, "S/s", 4)
            ));
        }
        let (whole, wide) = (cfg.rate.round() as u32, bandwidth(cfg.bandwidth, cfg.rate));
        let settings = || {
            let (mut rate, mut actual, mut wide, mut actual_wide) = (0, 0.0, 0, 0);
            // SAFETY: as above; the values can be written.
            let r = unsafe {
                let wide = &mut wide;
                skiq_read_tx_sample_rate_and_bandwidth(num, hdl, &mut rate, &mut actual, wide, &mut actual_wide)
            };
            (r == 0).then_some((rate, actual, wide))
        };
        // With a receiver, the clock has this rate already: only another bandwidth is written,
        // which does not stop the clock.
        let same = settings().is_some_and(|(rate, _, w)| rate == whole && !(cfg.bandwidth > 0.0 && w != wide));
        if users.rx.is_none() || !same {
            card.slip_at.set(now());
            // SAFETY: as above.
            check(unsafe { skiq_write_tx_sample_rate_and_bandwidth(num, hdl, whole, wide) }, || {
                let bandwidth = fmt_si(wide.into(), "Hz", 4);
                format!("cannot set transmit rate {}, bandwidth {bandwidth}", fmt_si(cfg.rate, "S/s", 6))
            })?;
        }
        let rate = settings().map(|s| s.1).filter(|r| *r > 0.0).unwrap_or(cfg.rate);
        if (rate - cfg.rate).abs() > 1.0 {
            notes.push(format!("rate set to {}", fmt_si(rate, "S/s", 7)));
        }

        let block = block_samples(rate);
        let mut t = SkiqTx {
            stream: Mutex::default(),
            shared: Arc::new(Shared {
                block: Mutex::default(),
                hdl,
                resolution,
                swap,
                quit: AtomicBool::new(false),
                sent: AtomicI64::new(0),
                underruns: AtomicI64::new(0),
                fatal: Mutex::default(),
                // `seat` cleans up until the end of this function.
                seat: Seat { card: card.clone(), taken: false, trx: false },
            }),
            port,
            notes,
            lo: (limits.lo_min as f64, limits.lo_max as f64),
            range,
            attenuation: AtomicI32::new(range.1),
            rate,
            fc: AtomicF64::new(0.0),
            block,
        };
        t.set_center_freq(cfg.fc)?;
        let _ = t.set_gain(cfg.gain); // it does not stream: only noted
                                      // SAFETY: as above.
        unsafe {
            check(skiq_write_tx_data_flow_mode(num, hdl, TX_IMMEDIATE), || {
                "cannot select the immediate transmit mode".into()
            })?;
            check(skiq_write_tx_block_size(num, hdl, block as u16), || {
                format!("cannot set the transmit block size to {block}")
            })?;
        }
        let memory = Block::new(block).ok_or("out of memory for the transmit block")?;

        users.tx = Some(User { rate, trx: seat.trx, dual: needs_dual(hdl) });
        let shared = Arc::get_mut(&mut t.shared).expect("no thread has it yet");
        shared.block = Mutex::new(Some(memory));
        (shared.seat.taken, shared.seat.trx) = (true, seat.trx);
        seat.trx = false;
        log_info!(
            "skiq",
            "transmitter {}, handle {}, port {}: {resolution}-bit I/Q, {}, attenuation {:.2}-{:.2} dB, {} to {}",
            card.description,
            HANDLES[hdl as usize],
            t.port,
            fmt_si(rate, "S/s", 7),
            f64::from(range.0) / 4.0,
            f64::from(range.1) / 4.0,
            fmt_si(t.lo.0, "Hz", 4),
            fmt_si(t.lo.1, "Hz", 4)
        );
        Ok(t)
    }

    fn card(&self) -> &Card {
        &self.shared.seat.card
    }
    /// Gives the LO that the card has now, and the error of the library.
    fn tune(&self, hz: f64) -> (f64, Result<(), String>) {
        let (card, hdl) = (self.card(), self.shared.hdl);
        // Not only while it sends: a receiver on the card sees the tuning of `open` too.
        card.slip_at.set(now());
        // SAFETY: the card is open, here and below.
        let r = unsafe { skiq_write_tx_LO_freq(card.num, hdl, hz.round() as u64) };
        let (mut whole, mut actual) = (0, 0.0);
        // SAFETY: as above; the values can be written.
        let known = unsafe { skiq_read_tx_LO_freq(card.num, hdl, &mut whole, &mut actual) } == 0 && actual > 0.0;
        let now = match (known, r) {
            (true, _) => actual,
            (_, 0) => hz,
            _ => self.fc.get(),
        };
        (now, check(r, || format!("cannot tune the transmitter to {}", fmt_si(hz, "Hz", 9))))
    }
    fn stop_stream(&self, stream: &mut Option<JoinHandle<()>>) {
        let Some(t) = stream.take() else { return };
        let (s, card) = (&self.shared, self.card());
        s.quit.store(true, Release);
        let _ = t.join();
        // SAFETY: the card is open.
        unsafe { skiq_stop_tx_streaming(card.num, s.hdl) };
        let _ = self.write_attenuation(self.range.1);
        card.slip_at.set(now());
        let TxStats { sent, underflows, .. } = self.stats();
        log_debug!("skiq", "transmit stopped: {sent} samples, {underflows} underruns");
    }
    fn write_attenuation(&self, a: i32) -> Result<(), String> {
        // SAFETY: the card is open.
        let r = unsafe { skiq_write_tx_attenuation(self.card().num, self.shared.hdl, a as u16) };
        check(r, || "cannot set the transmit attenuation".into())
    }
}

fn transmit(s: &Shared, mut fill: Fill) {
    let mut block = lock(&s.block);
    let Some(block) = block.as_mut() else { return };
    let card = s.seat.card.num;
    let poll = || {
        let mut n = 0;
        // SAFETY: the card is open while this thread runs, here and below.
        if unsafe { skiq_read_tx_num_underruns(card, s.hdl, &mut n) } == 0 {
            s.underruns.store(n.into(), Relaxed);
        }
    };
    let mut samples = vec![[0f32; 2]; block.samples];
    let (mut errors, mut polled) = (0, LONG_AGO);
    while !s.quit.load(Acquire) {
        fill(&mut samples);
        convert(&samples, block.data(), s.resolution, s.swap);
        // SAFETY: as above; the block has the size that the card was told.
        let r = unsafe { skiq_transmit(card, s.hdl, block.block, null_mut()) };
        if r != 0 {
            if s.quit.load(Acquire) {
                break;
            }
            errors += 1;
            if errors >= 10 {
                let e = format!("Sidekiq stopped accepting samples (transmit error {r}; card removed?)");
                log_error!("skiq", "{e}");
                *lock(&s.fatal) = Some(e);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        errors = 0;
        s.sent.fetch_add(samples.len() as i64, Relaxed);
        if now() - polled > 0.5 {
            polled = now();
            poll();
        }
    }
    poll();
}

impl Transmitter for SkiqTx {
    fn start(&self, fill: Fill) -> Result<(), String> {
        let mut stream = lock(&self.stream);
        self.stop_stream(&mut stream);
        let (s, card) = (&self.shared, self.card());
        *lock(&s.fatal) = None;
        let a = self.attenuation.load(Relaxed);
        self.write_attenuation(a)?;
        card.slip_at.set(now());
        // SAFETY: the card is open.
        let r = unsafe { skiq_start_tx_streaming(card.num, s.hdl) };
        if r != 0 {
            let _ = self.write_attenuation(self.range.1);
        }
        check(r, || "cannot start transmitting".into())?;
        let block = self.block;
        log_debug!("skiq", "transmit started: {block} samples per block, attenuation {:.2} dB", f64::from(a) / 4.0);
        s.quit.store(false, Release);
        let shared = s.clone();
        *stream = Some(std::thread::spawn(move || transmit(&shared, fill)));
        Ok(())
    }
    fn stop(&self) {
        self.stop_stream(&mut lock(&self.stream));
    }
    /// The SDK refuses a frequency that it cannot tune to. If the LO moved all the same, it
    /// goes back to the last good one, and if that fails too, the transmitter stops.
    fn set_center_freq(&self, hz: f64) -> Result<(), String> {
        let stream = lock(&self.stream);
        let running = stream.is_some();
        let text = |f: f64| fmt_si(f, "Hz", 9);
        let (lo, hi) = self.lo;
        if hi > 0.0 && (hz < lo - 1.0 || hz > hi + 1.0) {
            return Err(format!(
                "Sidekiq {} cannot transmit at {} (range {} - {})",
                self.card().part(),
                text(hz),
                fmt_si(lo, "Hz", 4),
                fmt_si(hi, "Hz", 4)
            ));
        }
        if !(hz > 0.0) {
            return Err("center frequency must be positive".into());
        }
        let near = |a: f64, b: f64| (a - b).abs() <= 1.0;
        let old = self.fc.get();
        let (f, tuned) = self.tune(hz);
        let e = match tuned {
            Ok(()) if near(f, hz) => {
                self.fc.set(f);
                return Ok(());
            }
            Ok(()) => format!("Sidekiq cannot transmit at {}; it tuned to {}", text(hz), text(f)),
            Err(e) => e,
        };
        if !running || near(f, old) {
            self.fc.set(f);
            return Err(if running { format!("{e}; still transmitting at {}", text(old)) } else { e });
        }
        let (f, back) = self.tune(old);
        self.fc.set(f);
        if back.is_ok() && near(f, old) {
            log_warn!("tx", "retune to {} failed, back at {}", text(hz), text(old));
            return Err(format!("{e}; still transmitting at {}", text(old)));
        }
        *lock(&self.shared.fatal) = Some(format!(
            "retune failed and the transmitter could not return to {} (now at {}): {e}",
            text(old),
            text(f)
        ));
        // Nothing goes out from now on; `stop` joins the thread.
        self.shared.quit.store(true, Release);
        Err(e)
    }
    fn set_gain(&self, db: f64) -> Result<(), String> {
        let stream = lock(&self.stream);
        let a = attenuation(db, self.range);
        // Before the start the card stays quiet.
        if stream.is_some() {
            self.write_attenuation(a)?;
        }
        self.attenuation.store(a, Relaxed);
        log_debug!("skiq", "transmit gain {:.2} dB (attenuation {:.2} dB)", gain_db(a, self.range), f64::from(a) / 4.0);
        Ok(())
    }
    fn center_freq(&self) -> f64 {
        self.fc.get()
    }
    fn sample_rate(&self) -> f64 {
        self.rate
    }
    fn gain(&self) -> f64 {
        gain_db(self.attenuation.load(Relaxed), self.range)
    }
    fn gain_range(&self) -> GainRange {
        GainRange { max: gain_db(self.range.0, self.range), step: 0.25, agc: false, ..Default::default() }
    }
    fn description(&self) -> BString {
        self.card().description.as_str().into()
    }
    fn antenna(&self) -> BString {
        self.port.as_str().into()
    }
    fn notes(&self) -> Option<String> {
        let mut all = self.notes.clone();
        if self.stats().underflows > 5 {
            all.push("underruns: the host could not keep up (gaps in the transmitted signal)".into());
        }
        (!all.is_empty()).then(|| all.join("; "))
    }
    fn fatal_error(&self) -> Option<String> {
        lock(&self.shared.fatal).clone()
    }
    fn stats(&self) -> TxStats {
        let s = &self.shared;
        TxStats { sent: s.sent.load(Relaxed), underflows: s.underruns.load(Relaxed), ..Default::default() }
    }
}
impl Drop for SkiqTx {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gains() {
        let m2 = (0, 359);
        assert_eq!([0.0, 89.75, 10.0, -5.0, 200.0, f64::NAN].map(|g| attenuation(g, m2)), [359, 0, 319, 359, 0, 359]);
        assert_eq!(attenuation(5.0, (20, 10)), 20);
        assert_eq!(gain_db(319, m2), 10.0);
    }

    #[test]
    fn samples() {
        let from = [[1.0, 0.0], [-1.0, 0.5], [2.0, -3.0], [f32::NAN, 0.25]];
        let converted = |n: usize, resolution, swap| {
            let mut to = vec![0; n * 2];
            convert(&from[..n], &mut to, resolution, swap);
            to
        };
        assert_eq!(converted(4, 12, false), [2047, 0, -2047, 1024, 2047, -2047, 0, 512]);
        assert_eq!(converted(2, 16, true), [0, 32767, 16384, -32767]);
        assert_eq!([1e6, 0.0, 245.76e6].map(block_samples), [4092, 252, 16380]);
        assert!([233e3, 2e6, 10e6, 61.44e6, 1e9].iter().all(|r| (block_samples(*r) + 4) % 256 == 0));
    }
}
