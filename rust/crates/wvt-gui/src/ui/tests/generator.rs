//! The signal generator window.
use std::sync::{Mutex, MutexGuard, PoisonError};

use wvt_siggen::params::{EdgeShape, GenMode, IntraMod, PriPattern, SweepShape};

use super::*;

/// One at a time: the program has one bus.
static BUS: Mutex<()> = Mutex::new(());

struct Lab {
    b: Bench,
    _one: MutexGuard<'static, ()>,
}
impl std::ops::Deref for Lab {
    type Target = Bench;
    fn deref(&self) -> &Bench {
        &self.b
    }
}
impl std::ops::DerefMut for Lab {
    fn deref_mut(&mut self) -> &mut Bench {
        &mut self.b
    }
}

fn lab() -> Lab {
    let _one = BUS.lock().unwrap_or_else(PoisonError::into_inner);
    let mut b = Bench::new();
    b.app.siggen.file.prefix = b.dir.path().join("made/gen").to_str().unwrap().into();
    b.key(Key::G, Modifiers::COMMAND);
    b.frame(vec![]);
    b.previewed();
    Lab { b, _one }
}
impl Bench {
    fn previewed(&mut self) {
        self.wait("a preview", |b| {
            let g = &b.app.siggen;
            g.preview.as_ref().is_some_and(|r| r.req.p == g.params) && !g.previewing()
        });
        self.frame(vec![]);
    }
    /// Closes or opens these parts, so that the rest is on the screen.
    fn fold(&mut self, names: &[&str]) {
        for n in names {
            self.click(n);
        }
        self.frame(vec![]);
    }
    fn output(&mut self, now: &str, new: &str) {
        self.click(now);
        self.click(new);
        self.frame(vec![]);
        self.frame(vec![]);
    }
    /// A file of the present waveform.
    fn generated(&mut self) -> bstr::BString {
        self.click("Generate file");
        self.wait("the file", |b| !b.app.siggen.file.active());
        assert!(!self.app.siggen.file.message.1, "{}", self.app.siggen.file.message.0);
        self.app.siggen.file.last.clone()
    }
}

/// The fields change the waveform, the preview follows, and errors are shown.
#[test]
fn settings() {
    let mut b = lab();
    assert!(b.shows("Signal Generator") && b.shows("spectrum: ") && b.app.siggen.ready);
    let now = b.app.siggen.params.offset;
    b.type_into(&fmt_si(now, "Hz", 9), "120k");
    assert_eq!(b.app.siggen.params.offset, 120e3);
    b.previewed();
    let r = b.app.siggen.preview.as_ref().unwrap();
    let peak = r.db.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
    assert!(near(r.f[peak], r.req.p.fc + 120e3, 2.0 * r.rbw), "{}", r.f[peak]);
    assert_eq!(bus().get().0, b.app.siggen.params);

    // Outside the band: an error, and the bus keeps the last good one.
    b.type_into("120 kHz", "80M");
    b.frame(vec![]);
    assert!(!b.app.siggen.ready && bus().get().0.offset == 120e3);
    let error = b.app.siggen.params.check().errors[0].clone();
    assert!(b.shows(&error), "{error}");
    b.type_into("80 MHz", "0");

    b.fold(&["Preview"]);
    b.click("Off"); // the level sweep, the last one
    b.click("Triangle");
    assert_eq!((b.app.siggen.params.a_sweep, b.app.siggen.params.f_sweep), (SweepShape::Triangle, SweepShape::Off));
    b.frame(vec![]);
    assert!(b.shows("Period") && b.shows("From / to"));

    b.click("Pulsed");
    b.frame(vec![]);
    b.fold(&["Carrier", "Sweep"]);
    b.click("Rectangular");
    b.click("Raised cosine");
    let p = b.app.siggen.params.clone();
    assert_eq!((p.mode, p.edge, p.rise, p.fall), (GenMode::Pulsed, EdgeShape::RaisedCos, p.pw * 0.1, p.pw * 0.1));
    b.frame(vec![]);
    b.click("Fixed");
    b.click("Stagger");
    b.frame(vec![]);
    let all = p.stagger.iter().map(|v| fmt_si(*v, "s", 6)).collect::<Vec<_>>().join(", ");
    b.click(&all);
    b.key(Key::A, Modifiers::COMMAND);
    b.frame(vec![Event::Text("1m, 1.5m".into())]);
    b.press(Key::Enter);
    let p = &b.app.siggen.params;
    assert_eq!((p.pri_pattern, &p.stagger[..]), (PriPattern::Stagger, &[1e-3, 1.5e-3][..]));
    b.click("None");
    b.click("Barker code");
    b.frame(vec![]);
    assert!(b.app.siggen.params.intra == IntraMod::Barker && b.shows("chip "));
    b.fold(&["Preview"]);
    b.click("Pulse train");
    b.wait("the train", |b| b.app.siggen.preview.as_ref().is_some_and(|r| r.req.train));

    // The menu closes it.
    b.menu("Tools");
    b.click("Signal generator");
    b.frame(vec![]);
    assert!(!b.app.siggen.open && !b.shows("Signal Generator"));
}

