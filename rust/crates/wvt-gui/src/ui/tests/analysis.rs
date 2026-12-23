//! The Analysis window.
use wvt_dsp::analysis::{AnaKind, AnaRes, HistQty, Output};
use wvt_dsp::filter::WindowType;

use super::super::analysis::Region;
use super::*;

/// The window, on this tab.
fn lab(tab: AnaKind) -> Bench {
    let mut b = Bench::new();
    b.key(Key::Y, Modifiers::COMMAND);
    b.frame(vec![]);
    assert!(b.app.analysis.open);
    b.app.analysis.tab = tab;
    b.analysed();
    b
}
impl Bench {
    /// Until the open tab shows what its settings ask for.
    fn analysed(&mut self) {
        for _ in 0..4 {
            self.frame(vec![]);
            self.wait("the analysis", |b| !b.app.analysis.busy() && !b.app.viewer.busy());
        }
        self.frame(vec![]);
    }
    fn result(&self) -> &AnaRes {
        self.app.analysis.shown().0.expect("a result")
    }
    /// A check box or a tab, and what follows from it.
    fn set(&mut self, name: &str) {
        self.click(name);
        self.analysed();
    }
}

#[test]
fn measurements_and_region() {
    let mut b = lab(AnaKind::Measure);
    assert!(b.shows("Occupied BW (99 %)") && b.shows("samples in ") && b.shows(", full band"), "{:?}", b.texts);
    let Ok(Output::Measure(m)) = &b.result().out else { panic!() };
    assert!(near(m.carrier_hz, FC + TONE, 1.0) && near(m.peak_db, -6.02, 0.01));
    let text = fmt_si(m.carrier_hz, "Hz", 9);
    assert!(b.shows(&text));
    assert_eq!((b.result().req.reg.s0, b.result().req.reg.s1), (0, 200_000));

    // The settings of the tab
    b.click("Blackman-Harris");
    b.set("Flat top");
    b.click("4096");
    b.set("1024");
    let p = b.result().req.measure;
    assert_eq!((p.nfft, p.window), (1024, WindowType::FlatTop));

    // The view moves: the region follows.
    b.app.viewer.set_view(0.05, 0.06);
    b.analysed();
    assert_eq!((b.result().req.reg.s0, b.result().req.reg.s1), (50_000, 60_000));
    assert!(b.shows("50 ms to 60 ms (10 ms), 10 k samples at 1 MS/s, full band"), "{:?}", b.texts);

    // The other regions, first without what they need.
    b.click("View"); // the last one is in the window
    b.set("Time markers");
    assert!(b.shows("Turn on the time markers (View > Time markers, or T)") && !b.shows("Occupied BW"));
    b.app.viewer.show_time_markers = true;
    b.app.viewer.time_markers = [0.03, 0.02];
    b.analysed();
    assert_eq!((b.result().req.reg.s0, b.result().req.reg.s1), (20_000, 30_000));
    b.app.viewer.time_markers = [0.02, 0.020_01];
    b.analysed();
    assert!(b.shows("The region is too short."));
    b.click("Time markers");
    b.set("Bookmark");
    assert!(b.shows("There is no bookmark.") && b.shows("(none)"));
    b.app.viewer.add_bookmark();
    b.analysed();
    assert_eq!(b.result().req.reg.s0, 50_000);
    b.app.analysis.region = Region::Segment;

    // The channel filter of the viewer, or not.
    b.app.viewer.set_channel(TONE, 50e3);
    b.analysed();
    assert!(b.result().req.reg.chan.is_some() && b.shows("channel at 100.1 MHz, 50 kHz wide"));
    b.set("Channel filter");
    assert!(b.result().req.reg.chan.is_none() && b.shows(", full band"));

    // The results are those of the recording that is open.
    let path = b.app.viewer.path().to_owned();
    b.app.viewer.set_rate(2e6);
    b.analysed();
    assert_eq!(b.result().rate, 2e6);
    b.app.viewer.open(&path, &Overrides::default());
    b.frame(vec![]);
    assert!(b.app.analysis.shown().0.is_none());
    b.settle();

    b.menu("Tools");
    b.click("Analysis");
    b.frame(vec![]);
    assert!(!b.app.analysis.open && !b.shows("Max samples"));
    b.app.set_live(true);
    b.key(Key::Y, Modifiers::COMMAND);
    assert!(!b.app.analysis.open, "not for a stream");
}

