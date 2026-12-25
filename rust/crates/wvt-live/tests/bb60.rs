//! The BB60 backend with the simulated device of rust/sim/bb_sim: `cargo test -p wvt-live
//! --features bb60-sim`. The checks of tools/bb_check.cpp, and the errors of the API.
mod util;
use util::*;
use wvt_common::json;
use wvt_io::recorder::{OutputName, RecordConfig};
use wvt_live::device::{self, StreamConfig};
use wvt_live::live::LiveEngine;

const TONE: f64 = 100.2e6;

fn env(set: &[(&str, &str)]) -> SimEnv {
    SimEnv::new("WVT_BB_SIM", set)
}
fn config(rate: f64) -> StreamConfig {
    StreamConfig { driver: "bb".into(), rate, gain: -20.0, ..Default::default() }
}
fn error(c: &StreamConfig) -> String {
    device::open(c).err().unwrap()
}

#[test]
fn rates_and_bandwidths() {
    let r = device::supported_rates("bb");
    let (n, lowest) = if cfg!(target_os = "macos") { (8, 312.5e3) } else { (14, 4882.8125) };
    assert_eq!((r.len(), r[0], r[r.len() - 1]), (n, 40e6, lowest));
    assert_eq!([9e6, 15e6, 1e9].map(|r| device::snap_sample_rate("bb", r)), [10e6, 20e6, 40e6]);
    assert_eq!(device::snap_sample_rate("uhd", 9e6), 9e6);
    let widest = [1, 2, 4, 5, 256, 8192].map(device::bb_max_bandwidth);
    assert_eq!(widest, [27e6, 17.8e6, 8e6, 8e6, 140e3, 4e3]);
    assert!(device::check_sample_rate("bb", 20e6).unwrap().unwrap().contains("fast CPU"));
    assert!(device::check_sample_rate("bb", 80e6).unwrap_err().ends_with("to 40 MS/s"));
}

#[test]
fn open() {
    let env = env(&[]);
    let l = device::enumerate(Some("bb"));
    assert_eq!((l.len(), l[0].args.as_str(), l[0].product.as_str()), (1, "12345678", "BB60D"));
    assert_eq!(l[0].label, "Signal Hound BB60D (serial 12345678)");

    let c = StreamConfig { bandwidth: 50e6, ext_ref: true, bb_amp: 2, bb_atten: 1, ..config(9e6) };
    let d = device::open(&c).unwrap();
    assert_eq!(d.sample_rate(), 10e6);
    let notes = "rate set to 10 MS/s (40 MS/s / 2^n); bandwidth limited to 8 MHz at this rate";
    assert_eq!(d.notes().unwrap(), notes);
    assert_eq!(d.description(), "Signal Hound BB60D serial 12345678");
    let g = d.gain_range();
    assert_eq!((g.label, g.unit, g.agc, g.min, g.max), ("Ref level", "dBm", false, -130.0, 20.0));
    assert!(d.marks_retunes());
    assert!(error(&c).starts_with("cannot open BB60: "), "it is open already");
    drop(d);
    let calls = [
        "OpenDevice() = 0",
        "GetDeviceType() = 0",
        "GetSerialNumber() = 0",
        "ConfigureIO(1, 0) = 0",
        "ConfigureIQDataType(1) = 0",
        "ConfigureIQCenter(100000000) = 0",
        "ConfigureRefLevel(-20) = 0",
        "ConfigureGainAtten(2, 1) = 0",
        "ConfigureIQ(4, 8000000) = 0",
    ];
    assert_eq!(env.calls()[1..10], calls);
    assert_eq!(env.calls().last().unwrap(), "CloseDevice() = 0");

    let with = |args: &str, fc| error(&StreamConfig { args: args.into(), fc, ..config(10e6) });
    assert!(with("999", 1e8).starts_with("cannot open BB60 serial 999: "));
    for args in ["abc", "0", "-5"] {
        assert_eq!(with(args, 1e8), format!("BB60 device argument must be a serial number (got '{args}')"));
    }
    assert_eq!(with("", 7e9), "BB60 cannot tune to 7 GHz (range 9 kHz - 6.4 GHz)");
    std::env::set_var("WVT_BB_SIM_NONE", "1");
    assert!(with("", 1e8).contains("(is it on a USB 3 port? in use by Spike"));
    assert_eq!(device::enumerate(Some("bb"))[0].label, "Signal Hound BB60 (none detected)");
}