/// A file, in the viewer and played again.
#[test]
fn file_and_playback() {
    let mut b = lab();
    b.app.siggen.params.offset = 50e3;
    b.fold(&["Carrier", "CW", "Preview"]);
    b.type_into("1 s", "20m");
    assert!(b.shows("about 20 ms, "));
    let made = b.generated();
    b.frame(vec![]);
    assert!(b.shows("Wrote gen_") && made.ends_with(b".sigmf-meta"));
    b.click("Open in viewer");
    b.settle();
    let (p, v) = (&b.app.siggen.params, &b.app.viewer);
    assert_eq!((v.fs, v.fc), (p.rate, p.fc));
    assert!(near(v.extent().max, 0.02, 1e-6));

    // Played again: at its rate, at its place.
    b.app.siggen.params.mode = GenMode::Playback;
    b.app.siggen.params.rate *= 2.0;
    b.frame(vec![]);
    b.frame(vec![]);
    let rate = b.app.viewer.fs;
    b.click("Last generated");
    b.previewed();
    assert!(b.shows("settings from ") && b.shows("20 ms of 20 ms, peak -6.0 dBFS"), "{:?}", b.texts);
    let p = &b.app.siggen.params;
    assert!(p.rate == rate && p.offset == 0.0 && b.app.siggen.ready);
    // The part between the markers of the viewer.
    b.click("Viewer's file");
    b.app.viewer.time_markers = [0.015, 0.005];
    b.frame(vec![]);
    b.click("Viewer's markers");
    let p = &b.app.siggen.params;
    assert!(near(p.play_start, 0.005, 1e-9) && near(p.play_len, 0.01, 1e-9));

    // A file that is not there.
    b.app.siggen.params.play_path = "/no such file.cf32".into();
    b.wait("the error", |b| b.shows("Recording: "));
    assert!(!b.app.siggen.ready && b.app.siggen.preview.as_ref().is_some_and(|r| !r.error.is_empty()));
}

