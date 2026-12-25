//! The checks of tools/segment_check.cpp (the time segment, the overview, the
//! progress), and of the waterfall, the channel filter and the demodulation
//! with signals whose results are known.
use std::f64::consts::TAU;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::Duration;

use wvt_common::progress::Progress;
use wvt_dsp::engine::*;
use wvt_dsp::filter::WindowType;
use wvt_dsp::Cf32;
use wvt_io::format::{encode, SampleFormat};
use wvt_io::iq_file::IqFile;

mod common;
use common::near;

const FS: f64 = 100e3;

fn source(dir: &Path, x: &[Cf32]) -> Source {
    let path = dir.join("x.cf32");
    let mut raw = Vec::new();
    encode(SampleFormat::Cf32, x, &mut raw);
    std::fs::write(&path, raw).unwrap();
    let file = IqFile::open(path.to_str().unwrap().as_bytes()).unwrap();
    Source { file: Some(Arc::new(file)), fs: FS, ..Default::default() }
}
fn wave(n: usize, f: impl Fn(usize) -> (f64, f64)) -> Vec<Cf32> {
    (0..n).map(f).map(|(a, ph)| [(a * ph.cos()) as f32, (a * ph.sin()) as f32]).collect()
}
fn tone(n: usize, amp: f64, hz: f64) -> Vec<Cf32> {
    wave(n, |i| (amp, TAU * hz * i as f64 / FS))
}

#[test]
fn segments() {
    let n = 100_000_000; // 100 s
    let seg = |a, b| segment_range(a, b, 1e6, n);
    let ok = |a, b| seg(a, b).map(|r| (r.s0, r.s1, r.warn.is_some())).unwrap();
    assert_eq!(ok(-1.0, -1.0), (0, n, false));
    assert_eq!(ok(-1.0, 20.0), (0, 20_000_000, false));
    assert_eq!(ok(80.0, -1.0), (80_000_000, n, false));
    assert_eq!(ok(40.0, 50.0), (40_000_000, 50_000_000, false));
    assert_eq!(ok(-5.0, -0.5), (0, n, false), "any negative value means -1");
    assert_eq!(ok(90.0, 200.0), (90_000_000, n, true), "clamped with a warning");
    assert!(seg(-1.0, -1.0).unwrap().is_whole(n) && !seg(40.0, 50.0).unwrap().is_whole(n));
    for (a, b) in [(50.0, 40.0), (40.0, 40.0), (150.0, -1.0), (10.0, 10.0000001)] {
        assert!(seg(a, b).is_err(), "{a} to {b}");
    }
    assert!(segment_range(50.0, 40.0, 1e6, 0).is_err(), "end before start is an error with no file too");
    assert_eq!(segment_range(40.0, 50.0, 1e6, 0), Ok(SegmentRange::default()));
    let r = segment_range(40.0, 50.0, 2e6, 2 * n).unwrap();
    assert_eq!((r.s0, r.s1), (80_000_000, 100_000_000), "seconds map through the sample rate");
}

#[test]
fn overview_and_progress() {
    // 1 s: amplitude 1 in the first half, 0.01 in the second.
    let n = 100_000;
    let dir = tempfile::tempdir().unwrap();
    let half = n / 2;
    let x = wave(n, |i| (if i < half { 1.0 } else { 0.01 }, TAU * 1e3 * i as f64 / FS));
    let whole = OverviewReq { src: source(dir.path(), &x), points: 100, ..Default::default() };
    let pr = Progress::default();
    assert_eq!(pr.fraction(), None);
    let w = compute_overview(&whole, &never, Some(&pr)).unwrap();
    assert_eq!(pr.fraction(), Some(1.0));
    assert!(w.t.len() == 100 && w.t[0] < 0.01 && w.t[99] > 0.99);
    near(w.peak[0], 0.0, 0.01, "loud half");

    let seg = OverviewReq { s0: half as i64 + 1000, s1: Some(n as i64 - 1000), ..whole.clone() };
    let s = compute_overview(&seg, &never, None).unwrap();
    assert_eq!(s.t.len(), 100);
    assert!(s.t.iter().all(|t| (0.51..=0.99).contains(t)), "times are file time");
    assert!(s.peak.iter().all(|&p| p < -39.0), "the loud half is not read");
    let past = OverviewReq { s0: n as i64 + 10, ..whole.clone() };
    assert!(compute_overview(&past, &never, None).unwrap().t.is_empty());
    assert!(compute_overview(&whole, &|| true, None).is_none());

    let wr = WaterfallReq { src: whole.src, s1: n as i64, ..Default::default() };
    compute_waterfall(&wr, &never, Some(&pr)).unwrap();
    assert_eq!(pr.fraction(), Some(1.0));
    assert!(compute_waterfall(&wr, &|| true, None).is_none());
}