#[test]
fn failures() {
    let all = [
        ("ConfigureIO", "cannot select the external 10 MHz reference: "),
        ("ConfigureIQDataType", "cannot select 16-bit I/Q: "),
        ("ConfigureIQCenter", "cannot tune to 100 MHz: "),
        ("ConfigureRefLevel", "cannot set reference level -20 dBm: "),
        ("ConfigureGainAtten", "cannot set the amplifier / attenuator: "),
        ("ConfigureIQ", "cannot set I/Q rate 2.5 MS/s, bandwidth 3.75 MHz: "),
    ];
    for (name, text) in all {
        let env = env(&[("_FAIL", name)]);
        let e = error(&StreamConfig { ext_ref: true, bandwidth: 3.75e6, ..config(2.5e6) });
        assert!(e.starts_with(text) || name == "ConfigureIQ" && e.starts_with("cannot set I/Q rate"), "{e}");
        assert_eq!(env.calls().last().unwrap(), "CloseDevice() = 0");
    }
    let _env = env(&[]);
    let d = device::open(&config(2.5e6)).unwrap();
    std::env::set_var("WVT_BB_SIM_FAIL", "Initiate");
    assert!(d.start(Box::new(Nothing)).unwrap_err().starts_with("cannot start I/Q streaming: "));
    std::env::remove_var("WVT_BB_SIM_FAIL");
    d.start(Box::new(Nothing)).unwrap();
    // A change that fails leaves the old setting, and the stream goes on.
    std::env::set_var("WVT_BB_SIM_FAIL", "ConfigureIQCenter");
    assert!(d.set_center_freq(1e9).unwrap_err().starts_with("cannot tune to 1 GHz: "));
    assert_eq!((d.center_freq(), d.fatal_error()), (100e6, None));
    // A stream that does not start again is the end of it.
    std::env::set_var("WVT_BB_SIM_FAIL", "Initiate");
    assert!(d.set_center_freq(1e9).unwrap_err().starts_with("cannot start I/Q streaming: "));
    assert!(d.fatal_error().unwrap().starts_with("cannot start I/Q streaming: "));
}

#[test]
fn stream() {
    let _env = env(&[]);
    let d = device::open(&config(2.5e6)).unwrap();
    let start = std::time::Instant::now();
    let r = receive(&*d, |r| r.bytes.len() >= 4 * 1_250_000);
    let s = start.elapsed().as_secs_f64();
    // With a sanitizer, the simulated device is slower than real time.
    let most = if std::env::var_os("WVT_SANITIZER").is_some() { 10.0 } else { 1.0 };
    assert!((0.45..most).contains(&s) && r.gaps.is_empty(), "half a second of samples in {s:.2} s");
    let x = ci16(&r.bytes);
    let off = peak_offset(&x[x.len() - 8192..], 2.5e6);
    assert!((off - (TONE - 100e6)).abs() < 1e3, "{off}");

    let overload = || d.notes().is_some_and(|n| n.contains("ADC overload"));
    d.start(Box::new(Nothing)).unwrap();
    sleep_ms(100);
    assert!(!overload(), "the tone has -30 dBm");
    d.set_gain(false, -40.0).unwrap();
    assert!(wait_for(1.0, overload));
    d.set_gain(false, -20.0).unwrap();
    assert!(wait_for(2.0, || !overload()));
    assert_eq!((d.fatal_error(), d.gain(), d.sample_rate()), (None, -20.0, 2.5e6));
    d.stop();

    std::env::set_var("WVT_BB_SIM_UNPLUG", "0.1");
    d.start(Box::new(Nothing)).unwrap();
    assert!(wait_for(1.0, || d.fatal_error().is_some()));
    assert_eq!(d.fatal_error().unwrap(), "BB60 stopped streaming (unplugged?)");
}

/// Each part of a recording begins with the first sample of its frequency.
#[test]
fn recording_with_retunes() {
    let _env = env(&[]);
    let (rate, fcs) = (1.25e6, [100e6, 100.1e6, 99.95e6]);
    let mut live = LiveEngine::default();
    live.start(&config(rate)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let prefix = dir.path().join("rec").to_str().unwrap().into();
    live.start_recording(RecordConfig { name: OutputName::Prefix(prefix), ..Default::default() }, None).unwrap();
    sleep_ms(200);
    for fc in &fcs[1..] {
        live.set_center_freq(*fc).unwrap();
        sleep_ms(200);
    }
    live.stop_recording();
    let path = live.recorder().status().meta_path.to_string();
    let meta = json::parse(&std::fs::read(&path).unwrap()).unwrap();
    let x = ci16(&std::fs::read(path.replace("-meta", "-data")).unwrap());
    let parts = meta.get("captures").unwrap().as_array().unwrap();
    assert_eq!(parts.iter().map(|c| c.number("core:frequency", 0.0)).collect::<Vec<_>>(), fcs);
    const N: usize = 1024;
    let near = |at: usize, fc: f64| {
        let off = peak_offset(&x[at..at + N], rate);
        assert!((off - (TONE - fc)).abs() < 2.5e3, "at {at}: {off}, tuned to {fc}");
    };
    for (k, part) in parts.iter().enumerate() {
        let at = part.number("core:sample_start", -1.0) as usize;
        near(at, fcs[k]);
        if k > 0 {
            near(at - N, fcs[k - 1]);
        }
    }
}