#[test]
fn chain_of_recordings() {
    let mut b = lab();
    b.fold(&["Carrier", "Preview"]);
    b.app.siggen.file.cfg.length = wvt_siggen::file_job::Length::Seconds(0.01);
    b.type_into("1 s", "10m");
    b.generated();
    b.app.siggen.params.mode = GenMode::Chain;
    b.frame(vec![]);
    b.frame(vec![]);
    assert!(b.shows("no recordings yet") && !b.app.siggen.ready);
    b.click("Last generated");
    // The preview moves what is below it: not in the middle of a click.
    b.wait("the first recording", |b| b.app.siggen.ready);
    b.previewed();
    b.click("Viewer's file");
    b.wait("the chain", |b| b.app.siggen.params.chain.len() == 2 && b.app.siggen.ready);
    b.previewed();
    let p = &b.app.siggen.params;
    assert_eq!((p.chain.len(), p.chain[1].file_rate, b.app.siggen.chain.selected), (2, FS, Some(1)));
    assert!(b.shows("Item 2: tone.cf32") && b.shows("210 ms per pass"), "{:?}", b.texts);
    // The second one first; it stays selected.
    let all: Vec<_> = b.texts.iter().filter(|t| t.0 == "^").map(|t| t.1.center()).collect();
    b.click_with(all[1], PointerButton::Primary, Modifiers::NONE);
    b.frame(vec![]);
    assert!(b.app.siggen.params.chain[0].path.ends_with(b"tone.cf32") && b.shows("Item 1: tone.cf32"));

    // Saved, and loaded again.
    b.previewed();
    let file = b.dir.path().join("my").to_str().unwrap().to_string();
    let saved = b.app.siggen.save_chain_as(&file);
    assert!(saved.0.ends_with("my.wvtchain.json") && !saved.1, "{saved:?}");
    let before = b.app.siggen.params.clone();
    b.app.siggen.params.chain.clear();
    b.app.siggen.chain.selected = None;
    b.frame(vec![]);
    b.click("Load");
    b.previewed();
    assert!(b.app.siggen.params == before && b.shows("Loaded 2 recordings from my.wvtchain.json"));
    let x = b.texts.iter().find(|t| t.0 == "x").unwrap().1.center();
    b.click_with(x, PointerButton::Primary, Modifiers::NONE);
    assert_eq!(b.app.siggen.params.chain.len(), 1);
}

/// The live window shows the generator, and follows it.
#[test]
fn loopback() {
    let mut b = lab();
    b.app.siggen.params.offset = 200e3;
    b.output("File (SigMF / raw)", "Loopback (live view)");
    b.fold(&["Carrier", "CW", "Preview"]);
    b.click("Start loopback");
    b.wait("rows", |b| b.app.live.rows_received > 10);
    let p = &b.app.siggen.params;
    assert_eq!((b.app.live.stats.rate, b.app.live.stats.fc), (p.rate, p.fc));
    let peak = |b: &Bench| {
        let h = b.app.live.history.as_ref().unwrap();
        let k = h.avg_db.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        h.freqs[k] - b.app.live.stats.fc
    };
    b.wait("the tone", |b| near(peak(b), 200e3, 5e3));
    b.app.siggen.params.offset = -100e3;
    b.wait("the new offset", |b| near(peak(b), -100e3, 5e3));

    // Another rate is another stream, but not while it is recorded.
    b.fold(&["Carrier"]);
    let rate = fmt_si(b.app.siggen.params.rate, "Sps", 9);
    b.type_into(&rate, "2M");
    b.wait("the new rate", |b| b.app.live.stats.rate == 2e6 && b.app.live.rows_received > 5);
    let name = b.dir.path().join("loop").to_str().unwrap().to_string();
    let record = RecordConfig { name: OutputName::Prefix(name.into()), ..Default::default() };
    let app = &mut b.app;
    assert!(app.live.start_recording(&record, &mut app.viewer));
    b.frame(vec![]);
    b.click("Stop loopback");
    assert!(b.app.live.running(), "not enabled");
    b.app.live.engine.stop_recording();
    b.frame(vec![]);
    b.click("Stop loopback");
    assert!(!b.app.live.running() && b.app.viewer.status == "Loopback stopped");
}

/// With the simulated USRP.
#[cfg(feature = "uhd-sim")]
mod transmitter {
    use super::super::super::siggen::Output;
    use super::*;

