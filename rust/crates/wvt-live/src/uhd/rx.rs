//! The receiver: I/Q of 16 bits, as they come from the device.
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use bstr::BString;
use wvt_common::num::fmt_si;
use wvt_common::{log_debug, log_warn};
use wvt_io::format::SampleFormat;

use super::api::*;
use super::{
    c_text, check, connect, failed, gain_range, join, list, lock, range_text, span, tune, within, Object, Seat, Usrp,
};
use crate::device::{AtomicF64, Caps, Device, GainRange, Sink, StreamConfig};

struct Stream {
    streamer: Object,
    metadata: Object,
    /// Samples per packet.
    packet: usize,
}
impl Stream {
    /// Gives the number of samples in `buf`.
    fn receive(&mut self, buf: &mut [[i16; 2]], timeout: f64) -> Result<usize, String> {
        let to = [buf.as_mut_ptr().cast::<c_void>()];
        let mut n = 0;
        // SAFETY: both objects are open, and the buffer has this size.
        let r = unsafe {
            uhd_rx_streamer_recv(self.streamer.h, to.as_ptr(), buf.len(), &mut self.metadata.h, timeout, false, &mut n)
        };
        check(r, || "receive failed".into()).map(|()| n.min(buf.len()))
    }
    fn error_code(&self) -> c_int {
        let mut e = 0;
        // SAFETY: the metadata is open; the value can be written.
        unsafe { uhd_rx_metadata_error_code(self.metadata.h, &mut e) };
        e
    }
    /// The time of the first sample, in seconds.
    fn time(&self) -> Option<f64> {
        let (mut has, mut whole, mut part) = (false, 0, 0.0);
        // SAFETY: as above.
        unsafe {
            uhd_rx_metadata_has_time_spec(self.metadata.h, &mut has);
            if has {
                uhd_rx_metadata_time_spec(self.metadata.h, &mut whole, &mut part);
            }
        }
        has.then_some(whole as f64 + part)
    }
    fn command(&self, mode: c_int) -> Error {
        let command = StreamCommand {
            stream_mode: mode,
            num_samps: 0,
            stream_now: true,
            time_spec_full_secs: 0,
            time_spec_frac_secs: 0.0,
        };
        // SAFETY: the streamer is open.
        unsafe { uhd_rx_streamer_issue_stream_cmd(self.streamer.h, &command) }
    }
}

/// What the receiving thread uses too.
struct Shared {
    stream: Mutex<Stream>,
    rate: f64,
    quit: AtomicBool,
    overflows: AtomicU32,
    fatal: Mutex<Option<String>>,
    /// The last, so that the device closes after the stream.
    seat: Seat,
}

pub(crate) struct UhdRx {
    /// The stream. The lock is held during each start and stop.
    thread: Mutex<Option<JoinHandle<()>>>,
    shared: Arc<Shared>,
    channel: usize,
    description: BString,
    note: Option<String>,
    caps: Caps,
    range: GainRange,
    gain: AtomicF64,
    fc: AtomicF64,
}

