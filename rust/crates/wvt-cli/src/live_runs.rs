//! The runs with a live stream and no window: recording, publishing, and audio.
use std::time::{Duration, Instant};

use bstr::BStr;
use wvt_audio::demod::AudioParams;
use wvt_audio::engine::{AudioEngine, Output};
use wvt_common::num::{fmt_f, fmt_si};
use wvt_common::{log, log_error, log_warn, os};
use wvt_io::recorder::RecordConfig;
use wvt_live::device::StreamConfig;
use wvt_live::live::{LiveEngine, Stats};
use wvt_live::publish::PublishConfig;
use wvt_live::signals::{Event, LiveSignals};
use wvt_live::transmit::TxConfig;
use wvt_live::tx_engine::TxEngine;
use wvt_siggen::bus::bus;
use wvt_siggen::params::WaveformParams;
use wvt_siggen::tx_limits::TxLimits;

use crate::interrupt::{catch, interrupted};
use crate::{Exit, Run};

const TICK: Duration = Duration::from_millis(200);
/// A progress line each second.
const PROGRESS_TICKS: u32 = 5;
const REC: &str = "record";
const STREAM: &str = "stream";

fn stats(live: &LiveEngine) -> Stats {
    live.stats().unwrap_or_default()
}

/// --record-on-signal
pub struct OnSignal {
    pub signals: LiveSignals,
    /// The signals count in this band, Hz from the center frequency.
    pub band: (f64, f64),
}

/// Records and publishes until Ctrl+C or --record-duration; publishing ends with the
/// recording. With `signal`, each signal that starts makes a recording.
pub fn headless(
    dev: &StreamConfig,
    record: Option<RecordConfig>,
    publish: Option<PublishConfig>,
    mut signal: Option<OnSignal>,
) -> Run {
    let tag = if record.is_some() { REC } else { STREAM };
    let publishing = publish.is_some();
    let mut live = LiveEngine::default();
    live.start(dev).map_err(|e| Exit::error(1, tag, e))?;
    let st = stats(&live);
    let (rate, fc) = (fmt_si(st.rate, "S/s", 6), fmt_si(st.fc, "Hz", 9));
    log::status(tag, format_args!("streaming from {}, {rate} at {fc}", st.description));
    if let Some(n) = st.notes {
        log_warn!(tag, "{n}");
    }
    let ttl = publish.as_ref().map_or(1, |p| p.ttl);
    if let Some(p) = publish {
        live.start_publishing(p).map_err(|e| Exit::error(1, STREAM, e))?;
    }
    if let (Some(rc), None) = (&record, &signal) {
        live.start_recording(rc.clone(), None).map_err(|e| Exit::error(1, REC, e))?;
    }
    catch(true);
    if publishing {
        let p = live.publisher().status();
        let what = format!("{}, format {}, stream ID {:08x}", p.address, p.format, p.stream_id);
        if p.tcp {
            let (at, rest) = what.split_once(", ").unwrap_or((&what, ""));
            log::status(
                STREAM,
                format_args!("publishing on {at} (TCP: subscribers connect here), {rest} (Ctrl+C to stop)"),
            );
        } else {
            log::status(STREAM, format_args!("publishing to {what}, TTL {ttl} (Ctrl+C to stop)"));
        }
    }
    if let Some(s) = &mut signal {
        s.signals.arm();
        log::status(REC, format_args!("waiting for a signal (Ctrl+C to stop)"));
    } else if record.is_some() {
        let path = live.recorder().status().data_path;
        log::status(REC, format_args!("recording to {path} (Ctrl+C to stop)"));
    }

    let mut failed = false;
    let mut next = Instant::now();
    let mut ticks = 0;
    while !interrupted() {
        if record.is_some() && signal.is_none() && !live.recorder().active() {
            break;
        }
        if publishing && !live.publisher().active() {
            break;
        }
        next += TICK;
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        if stats(&live).error.is_some() {
            break;
        }
        if let (Some(s), Some(rc)) = (&mut signal, &record) {
            match on_signal(&mut live, s, rc) {
                Some(Ok(())) => break,
                Some(Err(())) => {
                    failed = true;
                    break;
                }
                None => {}
            }
        }
        ticks += 1;
        if ticks % PROGRESS_TICKS == 0 {
            let line = progress(&live, record.is_some(), signal.as_ref(), publishing);
            log::progress(tag, format_args!("{line}   "));
        }
    }

    let device_error = stats(&live).error;
    // Ctrl+C in the recording of a signal: it ends here.
    let cut = signal.as_ref().is_none_or(|s| s.signals.recording());
    live.stop_recording();
    live.stop_publishing();
    live.stop();
    log::progress_end();
    if record.is_some() && cut {
        let r = live.recorder().status();
        let gaps = if r.gaps > 0 { format!(", {} gaps", r.gaps) } else { String::new() };
        let (secs, bytes) = (fmt_si(r.seconds, "s", 5), fmt_si(r.bytes as f64, "B", 4));
        log::status(REC, format_args!("wrote {} ({secs}, {bytes}{gaps})", r.data_path));
        if !r.meta_path.is_empty() {
            log::status(REC, format_args!("metadata {}", r.meta_path));
        }
        if r.failed {
            log_error!(REC, "recording failed: {}", r.stop_reason);
            failed = true;
        }
    }
    if publishing {
        let p = live.publisher().status();
        let skipped = match p.skipped {
            0 => String::new(),
            n => format!(", skipped {n} (the network was too slow, or no subscriber was connected)"),
        };
        let to = if p.tcp { "on" } else { "to" };
        log::status(
            STREAM,
            format_args!("sent {} samples in {} messages {to} {}{skipped}", p.samples, p.messages, p.address),
        );
        failed |= p.error.is_some(); // the publisher logged why
    }
    if let Some(e) = device_error {
        log_error!(tag, "device error: {e}");
        failed = true;
    }
    if failed {
        Err(Exit(1))
    } else {
        Ok(())
    }
}

