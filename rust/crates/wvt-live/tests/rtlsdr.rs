//! The RTL-SDR backend with the simulated library (rust/sim): `cargo test -p wvt-live
//! --features rtlsdr-sim`.
mod util;
use std::sync::{Mutex, MutexGuard, PoisonError};

use util::*;
use wvt_io::format::SampleFormat;
use wvt_live::device::{self, DeviceInfo, StreamConfig};
use wvt_live::live::LiveEngine;

/// The simulator reads the environment, so the tests run one after the other.
struct Env {
    _one: MutexGuard<'static, ()>,
    log: tempfile::NamedTempFile,
}
fn env(set: &[(&str, &str)]) -> Env {
    static ONE: Mutex<()> = Mutex::new(());
    let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    for name in ["", "_FAIL", "_UNPLUG"] {
        std::env::remove_var(format!("WVT_RTLSDR_SIM{name}"));
    }
    for (name, v) in set {
        std::env::set_var(format!("WVT_RTLSDR_SIM{name}"), v);
    }
    let log = tempfile::NamedTempFile::new().unwrap();
    std::env::set_var("WVT_RTLSDR_SIM_LOG", log.path());
    Env { _one: one, log }
}
impl Env {
    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.log.path()).unwrap().lines().map(String::from).collect()
    }
}

fn config() -> StreamConfig {
    StreamConfig { driver: "rtlsdr".into(), ..Default::default() }
}
fn error(c: &StreamConfig) -> String {
    device::open(c).err().unwrap()
}

#[test]
fn list() {
    let _env = env(&[("", "A1,A1,-,7")]);
    assert!(device::drivers().contains(&"rtlsdr"));
    let args = |l: &[DeviceInfo]| l.iter().map(|d| d.args.clone()).collect::<Vec<_>>();
    let l = device::enumerate(Some("rtlsdr"));
    // By serial number only where that finds this device
    assert_eq!(args(&l), ["A1", "1", "2", "7"]);
    assert_eq!(l[0].label, "RTL-SDR #0 Blog V3 (simulated) (serial A1)");
    assert_eq!(l[2].label, "RTL-SDR #2 Generic RTL2832U OEM");
    assert!(l.iter().all(|d| d.driver == "rtlsdr" && d.product == "RTL-SDR"));
    assert_eq!(l[3].serial, "7");

    std::env::set_var("WVT_RTLSDR_SIM", "none");
    let l = device::enumerate(None);
    assert_eq!((l[0].driver.as_str(), l[0].label.as_str()), ("rtlsdr", "RTL-SDR (none detected)"));
    assert!(error(&config()).starts_with("no RTL-SDR found"));
}

#[test]
fn which_device() {
    let env = env(&[("", "A1,1,-")]);
    let description = |args: &str| {
        let d = device::open(&StreamConfig { args: args.into(), ..config() }).unwrap();
        d.description().to_string()
    };
    assert_eq!(description(""), "RTL-SDR (R820T) serial A1");
    assert_eq!(description("1"), "RTL-SDR (R820T) serial 1");
    assert_eq!(description("2"), "RTL-SDR (R820T)");
    for args in ["3", "-1", "a1", "0x1", "A1 "] {
        let e = error(&StreamConfig { args: args.into(), ..config() });
        assert_eq!(e, format!("no RTL-SDR with serial or index '{args}'"));
    }
    let first = device::open(&config()).unwrap();
    assert!(error(&config()).starts_with("cannot open RTL-SDR #0 (in use"));
    drop(first);
    device::open(&config()).unwrap();
    let count = |what: &str| env.calls().iter().filter(|c| c.starts_with(what) && c.ends_with("= 0")).count();
    assert_eq!((count("open"), count("close")), (5, 5));
}

#[test]
fn settings() {
    let env = env(&[]);
    let c = StreamConfig { fc: 7.1e6, rate: 1e6, gain: 30.0, ppm: -12, bias_tee: true, direct_sampling: 2, ..config() };
    let d = device::open(&c).unwrap();
    assert_eq!((d.center_freq(), d.sample_rate(), d.format()), (7.1e6, 1e6, SampleFormat::Cu8));
    assert_eq!(d.notes().unwrap(), "direct sampling on the Q branch (HF, no tuner gain)");
    let g = d.gain_range();
    assert_eq!((g.min, g.max, g.steps.len(), g.agc, g.label), (0.0, 49.6, 29, true, "Gain"));
    assert_eq!(d.gain(), 29.7, "the nearest step");
    d.set_gain(true, 0.0).unwrap();
    d.set_gain(false, 100.0).unwrap();
    assert_eq!(d.gain(), 49.6);
    for hz in [-1.0, 5e9, f64::NAN, 2e9] {
        assert!(d.set_center_freq(hz).unwrap_err().starts_with("RTL-SDR cannot tune to"), "{hz}");
    }
    assert_eq!(d.center_freq(), 7.1e6);
    drop(d);
    let want = [
        "open(0) = 0",
        "get_tuner_gains(count) = 29",
        "get_tuner_gains(list) = 29",
        "set_freq_correction(-12) = 0",
        "set_direct_sampling(2) = 0",
        "set_bias_tee(1) = 0",
        "set_sample_rate(1000000) = 0",
        "set_center_freq(7100000) = 0",
        "set_tuner_gain_mode(1) = 0",
        "set_tuner_gain(297) = 0",
        "set_tuner_gain_mode(0) = 0",
        "set_tuner_gain_mode(1) = 0",
        "set_tuner_gain(496) = 0",
        "set_center_freq(2000000000) = -1",
        "set_bias_tee(0) = 0",
        "close() = 0",
    ];
    assert_eq!(env.calls(), want);
}