/// What the device is asked before the stream exists.
struct Front<'a> {
    usrp: &'a Usrp,
    channel: usize,
    caps: &'a Caps,
    range: &'a GainRange,
}
impl Front<'_> {
    /// Gives the frequency that the device has now.
    fn tune(&self, hz: f64) -> (f64, Result<(), String>) {
        let (h, channel) = (self.usrp.h, self.channel);
        let (r, result) = tune(h, uhd_usrp_set_rx_freq, hz, channel);
        if let Err(e) = check(r, || format!("cannot tune to {}", fmt_si(hz, "Hz", 9))) {
            return (f64::NAN, Err(e));
        }
        let mut f = hz;
        // SAFETY: the device is open; the value can be written.
        unsafe { uhd_usrp_get_rx_freq(h, channel, &mut f) };
        let (rf, dsp) = (result.actual_rf_freq, result.actual_dsp_freq);
        log_debug!("uhd", "rx tune {hz:.0} Hz: RF {rf:.0} Hz, DSP {dsp:.0} Hz, result {f:.0} Hz");
        if (f - hz).abs() > 1.0 {
            let range = range_text(self.caps.freq, "Hz").map_or(String::new(), |r| format!(" ({r})"));
            let (asked, got) = (fmt_si(hz, "Hz", 9), fmt_si(f, "Hz", 9));
            return (f, Err(format!("USRP cannot tune to {asked}{range}; tuned to {got}")));
        }
        (f, Ok(()))
    }
    /// Gives the gain that was set, which automatic gain leaves open.
    fn set_gain(&self, agc: bool, db: f64) -> Result<Option<f64>, String> {
        let (h, channel) = (self.usrp.h, self.channel);
        if agc {
            // SAFETY: the device is open, here and below.
            let r = unsafe { uhd_usrp_set_rx_agc(h, true, channel) };
            return check(r, || "cannot enable AGC (not every USRP has one)".into()).map(|()| None);
        }
        let (gain, GainRange { min, max, .. }) = (within(db, self.range), self.range);
        // SAFETY: as above; the empty name means all the stages. A device without automatic
        // gain refuses the first call.
        let r = unsafe {
            uhd_usrp_set_rx_agc(h, false, channel);
            uhd_usrp_set_rx_gain(h, gain, channel, c"".as_ptr())
        };
        check(r, || "cannot set gain".into())?;
        if db < *min || db > *max {
            log_warn!("uhd", "gain {db:.2} dB is outside {min:.2}-{max:.2} dB, clamped");
        }
        Ok(Some(gain))
    }
}

fn query_caps(usrp: &Usrp, channel: usize, channels: usize) -> Caps {
    let h = usrp.h;
    // SAFETY: the device is open, and `list` and `span` give handles of the right kind.
    let caps = unsafe {
        Caps {
            product: usrp.product.clone(),
            usb: usrp.usb,
            channels: channels as i32,
            antennas: list(|v| uhd_usrp_get_rx_antennas(h, channel, v)),
            refs: list(|v| uhd_usrp_get_clock_sources(h, 0, v)),
            freq: span(|m| uhd_usrp_get_rx_freq_range(h, channel, m)),
            rate: span(|m| uhd_usrp_get_rx_rates(h, channel, m)),
            bandwidth: span(|m| uhd_usrp_get_rx_bandwidth_range(h, channel, m)),
        }
    };
    log_debug!(
        "uhd",
        "rx channel {channel} of {channels}: antennas {}, references {}, tuning {}, rates {}, bandwidth {}",
        join(&caps.antennas),
        join(&caps.refs),
        range_text(caps.freq, "Hz").unwrap_or_default(),
        range_text(caps.rate, "S/s").unwrap_or("?".into()),
        range_text(caps.bandwidth, "Hz").unwrap_or_default()
    );
    caps
}