/// Feeds the new rows to the detector. `Some`: the run ends, with or without an error.
fn on_signal(live: &mut LiveEngine, s: &mut OnSignal, rc: &RecordConfig) -> Option<Result<(), ()>> {
    let st = stats(live);
    s.signals.add_rows(&live.take_rows(), live.gain_changes(), st.rate);
    if !s.signals.update((st.fc + s.band.0, st.fc + s.band.1), 0) {
        return None;
    }
    let event = s.signals.poll(live, rc);
    if event != Event::None {
        log::progress_end();
    }
    match event {
        Event::None => None,
        Event::Started(what) => {
            log::status(REC, format_args!("{what}"));
            None
        }
        Event::Stopped(file) => {
            log::status(REC, format_args!("wrote {file}"));
            None
        }
        Event::Done(file) => {
            log::status(REC, format_args!("wrote {file}"));
            Some(Ok(()))
        }
        Event::Failed(e) => {
            log_error!(REC, "recording failed: {e}");
            Some(Err(()))
        }
    }
}

fn progress(live: &LiveEngine, record: bool, signal: Option<&OnSignal>, publishing: bool) -> String {
    let mut line = String::new();
    if let Some(s) = signal.filter(|s| !s.signals.recording()) {
        line = format!("waiting for a signal  {} recorded", s.signals.recordings());
    } else if record {
        let r = live.recorder().status();
        let (secs, bytes) = (fmt_si(r.seconds, "s", 4), fmt_si(r.bytes as f64, "B", 4));
        line = format!("{secs}  {bytes}  buffer {:.0}%  gaps {}", r.ring_fill * 100.0, r.gaps);
    }
    if publishing {
        let p = live.publisher().status();
        line += &format!(
            "{}sent {}  {}/s  skipped {}",
            if record { "  |  " } else { "" },
            fmt_si(p.samples as f64, "S", 4),
            fmt_si(p.bytes_per_sec, "B", 3),
            fmt_si(p.skipped as f64, "S", 3)
        );
        if p.tcp {
            line += &format!("  subscribers {}", p.subscribers.len());
        }
    }
    line
}

