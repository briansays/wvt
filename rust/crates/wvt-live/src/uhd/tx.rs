//! The transmitter: one burst from the start to the stop. UHD converts the samples and waits
//! until the device takes them, so the thread runs at the sample rate.
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::*};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use bstr::BString;
use wvt_common::num::fmt_si;
use wvt_common::{log_debug, log_warn};

use super::api::*;
use super::{
    c_text, check, connect, failed, gain_range, join, known, list, lock, range_text, span, tune, within, Object, Seat,
    Usrp,
};
use crate::device::{AtomicF64, GainRange};
use crate::transmit::{Fill, Transmitter, TxConfig, TxStats};

struct Stream {
    streamer: Object,
    /// Of the first packet of the burst, those between, and the last.
    first: Object,
    middle: Object,
    last: Object,
    events: Object,
    /// Samples per packet.
    packet: usize,
}
impl Stream {
    fn new(usrp: &Usrp, channel: usize) -> Option<Stream> {
        // SAFETY: the handles can be written, here and below.
        let streamer = Object::new(|h| unsafe { uhd_tx_streamer_make(h) }, uhd_tx_streamer_free)?;
        // Floats here, 16 bits on the wire: 1.0 is full scale.
        if connect(usrp.h, uhd_usrp_get_tx_stream, &streamer, c"fc32", channel) != 0 {
            return None;
        }
        let metadata = |start, end| {
            // SAFETY: as above.
            Object::new(|h| unsafe { uhd_tx_metadata_make(h, false, 0, 0.0, start, end) }, uhd_tx_metadata_free)
        };
        let (first, middle, last) = (metadata(true, false)?, metadata(false, false)?, metadata(false, true)?);
        // SAFETY: as above.
        let events = Object::new(|h| unsafe { uhd_async_metadata_make(h) }, uhd_async_metadata_free)?;
        let mut packet = 0;
        // SAFETY: the streamer is open; the value can be written.
        unsafe { uhd_tx_streamer_max_num_samps(streamer.h, &mut packet) };
        Some(Stream { streamer, first, middle, last, events, packet: if packet == 0 { 2048 } else { packet } })
    }
    /// Gives how many samples the device took.
    fn send(&mut self, samples: &[[f32; 2]], part: Part) -> Result<usize, String> {
        let metadata = match part {
            Part::First => &mut self.first,
            Part::Middle => &mut self.middle,
            Part::Last => &mut self.last,
        };
        let from = [samples.as_ptr().cast::<c_void>()];
        let mut n = 0;
        // SAFETY: both objects are open, and UHD reads this many samples.
        let r = unsafe {
            uhd_tx_streamer_send(self.streamer.h, from.as_ptr(), samples.len(), &mut metadata.h, 0.5, &mut n)
        };
        check(r, || "transmit failed".into()).map(|()| n.min(samples.len()))
    }
    fn count_events(&mut self, s: &Shared) {
        loop {
            let (mut valid, mut code) = (false, 0);
            // SAFETY: as above; the values can be written.
            unsafe {
                let r = uhd_tx_streamer_recv_async_msg(self.streamer.h, &mut self.events.h, 0.0, &mut valid);
                if r != 0 || !valid {
                    return;
                }
                uhd_async_metadata_event_code(self.events.h, &mut code);
            }
            let count = match code {
                TX_UNDERFLOW | TX_UNDERFLOW_IN_PACKET => &s.underflows,
                TX_SEQUENCE_ERROR | TX_SEQUENCE_ERROR_IN_BURST => &s.sequence_errors,
                TX_TIME_ERROR => &s.time_errors,
                _ => continue,
            };
            count.fetch_add(1, Relaxed);
        }
    }
}
#[derive(Clone, Copy)]
enum Part {
    First,
    Middle,
    Last,
}

/// What the transmitting thread uses too.
struct Shared {
    stream: Mutex<Stream>,
    quit: AtomicBool,
    sent: AtomicI64,
    underflows: AtomicI64,
    sequence_errors: AtomicI64,
    time_errors: AtomicI64,
    fatal: Mutex<Option<String>>,
    /// The last, so that the device closes after the stream.
    seat: Seat,
}

pub(crate) struct UhdTx {
    /// The stream. The lock is held during each start, stop and retune.
    thread: Mutex<Option<JoinHandle<()>>>,
    shared: Arc<Shared>,
    channel: usize,
    description: BString,
    antenna: BString,
    freqs: (f64, f64),
    range: GainRange,
    rate: f64,
    fc: AtomicF64,
    gain: AtomicF64,
}