impl UhdRx {
    pub fn open(cfg: &StreamConfig) -> Result<UhdRx, String> {
        let usrp = Usrp::acquire(&cfg.args)?;
        let h = usrp.h;
        let channels = usrp.channels(cfg.channel, false)?;
        usrp.set_reference(cfg.reference.as_ref())?;
        let channel = cfg.channel as usize;
        if usrp.usb && usrp.tx_users.load(Relaxed) > 0 {
            // Another rate would change the clock, and with it the rate of the transmitter.
            let mut rate = 0.0;
            // SAFETY: the device is open, here and below; the values can be written.
            unsafe { uhd_usrp_get_tx_rate(h, 0, &mut rate) };
            if (rate - cfg.rate).abs() > 1.0 {
                return Err(format!(
                    "the USRP is transmitting at {}; receive at the same rate while transmitting (or stop \
                     transmitting first)",
                    fmt_si(rate, "S/s", 9)
                ));
            }
        }
        let caps = query_caps(&usrp, channel, channels);

        if !cfg.antenna.is_empty() {
            // SAFETY: as above; the text ends with a 0.
            let r = unsafe { uhd_usrp_set_rx_antenna(h, c_text(&cfg.antenna).as_ptr(), channel) };
            check(r, || format!("cannot select antenna {}", cfg.antenna)).map_err(|e| match &caps.antennas[..] {
                [] => e,
                all => format!("{e} (this channel has: {})", join(all)),
            })?;
        }
        // SAFETY: as above.
        check(unsafe { uhd_usrp_set_rx_rate(h, cfg.rate, channel) }, || "cannot set sample rate".into())?;
        let mut rate = 0.0;
        // SAFETY: as above.
        unsafe { uhd_usrp_get_rx_rate(h, channel, &mut rate) };
        let note = ((rate - cfg.rate).abs() > 1.0).then(|| {
            // The network devices divide a fixed clock.
            let why = " (the master clock divided by a whole number; master_clock_rate= in the args changes the clock)";
            format!("rate coerced to {}{}", fmt_si(rate, "S/s", 9), if usrp.usb { "" } else { why })
        });
        if cfg.bandwidth > 0.0 {
            // SAFETY: as above.
            let r = unsafe { uhd_usrp_set_rx_bandwidth(h, cfg.bandwidth, channel) };
            check(r, || "cannot set bandwidth".into())?;
        }
        // SAFETY: as above; the empty name means all the stages.
        let range = gain_range(|m| unsafe { uhd_usrp_get_rx_gain_range(h, c"".as_ptr(), channel, m) }, true);
        let front = Front { usrp: &usrp, channel, caps: &caps, range: &range };
        let (fc, tuned) = front.tune(cfg.fc);
        tuned?;
        let gain = front.set_gain(cfg.agc, cfg.gain)?.unwrap_or(cfg.gain);

        // sc16 as on the wire: no conversion, and the smallest recordings.
        let stream = || {
            // SAFETY: the handles can be written.
            let streamer = Object::new(|h| unsafe { uhd_rx_streamer_make(h) }, uhd_rx_streamer_free)?;
            // SAFETY: as above.
            let metadata = Object::new(|h| unsafe { uhd_rx_metadata_make(h) }, uhd_rx_metadata_free)?;
            (connect(h, uhd_usrp_get_rx_stream, &streamer, c"sc16", channel) == 0).then_some((streamer, metadata))
        };
        let (streamer, metadata) = stream().ok_or_else(|| failed("cannot create the receive stream"))?;
        let mut packet = 0;
        // SAFETY: the streamer is open; the value can be written.
        unsafe { uhd_rx_streamer_max_num_samps(streamer.h, &mut packet) };
        let packet = if packet == 0 { 4096 } else { packet };
        let description = usrp.describe(channel, channels);
        let GainRange { min, max, step, .. } = range;
        log_debug!(
            "uhd",
            "rx: {description}, rate {rate:.3} S/s, gain range {min:.2}-{max:.2} dB step {step:.2}, {packet} samples \
             per packet"
        );
        Ok(UhdRx {
            thread: Mutex::default(),
            shared: Arc::new(Shared {
                stream: Mutex::new(Stream { streamer, metadata, packet }),
                rate,
                quit: AtomicBool::new(false),
                overflows: AtomicU32::new(0),
                fatal: Mutex::default(),
                seat: Seat::new(usrp, false),
            }),
            channel,
            description,
            note,
            caps,
            range,
            gain: AtomicF64::new(gain),
            fc: AtomicF64::new(fc),
        })
    }

    fn front(&self) -> Front<'_> {
        Front { usrp: &self.shared.seat.usrp, channel: self.channel, caps: &self.caps, range: &self.range }
    }
    fn stop_stream(&self, thread: &mut Option<JoinHandle<()>>) {
        let Some(t) = thread.take() else { return };
        self.shared.quit.store(true, Release);
        let _ = t.join();
        let mut s = lock(&self.shared.stream);
        s.command(STOP_CONTINUOUS);
        // What is still on its way does not belong to the next stream.
        let mut buf = vec![[0; 2]; s.packet];
        for _ in 0..100 {
            if !s.receive(&mut buf, 0.05).is_ok_and(|n| n > 0) {
                break;
            }
        }
    }
}

