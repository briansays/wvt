//! The Suppression window.
use wvt_dsp::suppress::{Method, FULL_DB};

use super::super::suppress::Scope;
use super::*;

/// The window on a recording with a pulse of the tone in each 10 ms, and one weak burst at -300 kHz.
fn bench() -> Bench {
    let mut b = Bench::new();
    let path = b.dir.path().join("pulses.cf32");
    let mut noise = 1u32;
    let samples = (0..200_000).flat_map(|k: u32| {
        let mut random = || {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (f64::from(noise >> 8) / f64::from(1 << 24) - 0.5) * 2e-3
        };
        let wave = |f: f64, a: f64| {
            let phase = std::f64::consts::TAU * f / FS * f64::from(k);
            (a * phase.cos(), a * phase.sin())
        };
        // Soft edges: a hard one is a signal in the whole band.
        let burst = |at: u32, long: u32| {
            let part = f64::from(at.min(long)) / f64::from(long);
            (part * std::f64::consts::PI).sin().powi(2)
        };
        let a = wave(TONE, 0.5 * burst(k % 10_000, 5000));
        let c = wave(-300e3, 0.05 * burst(k.saturating_sub(52_000), 6000));
        [(a.0 + c.0 + random()) as f32, (a.1 + c.1 + random()) as f32]
    });
    std::fs::write(&path, samples.flat_map(f32::to_le_bytes).collect::<Vec<u8>>()).unwrap();
    assert!(b.app.viewer.open(&os::from_path(&path), &b.app.viewer_overrides()));
    b.app.viewer.show_annotations = false;
    b.settle();
    // Rows shorter than the pauses.
    b.app.suppression.set.detect.nfft = 256;
    b.key(Key::U, Modifiers::COMMAND);
    b.frame(vec![]);
    assert!(b.app.suppression.open);
    b.searched();
    b
}
impl App {
    fn viewer_overrides(&self) -> Overrides {
        Overrides { format: Some((SampleFormat::ALL[0], false)), rate: Some(FS), fc: Some(FC), ..Default::default() }
    }
}
impl Bench {
    /// Until the pictures are those of the settings.
    fn searched(&mut self) {
        for _ in 0..4 {
            self.frame(vec![]);
            self.wait("the scan", |b| !b.app.suppression.busy() && !b.app.viewer.busy());
        }
        self.frame(vec![]);
    }
    fn after(&mut self, name: &str) {
        self.click(name);
        self.searched();
    }
    fn count(&self) -> (usize, usize) {
        let (_, s, which) = self.app.suppression.found();
        (s.detect.signals.len(), which.len())
    }
    fn weak_one(&self) -> usize {
        let (_, s, _) = self.app.suppression.found();
        s.detect.signals.iter().position(|u| u.f_center < FC).unwrap()
    }
}

