//! The Analysis window.
use wvt_dsp::analysis::{AnaKind, AnaRes, HistQty, Output, RdRef};
use wvt_dsp::filter::WindowType;

use super::super::analysis::{file_of, Region, Writing};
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
        // Not the frame rate, nor what is at the left of it.
        let still = |t: &str| !t.contains(" fps") && !t.ends_with(" |");
        let texts = |b: &Bench| b.texts.iter().filter(|t| still(&t.0)).cloned().collect::<Vec<_>>();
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
    b.app.viewer.save_session(&path, false, [state.clone(), Default::default()]).unwrap();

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

/// The field after a label.
fn beside(b: &mut Bench, label: &str, value: &str) {
    let at = b.texts.iter().rfind(|t| t.0 == label).unwrap_or_else(|| panic!("no {label}")).1;
    b.time += 1.0;
    b.click_with(at.right_center() + vec2(25.0, 0.0), PointerButton::Primary, Modifiers::NONE);
    b.frame(vec![Event::Text(value.into())]);
    b.press(Key::Enter);
}

#[test]
fn cyclostationary() {
    let mut b = lab(AnaKind::Cyclo);
    assert!(b.shows("Strongest cycle frequencies:  ") && b.shows("64 channels, "), "{:?}", b.texts);
    assert!(b.shows("Spectral correlation") && b.shows("The largest value at each alpha"));
    b.click("64");
    b.set("32");
    b.click("1024");
    b.set("256");
    beside(&mut b, "Range", "500");
    b.analysed();
    let p = b.result().req.cyclo;
    assert_eq!((p.np, p.max_p, b.app.analysis.look.cyclo_range), (32, 256, 120.0));
    assert!(b.shows("32 channels, 256 blocks"));
    // Both plots move together.
    let before = b.app.analysis.shown().1;
    b.wheel(b.at(SnapPlot::Analysis, 0.5, 0.5), 3.0);
    assert!(b.app.analysis.shown().1.span() < before.span());
}

#[test]
fn range_doppler() {
    let mut b = lab(AnaKind::RangeDoppler);
    let Ok(Output::RangeDoppler(d)) = &b.result().out else { panic!("{:?}", b.result().out) };
    let d = d.clone();
    assert!(d.pulses >= 18 && near(d.pri, 0.01, 1e-6));
    let text = format!("{} pulses, PRI 10 ms (PRF 100 Hz)", d.pulses);
    assert!(b.shows(&text) && b.shows("Doppler resolution") && b.shows("Delay"), "{:?}", b.texts);
    let list = format!("{} points", d.points.len());
    assert!(b.shows(&list) && !d.points.is_empty());
    let first = format!("{:.1} dB", d.points[0].db);
    b.click(&first);
    assert_eq!(b.app.analysis.echo, Some(0));
    b.click(&first);
    assert_eq!(b.app.analysis.echo, None);

    b.set("Meters and m/s");
    assert!(b.shows("Speed (toward the radar)") && b.shows("Unambiguous: 1.499 Mm"), "{:?}", b.texts);
    assert!(near(b.app.analysis.shown().2.max, d.range_of(d.delays.1), 1.0));
    b.click("Mean of the pulses");
    b.set("One pulse");
    b.set("Remove zero Doppler");
    let p = b.result().req.rdop.clone();
    assert!(p.reference == RdRef::Pulse && p.remove_zero);
    b.click("One pulse");
    b.set("Template");
    assert!(b.shows("Turn on the time markers (T) and put them around the signal to find."));
}

