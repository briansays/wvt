//! The Sidekiq backend with the simulated card of rust/sim/skiq_sim: `cargo test -p wvt-live
//! --features skiq-sim`. The checks of tools/skiq_check.cpp, and the errors of the library.
mod util;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use util::*;
use wvt_live::device::{self, Sink, StreamConfig};
use wvt_live::transmit::{self, Fill, TxConfig};
use wvt_live::tx_engine::TxEngine;
use wvt_siggen::bus::Bus;
use wvt_siggen::params::{GenMode, WaveformParams};
use wvt_siggen::tx_limits::TxLimits;

fn env(set: &[(&str, &str)]) -> SimEnv {
    SimEnv::new("WVT_SKIQ_SIM", set)
}
fn config() -> StreamConfig {
    StreamConfig { driver: "skiq".into(), rate: 2e6, ..Default::default() }
}
fn tx_config() -> TxConfig {
    TxConfig { driver: "skiq".into(), fc: 100e6, rate: 2e6, gain: 30.0, ..Default::default() }
}
fn on_port(port: &str) -> StreamConfig {
    StreamConfig { antenna: port.into(), ..config() }
}
fn tx_on_port(port: &str) -> TxConfig {
    TxConfig { antenna: port.into(), ..tx_config() }
}
fn error(c: &StreamConfig) -> String {
    device::open(c).err().unwrap()
}
fn tx_error(c: &TxConfig) -> String {
    transmit::open(c).err().unwrap()
}
/// The offset and the level in dBFS of the tone, in the last 8192 samples.
fn tone(bytes: &[u8]) -> (f64, f64) {
    let x = ci16(&bytes[bytes.len() - 4 * 8192..]);
    let power: f32 = x.iter().map(|s| s[0] * s[0] + s[1] * s[1]).sum::<f32>() / 8192.0;
    (peak_offset(&x, 2e6), 10.0 * f64::from(power).log10())
}
fn assert_tone(bytes: &[u8], offset: f64, level: f64) {
    let (o, l) = tone(bytes);
    assert!((o - offset).abs() < 1e3 && (l - level).abs() < 1.0, "{o} Hz, {l} dBFS");
}

