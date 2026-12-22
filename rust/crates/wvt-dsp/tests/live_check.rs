//! The checks of the live detector, the trigger and the options in
//! tools/live_check.cpp.
use wvt_dsp::live_detect::*;

mod common;
use common::{near, Rng};

// 1024 columns of 1 kHz around 100 MHz, 32 rows/s, noise of -80 dB.
const COLS: usize = 1024;
const RATE: f64 = 1.024e6;
const F0: f64 = 100e6 - RATE / 2.0;
const ROW_SAMPLES: i64 = 32_000;
const ALL: (f64, f64) = (0.0, 1e12);

struct Stream {
    det: LiveDetector,
    rng: Rng,
    ffts: usize,
    row: i64,
}
impl Stream {
    fn new(ffts: usize) -> Stream {
        Stream { det: LiveDetector::default(), rng: Rng::new(3), ffts, row: 0 }
    }
    fn run(&mut self, n: usize, put: impl Fn(i64, &mut [f32])) {
        for _ in 0..n {
            let mut c: Vec<f32> = (0..COLS).map(|_| 1e-8 * self.rng.cell(self.ffts) as f32).collect();
            put(self.row, &mut c);
            let s0 = self.row * ROW_SAMPLES;
            self.det.add(&c, F0, F0 + RATE, s0, s0 + ROW_SAMPLES, self.ffts as i64);
            self.row += 1;
        }
    }
    fn update(&mut self, p: &LiveDetectParams, band: (f64, f64)) {
        self.det.update(p, RATE, band, 600);
    }
    fn at(&self, col: usize) -> Option<LiveSignal> {
        let f = F0 + (col as f64 + 0.5) * 1e3;
        self.det.signals().iter().find(|s| (s.f_lo..=s.f_hi).contains(&f)).copied()
    }
}
/// A carrier from the start, a burst in rows 100 to 130, a carrier from row 200.
fn sig(r: i64, c: &mut [f32]) {
    let mut put = |a: usize, b: usize, v: f32| c[a..b].iter_mut().for_each(|x| *x += v);
    put(100, 104, 1e-4);
    if (100..130).contains(&r) {
        put(500, 520, 1e-5);
    }
    if r >= 200 {
        put(800, 803, 1e-6);
    }
}

#[test]
fn quiet() {
    let p = LiveDetectParams::default();
    let mut s = Stream::new(8);
    s.run(LiveDetector::MIN_ROWS as usize - 1, sig);
    s.update(&p, ALL);
    assert!(s.det.signals().is_empty(), "too few rows: nothing yet");
    for f in [1, 2, 4, 32] {
        let mut s = Stream::new(f);
        for _ in 0..40 {
            s.run(50, |_, _| {});
            s.update(&p, ALL);
            assert!(s.det.signals().iter().all(|x| !x.active), "a false signal in rows of {f} FFTs");
        }
        near(s.det.noise_db(), -80.0, 0.5, "noise");
    }
}

#[test]
fn starts_and_ends() {
    let p = LiveDetectParams::default();
    let mut s = Stream::new(8);
    s.run(110, sig);
    s.update(&p, ALL);
    let b = s.at(510).unwrap();
    assert!(b.active && b.start_known && b.r0 == 100 && b.s0 == 100 * ROW_SAMPLES);
    near(b.f_lo, F0 + 500e3, 1.0, "its band");
    near(b.bw(), 20e3, 1.0, "20 columns");
    assert!(s.at(101).is_some_and(|c| c.active && !c.start_known), "it was on at the start");
    s.run(40, sig);
    s.update(&p, ALL);
    assert!(s.at(510).is_some_and(|b| !b.active && (b.r0, b.r1) == (100, 130)), "the burst ended");
    // Past the rows that the detector holds (256): the starts stay.
    for _ in 0..14 {
        s.run(50, sig);
        s.update(&p, ALL);
    }
    assert!(s.at(801).is_some_and(|c| c.active && c.start_known && c.r0 == 200));
    assert!(s.at(101).is_some_and(|c| c.active && !c.start_known && c.r0 == 0));
    assert_eq!((s.det.signals().len(), s.det.rows(), s.det.position()), (2, 850, 850 * ROW_SAMPLES));

    let mut t = Stream::new(8);
    t.run(150, sig);
    for _ in 0..31 {
        t.update(&p, ALL);
        t.run(10, sig);
    }
    assert!(t.at(510).is_some_and(|b| !b.active && (b.r0, b.r1) == (100, 130)), "it left the rows held, and stays");
}