/// The plot fits a new result once, and then stays where the mouse puts it.
#[test]
fn spectrum() {
    let mut b = lab(AnaKind::Spectrum);
    assert!(b.shows("Turn on the frequency markers (F)") && b.shows("Average") && b.shows("Max hold"));
    b.app.viewer.show_freq_markers = true;
    b.app.viewer.freq_markers = [FC + TONE + 10e3, FC + TONE - 10e3];
    b.analysed();
    let Ok(Output::Spectrum(s)) = &b.result().out else { panic!() };
    let band = s.band.unwrap();
    // The tone is on for half of the time.
    assert!(near(band.db, -9.03, 0.1) && band.acpr_lo_db < -30.0, "{band:?}");
    let text = format!("Between the frequency markers: {:.2} dBFS", band.db);
    assert!(b.shows(&text));

    let (_, x, y) = b.app.analysis.shown();
    let at = b.inside(SnapPlot::Analysis).center();
    b.wheel(at, 3.0);
    let zoomed = b.app.analysis.shown();
    assert!(zoomed.1.span() < 0.9 * x.span() && zoomed.2.span() < 0.9 * y.span());
    let zoomed = (zoomed.1, zoomed.2);
    b.set("Max");
    let now = b.app.analysis.shown();
    assert_eq!((now.1, now.2), zoomed, "no new result");
    assert!(!b.app.analysis.look.max_hold && !b.shows("Max hold"));
    // Not a third click after the one on the box.
    b.time += 1.0;
    for _ in 0..2 {
        b.button(at, PointerButton::Primary, true, Modifiers::NONE);
        b.button(at, PointerButton::Primary, false, Modifiers::NONE);
    }
    b.frame(vec![]);
    assert_eq!(b.app.analysis.shown().1, x, "a double click fits");

    b.set("Density");
    assert!(b.app.analysis.shown().2.span() > 0.0 && b.shows("Log colors"));
    let Ok(Output::Spectrum(s)) = &b.result().out else { panic!() };
    assert!(s.density.as_ref().is_some_and(|d| d.peak > 0.0));
    b.set("Log colors");
    assert!(!b.app.viewer.density_log);
    b.type_into("50 %", "200");
    b.analysed();
    assert_eq!(b.result().req.spectrum.overlap, 0.95);
}

#[test]
fn histogram_and_constellation() {
    let mut b = lab(AnaKind::Histogram);
    assert!(b.shows("CCDF: ") && b.shows("Gaussian noise") && b.shows("dB over the mean power"));
    b.type_into("200", "1");
    b.analysed();
    let Ok(Output::Histogram(h)) = &b.result().out else { panic!() };
    assert_eq!(h.h[0].counts.len(), 10);
    // Beside its label: the axis has the same name.
    b.click_with(b.text("Show") + vec2(35.0, 0.0), PointerButton::Primary, Modifiers::NONE);
    b.set("AM");
    b.set("Log counts");
    assert!(b.app.analysis.look.quantity == HistQty::Am && b.app.analysis.look.log_counts);
    assert!(b.shows("1e+05") && b.shows("1e+04"), "whole powers of ten: {:?}", b.texts);

    b.set("Constellation");
    let removed = |b: &Bench| match &b.result().out {
        Ok(Output::Constellation(c)) => c.removed_hz,
        _ => panic!(),
    };
    assert!(near(removed(&b), TONE, 1.0) && b.shows("Removed offset 100 kHz"));
    b.click("x^N peak");
    b.set("Manual");
    b.type_into("0 Hz", "50k");
    b.analysed();
    assert_eq!(removed(&b), 50e3);
    b.set("Symbols only");
    assert_eq!(b.result().req.cons.symbol_rate, 0.0, "no symbols yet");
    // The clock is that of the Symbols tab.
    b.set("Symbols");
    let Ok(Output::Symbols(s)) = &b.result().out else { panic!() };
    let clock = (s.rate, s.t0);
    b.set("Constellation");
    let p = b.result().req.cons;
    assert_eq!((p.symbol_rate, p.symbol_t0), if clock.0 > 0.0 { clock } else { (0.0, 0.0) });
    assert_eq!(b.shows(", one point per symbol"), clock.0 > 0.0);
    b.set("Density");
}

/// The window keeps its size, and each tab has a result or says why not.
#[test]
fn all_tabs() {
    let mut b = lab(AnaKind::Measure);
    b.app.analysis.max_samples = 50e3;
    for k in AnaKind::ALL {
        // The first one: a plot can have the same name.
        let tab = b.texts.iter().find(|t| t.0 == k.label()).unwrap().1.center();
        b.click_with(tab, PointerButton::Primary, Modifiers::NONE);
        b.analysed();
        assert_eq!((b.app.analysis.tab, b.result().req.kind), (k, k));
        let texts = |b: &Bench| b.texts.iter().filter(|t| !t.0.contains(" fps")).cloned().collect::<Vec<_>>();
        let before = texts(&b);
        for _ in 0..5 {
            b.frame(vec![]);
        }
        assert_eq!(texts(&b), before, "{} moves", k.name());
    }
}

/// A session opens the window as it was.
#[test]
fn session() {
    let mut b = lab(AnaKind::Histogram);
    b.app.analysis.look.quantity = HistQty::Pm;
    b.app.analysis.req.measure.nfft = 65536;
    b.app.viewer.density_log = false;
    b.app.analysis.max_samples = 1e5;
    let path = b.dir.path().join("s.json");
    let path = os::from_path(&path);
    let state = b.app.analysis.to_json(&b.app.viewer);
    b.app.viewer.save_session(&path, false, state.clone()).unwrap();

    let mut c = Bench::new();
    c.app.viewer.open(&path, &Overrides::default());
    c.settle();
    c.analysed();
    assert_eq!(c.app.analysis.to_json(&c.app.viewer), state);
    assert!(c.app.analysis.open && c.result().req.kind == AnaKind::Histogram && !c.app.viewer.density_log);
}