#[test]
fn rates() {
    let _env = env(&[]);
    for rate in [225e3, 300_001.0, 900e3, 3.21e6] {
        let e = error(&StreamConfig { rate, ..config() });
        assert!(e.starts_with("RTL-SDR sample rate must be 225-300 kS/s or 0.9-3.2 MS/s (got "), "{e}");
    }
    let d = device::open(&StreamConfig { rate: 3.2e6, direct_sampling: 1, ..config() }).unwrap();
    let notes = "direct sampling on the I branch (HF, no tuner gain); RTL-SDR rates above 2.4 MS/s often drop samples";
    assert_eq!(d.notes().unwrap(), notes);
}

/// Each step that fails has its own text, and leaves the device closed and its amplifier off.
#[test]
fn failures() {
    let all = [
        ("open", "cannot open RTL-SDR #0 (in use by another program, or missing udev permissions?)"),
        ("set_freq_correction", "cannot set frequency correction"),
        ("set_direct_sampling", "cannot enable direct sampling"),
        ("set_bias_tee", "cannot enable the bias-tee"),
        ("set_sample_rate", "RTL-SDR rejected sample rate 2.4 MS/s"),
        ("set_center_freq", "RTL-SDR cannot tune to 100 MHz (the v3 covers 24-1766 MHz, HF with direct sampling)"),
        ("set_tuner_gain_mode", "cannot set manual gain mode"),
        ("set_tuner_gain", "cannot set gain"),
    ];
    for (name, text) in all {
        let env = env(&[("_FAIL", name)]);
        let c = StreamConfig { ppm: 1, bias_tee: true, direct_sampling: 2, ..config() };
        assert_eq!(error(&c), text);
        let calls = env.calls();
        assert!(calls.last().unwrap() == "close() = 0" || name == "open", "{calls:?}");
        assert_eq!(calls.contains(&"set_bias_tee(1) = 0".into()), calls.contains(&"set_bias_tee(0) = 0".into()));
    }
    let _env = env(&[("_FAIL", "set_tuner_gain_mode")]);
    assert_eq!(error(&StreamConfig { agc: true, ..config() }), "cannot enable automatic gain");
}

/// The strongest of the frequencies k * 100 kHz, as an offset from the center.
fn tone(samples: &[u8], rate: f64) -> f64 {
    let power = |f: f64| {
        let step = -std::f64::consts::TAU * f / rate;
        let (mut re, mut im) = (0.0, 0.0);
        for (k, s) in samples.chunks_exact(2).take(24_000).enumerate() {
            let (sin, cos) = (step * k as f64).sin_cos();
            let (i, q) = (f64::from(s[0]) - 127.5, f64::from(s[1]) - 127.5);
            re += i * cos - q * sin;
            im += i * sin + q * cos;
        }
        re * re + im * im
    };
    let all = (-11..=11).map(|k| f64::from(k) * 1e5);
    all.max_by(|a, b| power(*a).total_cmp(&power(*b))).unwrap()
}

#[test]
fn stream() {
    let env = env(&[]);
    let d = device::open(&config()).unwrap();
    let start = std::time::Instant::now();
    let r = receive(&*d, |r| r.bytes.len() >= 2 * 1_200_000);
    let s = start.elapsed().as_secs_f64();
    assert!((0.4..1.5).contains(&s), "half a second of samples in {s:.2} s");
    assert!(r.gaps.is_empty() && r.bytes.len() % 98_304 == 0);
    assert_eq!(tone(&r.bytes, 2.4e6), 2e5);
    assert_eq!(d.fatal_error(), None);
    // Again, at another frequency
    d.set_center_freq(100.5e6).unwrap();
    assert_eq!(tone(&receive(&*d, |r| r.bytes.len() > 100_000).bytes, 2.4e6), -3e5);
    // A stop at once: the reading may not have started
    for _ in 0..20 {
        d.start(Box::new(Nothing)).unwrap();
        d.stop();
    }
    assert_eq!(d.fatal_error(), None);
    assert!(env.calls().contains(&"read_async(0, 98304) = 0".into()));
}

#[test]
fn stops_by_itself() {
    let env = env(&[("_UNPLUG", "0.1")]);
    let mut live = LiveEngine::default();
    live.start(&config()).unwrap();
    assert!(wait_for(2.0, || live.stats().unwrap().error.is_some()));
    assert_eq!(live.stats().unwrap().error.unwrap(), "RTL-SDR stopped streaming (unplugged?) error -5");
    assert!(live.stats().unwrap().received > 100_000);
    live.stop();
    drop(env);
    let _env = self::env(&[("_FAIL", "reset_buffer")]);
    assert_eq!(live.start(&config()).unwrap_err(), "cannot reset the RTL-SDR buffer");
    assert!(!live.running());
}

#[test]
fn live() {
    let _env = env(&[]);
    let mut live = LiveEngine::default();
    live.start(&config()).unwrap();
    assert!(wait_for(2.0, || !live.take_rows().spans.is_empty()));
    live.set_center_freq(101e6).unwrap();
    live.set_gain(false, 20.0).unwrap();
    let s = live.stats().unwrap();
    assert_eq!((s.fc, s.gain, s.fmt, s.gap_events), (101e6, 19.7, SampleFormat::Cu8, 0));
}