/// Keeps what a device delivers, for a look while it streams.
#[derive(Clone, Default)]
struct Tap(Arc<Mutex<Received>>);
impl Tap {
    fn take(&self) -> Received {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
    /// Samples from now on.
    fn fresh(&self) -> Vec<u8> {
        sleep_ms(60);
        self.take();
        assert!(wait_for(3.0, || self.0.lock().unwrap().bytes.len() > 4 * 8192));
        self.take().bytes
    }
}
impl Sink for Tap {
    fn data(&mut self, samples: &[u8]) {
        self.0.lock().unwrap().bytes.extend_from_slice(samples);
    }
    fn gap(&mut self, lost: Option<i64>, why: &str) {
        self.0.lock().unwrap().gaps.push((lost, why.into()));
    }
    fn retune(&mut self, _: f64) {}
}

/// What the simulated card sends.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
struct Sent {
    streaming: bool,
    hdl: i32,
    port: i32,
    trx: bool,
    lo: u64,
    rate: u32,
    attenuation: u16,
    blocks: u64,
    samples: u64,
    underruns: u32,
    out_of_range: i64,
    level: f64,
    offset: f64,
}
fn sent() -> Sent {
    extern "C" {
        fn skiq_sim_tx_state(state: *mut Sent);
    }
    let mut s = Sent::default();
    // SAFETY: `Sent` has the fields of `skiq_sim_tx_state_t`.
    unsafe { skiq_sim_tx_state(&mut s) };
    s
}
/// A tone; the amplitude and a stall in ms can change while it is sent.
#[derive(Clone)]
struct Tone(Arc<(AtomicU32, AtomicU64)>);
impl Tone {
    fn new(amplitude: f32) -> Tone {
        Tone(Arc::new((AtomicU32::new(amplitude.to_bits()), AtomicU64::new(0))))
    }
    fn amplitude(&self, a: f32) {
        self.0 .0.store(a.to_bits(), Relaxed);
    }
    fn fill(&self, offset: f64) -> Fill {
        let (c, mut phase) = (self.0.clone(), 0.0f64);
        Box::new(move |out| {
            sleep_ms(c.1.swap(0, Relaxed));
            let a = f32::from_bits(c.0.load(Relaxed));
            for s in out {
                *s = [a * phase.cos() as f32, a * phase.sin() as f32];
                phase = (phase + std::f64::consts::TAU * offset / 2e6) % std::f64::consts::TAU;
            }
        })
    }
}

#[test]
fn open() {
    let env = env(&[]);
    let list = || device::enumerate(Some("skiq"));
    let l = list();
    assert_eq!((l.len(), l[0].args.as_str(), l[0].product.as_str()), (1, "WVT01", "M.2"));
    assert_eq!(l[0].label, "Sidekiq M.2 serial WVT01 (PCIe)");

    let d = device::open(&config()).unwrap();
    assert_eq!(d.description(), "Sidekiq M.2 serial WVT01 (PCIe)");
    assert_eq!((d.sample_rate(), d.center_freq(), d.gain(), d.notes()), (2e6, 100e6, 30.0, None));
    let g = d.gain_range();
    assert_eq!((g.min, g.max, g.step, g.agc), (0.0, 76.0, 1.0, true));
    let caps = d.caps();
    assert_eq!((caps.product.as_str(), caps.usb, caps.rate), ("M.2", false, (233e3, 61.44e6)));
    assert_eq!(caps.antennas, ["J1 (RX A1)", "J2 (RX A1)", "J1 (TRX A1)"]);
    assert!(error(&config()).contains("is open already (wvt receives from one Sidekiq handle"));
    assert_eq!(list(), l, "the open card stays in the list");
    let other = StreamConfig { args: "NOPE1".into(), ..config() };
    assert!(error(&other).ends_with("(wvt opens one Sidekiq at a time)"));
    drop(d);
    assert_eq!(env.calls().last().unwrap(), "exit() = 0");

    let with = |args: &str| StreamConfig { args: args.into(), ..config() };
    for args in ["WVT01", "#0", "#+0"] {
        device::open(&with(args)).unwrap();
    }
    assert_eq!(error(&with("NOPE1")), "no Sidekiq card with serial number NOPE1");
    assert_eq!(error(&with("#5")), "no Sidekiq card #5");
    for args in ["#x", "#", "#32", "#-1", "#99999999999999999999"] {
        assert_eq!(error(&with(args)), format!("Sidekiq card number must be #0 to #31 (got '{args}')"));
    }
    let rate = error(&StreamConfig { rate: 100e6, ..config() });
    assert_eq!(rate, "Sidekiq M.2 sample rate must be 233 kS/s to 61.44 MS/s (got 100 MS/s)");
    let tune = error(&StreamConfig { fc: 10e6, ..config() });
    assert_eq!(tune, "Sidekiq M.2 cannot tune to 10 MHz (range 70 MHz - 6 GHz)");
    let port = error(&on_port("J9"));
    let ports = "(ports: J1 (RX A1), J2 (RX A1), J1 (TRX A1))";
    assert_eq!(port, format!("Sidekiq M.2 has no receive port 'J9' {ports}"));
    assert!(error(&StreamConfig { ext_ref: true, ..config() }).contains("the SDK's ref_clock app"));

    std::env::set_var("WVT_SKIQ_SIM_BUSY", "4242");
    assert_eq!(error(&config()), "Sidekiq card 0 is in use by process 4242");
    assert_eq!(list()[0].label, "Sidekiq card 0 (in use by process 4242)");
    std::env::remove_var("WVT_SKIQ_SIM_BUSY");
    std::env::set_var("WVT_SKIQ_SIM_NONE", "1");
    assert!(error(&config()).starts_with("no Sidekiq card found ("));
    assert_eq!(list()[0].label, "Sidekiq (none detected)");
}

#[test]
fn stream() {
    let _env = env(&[]);
    let d = device::open(&config()).unwrap();
    let tap = Tap::default();
    d.start(Box::new(tap.clone())).unwrap();
    assert_tone(&tap.fresh(), 200e3, -30.0);
    // The timestamps of the simulated AD9361 jump, as those of a real one.
    d.set_center_freq(100.1e6).unwrap();
    sleep_ms(700);
    let r = tap.take();
    assert_eq!(r.gaps, [], "a retune is no gap");
    assert_tone(&r.bytes, 100e3, -30.0);
    assert_eq!(d.notes(), None);
    d.set_gain(false, 62.0).unwrap();
    assert!(wait_for(2.0, || d.notes().as_deref() == Some("RF overload (input above 0 dBm)")));
    d.set_gain(false, 30.0).unwrap();
    assert!(wait_for(3.0, || d.notes().is_none()), "it goes away after a second");
    d.set_gain(true, 0.0).unwrap();
    assert_tone(&tap.fresh(), 100e3, -20.0);
    assert_eq!((tap.take().gaps, d.fatal_error()), (vec![], None));
    d.stop();
    assert_tone(&receive(&*d, |r| r.bytes.len() > 4 * 8192).bytes, 100e3, -20.0);
}

#[test]
fn x4() {
    let _env = env(&[("_PART", "x4")]);
    let d = device::open(&StreamConfig { agc: true, ext_ref: true, ..config() }).unwrap();
    let g = d.gain_range();
    assert_eq!((g.min, g.max, g.step, g.agc), (0.0, 30.0, 0.5, false));
    assert_eq!(d.notes().unwrap(), "no automatic gain on this card: manual gain");
    assert_eq!(d.set_gain(true, 0.0).unwrap_err(), "this Sidekiq has no automatic gain");
    assert_eq!(d.caps().antennas, ["J1 (RX A1)", "J2 (RX A2)", "J3 (RX B1)", "J4 (RX B2)"]);
    assert_tone(&receive(&*d, |r| r.bytes.len() > 4 * 8192).bytes, 190e3, -30.0); // 16 bits, J1
    drop(d);
    // The simulated tone tells the port.
    for (port, offset) in [("J2 (RX A2)", 200e3), ("J3 (RX B1)", 210e3), ("j4 (rx b2)", 220e3)] {
        let d = device::open(&on_port(port)).unwrap();
        assert_tone(&receive(&*d, |r| r.bytes.len() > 4 * 8192).bytes, offset, -30.0);
    }
    std::env::remove_var("WVT_SKIQ_SIM_PART");
    for (port, offset) in [("", 200e3), ("J1 (RX A1)", 190e3), ("J1 (TRX A1)", 190e3), ("J2", 200e3), ("j1", 190e3)] {
        let d = device::open(&on_port(port)).unwrap();
        assert_tone(&receive(&*d, |r| r.bytes.len() > 4 * 8192).bytes, offset, -30.0);
    }
}

#[test]
fn losses() {
    let env = env(&[("_USB", "1")]);
    let d = device::open(&config()).unwrap();
    assert!(d.caps().usb && d.description().ends_with(b"(USB)"));
    let tap = Tap::default();
    d.start(Box::new(tap.clone())).unwrap();
    assert_tone(&tap.fresh(), 200e3, -30.0);
    d.set_gain(false, 62.0).unwrap();
    assert!(wait_for(3.0, || d.notes().is_some()), "the overload, which the USB blocks do not tell");
    drop(d);
    drop(env);

    let env = self::env(&[("_OVERRUN", "1")]);
    let d = device::open(&config()).unwrap();
    let r = receive(&*d, |r| !r.gaps.is_empty());
    assert_eq!(r.gaps, [(Some(5 * 1018), "Sidekiq overrun (host too slow)".to_string())]);
    drop(d);
    drop(env);

    let _env = self::env(&[("_UNPLUG", "0.1")]);
    let d = device::open(&config()).unwrap();
    d.start(Box::new(Nothing)).unwrap();
    assert!(wait_for(3.0, || d.fatal_error().is_some()));
    assert_eq!(d.fatal_error().unwrap(), "Sidekiq stopped streaming (receive error -6; card removed?)");
}

#[test]
fn transmitter() {
    let env = env(&[]);
    assert!(transmit::drivers().contains(&"skiq"));
    let t = transmit::open(&tx_config()).unwrap();
    let g = t.gain_range();
    assert_eq!((g.min, g.max, g.step, g.agc), (0.0, 89.75, 0.25, false));
    assert_eq!((t.antenna(), t.gain(), t.notes()), ("J1 (TX A1)".into(), 30.0, None));
    let s = sent();
    assert!(!s.streaming && s.attenuation == 359, "quiet before the start: {s:?}");

    let tone = Tone::new(0.5);
    t.start(tone.fill(100e3)).unwrap();
    sleep_ms(300);
    let s = sent();
    assert!(s.streaming && s.attenuation == 239 && s.lo == 100_000_000, "{s:?}");
    assert!((s.offset - 100e3).abs() < 1e3 && (s.level + 6.02).abs() < 0.1 && s.out_of_range == 0, "{s:?}");
    assert!(t.stats().sent > 100_000 && s.samples % 7932 == 0, "{s:?}");
    t.set_gain(10.0).unwrap();
    t.set_center_freq(200e6).unwrap();
    assert_eq!((sent().attenuation, sent().lo, t.center_freq()), (319, 200_000_000, 200e6));
    let e = t.set_center_freq(10e6).unwrap_err();
    assert_eq!(e, "Sidekiq M.2 cannot transmit at 10 MHz (range 70 MHz - 6 GHz)");
    tone.amplitude(1.5);
    sleep_ms(250);
    assert_eq!((sent().lo, sent().out_of_range), (200_000_000, 0));
    let before = t.stats().underflows;
    tone.0 .1.store(300, Relaxed); // longer than what the FPGA holds
    assert!(wait_for(3.0, || t.stats().underflows > before));
    t.stop();
    assert!(!sent().streaming && sent().attenuation == 359);
    t.start(tone.fill(0.0)).unwrap();
    assert!(sent().streaming && sent().attenuation == 319);
    drop(t);
    assert!(!sent().streaming && sent().attenuation == 359, "quiet at the end");

    // A retune that the library refuses: the old frequency stays.
    let t = transmit::open(&tx_config()).unwrap();
    t.start(tone.fill(0.0)).unwrap();
    std::env::set_var("WVT_SKIQ_SIM_FAIL", "write_tx_LO_freq");
    let e = t.set_center_freq(101e6).unwrap_err();
    let text = "cannot tune the transmitter to 101 MHz (libsidekiq error -5); still transmitting at 100 MHz";
    assert_eq!((e.as_str(), t.center_freq(), t.fatal_error()), (text, 100e6, None));
    std::env::remove_var("WVT_SKIQ_SIM_FAIL");
    drop(t);
    drop(env);

    let _env = self::env(&[("_UNPLUG", "0.1")]);
    let t = transmit::open(&tx_config()).unwrap();
    t.start(tone.fill(0.0)).unwrap();
    assert!(wait_for(3.0, || t.fatal_error().is_some()));
    assert!(t.fatal_error().unwrap().starts_with("Sidekiq stopped accepting samples (transmit error "));
}

#[test]
fn transmit_ports() {
    let _env = env(&[]);
    let rate = tx_error(&TxConfig { rate: 100e6, ..tx_config() });
    assert_eq!(rate, "Sidekiq M.2 transmit rate must be 233 kS/s to 61.44 MS/s (got 100 MS/s)");
    assert_eq!(tx_error(&TxConfig { rate: 300e6, ..tx_config() }), "Sidekiq sample rate is limited to 250 MS/s");
    assert_eq!(tx_error(&TxConfig { rate: 0.0, ..tx_config() }), "transmit sample rate must be positive");
    let ports = "(ports: J1 (TX A1), J1 (TRX A1))";
    assert_eq!(tx_error(&tx_on_port("J9")), format!("Sidekiq M.2 has no transmit port 'J9' {ports}"));
    let reference = |r: &str| tx_error(&TxConfig { reference: r.into(), ..tx_config() });
    assert_eq!(reference("gpsdo"), "Sidekiq reference must be internal or external (got 'gpsdo')");
    assert!(reference("external").contains("the SDK's ref_clock app"));
    if !cfg!(feature = "uhd") {
        assert!(tx_error(&TxConfig { driver: "uhd".into(), ..tx_config() }).contains("without UHD support"));
    }

    let tone = Tone::new(0.5);
    let t = transmit::open(&tx_on_port("j1 (trx a1)")).unwrap();
    assert_eq!(t.antenna(), "J1 (TRX A1)");
    t.start(tone.fill(0.0)).unwrap();
    assert!(sent().streaming && sent().trx);
    drop(t);
    let d = device::open(&on_port("J1 (TRX A1)")).unwrap();
    d.start(Box::new(Nothing)).expect("the port receives again");
    drop(d);

    std::env::set_var("WVT_SKIQ_SIM_PART", "x4");
    let t = transmit::open(&tx_config()).unwrap();
    assert_eq!((t.antenna(), t.gain_range().max), ("J5 (TX A1)".into(), 41.75));
    t.start(tone.fill(-250e3)).unwrap();
    sleep_ms(200);
    let s = sent();
    assert!((s.offset + 250e3).abs() < 1e3 && (s.level + 6.02).abs() < 0.1 && s.out_of_range == 0, "{s:?}");
    drop(t);
    for (port, hdl) in [("J6 (TX A2)", 1), ("J7 (TX B1)", 2), ("j8", 3)] {
        let t = transmit::open(&tx_on_port(port)).unwrap();
        t.start(tone.fill(0.0)).unwrap();
        assert_eq!(sent().hdl, hdl);
    }
}

/// One card that receives and transmits.
#[test]
fn both() {
    let env = env(&[]);
    let d = device::open(&config()).unwrap();
    let tap = Tap::default();
    d.start(Box::new(tap.clone())).unwrap();
    let fast = tx_error(&TxConfig { rate: 4e6, ..tx_config() });
    assert_eq!(fast, "the Sidekiq is receiving at 2 MS/s: transmit must use the same rate (one sample clock)");
    assert!(tx_error(&tx_on_port("J1 (TRX A1)")).contains("cannot transmit while the live view receives"));
    assert!(tx_error(&TxConfig { args: "NOPE1".into(), ..tx_config() }).contains("is open already"));
    let t = transmit::open(&TxConfig { args: "WVT01".into(), ..tx_config() }).unwrap();
    assert!(tx_error(&tx_config()).ends_with("transmits already"));
    t.start(Tone::new(0.5).fill(50e3)).unwrap();
    // Each one moves the timestamps of the receiver.
    for fc in [101e6, 102e6, 103e6] {
        t.set_center_freq(fc).unwrap();
        sleep_ms(150);
    }
    sleep_ms(600);
    assert!(sent().lo == 103_000_000 && sent().streaming);
    let r = tap.take();
    assert!(r.gaps.is_empty() && !r.bytes.is_empty(), "{:?}", r.gaps);

    drop(d);
    assert!(sent().streaming, "the transmitter keeps the card");
    let e = error(&StreamConfig { rate: 4e6, ..config() });
    assert_eq!(e, "the Sidekiq is transmitting at 2 MS/s: receive must use the same rate (one sample clock)");
    assert!(error(&on_port("J1 (TRX A1)")).contains("cannot receive while the Sidekiq transmits"));
    let d = device::open(&config()).unwrap();
    let r = receive(&*d, |r| r.bytes.len() > 400_000);
    assert_eq!(r.gaps, []);
    drop(t);
    drop(d);
    let ends = env.calls().iter().filter(|c| *c == "exit() = 0").count();
    assert_eq!(ends, 1, "the last user closes the library");
    device::open(&config()).unwrap();
}

/// The generator's waveform goes out, inside the limits.
#[test]
fn engine() {
    let _env = env(&[]);
    static BUS: std::sync::LazyLock<Bus> = std::sync::LazyLock::new(Bus::default);
    let bus: &'static Bus = &BUS;
    let cw = |offset| WaveformParams { mode: GenMode::Cw, offset, amp_db: -6.0, fc: 100e6, ..Default::default() };
    bus.publish(&cw(100e3));
    let limits = TxLimits { max_gain: Some(30.1), allow: vec![(98e6, 103e6)], none: false };
    let tx = TxEngine::start(bus, &tx_config(), &limits).unwrap();
    let at = |offset: f64| wait_for(3.0, || (sent().offset - offset).abs() < 1e3);
    assert!(at(100e3), "{:?}", sent());
    bus.publish(&cw(-300e3));
    assert!(at(-300e3), "it follows the bus: {:?}", sent());

    tx.set_center_freq(101e6).unwrap();
    assert_eq!((sent().lo, tx.stats().fc), (101_000_000, 101e6));
    assert!(tx.set_center_freq(102.5e6).unwrap_err().contains("not inside an allowed band"));
    tx.set_gain(20.0).unwrap();
    assert!(tx.set_gain(31.0).unwrap_err().contains("above the limit"));
    let s = tx.stats();
    assert_eq!((sent().lo, s.gain, s.finished, s.error), (101_000_000, 20.0, false, None));
    drop(tx);
    assert!(!sent().streaming);

    // The card has steps of 0.25 dB: 30.2 becomes 30.25, above the limit.
    let limits = TxLimits { max_gain: Some(30.2), ..Default::default() };
    let e = TxEngine::start(bus, &TxConfig { gain: 30.2, ..tx_config() }, &limits).err().unwrap();
    assert!(e.starts_with("transmit gain 30.25 dB is above the limit of 30.20 dB"), "{e}");
    let tx = TxEngine::start(bus, &tx_config(), &limits).unwrap();
    assert!(tx.set_gain(30.2).unwrap_err().starts_with("transmit gain 30.25 dB"));
    assert_eq!(tx.stats().gain, 30.0, "the gain from before");
}

#[test]
fn failures() {
    let _env = env(&[]);
    let fail = |name: &str| std::env::set_var("WVT_SKIQ_SIM_FAIL", name);
    for (name, text) in [
        ("read_parameters", "cannot read the Sidekiq card parameters"),
        ("write_rx_sample_rate_and_bandwidth", "cannot set sample rate 2 MS/s, bandwidth 1.6 MHz"),
        ("write_rx_LO_freq", "cannot tune to 100 MHz"),
        ("write_rx_gain", "cannot set gain index 30"),
    ] {
        fail(name);
        assert_eq!(error(&config()), format!("{text} (libsidekiq error -5)"));
    }
    for (name, text) in [
        ("write_tx_sample_rate_and_bandwidth", "cannot set transmit rate 2 MS/s, bandwidth 1.6 MHz"),
        ("write_tx_LO_freq", "cannot tune the transmitter to 100 MHz"),
        ("write_tx_data_flow_mode", "cannot select the immediate transmit mode"),
        ("write_tx_block_size", "cannot set the transmit block size to 7932"),
    ] {
        fail(name);
        assert_eq!(tx_error(&tx_config()), format!("{text} (libsidekiq error -5)"));
    }
    fail("init");
    assert!(error(&config()).starts_with("cannot initialize Sidekiq card 0 (libsidekiq error -5) (are the SDK's"));
    fail("start_rx_streaming");
    let d = device::open(&config()).unwrap();
    let e = d.start(Box::new(Nothing)).unwrap_err();
    assert_eq!(e, "cannot start Sidekiq streaming (libsidekiq error -5)");
    // An FPGA that keeps Q before I: the tone stays above the center.
    fail("write_iq_order_mode");
    drop(d);
    let d = device::open(&config()).unwrap();
    assert_tone(&receive(&*d, |r| r.bytes.len() > 4 * 8192).bytes, 200e3, -30.0);
}