/// The list, the map, and what the buttons do with a signal.
#[test]
fn detection() {
    let mut b = lab(AnaKind::Detect);
    // The tone is weak in its pauses, but it is there.
    b.set("Auto threshold");
    beside(&mut b, "Threshold", "-30");
    b.click("1024");
    b.click("256");
    b.type_into("auto", "1m");
    b.analysed();
    let detect = |b: &Bench| match &b.result().out {
        Ok(Output::Detect(d)) => d.clone(),
        other => panic!("{other:?}"),
    };
    let d = detect(&b);
    assert!(d.signals.len() >= 15, "{:?}", d.signals.len());
    let text = format!("{} signals.  Noise ", d.signals.len());
    assert!(b.shows(&text) && b.shows("Click a signal to show it."));

    // The view goes to the signal, and the list stays although the region is the view.
    let u = d.signals[2];
    let start = fmt_si(u.t0, "s", 7);
    b.set(&start);
    let v = b.app.viewer.time;
    assert!(v.min < u.t0 && v.max > u.t1 && v.span() < 2.0 * u.duration(), "{v:?} {u:?}");
    assert!(b.app.analysis.stale && b.app.analysis.signal == Some(2) && detect(&b) == d);
    assert!(b.shows("This list is for the region and channel before you selected a signal."));
    // On the map
    let of = |t: f64, f: f64| ((t - d.time.0) / (d.time.1 - d.time.0), (d.freq.1 - f) / (d.freq.1 - d.freq.0));
    let u = d.signals[5];
    let (x, y) = of((u.t0 + u.t1) / 2.0, u.f_center);
    b.time += 1.0;
    b.click_with(b.at(SnapPlot::Analysis, x as f32, y as f32), PointerButton::Primary, Modifiers::NONE);
    assert_eq!(b.app.analysis.signal, Some(5));
    b.set("Update");
    assert!(!b.app.analysis.stale && detect(&b).signals.len() < d.signals.len());

    b.app.analysis.region = Region::Segment;
    b.analysed();
    b.click("Add as bookmarks");
    assert_eq!(b.app.viewer.bookmarks.len(), d.signals.len());
    b.click("Copy table");
    assert!(b.copied.lines().count() > d.signals.len());
    // A double click also tunes.
    b.time += 1.0;
    let at = b.text(&start);
    b.click_with(at, PointerButton::Primary, Modifiers::NONE);
    assert!(!b.app.viewer.demod.chan_on);
    b.click_with(at, PointerButton::Primary, Modifiers::NONE);
    let chan = b.app.viewer.demod.chan;
    assert!(b.app.viewer.demod.chan_on && near(chan.offset, TONE, 2e3), "{chan:?}");
    assert!(b.app.viewer.status.starts_with("Channel set to 100.1"), "{}", b.app.viewer.status);

    // Another tab on this signal alone; the list is still there after it. The last text with
    // the name is the button.
    b.set("Pulses");
    let (a, v) = (&b.app.analysis, &b.app.viewer);
    assert!(a.tab == AnaKind::Pulses && a.region == Region::Markers && v.show_time_markers);
    let u = d.signals[2];
    assert!(v.time_markers[0] <= u.t0 && v.time_markers[1] >= u.t1);
    assert!(b.result().req.reg.chan.is_some());
    b.click("Detection");
    b.analysed();
    assert!(b.app.analysis.stale && detect(&b).signals.len() == d.signals.len());
    // Other settings: a new list.
    b.set("Auto threshold");
    assert!(!b.app.analysis.stale);
}

/// 2000 random symbols of BPSK at 100 kBd as a SigMF recording.
fn bpsk() -> Bench {
    let mut b = Bench::new();
    let mut state = 1u32;
    let samples = (0..2000).flat_map(|_| {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
        let v = if state >> 16 & 1 == 1 { 0.5f32 } else { -0.5 };
        [[v, 0.0]; 10]
    });
    let data = samples.flatten().flat_map(f32::to_le_bytes).collect::<Vec<u8>>();
    std::fs::write(b.dir.path().join("psk.sigmf-data"), data).unwrap();
    let meta = r#"{"global": {"core:datatype": "cf32_le", "core:sample_rate": 1000000, "core:version": "1.0.0"},
        "captures": [{"core:sample_start": 0, "core:frequency": 1e8}],
        "annotations": [{"core:sample_start": 7, "core:sample_count": 9, "core:label": "mine"}]}"#;
    let path = b.dir.path().join("psk.sigmf-meta");
    std::fs::write(&path, meta).unwrap();
    assert!(b.app.viewer.open(&os::from_path(&path), &Overrides::default()), "{}", b.app.viewer.status);
    b.settle();
    b.key(Key::Y, Modifiers::COMMAND);
    b.frame(vec![]);
    b
}

#[test]
fn signals_as_annotations() {
    let mut b = bpsk();
    b.app.analysis.tab = AnaKind::Detect;
    b.analysed();
    let Ok(Output::Detect(d)) = &b.result().out else { panic!() };
    let n = d.signals.len();
    assert!(n > 0 && b.app.viewer.annotations.len() == 1);
    b.click("Save as annotations");
    b.frame(vec![]);
    assert!(b.shows("The signals that wvt saved there before are replaced."));
    b.click("Cancel");
    assert_eq!(b.app.viewer.annotations.len(), 1);
    for _ in 0..2 {
        b.click("Save as annotations");
        b.frame(vec![]);
        b.click("Save");
        b.frame(vec![]);
        assert_eq!(b.app.viewer.annotations.len(), n + 1, "{}", b.app.viewer.status);
    }
    assert!(b.app.viewer.status.contains(&format!("(replaced {n})")), "{}", b.app.viewer.status);
    assert!(!b.shows("Other annotations stay."));
}

#[test]
fn demodulation_of_psk() {
    let mut b = bpsk();
    b.app.analysis.tab = AnaKind::Demod;
    b.analysed();
    b.click("2-FSK");
    b.click("BPSK");
    beside(&mut b, "Rate", "100k");
    b.analysed();
    let Ok(Output::Demod(d)) = &b.result().out else { panic!("{:?}", b.result().out) };
    let d = d.clone();
    let e = d.error.as_ref().unwrap();
    assert!(near(d.rate, 100e3, 50.0) && d.bits.len() > 1950 && e.evm_rms < 0.2, "{} {}", d.rate, e.evm_rms);
    assert!(b.shows("EVM ") && b.shows("carrier offset") && b.shows("Differential"), "{:?}", b.texts);

    // The error plot: its button and a click in it.
    b.set("Worst symbol");
    assert!(b.app.analysis.stale && b.app.analysis.symbol == Some(e.peak_at));
    let (text, v) = (format!("Symbol {} at ", e.peak_at), b.app.viewer.time);
    assert!(b.shows(&text) && near(v.span(), 20.0 / d.rate, 1e-6), "{v:?}");
    b.click("EVM");
    b.set("Phase error");
    assert!(b.shows("Degrees") && b.app.analysis.look.error_plot == 2);
    b.set("Update");
    assert!(!b.app.analysis.stale);
}