#[test]
fn filters() {
    let mut t = Stream::new(8);
    t.run(140, sig);
    let mut only = |p: LiveDetectParams, band, col| {
        t.update(&p, band);
        t.det.signals().len() == 1 && t.at(col).is_some()
    };
    let p = LiveDetectParams::default();
    assert!(only(p, (F0 + 480e3, F0 + 540e3), 510), "in a band: the burst only");
    assert!(only(LiveDetectParams { min_bw_hz: 10e3, ..p }, ALL, 510), "a minimum bandwidth: the burst only");
    assert!(only(LiveDetectParams { min_dur_s: 2.0, ..p }, ALL, 101), "a minimum duration: the carrier only");
    assert!(only(LiveDetectParams { threshold_db: 35.0, ..p }, ALL, 101), "a threshold over the burst");
}

#[test]
fn trigger() {
    let p = TriggerParams::default();
    let s = |s0, s1, active| LiveSignal { s0, s1, active, start_known: true, ..Default::default() };
    let unknown = LiveSignal { start_known: false, ..s(1100, 1300, true) };
    let mut t = SignalTrigger::default();
    // At 1 kS/s: 1 sample = 1 ms.
    let poll = |t: &mut SignalTrigger, sig: &[LiveSignal], now, rec| t.poll(sig, now, 1000.0, &p, rec);
    let started = |a: Action| if let Action::Start { at, .. } = a { Some(at) } else { None };
    assert_eq!(poll(&mut t, &[s(10, 20, true)], 20, false), Action::None, "not armed");
    t.arm(1000);
    assert_eq!(poll(&mut t, &[s(500, 1200, true)], 1200, false), Action::None, "it was on when armed");
    assert_eq!(poll(&mut t, &[unknown], 1300, false), Action::None, "no known start");
    let a = poll(&mut t, &[s(500, 2100, true), s(2000, 2100, true)], 2100, false);
    assert_eq!(started(a), Some(1750), "0.25 s before the new signal");
    assert!(t.recording());
    let a = poll(&mut t, &[s(500, 2500, true), s(2000, 2200, false)], 3200, true);
    assert_eq!(a, Action::None, "1 s after it: still recording (the old carrier does not count)");
    let two = [s(2000, 2200, false), s(3100, 3250, false)];
    assert_eq!(poll(&mut t, &two, 3300, true), Action::None, "a second signal: goes on");
    assert_eq!(poll(&mut t, &two, 4251, true), Action::Stop, "1 s after the second");
    assert!(t.armed());
    assert_eq!(poll(&mut t, &two, 4300, false), Action::None, "the same signals do not start another one");
    assert!(started(poll(&mut t, &[s(3400, 4400, true)], 4400, false)).is_some(), "found late");
    assert_eq!(poll(&mut t, &[s(3400, 9000, true)], 9000, false), Action::None, "the recording hit its limit");
    assert!(!t.recording());
    assert_eq!(poll(&mut t, &[s(3400, 9500, true)], 9500, false), Action::None);
    assert_eq!(poll(&mut t, &[s(9600, 9700, true)], 9700, true), Action::None, "another recording runs: wait");
    assert_eq!(poll(&mut t, &[s(9600, 9800, true)], 9800, false), Action::None);
    assert!(started(poll(&mut t, &[s(9900, 9950, false)], 10000, false)).is_some(), "a short burst that ended");
    t.arm(0);
    assert_eq!(started(poll(&mut t, &[s(100, 200, true)], 200, false)), Some(0), "never from before the stream");
}

#[test]
fn options() {
    let mut o = SignalOptions::default();
    o.set(b"threshold=12,min-bw=5k,min-duration=20m,gap=0.1,before=0.5,after=2,count=3").unwrap();
    assert_eq!((o.detect.threshold_db, o.detect.min_bw_hz, o.detect.gap_s), (12.0, 5000.0, 0.1));
    assert_eq!((o.trigger.before_s, o.trigger.after_s, o.count), (0.5, 2.0, 3));
    near(o.detect.min_dur_s, 0.02, 1e-12, "min-duration");
    let before = o;
    o.set(b"").unwrap();
    for bad in ["threshold", "threshold=x", "foo=1", "threshold=1", "after=-1", "count=1.5", "count=-1"] {
        assert!(o.set(bad.as_bytes()).is_err_and(|e| !e.is_empty()), "{bad}");
    }
    assert_eq!(o, before);
}
