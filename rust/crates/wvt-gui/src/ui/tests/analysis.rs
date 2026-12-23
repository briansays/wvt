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

#[test]
fn pulses() {
    let mut b = lab(AnaKind::Pulses);
    let Ok(Output::Pulses(r)) = &b.result().out else { panic!() };
    let r = r.clone();
    assert!(r.pulses.len() > 15 && near(r.mean_pri, 0.01, 1e-6), "{r:?}");
    let text = format!("{} pulses.  Noise ", r.pulses.len());
    assert!(b.shows(&text) && b.shows(", fixed PRI") && b.shows("PRI histogram"), "{:?}", b.texts);
    // A row shows its pulse in the viewer; the pulses do not change with the region of the view.
    b.app.analysis.region = Region::Segment;
    b.analysed();
    b.set(&fmt_si(r.pulses[3].toa, "s", 8));
    let u = r.pulses[3];
    let v = b.app.viewer.time;
    assert!(near(v.min, u.toa - 0.5 * u.width, 1e-9) && near(v.max, u.toa + 1.5 * u.width, 1e-9), "{v:?}");
    b.click("Add as bookmarks");
    assert_eq!(b.app.viewer.bookmarks.len(), r.pulses.len());
    assert!(b.app.viewer.bookmarks[0].name.starts_with(b"Pulse 1 @ ") && b.app.viewer.status.starts_with("Added "));
    b.click("Copy table");
    assert!(b.copied.lines().count() > r.pulses.len());

    b.set("Auto threshold");
    b.type_into("13 dB", "0");
    b.analysed();
    assert!(b.shows("No pulses over the threshold (0.00 dBFS)") && b.shows("Lower the threshold, or select"));
}

#[test]
fn correlation() {
    let mut b = lab(AnaKind::Correlation);
    assert!(b.shows("Strongest lags:"));
    b.set("Find a template");
    assert!(b.shows("Turn on the time markers (T) and put them around the signal to find."));
    b.app.viewer.show_time_markers = true;
    b.app.viewer.time_markers = [0.019, 0.021];
    b.analysed();
    let Ok(Output::Search(Ok(s))) = &b.result().out else { panic!("{:?}", b.result().out) };
    let s = s.clone();
    assert!(!s.hits.is_empty() && near(s.template_s, 0.002, 1e-9));
    let text = format!("{} hits for a template of 2 ms", s.hits.len());
    assert!(b.shows(&text));
    b.click("Copy hits");
    assert!(b.copied.lines().count() > s.hits.len());
    b.click("Add as bookmarks");
    assert_eq!(b.app.viewer.bookmarks.len(), s.hits.len());
    b.set(&fmt_si(s.hits[1].x, "s", 7));
    assert!(near(b.app.viewer.time.min, s.hits[1].x - 0.25 * s.template_s, 1e-9));

    // The bookmarks have the same signal; one of them as the template, in the view only.
    b.click("Time markers"); // the last one: that of the template
    b.set("Bookmark");
    b.click("Whole segment");
    b.set("View");
    let (reg, v) = (b.result().req.corr, &b.app.viewer);
    assert_eq!(reg.template.0, (v.bookmarks[0].t0 * FS).round() as i64);
    assert_eq!(reg.range.0, (v.time.min * FS).floor() as i64);
    let label = b.texts.iter().rfind(|t| t.0 == "Threshold").unwrap().1;
    b.time += 1.0;
    b.click_with(label.right_center() + vec2(25.0, 0.0), PointerButton::Primary, Modifiers::NONE);
    b.frame(vec![Event::Text("7".into())]);
    b.press(Key::Enter);
    assert_eq!(b.app.analysis.req.corr.threshold, 1.0);
}