#[test]
fn rules_and_result() {
    let mut b = bench();
    assert_eq!(b.count(), (21, 21), "without a rule all match");
    assert!(b.shows("Detected 21   Matched 21   Suppressed 21"), "{:?}", b.texts);
    assert!(b.shows("rendered") && b.shows("0 s to 200 ms (200 ms), full band"));
    let n = b.app.suppression.numbers().unwrap().clone();
    let changes = (n.in_change_db, n.in_over_noise_db, n.out_change_db);
    assert!(near(n.in_change_db, -40.0, 1.0) && n.out_change_db.abs() < 0.1, "{changes:?}");
    assert!(b.shows("In the boxes: "));

    // A rule from the weak burst, in its form.
    let weak = b.weak_one();
    assert_eq!(b.app.suppression.selected, None);
    b.app.suppression.selected = Some(weak);
    b.frame(vec![]);
    b.click("Rules from the selected signal...");
    b.frame(vec![]);
    assert!(b.shows(&format!("Signal {}", weak + 1)) && b.shows("(as it is)"), "{:?}", b.texts);
    b.click("Bandwidth"); // of the form, which is over the window
    b.click("Duration");
    b.click("Set the rules");
    b.searched();
    let r = b.app.suppression.set.rules;
    assert!(r.freq.on && !r.bw.on && !r.dur.on && !r.power.on, "{r:?}");
    assert!(near(r.freq.lo, 0.95 * 99.7e6, 1e5), "{r:?}");
    assert!(!b.shows("Set the rules"));
    assert_eq!(b.count(), (21, 21), "5 % of 100 MHz is more than the band");
    assert_eq!(b.app.viewer.status, format!("Rules set from signal {}", weak + 1));
    b.app.suppression.set.rules.freq.hi = 99.9e6;
    b.searched();
    assert_eq!(b.count(), (21, 1));
    assert!(b.shows("Suppressed 1"));

    // Search only: nothing is suppressed.
    b.after("Search and highlight");
    assert!(b.shows("Suppressed (Search mode) 0") && b.app.suppression.chosen().is_none());
    assert!(!b.shows("rendered") && !b.shows("In the boxes"));
    b.after("Clear the rules");
    assert_eq!(b.count(), (21, 21));
    b.after("Suppress");

    b.after("Adaptive");
    b.after("Fixed");
    b.after("Remove");
    let p = b.app.suppression.set.params;
    assert!(p.method == Method::Fixed && p.attenuation_db == FULL_DB && b.shows("removed"));
    b.after("Noise fill");
    assert!(b.app.suppression.set.params.noise_fill);
    b.after("True render");
    b.app.suppression.set.params.margin_hz = 5e3;
    b.searched();
    assert!(!b.app.suppression.render_on && b.shows("estimate") && b.app.suppression.numbers().is_none());
}

#[test]
fn scopes() {
    let mut b = bench();
    let range = |b: &Bench| {
        let q = b.app.suppression.found().0;
        (q.s0, q.s1, q.band)
    };
    assert_eq!(range(&b), (0, 200_000, None));
    b.app.viewer.set_view(0.04, 0.06);
    b.searched();
    assert_eq!((range(&b), b.count().0), ((40_000, 60_000, None), 3));
    b.app.suppression.scope = Scope::Channel;
    b.searched();
    assert!(b.shows("The channel filter is off."));
    b.app.viewer.set_channel(-300e3, 100e3);
    b.searched();
    assert_eq!((range(&b), b.count().0), ((40_000, 60_000, Some((99.65e6, 99.75e6))), 1));
    assert!(b.shows("99.65 MHz to 99.75 MHz"));
    b.app.suppression.scope = Scope::Markers;
    b.searched();
    assert!(b.shows("Turn on the time markers"));
    b.app.viewer.show_time_markers = true;
    b.app.viewer.time_markers = [0.02, 0.01];
    b.searched();
    assert_eq!(range(&b), (10_000, 20_000, None));
    b.app.viewer.time_markers = [0.02, 0.020_05];
    b.searched();
    assert!(b.shows("The scope is too short."));
    b.app.suppression.scope = Scope::Segment;
    b.searched();
    assert_eq!(range(&b), (0, 200_000, None));

    // For the recording that is open only, and not for a stream.
    b.app.viewer.set_rate(2e6);
    b.searched();
    assert_eq!(b.app.suppression.found().0.src.fs, 2e6);
    b.app.set_live(true);
    b.key(Key::U, Modifiers::COMMAND);
    b.frame(vec![]);
    assert!(!b.shows("Search and highlight"));
}

