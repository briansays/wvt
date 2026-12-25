//! The USRP backend with the simulated library of rust/sim: `cargo test -p wvt-live
//! --features uhd-sim`.
mod util;
use std::sync::{Arc, Mutex};

use util::*;
use wvt_live::device::{self, Sink, StreamConfig};
use wvt_live::transmit::{self, Fill, TxConfig};

fn env(set: &[(&str, &str)]) -> SimEnv {
    SimEnv::new("WVT_UHD_SIM", set)
}
fn set(name: &str, v: &str) {
    std::env::set_var(format!("WVT_UHD_SIM{name}"), v);
}
fn config() -> StreamConfig {
    StreamConfig { driver: "uhd".into(), rate: 2e6, ..Default::default() }
}
fn tx_config() -> TxConfig {
    TxConfig { fc: 100e6, rate: 2e6, gain: 30.0, ..Default::default() }
}
fn error(c: &StreamConfig) -> String {
    device::open(c).err().unwrap()
}
fn tx_error(c: &TxConfig) -> String {
    transmit::open(c).err().unwrap()
}
/// The offset and the level in dBFS of the tone, in the last samples.
fn assert_tone(bytes: &[u8], offset: f64, level: f64) {
    let x = ci16(&bytes[bytes.len() - 4 * 8192..]);
    let power: f32 = x.iter().map(|s| s[0] * s[0] + s[1] * s[1]).sum::<f32>() / 8192.0;
    let (o, l) = (peak_offset(&x, 2e6), 10.0 * f64::from(power).log10());
    assert!((o - offset).abs() < 1e3 && (l - level).abs() < 1.0, "{o} Hz, {l} dBFS");
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
struct Sent {
    burst: bool,
    freq: f64,
    rate: f64,
    gain: f64,
    samples: i64,
    outside: i64,
    level: f64,
    offset: f64,
}
fn sent() -> Sent {
    extern "C" {
        fn uhd_sim_tx_state(state: *mut Sent);
    }
    let mut s = Sent::default();
    // SAFETY: `Sent` has the fields of `uhd_sim_tx_state_t`.
    unsafe { uhd_sim_tx_state(&mut s) };
    s
}
fn tone(offset: f64) -> Fill {
    let mut phase = 0.0f64;
    Box::new(move |out| {
        for s in out {
            *s = [0.5 * phase.cos() as f32, 0.5 * phase.sin() as f32];
            phase = (phase + std::f64::consts::TAU * offset / 2e6) % std::f64::consts::TAU;
        }
    })
}

#[test]
fn open() {
    let env = env(&[]);
    let l = device::enumerate(Some("uhd"));
    assert_eq!((l.len(), l[0].args.as_str()), (1, "serial=31A2B3C"));
    assert_eq!(l[0].label, "USRP B205mini (serial 31A2B3C, MyB205)");
    let d = device::open(&StreamConfig { args: l[0].args.clone(), reference: "external".into(), ..config() }).unwrap();
    assert_eq!(d.description(), "USRP B205mini serial 31A2B3C");
    assert_eq!((d.sample_rate(), d.center_freq(), d.gain(), d.notes()), (2e6, 100e6, 30.0, None));
    let (g, caps) = (d.gain_range(), d.caps());
    assert_eq!((g.min, g.max, g.step, g.agc), (0.0, 76.0, 1.0, true));
    assert_eq!((caps.usb, caps.channels, caps.freq, caps.rate), (true, 1, (50e6, 6e9), (200e3, 61.44e6)));
    assert_eq!(
        (caps.antennas, caps.refs),
        (vec!["TX/RX".into(), "RX2".into()], vec!["internal".into(), "external".into()])
    );
    let other = StreamConfig { args: "serial=9".into(), ..config() };
    assert_eq!(error(&other), "USRP 31A2B3C is already open in this wvt (one USRP at a time)");
    drop(d);
    assert_eq!(env.calls().last().unwrap(), "usrp_free() = 0");

    assert!(
        error(&other).starts_with("cannot open USRP 'serial=9': RuntimeError: simulated failure in usrp_make (USB: ")
    );
    let with = |f: fn(&mut StreamConfig)| {
        let mut c = config();
        f(&mut c);
        error(&c)
    };
    assert_eq!(with(|c| c.channel = 1), "this USRP has 1 receive channel (0 to 0), not 1");
    assert_eq!(with(|c| c.channel = -1), "this USRP has 1 receive channel (0 to 0), not -1");
    assert!(with(|c| c.antenna = "J1".into()).ends_with("in usrp_set_rx_antenna (this channel has: TX/RX, RX2)"));
    assert!(with(|c| c.reference = "gpsdo".into()).starts_with("cannot use clock source 'gpsdo': "));
    assert_eq!(with(|c| c.fc = 7e9), "USRP cannot tune to 7 GHz (50 MHz - 6 GHz); tuned to 6 GHz");
    assert!(with(|c| c.rate = 600e6).contains("limited to 500 MS/s"));
    set("", "none");
    assert_eq!(device::enumerate(Some("uhd"))[0].label, "USRP (none detected)");
}

#[test]
fn network() {
    let _env = env(&[("", "X310")]);
    let l = device::enumerate(Some("uhd"));
    assert_eq!((l[0].args.as_str(), l[0].product.as_str()), ("addr=192.168.40.2", "X310"));
    let c = StreamConfig { args: l[0].args.clone(), channel: 1, rate: 3e6, ..config() };
    let d = device::open(&c).unwrap();
    assert_eq!(d.description(), "USRP X310 serial 3150ABC channel 1");
    assert!((d.sample_rate() - 200e6 / 67.0).abs() < 1.0);
    assert!(d.notes().unwrap().starts_with("rate coerced to 2.98507463 MS/s (the master clock divided by"));
    assert!(d.set_gain(true, 0.0).unwrap_err().starts_with("cannot enable AGC (not every USRP has one)"));
    // Each way has a rate of its own, but the generator needs the exact one.
    let e = tx_error(&TxConfig { rate: 3e6, ..tx_config() });
    assert_eq!(e, "the USRP can't transmit at 3 MS/s (nearest: 2.98507463 MS/s)");
    assert_eq!(transmit::open(&tx_config()).unwrap().sample_rate(), 2e6);
}

#[test]
fn stream() {
    let _env = env(&[]);
    let d = device::open(&config()).unwrap();
    let r = receive(&*d, |r| r.bytes.len() > 4 * 20000);
    assert!(r.gaps.is_empty());
    assert_tone(&r.bytes, 200e3, -30.0);
    d.set_center_freq(100.5e6).unwrap();
    d.set_gain(false, 45.0).unwrap();
    assert_tone(&receive(&*d, |r| r.bytes.len() > 4 * 20000).bytes, -300e3, -15.0);
    d.set_gain(true, 0.0).unwrap();
    assert_tone(&receive(&*d, |r| r.bytes.len() > 4 * 20000).bytes, -300e3, -20.0);

    set("_OVERRUN", "3");
    let r = receive(&*d, |r| r.gaps.len() > 6);
    assert_eq!(r.gaps[0], (Some(5000), "USB overflow (host too slow, or USB 2 at a high rate)".into()));
    assert_eq!(d.notes(), None, "a low rate does not need USB 3");
    std::env::remove_var("WVT_UHD_SIM_OVERRUN");
    set("_UNPLUG", "0.02");
    d.start(Box::new(Nothing)).unwrap();
    assert!(wait_for(3.0, || d.fatal_error().is_some()));
    assert_eq!(d.fatal_error().unwrap(), "USRP stopped sending samples (unplugged?)");
}

#[test]
fn transmitter() {
    let env = env(&[("_UNDERRUN", "4")]);
    let t = transmit::open(&tx_config()).unwrap();
    assert_eq!((t.antenna(), t.gain(), t.gain_range().max), ("TX/RX".into(), 30.0, 89.75));
    assert!(!sent().burst);
    t.start(tone(50e3)).unwrap();
    assert!(wait_for(3.0, || sent().samples > 40000));
    let s = sent();
    assert!((s.offset - 50e3).abs() < 100.0 && (s.level + 6.02).abs() < 0.1 && s.outside == 0 && s.burst, "{s:?}");
    t.set_gain(40.1).unwrap();
    assert_eq!(t.gain(), 40.0);
    assert!(wait_for(3.0, || t.notes().is_some()), "underflows");
    assert!(t.stats().underflows > 5);

    let range = t.set_center_freq(7e9).unwrap_err();
    assert_eq!(range, "USRP cannot transmit at 7 GHz (50 MHz - 6 GHz)");
    assert_eq!(sent().freq, 100e6, "the device never got it");
    // It tunes to another frequency, and back.
    set("_OFF", "once");
    let e = t.set_center_freq(200e6).unwrap_err();
    assert_eq!(e, "USRP cannot transmit at 200 MHz; it tuned to 200.0001 MHz; still transmitting at 100 MHz");
    assert!(sent().burst && sent().freq == 100e6 && t.fatal_error().is_none());
    // The way back fails too: it stops.
    set("_OFF", "TX");
    t.set_center_freq(200e6).unwrap_err();
    assert!(wait_for(3.0, || !sent().burst));
    let fatal = t.fatal_error().unwrap();
    assert!(
        fatal.starts_with("retune failed and the transmitter could not return to 100 MHz (now at 100.0001"),
        "{fatal}"
    );
    drop(t);
    let ends = env.calls().iter().filter(|c| c.starts_with("end of burst")).count();
    assert_eq!(ends, 1);
}

/// Each way a transmission ends, the burst ends too.
#[test]
fn transmit_errors() {
    let env = env(&[("_UNPLUG", "0.02")]);
    let t = transmit::open(&tx_config()).unwrap();
    t.start(tone(0.0)).unwrap();
    assert!(wait_for(3.0, || t.fatal_error().is_some()));
    assert_eq!(t.fatal_error().unwrap(), "USRP stopped accepting samples (unplugged?)");
    drop(t);
    std::env::remove_var("WVT_UHD_SIM_UNPLUG");
    let t = transmit::open(&tx_config()).unwrap();
    t.start(tone(0.0)).unwrap();
    assert!(wait_for(3.0, || sent().samples > 0));
    set("_FAIL", "tx_streamer_send");
    assert!(wait_for(3.0, || t.fatal_error().is_some()));
    assert_eq!(t.fatal_error().unwrap(), "transmit failed: RuntimeError: simulated failure in tx_streamer_send");
    drop(t);
    assert_eq!(env.calls().iter().filter(|c| c.starts_with("end of burst")).count(), 2);
    assert!(!sent().burst);
}

#[derive(Clone, Default)]
struct Tap(Arc<Mutex<Received>>);
impl Sink for Tap {
    fn data(&mut self, samples: &[u8]) {
        self.0.lock().unwrap().bytes.extend_from_slice(samples);
    }
    fn gap(&mut self, lost: Option<i64>, why: &str) {
        self.0.lock().unwrap().gaps.push((lost, why.into()));
    }
    fn retune(&mut self, _: f64) {}
}

/// One device that receives and transmits.
#[test]
fn both() {
    let env = env(&[]);
    let d = device::open(&config()).unwrap();
    let tap = Tap::default();
    d.start(Box::new(tap.clone())).unwrap();
    let e = tx_error(&TxConfig { rate: 4e6, ..tx_config() });
    assert!(e.starts_with("the USRP is receiving at 2 MS/s; transmit at the same rate"));
    let t = transmit::open(&tx_config()).unwrap();
    t.start(tone(50e3)).unwrap();
    assert!(wait_for(3.0, || sent().samples > 40000));
    drop(d);
    assert!(sent().burst, "the transmitter keeps the device");
    assert!(error(&StreamConfig { rate: 4e6, ..config() }).starts_with("the USRP is transmitting at 2 MS/s; receive"));
    let d = device::open(&config()).unwrap();
    receive(&*d, |r| r.bytes.len() > 40000);
    drop((t, d));
    assert!(tap.0.lock().unwrap().gaps.is_empty());
    let count = |c: &str| env.calls().iter().filter(|l| l.starts_with(c)).count();
    assert_eq!((count("usrp_make"), count("usrp_free")), (1, 1));
}