/// Runs until `quit`; an error ends it.
fn receive(s: &Shared, sink: &mut dyn Sink) -> Result<(), String> {
    let mut stream = lock(&s.stream);
    let mut buf = vec![[0i16; 2]; stream.packet];
    let (mut overflow, mut timeouts) = (false, 0);
    // The time of the next sample, when the device gives times.
    let mut next = None;
    while !s.quit.load(Acquire) {
        let n = stream.receive(&mut buf, 0.2)?;
        let error = stream.error_code();
        if error == RX_TIMEOUT {
            timeouts += 1;
            if timeouts > 25 {
                return Err("USRP stopped sending samples (unplugged?)".into());
            }
            continue;
        }
        timeouts = 0;
        match error {
            0 => {}
            RX_OVERFLOW => {
                overflow = true;
                continue;
            }
            e => return Err(format!("USRP receive error (code {e})")),
        }
        if n == 0 {
            continue;
        }
        let time = stream.time();
        if std::mem::take(&mut overflow) {
            // The times tell how many samples are missing.
            let lost = time.zip(next).map(|(t, next): (f64, f64)| ((t - next) * s.rate).round() as i64);
            s.overflows.fetch_add(1, Relaxed);
            sink.gap(lost.filter(|n| *n > 0), "USB overflow (host too slow, or USB 2 at a high rate)");
        }
        // SAFETY: numbers of 16 bits can be read as bytes.
        sink.data(unsafe { std::slice::from_raw_parts(buf.as_ptr().cast(), n * 4) });
        next = time.map(|t| t + n as f64 / s.rate);
    }
    Ok(())
}

impl Device for UhdRx {
    fn start(&self, mut sink: Box<dyn Sink>) -> Result<(), String> {
        let mut thread = lock(&self.thread);
        self.stop_stream(&mut thread);
        check(lock(&self.shared.stream).command(START_CONTINUOUS), || "cannot start streaming".into())?;
        self.shared.quit.store(false, Release);
        let s = self.shared.clone();
        *thread = Some(std::thread::spawn(move || {
            if let Err(e) = receive(&s, &mut *sink) {
                *lock(&s.fatal) = Some(e);
            }
        }));
        Ok(())
    }
    fn stop(&self) {
        self.stop_stream(&mut lock(&self.thread));
    }
    fn set_center_freq(&self, hz: f64) -> Result<(), String> {
        let (now, r) = self.front().tune(hz);
        if !now.is_nan() {
            self.fc.set(now);
        }
        r
    }
    fn set_gain(&self, agc: bool, db: f64) -> Result<(), String> {
        if let Some(g) = self.front().set_gain(agc, db)? {
            self.gain.set(g);
        }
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
        self.gain.get()
    }
    fn gain_range(&self) -> GainRange {
        self.range.clone()
    }
    fn description(&self) -> BString {
        self.description.clone()
    }
    fn caps(&self) -> Caps {
        self.caps.clone()
    }
    fn notes(&self) -> Option<String> {
        // The C API does not tell the speed of the link.
        let often = self.shared.overflows.load(Relaxed) > 5;
        let link = match self.caps.usb {
            true if often && self.shared.rate > 8e6 => Some("frequent overflows: is the USRP on a USB 3 port?"),
            false if often => Some(
                "frequent overflows: check the link (10 GbE for high rates, MTU 9000) and the host's network buffers \
                 (see uhd_usrp_probe / UHD's network tuning notes)",
            ),
            _ => None,
        };
        let all: Vec<&str> = self.note.as_deref().into_iter().chain(link).collect();
        (!all.is_empty()).then(|| all.join("; "))
    }
    fn fatal_error(&self) -> Option<String> {
        lock(&self.shared.fatal).clone()
    }
}
impl Drop for UhdRx {
    fn drop(&mut self) {
        self.stop();
    }
}