/// Records the demodulated audio of a live stream to a WAV file until Ctrl+C or `seconds`.
pub fn audio(dev: &StreamConfig, params: &AudioParams, out: &BStr, seconds: Option<f64>) -> Run {
    const TAG: &str = "audio";
    let mut live = LiveEngine::default();
    let fail = |e: String| Exit::error(1, TAG, e);
    live.start(dev).map_err(fail)?;
    let st = stats(&live);
    let mut audio = AudioEngine::default();
    let ring = live.ring().ok_or_else(|| fail("no device is streaming".into()))?;
    audio.start_live(ring, st.fmt, st.rate, params, Output::None).map_err(fail)?;
    audio.start_wav(os::expand_home(out).as_ref()).map_err(fail)?;
    catch(true);
    log::status(
        TAG,
        format_args!(
            "recording {} {} at {} from {} to {out} (Ctrl+C to stop)",
            params.mode.name(),
            fmt_si(params.bw, "Hz", 4),
            fmt_si(st.fc + params.offset, "Hz", 9),
            st.description
        ),
    );
    let mut ticks = 0;
    let (mut wav, mut wav_error) = (None, String::new());
    loop {
        std::thread::sleep(TICK);
        let Some(a) = audio.stats() else { break };
        wav_error = a.wav_error;
        let Some(w) = a.wav else { break };
        let secs = w.seconds;
        wav = Some(w);
        if interrupted() || stats(&live).error.is_some() || seconds.is_some_and(|s| secs >= s) {
            break;
        }
        ticks += 1;
        if ticks % PROGRESS_TICKS == 0 {
            let (secs, db) = (fmt_si(secs, "s", 4), fmt_f(a.channel_db.into(), 1));
            log::progress(TAG, format_args!("{secs}  channel {db} dBFS  resyncs {}   ", a.resyncs));
        }
    }
    audio.stop();
    let device_error = stats(&live).error;
    live.stop();
    log::progress_end();
    if let Some(w) = wav {
        log::status(TAG, format_args!("wrote {} ({})", w.path, fmt_si(w.seconds, "s", 5)));
    }
    if !wav_error.is_empty() {
        log_error!(TAG, "WAV error: {wav_error}");
    }
    if let Some(e) = &device_error {
        log_error!(TAG, "device error: {e}");
    }
    if wav_error.is_empty() && device_error.is_none() {
        Ok(())
    } else {
        Err(Exit(1))
    }
}

/// Transmits until Ctrl+C, the end of a chain, or `seconds` (0: no limit).
pub fn transmit(p: &WaveformParams, cfg: &TxConfig, limits: &TxLimits, seconds: f64) -> Run {
    const TX: &str = "tx";
    bus().publish(p);
    let tx = TxEngine::start(bus(), cfg, limits).map_err(|e| Exit::error(1, TX, e))?;
    catch(true);
    let mut st = tx.stats();
    log::status(
        TX,
        format_args!(
            "TRANSMITTING {} at {} (center {}), {}, gain {} dB on {} (Ctrl+C stops)",
            p.describe(),
            fmt_si(st.fc + p.offset, "Hz", 9),
            fmt_si(st.fc, "Hz", 9),
            fmt_si(st.rate, "S/s", 6),
            fmt_f(st.gain, 2),
            st.description
        ),
    );
    let start = Instant::now();
    let mut ticks = 0;
    while !interrupted() {
        std::thread::sleep(TICK);
        st = tx.stats();
        if st.error.is_some() {
            break;
        }
        if st.finished {
            log::progress_end();
            log::status(TX, format_args!("the chain finished after {} passes", st.chain_passes));
            break;
        }
        let elapsed = start.elapsed().as_secs_f64();
        if seconds > 0.0 && elapsed >= seconds {
            break;
        }
        ticks += 1;
        if ticks % PROGRESS_TICKS == 0 {
            let (time, sent) = (fmt_si(elapsed, "s", 4), fmt_si(st.tx.sent as f64, "S", 4));
            log::progress(TX, format_args!("TX {time}  sent {sent}  underflows {}   ", st.tx.underflows));
        }
    }
    drop(tx);
    log::progress_end();
    log::status(
        TX,
        format_args!(
            "transmitter stopped (sent {}, underflows {}, lost packets {})",
            fmt_si(st.tx.sent as f64, "S", 4),
            st.tx.underflows,
            st.tx.sequence_errors
        ),
    );
    match st.error {
        Some(e) => Err(Exit::error(1, TX, format_args!("transmit error: {e}"))),
        None => Ok(()),
    }
}