/// UHD takes a frequency out of range and tunes to the nearest one: it must not get it.
fn check_range(hz: f64, freqs: (f64, f64)) -> Result<(), String> {
    match range_text(freqs, "Hz") {
        Some(range) if known(freqs) && (hz < freqs.0 - 1.0 || hz > freqs.1 + 1.0) => {
            Err(format!("USRP cannot transmit at {} ({range})", fmt_si(hz, "Hz", 9)))
        }
        _ => Ok(()),
    }
}
/// Gives the frequency that the device has now.
fn tune_to(usrp: &Usrp, channel: usize, hz: f64) -> (f64, Result<(), String>) {
    let (r, _) = tune(usrp.h, uhd_usrp_set_tx_freq, hz, channel);
    let r = check(r, || format!("cannot tune the transmitter to {}", fmt_si(hz, "Hz", 9)));
    let mut f = hz;
    // SAFETY: the device is open; the value can be written.
    unsafe { uhd_usrp_get_tx_freq(usrp.h, channel, &mut f) };
    let exact = |()| match (f - hz).abs() <= 1.0 {
        true => Ok(()),
        false => {
            let (asked, got) = (fmt_si(hz, "Hz", 9), fmt_si(f, "Hz", 9));
            Err(format!("USRP cannot transmit at {asked}; it tuned to {got}"))
        }
    };
    (f, r.and_then(exact))
}
/// Gives the gain that the device has then.
fn set_gain(usrp: &Usrp, channel: usize, range: &GainRange, db: f64) -> Result<f64, String> {
    // SAFETY: the device is open, here and below; the empty name means all the stages.
    let r = unsafe { uhd_usrp_set_tx_gain(usrp.h, within(db, range), channel, c"".as_ptr()) };
    check(r, || "cannot set the transmit gain".into())?;
    let mut gain = db;
    // SAFETY: as above; the value can be written.
    unsafe { uhd_usrp_get_tx_gain(usrp.h, channel, c"".as_ptr(), &mut gain) };
    Ok(gain)
}

impl UhdTx {
    pub fn open(cfg: &TxConfig) -> Result<UhdTx, String> {
        let usrp = Usrp::acquire(&cfg.args)?;
        let h = usrp.h;
        let channels = usrp.channels(cfg.channel, true)?;
        usrp.set_reference(cfg.reference.as_ref())?;
        let channel = cfg.channel as usize;
        if usrp.usb && usrp.rx_users.load(Relaxed) > 0 {
            let mut rate = 0.0;
            // SAFETY: the device is open, here and below; the values can be written.
            unsafe { uhd_usrp_get_rx_rate(h, 0, &mut rate) };
            if (rate - cfg.rate).abs() > 1.0 {
                return Err(format!(
                    "the USRP is receiving at {}; transmit at the same rate while receiving (the B2xx derives both \
                     from one clock)",
                    fmt_si(rate, "S/s", 9)
                ));
            }
        }
        // SAFETY: as above; `list` and `span` give handles of the right kind.
        let (antennas, freqs) = unsafe {
            (list(|v| uhd_usrp_get_tx_antennas(h, channel, v)), span(|m| uhd_usrp_get_tx_freq_range(h, channel, m)))
        };
        // The first port of the channel transmits: TX/RX on the B2xx and N3xx, TX/RX0 on the X410.
        let antenna = match antennas.first() {
            _ if !cfg.antenna.is_empty() => cfg.antenna.clone(),
            Some(first) => first.as_str().into(),
            None => "TX/RX".into(),
        };
        log_debug!(
            "uhd",
            "tx channel {channel} of {channels}: antennas {}, tuning {}",
            join(&antennas),
            range_text(freqs, "Hz").unwrap_or_default()
        );
        // SAFETY: as above; the text ends with a 0.
        let r = unsafe { uhd_usrp_set_tx_antenna(h, c_text(&antenna).as_ptr(), channel) };
        check(r, || format!("cannot select transmit antenna {antenna}")).map_err(|e| match &antennas[..] {
            [] => e,
            all => format!("{e} (this channel has: {})", join(all)),
        })?;
        // SAFETY: as above.
        check(unsafe { uhd_usrp_set_tx_rate(h, cfg.rate, channel) }, || "cannot set the transmit sample rate".into())?;
        let mut rate = 0.0;
        // SAFETY: as above.
        unsafe { uhd_usrp_get_tx_rate(h, channel, &mut rate) };
        if (rate - cfg.rate).abs() > 1.0 {
            // The generator makes the rate that was asked: another one would move its signals.
            let (asked, nearest) = (fmt_si(cfg.rate, "S/s", 9), fmt_si(rate, "S/s", 9));
            return Err(format!("the USRP can't transmit at {asked} (nearest: {nearest})"));
        }
        if cfg.bandwidth > 0.0 {
            // SAFETY: as above.
            let r = unsafe { uhd_usrp_set_tx_bandwidth(h, cfg.bandwidth, channel) };
            check(r, || "cannot set the transmit bandwidth".into())?;
        }
        // SAFETY: as above; the empty name means all the stages.
        let range = gain_range(|m| unsafe { uhd_usrp_get_tx_gain_range(h, c"".as_ptr(), channel, m) }, false);
        let gain = set_gain(&usrp, channel, &range, cfg.gain)?;
        check_range(cfg.fc, freqs)?;
        let (fc, tuned) = tune_to(&usrp, channel, cfg.fc);
        tuned?;
        let stream = Stream::new(&usrp, channel).ok_or_else(|| failed("cannot create the transmit stream"))?;
        Ok(UhdTx {
            thread: Mutex::default(),
            channel,
            description: usrp.describe(channel, channels),
            antenna,
            freqs,
            range,
            rate,
            fc: AtomicF64::new(fc),
            gain: AtomicF64::new(gain),
            shared: Arc::new(Shared {
                stream: Mutex::new(stream),
                quit: AtomicBool::new(false),
                sent: AtomicI64::new(0),
                underflows: AtomicI64::new(0),
                sequence_errors: AtomicI64::new(0),
                time_errors: AtomicI64::new(0),
                fatal: Mutex::default(),
                seat: Seat::new(usrp, true),
            }),
        })
    }
    fn usrp(&self) -> &Usrp {
        &self.shared.seat.usrp
    }
    fn stop_stream(&self, thread: &mut Option<JoinHandle<()>>) {
        let Some(t) = thread.take() else { return };
        self.shared.quit.store(true, Release);
        let _ = t.join();
    }
}