fn wait_for(f: impl Fn() -> bool) {
    for _ in 0..2000 {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("not in 2 s");
}

#[test]
fn worker() {
    static RELEASE: AtomicBool = AtomicBool::new(false);
    static DONE: AtomicUsize = AtomicUsize::new(0);
    let w = Worker::new(
        "test",
        |r: &i32, _: CancelFn, p: &Progress| {
            p.reset(4);
            p.add(1);
            while !RELEASE.load(SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            Some(r * 10)
        },
        || {
            DONE.fetch_add(1, SeqCst);
        },
    );
    assert_eq!((w.progress(), w.take()), (None, None));
    w.submit(&1);
    assert!(w.busy()); // at once, not when its thread wakes
    wait_for(|| w.progress() == Some(0.25));
    RELEASE.store(true, SeqCst);
    wait_for(|| !w.busy() && DONE.load(SeqCst) == 1);
    assert_eq!((w.progress(), w.take(), w.take()), (None, Some(10), None));
    w.submit(&1); // the same request: no new job
    assert!(!w.busy());
    w.invalidate();
    w.submit(&1);
    wait_for(|| DONE.load(SeqCst) == 2);
    assert_eq!(w.take(), Some(10));
}

/// A newer request cancels the one in flight, and dropping a worker stops it.
#[test]
fn worker_cancels() {
    let w = Worker::new(
        "test",
        |r: &i32, cancelled: CancelFn, _: &Progress| {
            while *r != 3 && !cancelled() {
                std::thread::sleep(Duration::from_millis(1));
            }
            (*r == 3).then_some(*r)
        },
        || {},
    );
    w.submit(&1);
    wait_for(|| w.busy());
    w.submit(&2);
    w.submit(&3);
    let got = std::cell::Cell::new(None);
    wait_for(|| {
        got.set(got.get().or(w.take()));
        got.get().is_some()
    });
    assert_eq!(got.get(), Some(3));
    w.submit(&4);
}

#[test]
fn waterfall_of_a_tone() {
    let dir = tempfile::tempdir().unwrap();
    let hz = 200.0 * FS / 1024.0;
    let src = source(dir.path(), &tone(200_000, 0.5, hz));
    let r = WaterfallReq { src: Source { fc: 1e6, ..src }, s1: 200_000, ..Default::default() };
    for window in WindowType::ALL {
        let w = compute_waterfall(&WaterfallReq { window, ..r.clone() }, &never, None).unwrap();
        assert_eq!((w.rows, w.cols, w.db.len()), (391, 1024, 391 * 1024));
        assert_eq!((w.coverage, w.ffts_per_row), (1.0, 1));
        near(w.spec_f[712], 1e6 + hz, 1e-6, "column frequency");
        near(w.spec_avg[712], 20.0 * 0.5f64.log10(), 0.02, "average level");
        // The first and last rows go past the ends of the file: that cuts off
        // negative parts of the flat top window, and the level is higher.
        if window != WindowType::FlatTop {
            near(w.spec_peak[712], 20.0 * 0.5f64.log10(), 0.02, "peak level");
        }
        for row in 2..w.rows - 2 {
            near(w.db[row * 1024 + 712].into(), 20.0 * 0.5f64.log10(), 0.01, "the tone in each row");
        }
    }
    // Fewer columns than bins, and more FFTs in a row than the overlap needs.
    let w = compute_waterfall(&WaterfallReq { max_cols: 256, max_rows: 10, min_rows: 1, ..r.clone() }, &never, None);
    let w = w.unwrap();
    assert_eq!((w.rows, w.cols, w.ffts_per_row), (10, 256, 40));
    near(w.spec_avg[178], 20.0 * 0.5f64.log10(), 0.02, "pooled");
    let empty = compute_waterfall(&WaterfallReq::default(), &never, None).unwrap();
    assert_eq!((empty.rows, empty.db.len()), (0, 0));
}

#[test]
fn channel_filter() {
    let dir = tempfile::tempdir().unwrap();
    // A tone in the channel and a stronger one out of it.
    let (a, b) = (tone(100_000, 0.1, 20e3), tone(100_000, 0.8, -30e3));
    let x: Vec<Cf32> = a.iter().zip(&b).map(|(a, b)| [a[0] + b[0], a[1] + b[1]]).collect();
    let src = source(dir.path(), &x);
    let rd = ChannelReader::new(&src, Some(Channel { offset: 19e3, bw: 5e3, ..Default::default() }));
    assert_eq!((rd.decim(), rd.taps(), rd.rate()), (10, 241, 10e3));
    let mut y = vec![[0f32; 2]; 5000];
    assert!(rd.read(100, &mut y, &never, true, None));
    for (k, v) in y.iter().enumerate() {
        let ph = TAU * 1e3 * rd.time_of(100.0 + k as f64);
        let e = (f64::from(v[0]) - 0.1 * ph.cos()).hypot(f64::from(v[1]) - 0.1 * ph.sin());
        assert!(e < 2e-4, "output {k}: error {e}");
    }
    // Reads at any place agree, on this thread and on many.
    let mut z = vec![[0f32; 2]; 100];
    assert!(rd.read(2100, &mut z, &never, false, None));
    for (p, q) in z.iter().zip(&y[2000..]) {
        assert!((p[0] - q[0]).abs() < 1e-6 && (p[1] - q[1]).abs() < 1e-6);
    }
    assert_eq!([-15, -10, 0, 1, 10, 11].map(|s| rd.out_index(s)), [-1, -1, 0, 1, 1, 2]);
    assert!(!rd.read(0, &mut y, &|| true, true, None));
}

#[test]
fn demodulation() {
    let dir = tempfile::tempdir().unwrap();
    // 1 s of AM (50 %, 100 Hz) on a carrier at 7 kHz.
    let n = 100_000;
    let am = wave(n, |i| {
        let t = i as f64 / FS;
        (0.4 * (1.0 + 0.5 * (TAU * 100.0 * t).sin()), TAU * 7e3 * t)
    });
    let r = DemodReq { src: source(dir.path(), &am), s0: 1000, s1: n as i64, ..Default::default() };
    let d = compute_demod(&r, &never, None).unwrap();
    assert_eq!((d.n_out, d.sparse, d.decim), (99_000, false, 1));
    near(d.am_index, 0.5, 1e-3, "AM index");
    near(d.s_am.mean, 0.4, 1e-3, "AM mean");
    near(d.s_fm.mean, 7e3, 0.1, "FM mean");
    assert!(d.s_fm.rms < 0.5 && d.am.y.len() <= 6000);
    // The phase goes up at the carrier frequency, and is flat without the line.
    near(d.s_pm.max - d.s_pm.min, TAU * 7e3 * 0.99, 1.0, "unwrapped phase");
    let flat = DemodReq { pm_mode: PmMode::Detrended, pm_degrees: true, ..r.clone() };
    assert!(compute_demod(&flat, &never, None).unwrap().s_pm.rms < 0.2);
    // Through the channel: FM is absolute, or relative to the channel center.
    let chan = Some(Channel { offset: 6e3, bw: 10e3, ..Default::default() });
    let c = compute_demod(&DemodReq { chan, ..r.clone() }, &never, None).unwrap();
    near(c.s_fm.mean, 7e3, 0.2, "FM in the channel");
    let c = compute_demod(&DemodReq { chan, fm_relative: true, ..r.clone() }, &never, None).unwrap();
    near(c.s_fm.mean, 1e3, 0.2, "relative FM");
    assert_eq!(c.decim, 5);
    // Sparse mode finds the same values.
    let s = compute_demod(&DemodReq { max_dense: 50_000, ..r.clone() }, &never, None).unwrap();
    assert!(s.sparse && s.am.y.len() == 6000);
    near(s.am_index, 0.5, 0.01, "sparse AM index");
    near(s.s_fm.mean, 7e3, 0.2, "sparse FM");
    // Squelch blanks the FM and PM of the weak parts.
    let q = compute_demod(&DemodReq { squelch_db: Some(-8.0), ..r }, &never, None).unwrap();
    assert!(q.s_fm.n > 40_000 && q.s_fm.n < 60_000 && q.s_am.n == 99_000, "{}", q.s_fm.n);
}