    /// `uhd_sim_tx_state_t`
    #[repr(C)]
    #[derive(Debug, Default)]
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
    /// The transmitter, not armed. 2 MS/s at 915 MHz, the signal at +100 kHz.
    fn ready() -> Lab {
        let mut b = lab();
        let p = &mut b.app.siggen.params;
        (p.rate, p.fc, p.offset) = (2e6, 915e6, 100e3);
        b.output("File (SigMF / raw)", "Transmit");
        assert_eq!(b.app.siggen.output, Output::Transmit);
        b.fold(&["Carrier", "CW", "Preview"]);
        b.previewed();
        b
    }
    impl Bench {
        /// The texts of the window, for a test that fails.
        fn told(&self) -> Vec<&str> {
            let all: Vec<_> = self.texts.iter().map(|t| t.0.as_str()).collect();
            let from = all.iter().position(|t| t.starts_with("Signal Generator")).unwrap_or(0);
            all[from..].to_vec()
        }
        fn ask(&mut self) {
            self.click("Arm transmitter");
            self.frame(vec![]);
            self.click("Transmit...");
            self.frame(vec![]);
            self.frame(vec![]);
            assert!(self.shows("Start transmitting?"), "{:?}", self.told());
        }
        fn transmit(&mut self) {
            self.ask();
            self.click("Transmit");
            assert!(self.app.siggen.tx.on(), "{}", self.app.viewer.status);
            self.frame(vec![]);
            self.frame(vec![]);
        }
        fn silent(&self) {
            assert!(!self.app.siggen.tx.on() && !self.app.siggen.tx.armed && !sent().burst);
        }
    }

    /// Three steps, and each way out of them sends nothing.
    #[test]
    fn steps() {
        let mut b = ready();
        b.click("Transmit...");
        b.frame(vec![]);
        assert!(!b.shows("Start transmitting?"), "not armed");
        b.ask();
        assert!(
            b.shows("Transmit at 915.1 MHz") && b.shows("Center 915 MHz, 2 MS/s, TX gain 0.00 dB, antenna default")
        );
        b.click("Cancel");
        b.frame(vec![]);
        assert!(!b.shows("Start transmitting?") && !b.app.siggen.tx.on());
        b.click("Transmit...");
        b.frame(vec![]);
        b.press(Key::Escape);
        b.frame(vec![]);
        assert!(!b.shows("Start transmitting?") && !b.app.siggen.tx.on());
        // Enter is not enough.
        b.click("Transmit...");
        b.frame(vec![]);
        b.press(Key::Enter);
        assert!(!b.app.siggen.tx.on() && !sent().burst);
        // A closed window has the safety catch on again.
        b.key(Key::G, Modifiers::COMMAND);
        b.frame(vec![]);
        b.key(Key::G, Modifiers::COMMAND);
        b.frame(vec![]);
        b.silent();
    }

    #[test]
    fn on_the_air() {
        let mut b = ready();
        b.transmit();
        b.wait("samples", |_| sent().samples > 100_000);
        let s = sent();
        assert!(s.burst && (s.freq, s.rate) == (915e6, 2e6) && near(s.offset, 100e3, 200.0), "{s:?}");
        assert!(near(s.level, b.app.siggen.params.amp_db, 0.2) && s.outside == 0, "{s:?}");
        b.frame(vec![]);
        assert!(b.app.viewer.status.starts_with("TRANSMITTING on 915.1 MHz from "), "{}", b.app.viewer.status);
        assert!(b.shows("TX ON  915 MHz  (signal at 915.1 MHz)"), "{:?}", b.told());
        assert!(b.shows("Signal Generator - TRANSMITTING") && b.texts.iter().any(|t| t.0 == "TX ON"));
        // It follows the settings; the rate stays.
        b.app.siggen.params.offset = -300e3;
        b.wait("the new offset", |_| near(sent().offset, -300e3, 200.0));
        b.fold(&["Carrier"]);
        b.type_into("915 MHz", "920M");
        assert_eq!((sent().freq, b.app.siggen.params.fc), (920e6, 920e6));
        // Where it can't go: the field shows where it is.
        b.type_into("920 MHz", "7G");
        assert_eq!((sent().freq, b.app.siggen.params.fc), (920e6, 920e6));
        assert!(b.app.viewer.status.starts_with("Transmit tune failed: ") && b.app.siggen.tx.on());
        // A setting that is wrong does not reach it.
        b.app.siggen.params.offset = 5e6;
        b.frame(vec![]);
        b.frame(vec![]);
        assert!(b.shows("Not applied: ") && near(sent().offset, -300e3, 200.0));
        b.app.siggen.params.offset = 0.0;
        b.fold(&["Carrier"]);
        b.click("STOP TRANSMITTING");
        b.silent();
        assert_eq!(b.app.viewer.status, "Transmitter stopped");

        // Closing the window stops it too.
        b.frame(vec![]);
        b.transmit();
        b.wait("samples", |_| sent().burst);
        b.key(Key::G, Modifiers::COMMAND);
        b.frame(vec![]);
        b.silent();
        assert_eq!(b.app.viewer.status, "Transmitter stopped (generator window closed)");
    }