/// Runs until `quit`; an error ends it.
fn send(s: &Shared, stream: &mut Stream, mut fill: Fill) -> Result<(), String> {
    let mut samples = vec![[0f32; 2]; stream.packet];
    let (mut part, mut timeouts) = (Part::First, 0);
    while !s.quit.load(Acquire) {
        fill(&mut samples);
        let mut done = 0;
        while done < samples.len() && !s.quit.load(Acquire) {
            let n = stream.send(&samples[done..], part)?;
            if n == 0 {
                timeouts += 1;
                if timeouts > 10 {
                    return Err("USRP stopped accepting samples (unplugged?)".into());
                }
                continue;
            }
            (timeouts, part) = (0, Part::Middle);
            done += n;
            s.sent.fetch_add(n as i64, Relaxed);
        }
        stream.count_events(s);
    }
    Ok(())
}

impl Transmitter for UhdTx {
    fn start(&self, fill: Fill) -> Result<(), String> {
        let mut thread = lock(&self.thread);
        self.stop_stream(&mut thread);
        self.shared.quit.store(false, Release);
        let s = self.shared.clone();
        *thread = Some(std::thread::spawn(move || {
            let mut stream = lock(&s.stream);
            if let Err(e) = send(&s, &mut stream, fill) {
                *lock(&s.fatal) = Some(e);
            }
            // Always the end of the burst: without it, the device waits for more samples with
            // the transmitter on. After an error this can fail too.
            let _ = stream.send(&[], Part::Last);
            stream.count_events(&s);
        }));
        Ok(())
    }
    fn stop(&self) {
        self.stop_stream(&mut lock(&self.thread));
    }
    /// If the device takes another frequency while it transmits, it goes back to the last good
    /// one, and if that fails too, the transmitter stops: nothing goes out on a frequency that
    /// nobody chose.
    fn set_center_freq(&self, hz: f64) -> Result<(), String> {
        let thread = lock(&self.thread);
        check_range(hz, self.freqs)?;
        let text = |f: f64| fmt_si(f, "Hz", 9);
        let before = self.fc.get();
        let (now, r) = tune_to(self.usrp(), self.channel, hz);
        self.fc.set(now);
        let Err(e) = r else { return Ok(()) };
        if thread.is_none() {
            return Err(e);
        }
        let (now, back) = tune_to(self.usrp(), self.channel, before);
        self.fc.set(now);
        if back.is_ok() {
            log_warn!("tx", "retune to {} failed, back at {}", text(hz), text(before));
            return Err(format!("{e}; still transmitting at {}", text(before)));
        }
        *lock(&self.shared.fatal) = Some(format!(
            "retune failed and the transmitter could not return to {} (now at {}): {e}",
            text(before),
            text(now)
        ));
        self.shared.quit.store(true, Release);
        Err(e)
    }
    fn set_gain(&self, db: f64) -> Result<(), String> {
        self.gain.set(set_gain(self.usrp(), self.channel, &self.range, db)?);
        Ok(())
    }
    fn center_freq(&self) -> f64 {
        self.fc.get()
    }
    fn sample_rate(&self) -> f64 {
        self.rate
    }
    fn gain(&self) -> f64 {
        self.gain.get()
    }
    fn gain_range(&self) -> GainRange {
        self.range.clone()
    }
    fn description(&self) -> BString {
        self.description.clone()
    }
    fn antenna(&self) -> BString {
        self.antenna.clone()
    }
    fn notes(&self) -> Option<String> {
        let often = self.shared.underflows.load(Relaxed) > 5;
        let usb = self.usrp().usb && self.rate > 8e6;
        often.then(|| match usb {
            true => "frequent underflows: is the USRP on a USB 3 port?".into(),
            false => "underflows: the host could not keep up (gaps in the transmitted signal)".into(),
        })
    }
    fn fatal_error(&self) -> Option<String> {
        lock(&self.shared.fatal).clone()
    }
    fn stats(&self) -> TxStats {
        let s = &self.shared;
        TxStats {
            sent: s.sent.load(Relaxed),
            underflows: s.underflows.load(Relaxed),
            sequence_errors: s.sequence_errors.load(Relaxed),
            time_errors: s.time_errors.load(Relaxed),
        }
    }
}
impl Drop for UhdTx {
    fn drop(&mut self) {
        self.stop();
    }
}