/// The clock of the symbols, moved on the tab and in the viewer.
#[test]
fn symbols() {
    let mut b = lab(AnaKind::Symbols);
    assert!(b.shows("Estimate ") && b.shows("Symbol clock line") && b.shows("Spectrum of x^4"), "{:?}", b.texts);
    let rate = |b: &Bench| match &b.result().out {
        Ok(Output::Symbols(s)) => (s.rate, s.t0, s.sym_v.len()),
        _ => panic!(),
    };
    b.type_into("estimate", "1k");
    b.app.analysis.trace = Some(View::new(0.0, 0.04));
    b.analysed();
    let (r, t0, n) = rate(&b);
    assert!(r == 1e3 && n >= 199, "{r} {n}");
    b.click("Copy symbol values");
    assert_eq!(b.copied.split(',').count(), n);

    // The red cursor on the tab
    let plot = b.inside(SnapPlot::Analysis);
    let symbol = plot.width() / 40.0;
    let at = |t: f64| pos2(plot.left() + ((t * 1e3).rem_euclid(1.0)) as f32 * symbol, plot.center().y);
    let from = at(t0);
    b.drag(PointerButton::Primary, from, from + vec2(symbol * 0.5, 0.0));
    b.analysed();
    let moved = (rate(&b).1 - t0) * 1e3;
    assert!(near(moved.rem_euclid(1.0), 0.5, 0.1), "{moved}");
    assert!(b.shows("Use the estimated timing"));
    b.set("Use the estimated timing");
    assert_eq!(b.app.analysis.req.sym.t0, None);

    // In the viewer: S0 moves the timing, the other one the rate.
    b.click("Cursors in the viewer");
    assert!(b.app.analysis.look.viewer_cursors && b.app.analysis.cursors_ready());
    b.app.viewer.set_view(0.05, 0.06);
    b.app.analysis.region = Region::Segment;
    b.settle();
    b.analysed();
    b.app.analysis.open = false;
    b.frame(vec![]);
    // Where S0 and the second handle are, and which symbol that is.
    let tags = |b: &Bench| {
        let tag = |t: &(String, Rect)| Some((t.0.strip_prefix('S')?.parse::<u8>().ok()?, t.1.center().x));
        let mut all: Vec<(u8, f32)> = b.texts.iter().filter_map(tag).collect();
        all.sort_by(|a, b| a.partial_cmp(b).unwrap());
        (all[0].1, all.last().unwrap().1, f32::from(all.last().unwrap().0))
    };
    let y = b.inside(SnapPlot::Iq).center().y;
    let px = b.inside(SnapPlot::Iq).width() / 10.0; // of a symbol
    let (s0, sn, n) = tags(&b);
    assert!(n >= 6.0 && near(f64::from(sn - s0), f64::from(px * n), 2.0), "{s0} {sn} {n}");
    b.drag(PointerButton::Primary, pos2(s0, y), pos2(s0 + 0.3 * px, y));
    let q = b.app.analysis.req.sym;
    assert!(q.t0.is_some() && q.rate == 1e3, "{q:?}");
    b.analysed();
    let (s0, sn, n) = tags(&b);
    b.drag(PointerButton::Primary, pos2(sn, y), pos2(sn - 0.1 * px, y));
    let q = b.app.analysis.req.sym;
    assert!(near(q.rate, 1e3 * f64::from(n / (n - 0.1)), 3.0) && s0 < sn, "{q:?}");
    b.menu("View");
    b.click("Symbol cursors");
    b.frame(vec![]);
    assert!(!b.app.analysis.look.viewer_cursors && !b.shows("S0"));

    b.key(Key::Y, Modifiers::COMMAND);
    b.analysed();
    let r = rate(&b).0;
    b.click("Use in Demodulation");
    assert_eq!((b.app.analysis.tab, b.app.analysis.req.digital.rate), (AnaKind::Demod, r));
}

#[test]
fn phase_noise() {
    let mut b = lab(AnaKind::PhaseNoise);
    assert!(b.shows("Phase error") && b.shows("Offset from the carrier") && b.shows(" deg RMS"), "{:?}", b.texts);
    b.click("20");
    b.set("5");
    b.type_into("start", "1k");
    b.type_into("end", "10k");
    b.analysed();
    let p = b.result().req.phase;
    assert_eq!((p.per_decade, p.integrate), (5, (1e3, 10e3)));
    assert!(b.shows("Integration"));
}