/// The bits of the tone that is on and off, in each way to show them.
#[test]
fn demodulation_and_bits() {
    let mut b = lab(AnaKind::Demod);
    b.click("2-FSK");
    b.click("OOK");
    beside(&mut b, "Rate", "1k");
    b.app.analysis.region = Region::Segment;
    b.analysed();
    let digital = |b: &Bench| match &b.result().out {
        Ok(Output::Demod(d)) => d.clone(),
        other => panic!("{other:?}"),
    };
    let d = digital(&b);
    assert!(d.bits.len() >= 195 && b.shows("threshold ") && b.shows("Amplitude from the threshold"));
    assert!(d.bits.windows(10).all(|w| w.iter().map(|b| u32::from(*b)).sum::<u32>() == 5), "{:?}", d.bits);
    // As text
    let line: String =
        d.bits[..64].iter().enumerate().map(|(i, b)| format!("{b}{}", if i % 8 == 7 { " " } else { "" })).collect();
    assert!(b.shows(line.trim_end()), "{line} {:?}", b.texts);
    b.click("Copy bits");
    let zeros_and_ones = |s: &str| s.bytes().filter(|c| c.is_ascii_digit()).map(|c| c - b'0').collect::<Vec<u8>>();
    assert_eq!(zeros_and_ones(&b.copied), d.bits);
    // The file: it does not get replaced, and Invert does not change it.
    b.set("Invert");
    let path = b.dir.path().join("bits.txt");
    b.app.analysis.look.bits_file = path.to_str().unwrap().into();
    b.set("Save bits");
    assert_eq!(zeros_and_ones(&std::fs::read_to_string(&path).unwrap()), d.bits);
    assert!(b.shows(&format!("Wrote {} bits to ", d.bits.len())));
    b.set("Save bits");
    assert!(b.shows("The file exists. Type a new name."));
    b.set("Invert");
    b.app.analysis.saved = None;

    // The raster, in rows of the period.
    b.click("Text");
    b.set("Raster");
    assert!(b.shows("Repeats:") && b.shows("Bit in the row"), "{:?}", b.texts);
    let first = b.texts.iter().find(|t| t.0.starts_with("10 (")).map(|t| t.0.clone());
    b.set(&first.unwrap_or_else(|| panic!("{:?}", d.periods)));
    assert_eq!(b.app.analysis.look.row_bits, 10);
    let hint = b.text("0110... or 0x2dd4");
    b.time += 1.0;
    b.click_with(hint, PointerButton::Primary, Modifiers::NONE);
    b.frame(vec![Event::Text("0x1f".into())]);
    b.frame(vec![]);
    let found = b.texts.iter().find_map(|t| t.0.strip_suffix(" found")?.parse::<usize>().ok()).unwrap();
    assert!(found >= 18, "{found}");
    b.frame(vec![Event::Text("x".into())]);
    b.frame(vec![]);
    assert!(b.shows("Type 0 and 1, or 0x and hexadecimal digits"));
    b.press(Key::Enter);

    // A click on a bit shows its symbol in the viewer.
    let label = b.texts.iter().rfind(|t| t.0 == "Bit in the row").unwrap().1;
    b.time += 1.0;
    b.click_with(label.center() - vec2(0.0, 100.0), PointerButton::Primary, Modifiers::NONE);
    b.frame(vec![]);
    let (bit, symbol) = (b.app.analysis.raster.selected.unwrap(), b.app.analysis.symbol.unwrap());
    assert_eq!(bit + d.first_bit_symbol, symbol);
    assert!(b.app.viewer.time.contains(d.sym_t[symbol]) && near(b.app.viewer.time.span(), 0.02, 1e-4));
}

#[test]
fn bits_as_text() {
    let bits: Vec<u8> = (0..300).map(|k| u8::from(k % 8 == 0)).collect();
    let all = |hex, invert, lsb_first| Writing { hex, invert, lsb_first }.all(&bits);
    let text = all(false, false, false);
    assert!(text.starts_with("10000000 10000000 ") && text.lines().count() == 5 && text.ends_with("1000"));
    assert!(all(false, true, true).starts_with("01111111 "));
    let hex = all(true, false, false);
    assert!(hex.starts_with("80808080 80808080 ") && hex.lines().count() == 2 && hex.ends_with("80808080 808"));
    assert!(all(true, false, true).starts_with("01010101 "));
    assert!(all(true, true, false).starts_with("7f7f7f7f "));
    assert_eq!(file_of(&bits, false), [vec![0x80; 37], vec![0x80]].concat());
    assert_eq!(file_of(&bits[..64], true), format!("{}\n\n", "10000000".repeat(8)).as_bytes());
}