/// A click on a signal shows it in the viewer, and the list stays.
#[test]
fn clicks() {
    let mut b = bench();
    b.after("99.7 MHz");
    let k = b.weak_one();
    assert_eq!(b.app.suppression.selected, Some(k));
    let t = b.app.viewer.time;
    assert!(t.min > 0.05 && t.max < 0.06, "{t:?}");
    assert!(b.shows("This list is for the scope before you selected a signal.") && b.count().0 == 21);
    b.after("Update");
    assert!(b.count().0 < 21 && !b.shows("This list is for"), "{:?}", b.count());
    b.press(Key::A);
    b.searched();
    assert_eq!(b.count().0, 21);

    // The highlights are on the waterfall while the window is open.
    b.app.suppression.selected = None;
    b.time += 1.0;
    let words = |b: &Bench| {
        let r = b.inside(SnapPlot::Waterfall);
        b.texts.iter().filter(|t| t.0 == "suppress" && r.contains(t.1.min)).count()
    };
    b.app.viewer.set_view(0.05, 0.06);
    b.searched();
    b.app.viewer.freq = View::new(99.68e6, 99.72e6);
    b.frame(vec![]);
    let with = words(&b);
    b.after("Highlight on the waterfall");
    assert!(with > words(&b), "{with}");

    // A click beside the form closes it; with the right button on the list it opens for that signal.
    let at = b.text("99.7 MHz");
    b.time += 1.0;
    b.click_with(at, PointerButton::Secondary, Modifiers::NONE);
    b.frame(vec![]);
    assert!(b.shows("Set the rules"), "{:?}", b.texts);
    b.click("Suppression"); // the title
    b.frame(vec![]);
    assert!(!b.shows("Set the rules"));

    b.click("Add as bookmarks");
    let n = b.count().1;
    assert_eq!(b.app.viewer.bookmarks.len(), n);
    assert!(b.app.viewer.bookmarks[0].name.to_string().starts_with("Match 1 @ "));
}

#[test]
fn exported() {
    let mut b = bench();
    b.app.suppression.set.rules.freq = wvt_dsp::suppress::Range::new(100.05e6, 100.15e6);
    b.app.suppression.set.params.attenuation_db = FULL_DB;
    b.searched();
    assert_eq!(b.count(), (21, 20));
    b.click("Export...");
    for _ in 0..3 {
        b.frame(vec![]);
    }
    let e = &b.app.export;
    assert!(
        e.open && e.full_band && e.suppress && e.time == [0.0, 0.2] && e.path.ends_with("_suppressed"),
        "{}",
        e.path
    );
    assert!(b.shows("the 20 matched signals") && b.shows("Copy of the samples, 20 signals suppressed (removed)"));
    let path = e.path.clone();
    b.click("Export");
    b.wait("the export", |b| !b.app.export.busy());
    b.frame(vec![]);
    assert!(b.app.viewer.status.contains("20 signals suppressed"), "{}", b.app.viewer.status);
    let data = format!("{path}.sigmf-data");
    assert_eq!(std::fs::metadata(&data).unwrap().len(), 200_000 * 8);

    // More than was scanned
    b.app.viewer.set_view(0.05, 0.1);
    b.searched();
    b.frame(vec![]);
    assert!(b.shows("Only 50 ms to 100 ms was scanned"), "{:?}", b.texts);
    b.click("the 5 matched signals");
    b.frame(vec![]);
    assert!(b.shows("Copy of the samples, unchanged") && !b.shows("was scanned"));

    // In the copy, the tone is gone and the burst is there. It has the signals as annotations.
    assert!(b.app.viewer.open(data.as_bytes().as_bstr(), &Overrides::default()));
    b.settle();
    let v = &b.app.viewer;
    assert_eq!(v.annotations.len(), 20);
    let (tone, burst) = (v.level_at(0.0025, FC + TONE).unwrap(), v.level_at(0.055, FC - 300e3).unwrap());
    assert!(tone < -60.0 && burst > -40.0, "{tone} {burst}");
}

#[test]
fn session() {
    let mut b = bench();
    let s = &mut b.app.suppression;
    s.scope = Scope::Segment;
    (s.suppress, s.render_on) = (false, false);
    s.set.params.attenuation_db = 12.0;
    s.set.rules.bw = wvt_dsp::suppress::Range::new(1e3, 2e5);
    let state = s.to_json();
    let path = os::from_path(&b.dir.path().join("s.json"));
    b.app.save_session(&path, false).unwrap();
    let mut other = Bench::new();
    assert_ne!(other.app.suppression.to_json(), state);
    assert!(other.app.viewer.open(path.as_bstr(), &Overrides::default()), "{}", other.app.viewer.status);
    other.frame(vec![]);
    assert_eq!(other.app.suppression.to_json(), state);
    assert!(other.app.suppression.open);
}