    /// The limits of the configuration, before and during a transmission.
    #[test]
    fn limits() {
        let mut b = ready();
        b.app.siggen.tx.limits =
            wvt_siggen::tx_limits::TxLimits { max_gain: Some(20.0), allow: vec![(902e6, 928e6)], none: false };
        b.app.siggen.tx.cfg.gain = 60.0;
        b.frame(vec![]);
        assert_eq!(b.app.siggen.tx.cfg.gain, 20.0);
        assert!(b.shows("max gain 20.00 dB; 902 MHz to 928 MHz"));
        for (fc, max_gain, why) in [(927.5e6, 20.0, "Not allowed: the transmit band"), (2.4e9, 20.0, "Not allowed: ")] {
            b.app.siggen.params.fc = fc;
            b.app.siggen.tx.limits.max_gain = Some(max_gain);
            b.frame(vec![]);
            b.ask();
            assert!(b.shows(why));
            b.click("Transmit");
            assert!(!b.app.siggen.tx.on() && !sent().burst, "{fc}");
            b.click("Cancel");
            b.click("Arm transmitter");
            b.frame(vec![]);
        }
        // Below what the device has: no gain is allowed.
        b.app.siggen.params.fc = 915e6;
        b.app.siggen.tx.limits.max_gain = Some(-5.0);
        b.frame(vec![]);
        b.ask();
        assert!(b.shows("Not allowed: transmit gain 0.00 dB is above the limit of -5.00 dB"));
        b.click("Cancel");
        b.click("Arm transmitter");
        b.app.siggen.tx.limits.max_gain = Some(20.0);
        b.frame(vec![]);

        b.transmit();
        b.fold(&["Carrier"]);
        b.type_into("915 MHz", "940M");
        assert_eq!((sent().freq, b.app.siggen.params.fc), (915e6, 915e6));
        assert!(b.app.viewer.status.contains("is not inside an allowed band"));
        // The slider ends at the limit.
        b.fold(&["Carrier"]);
        b.type_into("0.00", "70");
        assert!(sent().gain <= 20.0 && b.app.siggen.tx.cfg.gain <= 20.0, "{:?}", sent());
        b.click("STOP TRANSMITTING");
        b.silent();
    }

    /// A chain that ends, and a device that fails.
    #[test]
    fn ends_by_itself() {
        let mut b = ready();
        let path = b.app.viewer.path().to_owned();
        let p = &mut b.app.siggen.params;
        (p.mode, p.chain_loops) = (GenMode::Chain, 2);
        p.chain.push(wvt_siggen::chain::make_item(&path, p).0);
        p.chain[0].file_rate = FS;
        b.previewed();
        b.fold(&["Chain"]);
        b.transmit();
        b.wait("the end", |b| !b.app.siggen.tx.on());
        b.silent();
        assert_eq!(b.app.viewer.status, "The chain finished after 2 passes: transmitter stopped");

        b.app.siggen.params.mode = GenMode::Cw;
        b.frame(vec![]);
        b.frame(vec![]);
        b.fold(&["CW"]);
        b.transmit();
        std::env::set_var("WVT_UHD_SIM_FAIL", "tx_streamer_send");
        b.wait("the error", |b| !b.app.siggen.tx.on());
        std::env::remove_var("WVT_UHD_SIM_FAIL");
        b.silent();
        b.frame(vec![]);
        assert!(b.app.viewer.status.starts_with("Transmitter stopped: transmit failed: "));
        assert!(b.shows("simulated failure in tx_streamer_send"), "it stays in the window");
    }
}
