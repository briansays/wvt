//! The checks of tools/suppress_check.cpp (issue #161): the rules, the mask, the
//! suppressor, the scan and its previews, signal shapes, the cancellation of tones
//! and chirps, the spectral kurtosis, the interpolation of gaps, the settings as
//! JSON, and the suppressed export.
use std::f64::consts::{PI, TAU};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use bstr::ByteSlice;
use num_complex::Complex64;
use wvt_common::json;
use wvt_dsp::detect::Detection;
use wvt_dsp::engine::{never, Source};
use wvt_dsp::extract::{self, ExtractConfig, ExtractJob};
use wvt_dsp::fft::Fft;
use wvt_dsp::suppress::{Box, *};
use wvt_dsp::Cf32;
use wvt_io::format::SampleFormat;

mod common;
use common::{near, open, recording, samples, Rng};

// The recordings: 0.5 s at 1 MS/s around 100 MHz, with noise at about -60 dBFS.
const FS: f64 = 1e6;
const FC: f64 = 100e6;
const N: usize = 500_000;
const NOISE: f64 = 1e-3; // per component

const TONE_F: f64 = 100e3;
const TONE_A: f64 = 0.1;
const BURST_F: f64 = -200e3;
const BURST: (f64, f64) = (0.2, 0.3);

fn db(p: f64) -> f64 {
    10.0 * p.max(1e-30).log10()
}
fn wide(v: Cf32) -> Complex64 {
    Complex64::new(v[0].into(), v[1].into())
}
fn cis(cycles: f64) -> Complex64 {
    Complex64::cis(TAU * cycles)
}
fn wave(seed: u64, noise: f64, f: impl Fn(f64) -> Complex64) -> Vec<Cf32> {
    let mut rng = Rng::new(seed);
    (0..N)
        .map(|i| {
            let v = f(i as f64 / FS) + noise * Complex64::new(rng.normal(), rng.normal());
            [v.re as f32, v.im as f32]
        })
        .collect()
}
/// 1 from t0 to t1, with 2 ms raised-cosine edges, as a transmitter has: hard edges
/// would spread over the whole band as clicks.
fn envelope(t: f64, (t0, t1): (f64, f64)) -> f64 {
    let e = (t - t0).min(t1 - t) / 2e-3;
    0.5 - 0.5 * (PI * e.clamp(0.0, 1.0)).cos()
}
/// A tone that is always on, and a burst.
fn burst() -> Vec<Cf32> {
    wave(161, NOISE, |t| TONE_A * cis(TONE_F * t) + 0.3 * envelope(t, BURST) * cis(BURST_F * t))
}
fn burst_box() -> Box {
    Box { t0: BURST.0, t1: BURST.1, f_lo: FC + BURST_F - 5e3, f_hi: FC + BURST_F + 5e3, shape: None }
}
fn at(s: f64) -> usize {
    (s * FS) as usize
}
/// The power of the component at f (Hz from the center) in samples a..b.
fn line_db(x: &[Cf32], f: f64, (a, b): (usize, usize)) -> f64 {
    let sum: Complex64 = (a..b).map(|i| wide(x[i]) * cis(-f * i as f64 / FS)).sum();
    db((sum / (b - a) as f64).norm_sqr())
}
/// The power from f0 to f1 (Hz from the center) of samples a..b: Hann-windowed FFTs.
fn band_db(x: &[Cf32], (f0, f1): (f64, f64), (a, b): (usize, usize)) -> f64 {
    let n = 4096;
    let fft = Fft::get(n);
    let blocks = x[a..b].chunks_exact(n);
    let count = blocks.len() as f64;
    let mut sum = 0.0;
    for block in blocks {
        let w = |i: usize| (0.5 - 0.5 * (TAU * i as f64 / n as f64).cos()) as f32;
        let mut y: Vec<Cf32> = block.iter().enumerate().map(|(i, v)| [v[0] * w(i), v[1] * w(i)]).collect();
        fft.forward(&mut y);
        for (k, v) in y.iter().enumerate() {
            let f = if k < n / 2 { k as f64 } else { k as f64 - n as f64 } * FS / n as f64;
            if f >= f0 && f <= f1 {
                sum += wide(*v).norm_sqr();
            }
        }
    }
    db(sum / count)
}
fn minus(a: &[Cf32], b: &[Cf32]) -> Vec<Cf32> {
    a.iter().zip(b).map(|(a, b)| [a[0] - b[0], a[1] - b[1]]).collect()
}
fn largest(d: &[Cf32]) -> f32 {
    d.iter().map(|v| v[0].hypot(v[1])).fold(0.0, f32::max)
}
fn all(sup: &Suppressor) -> Vec<Cf32> {
    let mut y = vec![[0f32; 2]; N];
    assert!(sup.read(0, &mut y, &never));
    y
}
fn suppressed(src: &Source, boxes: &[Box], p: &Params) -> Vec<Cf32> {
    all(&Suppressor::new(src, boxes, p, &never))
}
/// Reads in blocks give the same samples (only the order of the additions can differ).
fn same_in_blocks(sup: &Suppressor, y: &[Cf32]) {
    let (mut z, mut pos, mut step) = (vec![[0f32; 2]; N], 0, 777);
    while pos < N {
        let end = (pos + step).min(N);
        assert!(sup.read(pos as i64, &mut z[pos..end], &never));
        (pos, step) = (end, step * 3 % 100_003 + 1);
    }
    assert!(largest(&minus(&z, y)) < 1e-6);
}
struct Recording {
    x: Vec<Cf32>,
    src: Source,
    _dir: tempfile::TempDir,
}
fn record(x: Vec<Cf32>) -> Recording {
    let dir = tempfile::tempdir().unwrap();
    let src = recording(&dir.path().join("x.cf32"), &x, SampleFormat::Cf32, FS, FC);
    Recording { x, src, _dir: dir }
}
fn scan_all(src: &Source, change: impl Fn(&mut ScanReq)) -> (ScanReq, ScanRes) {
    let mut q = ScanReq { src: src.clone(), s1: N as i64, ..Default::default() };
    change(&mut q);
    let r = scan(&q, &never, None).unwrap().unwrap();
    assert_eq!(r.shapes.len(), r.detect.signals.len());
    (q, r)
}

#[test]
fn rules() {
    let d = Detection {
        t0: 1.0,
        t1: 1.5,
        f_lo: 99e6,
        f_hi: 99.2e6,
        f_center: 99.1e6,
        power_db: -30.0,
        snr_db: 25.0,
        ..Default::default()
    };
    let mut r = Rules::default();
    assert!(r.matches(&d, None), "no rule on: every signal matches");
    r.freq = Range::new(99e6, 99.15e6);
    assert!(r.matches(&d, None));
    r.bw = Range::new(0.0, 100e3);
    assert!(!r.matches(&d, None), "all rules must hold");
    r.bw = Range::new(200e3, 200e3);
    assert!(r.matches(&d, None), "the ends are included");
    r.snr = Range::new(30.0, 100.0);
    assert!(!r.matches(&d, None));
    r.snr.on = false;
    r.time = Range::new(0.0, 0.9);
    assert!(!r.matches(&d, None));
    r.time = Range::new(0.0, 1.0);
    r.dur = Range::new(0.4, 0.6);
    r.power = Range::new(-40.0, -20.0);
    assert_eq!(boxes(&[d, d], &r, &[]).len(), 2);
    r.sk = Range::new(0.0, 1.0);
    assert!(r.matches(&d, Some(0.5)) && !r.matches(&d, None), "an unknown kurtosis fails a rule on it");

    // Rules from a signal.
    let mut r = Rules { snr: Range::new(1.0, 2.0), ..Default::default() };
    let mut fill = Fill::default();
    r.fill(&d, &fill, None);
    let is = |r: Range, lo: f64, hi: f64| {
        assert!(r.on);
        near(r.lo, lo, 1e-9 * lo.abs(), "lo");
        near(r.hi, hi, 1e-9 * hi.abs(), "hi");
    };
    is(r.freq, 99.1e6 * 0.95, 99.1e6 * 1.05);
    is(r.bw, 190e3, 210e3);
    is(r.dur, 0.475, 0.525);
    assert!(!r.power.on && !r.time.on && r.snr == Range::new(1.0, 2.0), "the others stay");
    fill = Fill { snr: true, power: true, sk: true, db: 2.0, pct: 0.0, ..fill };
    r.fill(&d, &fill, Some(0.5));
    assert_eq!((r.power, r.snr, r.sk), (Range::new(-32.0, -28.0), Range::new(23.0, 27.0), Range::new(0.2, 0.8)));
    assert!(r.matches(&d, Some(0.5)), "at 0 % the signal itself still matches");
}

#[test]
fn mask() {
    let mut p = Params { ramp_s: 0.01, ramp_hz: 1e3, ..Default::default() };
    let b = Box { t0: 1.0, t1: 2.0, f_lo: 99e6, f_hi: 99.1e6, shape: None };
    let m = Mask::new(std::slice::from_ref(&b), &p, FS);
    near(m.gain(1.5, 99.05e6), 0.01, 1e-9, "40 dB in the box");
    assert_eq!((m.gain(2.02, 99.05e6), m.gain(1.5, 99.102e6)), (1.0, 1.0), "past the ramp");
    near(m.gain(2.005, 99.05e6), 1.0 - 0.99 * 0.5, 1e-9, "halfway down the time ramp");
    p.attenuation_db = FULL_DB;
    p.margin_s = 0.1;
    assert_eq!(Mask::new(&[b], &p, FS).gain(0.95, 99.05e6), 0.0, "the margin widens the box");
}

#[test]
fn settings() {
    let mut s = Settings::default();
    s.detect.nfft = 2048;
    s.detect.threshold_db = 12.0;
    s.rules.freq = Range::new(99e6, 101e6);
    s.rules.snr = Range::new(10.0, 1e300);
    s.rules.sk = Range::new(0.5, 1.5);
    s.params = Params {
        attenuation_db: FULL_DB,
        noise_fill: true,
        margin_hz: 2500.0,
        method: Method::Fixed,
        interpolate: true,
        ..Default::default()
    };
    let read = |t: &str| Settings::default().with_json(&json::parse(t.as_bytes()).unwrap());
    assert_eq!(read(&s.to_json()), Ok(s));
    for (text, error) in [
        (r#"{"rules": {"color": {"lo": 1, "hi": 2}}}"#, "unknown rule 'color'"),
        (r#"{"rules": {"bw_hz": {"lo": 5, "hi": 1}}}"#, "rule bw_hz: hi is below lo"),
        (r#"{"rules": {"bw_hz": {"lo": "5"}}}"#, "rule bw_hz: lo must be a number from -1e+300 to 1e+300"),
        (r#"{"attenuation_db": -3}"#, "attenuation_db must be \"full\" or"),
        (r#"{"nfft": 1000}"#, "nfft must be a power of two"),
        (r#"{"nfft": "big"}"#, "nfft must be \"auto\" or"),
        (r#"{"detect": {"window": "Triangle"}}"#, "detect.window is not"),
        ("[1, 2]", "not a JSON object"),
        (r#"{"method": "magic"}"#, "method must be"),
    ] {
        let e = read(text).unwrap_err();
        assert!(e.contains(error), "{text}: {e}");
    }
}

#[test]
fn fixed() {
    let r = record(burst());
    let (x, src) = (&r.x, &r.src);
    let mid = (at(BURST.0 + 0.02), at(BURST.1 - 0.02));
    let quiet = (at(0.05), at(0.15));
    // The edges below are for this size.
    let mut p = Params { nfft: 1024, method: Method::Fixed, ..Default::default() };
    let sup = Suppressor::new(src, &[burst_box()], &p, &never);
    let y = all(&sup);
    let change = |y: &[Cf32], f| line_db(y, f, mid) - line_db(x, f, mid);
    near(change(&y, BURST_F), -40.0, 0.5, "the burst");
    near(change(&y, TONE_F), 0.0, 0.01, "the tone at the same time");
    let other = |y: &[Cf32]| band_db(y, (300e3, 400e3), mid) - band_db(x, (300e3, 400e3), mid);
    near(other(&y), 0.0, 0.1, "the noise in another band");
    // Frames reach N samples and the ramp (one window) past the box.
    let edges = (at(BURST.0) - 2 * 1024 - 1, at(BURST.1) + 2 * 1024 + 1);
    assert!(y[..edges.0] == x[..edges.0] && y[edges.1 + 1..] == x[edges.1 + 1..], "the rest is the file's own");
    assert!(sup.touches(mid.0 as i64, 100) && !sup.touches(0, 1000) && !sup.touches(edges.1 as i64 + 2000, 1000));
    assert!(sup.frames_changed() > 0);
    same_in_blocks(&sup, &y);

    let near_burst = |d: f64| (BURST_F - d, BURST_F + d);
    p.attenuation_db = FULL_DB;
    let y = suppressed(src, &[burst_box()], &p);
    assert!(band_db(&y, near_burst(5e3), mid) < band_db(x, near_burst(5e3), quiet) + 1.0, "gone to the noise");
    p.noise_fill = true;
    let y = suppressed(src, &[burst_box()], &p);
    near(band_db(&y, near_burst(4e3), mid), band_db(x, near_burst(4e3), quiet), 1.5, "noise fill: no hole");
    assert!(y == suppressed(src, &[burst_box()], &p), "the noise is the same on each read");
    (p.attenuation_db, p.noise_fill) = (0.0, false);
    assert!(suppressed(src, &[burst_box()], &p) == *x, "0 dB: the file's samples");

    // An STFT size for each box.
    let tone_box = Box { t0: 0.0, t1: 0.5, f_lo: FC + TONE_F - 1e3, f_hi: FC + TONE_F + 1e3, shape: None };
    assert_eq!((auto_nfft(&burst_box(), FS), auto_nfft(&tone_box, FS)), (4096, 16384));
    assert_eq!(auto_nfft(&Box { t1: 1e-4, f_hi: 1e6, ..Default::default() }, FS), 64);
    let p = Params { method: Method::Fixed, ..Default::default() };
    let two = Suppressor::new(src, &[burst_box(), tone_box.clone()], &p, &never);
    assert_eq!(two.nfft(), 16384);
    let y = all(&two);
    near(change(&y, BURST_F), -40.0, 0.5, "two passes: the burst");
    near(change(&y, TONE_F), -40.0, 0.5, "two passes: the tone");
    near(other(&y), 0.0, 0.1, "two passes: another band");
    same_in_blocks(&two, &y);
    let beside = |nfft| {
        let y = suppressed(src, std::slice::from_ref(&tone_box), &Params { nfft, ..p });
        band_db(&y, (TONE_F + 3e3, TONE_F + 6e3), mid) - band_db(x, (TONE_F + 3e3, TONE_F + 6e3), mid)
    };
    near(beside(0), 0.0, 0.5, "next to the tone, automatic size");
    near(beside(1024), 0.0, 1.0, "next to the tone, 1024 points");
}

#[test]
fn adaptive() {
    let r = record(burst());
    let (x, src) = (&r.x, &r.src);
    let mid = (at(BURST.0 + 0.02), at(BURST.1 - 0.02));
    let p = Params { attenuation_db: 60.0, ..Default::default() };
    let y = suppressed(src, &[burst_box()], &p);
    assert!(line_db(&y, BURST_F, mid) - line_db(x, BURST_F, mid) < -55.0);
    near(line_db(&y, TONE_F, mid), line_db(x, TONE_F, mid), 0.01, "the tone");
    let y = suppressed(src, &[burst_box()], &Params { attenuation_db: FULL_DB, ..p });
    let band = (BURST_F - 4e3, BURST_F + 4e3);
    near(band_db(&y, band, mid), band_db(x, band, (at(0.05), at(0.15))), 1.5, "removed: left at the noise");
    // A box with noise only in it: (almost) nothing changes.
    let quiet = Box { f_lo: FC + 300e3, f_hi: FC + 400e3, ..burst_box() };
    let band = (310e3, 390e3);
    let was = band_db(x, band, mid);
    let y = suppressed(src, std::slice::from_ref(&quiet), &p);
    near(band_db(&y, band, mid), was, 0.3, "a box of noise");
    assert!(band_db(&minus(&y, x), band, mid) - was < -15.0);
    let y = suppressed(src, &[quiet], &Params { method: Method::Fixed, ..p });
    assert!(band_db(&y, band, mid) - was < -50.0, "fixed: the same box is a hole");
}

#[test]
fn scan_and_previews() {
    let r = record(burst());
    let (q, res) = scan_all(&r.src, |_| {});
    let d = &res.detect;
    assert_eq!(d.signals.len(), 2);
    let rules = Rules { dur: Range::new(0.0, 0.2), ..Default::default() };
    let found = boxes(&d.signals, &rules, &[]);
    assert_eq!(found.len(), 1);
    near(0.5 * (found[0].f_lo + found[0].f_hi), FC + BURST_F, 5e3, "the burst's frequency");
    near(found[0].t0, BURST.0, 0.01, "its start");
    near(found[0].t1, BURST.1, 0.01, "its end");
    let (_, one) = scan_all(&r.src, |q| q.band = Some((FC, FC + 300e3)));
    assert!(one.detect.signals.len() == 1 && one.detect.signals[0].f_center > FC, "a band: only the tone in it");
    let short = ScanReq { s1: 100, ..q.clone() };
    assert!(scan(&short, &never, None).unwrap().unwrap_err().contains("shorter than the FFT"));
    let calls = AtomicUsize::new(0);
    assert!(scan(&q, &|| calls.fetch_add(1, Relaxed) > 3, None).is_none(), "cancelled");

    let p = Params { method: Method::Fixed, attenuation_db: 30.0, ..Default::default() };
    let after = preview(d, &Mask::new(&found, &p, FS), &p);
    let img = &d.image;
    assert_eq!(after.len(), img.px.len());
    let px = |f: f64| {
        let x = (0.25 - d.time.0) / (d.time.1 - d.time.0) * img.w as f64;
        let y = (d.freq.1 - f) / (d.freq.1 - d.freq.0) * img.h as f64;
        y as usize * img.w + x as usize
    };
    let (pb, pt) = (px(FC + BURST_F), px(FC + TONE_F));
    near(f64::from(after[pb] - img.px[pb]), -30.0, 0.01, "preview: the burst");
    assert_eq!(after[pt], img.px[pt], "preview: the tone");

    let mut rq = RenderReq { scan: q, layout: d.layout, boxes: found, params: p };
    let rr = render(&rq, &never, None).unwrap().unwrap();
    assert_eq!((rr.image.w, rr.image.h), (img.w, img.h));
    near(f64::from(rr.image.px[pb] - img.px[pb]), -30.0, 2.0, "render: the burst");
    near(f64::from(rr.image.px[pt] - img.px[pt]), 0.0, 0.05, "render: the tone");
    assert!(rr.in_cells > 0 && rr.out_cells > 0);
    near(rr.in_change_db, -30.0, 1.0, "in the boxes");
    near(rr.out_change_db, 0.0, 0.01, "outside");
    assert!(rr.out_max_db < 0.5);
    rq.params = Params { attenuation_db: FULL_DB, ..Default::default() };
    let rr = render(&rq, &never, None).unwrap().unwrap();
    near(rr.in_over_noise_db, 0.0, 2.0, "adaptive removal leaves the noise");
}

/// A linear chirp from f0 to f1 over a time.
fn chirp(t: f64, (t0, t1): (f64, f64), (f0, f1): (f64, f64)) -> Complex64 {
    let u = t - t0;
    cis(f0 * u + 0.5 * (f1 - f0) / (t1 - t0) * u * u)
}

#[test]
fn shapes() {
    let (time, freq) = ((0.1, 0.4), (-400e3, -300e3));
    let r = record(wave(1610, NOISE, |t| 0.1 * envelope(t, time) * chirp(t, time, freq)));
    let noise = wave(1610, NOISE, |_| Complex64::ZERO);
    let (_, res) = scan_all(&r.src, |_| {});
    assert_eq!(res.shapes.len(), 1, "the chirp alone");
    let on = &res.shapes[0].on;
    let count = on.iter().filter(|v| **v).count();
    assert!(count > 0 && count < on.len() / 4, "its cells are a small part of its box");
    let found = boxes(&res.detect.signals, &Rules::default(), &res.shapes);
    let mid = (at(0.15), at(0.35));
    let level = |y: &[Cf32]| {
        let sum: Complex64 = (mid.0..mid.1).map(|i| wide(y[i]) * chirp(i as f64 / FS, time, freq).conj()).sum();
        db((sum / (mid.1 - mid.0) as f64).norm_sqr())
    };
    let run = |attenuation_db, shaped| {
        suppressed(&r.src, &found, &Params { method: Method::Fixed, attenuation_db, shaped, ..Default::default() })
    };
    assert!(level(&run(40.0, true)) - level(&r.x) < -30.0);
    // Removed: the box takes the noise in its whole band, the shape only along the chirp.
    let band = (freq.0 + 5e3, freq.1 - 5e3);
    let error = |y: &[Cf32]| band_db(&minus(y, &noise), band, mid) - band_db(&noise, band, mid);
    assert!(error(&run(FULL_DB, false)) > -1.0);
    assert!(error(&run(FULL_DB, true)) < -6.0);
    let m = Mask::new(&found, &Params { method: Method::Fixed, ..Default::default() }, FS);
    let f = FC - 350e3;
    assert!(m.gain(0.25, f) < 0.011 && m.gain(0.25, f + 40e3) == 1.0 && m.gain(0.25, f - 40e3) == 1.0);
}

/// A chirp (-200 to +200 kHz, 0.1 to 0.4 s) that crosses a carrier at +50 kHz and noise
/// 20 kHz wide at -100 kHz, both on all the time (issue #167): the suppression of the
/// chirp leaves the two others as they are, away from the crossings.
#[test]
fn crossing() {
    let (time, freq, tone, band) = ((0.1, 0.4), (-200e3, 200e3), 50e3, -100e3);
    let the_chirp = |t: f64| 0.05 * envelope(t, time) * chirp(t, time, freq);
    // 400 tones 50 Hz apart with random phases.
    let mut rng = Rng::new(167);
    let mut parts: Vec<(Complex64, Complex64)> = (0..400)
        .map(|i| {
            let f = band - 10e3 + 50.0 * f64::from(i) + 13.0;
            (0.05 / 20.0 * cis(rng.uniform()), cis(f / FS))
        })
        .collect();
    let noise_band: Vec<Complex64> = (0..N)
        .map(|_| {
            let sum = parts.iter().map(|p| p.0).sum();
            parts.iter_mut().for_each(|p| p.0 *= p.1);
            sum
        })
        .collect();
    let alone = record(wave(167, NOISE, the_chirp));
    let r = record(wave(167, NOISE, |t| the_chirp(t) + 0.1 * cis(tone * t) + noise_band[(t * FS).round() as usize]));
    let (_, res) = scan_all(&r.src, |_| {});
    let rules = Rules { bw: Range::new(300e3, 500e3), ..Default::default() };
    let found = boxes(&res.detect.signals, &rules, &res.shapes);
    assert_eq!(found.len(), 1, "the bandwidth selects the chirp alone");
    let (_, one) = scan_all(&alone.src, |_| {});
    assert_eq!(one.shapes.len(), 1);
    near(found[0].shape.as_ref().unwrap().sk.unwrap(), one.shapes[0].sk.unwrap(), 0.1, "its kurtosis is its own");
    // It crosses the noise at 0.175 s and the carrier at 0.2875 s.
    let others = [
        ((tone - 3e3, tone + 3e3), (0.12, 0.26)),
        ((tone - 3e3, tone + 3e3), (0.32, 0.38)),
        ((band - 12e3, band + 12e3), (0.11, 0.15)),
        ((band - 12e3, band + 12e3), (0.20, 0.38)),
    ];
    for method in [Method::Fixed, Method::Adaptive, Method::Cancel] {
        let y = suppressed(&r.src, &found, &Params { method, attenuation_db: 40.0, ..Default::default() });
        for (f, (a, b)) in others {
            let t = (at(a), at(b));
            near(band_db(&y, f, t), band_db(&r.x, f, t), 0.5, &format!("{method:?}: {f:?} at {a} s"));
        }
        // The chirp between the two crossings, dechirped.
        let level = |y: &[Cf32]| {
            let sum: Complex64 =
                (at(0.20)..at(0.27)).map(|i| wide(y[i]) * chirp(i as f64 / FS, time, freq).conj()).sum();
            db(sum.norm_sqr())
        };
        let drop = level(&y) - level(&r.x);
        assert!(drop < -25.0, "{method:?}: the chirp drops by {drop} dB");
    }
}

/// A carrier that drifts (+/- 3 kHz, 2 Hz around +150 kHz) and a chirp.
#[test]
fn cancel() {
    let time = (0.1, 0.4);
    let (carrier, chirp_f) = (150e3, (-300e3, -250e3));
    let r = record(wave(16100, NOISE, |t| {
        let drift = cis(carrier * t) * Complex64::cis(-3e3 / 2.0 * (TAU * 2.0 * t).cos());
        0.05 * envelope(t, time) * (drift + chirp(t, time, chirp_f))
    }));
    let noise = wave(16100, NOISE, |_| Complex64::ZERO);
    let area = |lo: f64, hi: f64| Box { t0: time.0, t1: time.1, f_lo: FC + lo, f_hi: FC + hi, shape: None };
    let list = [area(carrier - 5e3, carrier + 5e3), area(chirp_f.0 - 2e3, chirp_f.1 + 2e3)];
    let mid = (at(0.15), at(0.35));
    // What differs from the noise alone in a band, over the noise there.
    let error = |y: &[Cf32], band| band_db(&minus(y, &noise), band, mid) - band_db(&noise, band, mid);
    let mut p = Params { attenuation_db: FULL_DB, ..Default::default() };
    let ya = suppressed(&r.src, &list, &p);
    p.method = Method::Cancel;
    let sup = Suppressor::new(&r.src, &list, &p, &never);
    let yc = all(&sup);
    assert!(!sup.tones().is_empty());
    for band in [(carrier - 5e3, carrier + 5e3), (chirp_f.0 + 3e3, chirp_f.1 - 3e3)] {
        let (a, c) = (error(&ya, band), error(&yc, band));
        assert!(c < -10.0 && c < a - 5.0, "{band:?}: {c} dB of the noise, adaptive {a}");
    }
    assert!(yc[..at(0.05)] == r.x[..at(0.05)], "before the boxes: the file's own");
    near(band_db(&yc, (300e3, 400e3), mid), band_db(&r.x, (300e3, 400e3), mid), 0.01, "another band");
    same_in_blocks(&sup, &yc);
    let quiet = Suppressor::new(&r.src, &[area(350e3, 360e3)], &p, &never);
    assert!(quiet.tones().is_empty(), "a box of noise has no tone");
}

/// The spectral kurtosis: a tone at +100 kHz, Gaussian noise 20 kHz wide at
/// -100 kHz, and pulses of a tone at +300 kHz (1 ms every 8 ms).
#[test]
fn kurtosis() {
    // The noise: Gaussian bins, to the time domain. The forward FFT turns the
    // frequencies around: the bins at + are at -.
    let n = 1 << 19;
    let mut rng = Rng::new(7);
    let mut band = vec![[0f32; 2]; n];
    let bin = |f: f64| (f / FS * n as f64) as usize;
    for v in &mut band[bin(90e3)..bin(110e3)] {
        *v = [rng.normal() as f32, rng.normal() as f32];
    }
    Fft::get(n).forward(&mut band);
    let rms = (band.iter().map(|&v| wide(v).norm_sqr()).sum::<f64>() / n as f64).sqrt();
    // Pulses of 1024 samples every 8192, with 64-sample raised-cosine edges.
    let edge: Vec<f64> = (-32..=32).map(|j| 0.5 + 0.5 * (PI * f64::from(j) / 33.0).cos()).collect();
    let total: f64 = edge.iter().sum();
    let gate = |i: usize| -> f64 {
        edge.iter().enumerate().filter(|(j, _)| (i + j).saturating_sub(32) & 8191 < 1024).map(|(_, h)| h).sum::<f64>()
            / total
    };
    let x = wave(16101, NOISE, |t| {
        let i = (t * FS).round() as usize;
        let v = cis(100e3 * t) + wide(band[i]) / rms + gate(i) * cis(300e3 * t);
        0.02 * envelope(t, (0.1, 0.4)) * v
    });
    let r = record(x);
    // The pulses are one signal.
    let (_, res) = scan_all(&r.src, |q| q.detect.gap_s = 0.02);
    let signals = &res.detect.signals;
    let sk = |f: f64, tol: f64| {
        let i = signals.iter().position(|d| (d.f_center - FC - f).abs() < tol).expect("a signal there");
        res.shapes[i].sk.unwrap()
    };
    let (tone, noise, pulsed) = (sk(100e3, 5e3), sk(-100e3, 10e3), sk(300e3, 5e3));
    assert!(tone < 0.3 && noise > 0.7 && noise < 1.3 && pulsed > 1.5, "{tone} {noise} {pulsed}");
    let rules = Rules { sk: Range::new(0.7, 1.3), ..Default::default() };
    let found = boxes(signals, &rules, &res.shapes);
    assert_eq!(found.len(), 1);
    near(0.5 * (found[0].f_lo + found[0].f_hi), FC - 100e3, 10e3, "the noise alone");
}

/// A tone, and a burst of white noise over the whole band for 2 ms.
#[test]
fn interpolate() {
    let (g0, g1) = (250_000, 252_000);
    let clean = wave(16102, NOISE, |t| TONE_A * cis(TONE_F * t));
    let mut x = clean.clone();
    let mut rng = Rng::new(7);
    for v in &mut x[g0..g1] {
        *v = [v[0] + 0.3 * rng.normal() as f32, v[1] + 0.3 * rng.normal() as f32];
    }
    let r = record(x);
    let b = Box { t0: 0.25, t1: 0.252, f_lo: FC - 0.5 * FS, f_hi: FC + 0.5 * FS, shape: None };
    let mut p = Params { attenuation_db: FULL_DB, interpolate: true, ..Default::default() };
    assert_eq!(gap_box(&b, &p, FS), Some((g0 as i64, g1 as i64)));
    let narrow = Box { f_lo: FC - 50e3, f_hi: FC + 50e3, ..b.clone() };
    assert_eq!(gap_box(&narrow, &p, FS), None);
    let sup = Suppressor::new(&r.src, std::slice::from_ref(&b), &p, &never);
    let y = all(&sup);
    p.interpolate = false;
    let ya = suppressed(&r.src, &[b], &p);
    let at_tone = |y: &[Cf32]| line_db(y, TONE_F, (g0, g1));
    let error = |y: &[Cf32]| at_tone(&minus(y, &clean)) - at_tone(&clean);
    let (e, ea) = (error(&y), error(&ya));
    assert!(e < -30.0 && e < ea - 10.0, "the tone goes on through the gap: {e} dB, adaptive {ea} dB");
    let power = |y: &[Cf32]| db(y[g0..g1].iter().map(|&v| wide(v).norm_sqr()).sum());
    near(power(&y), power(&clean), 0.5, "the power in the gap");
    assert!(y[..g0] == r.x[..g0] && y[g1..] == r.x[g1..], "outside the gap: the file's own");
    let mut part = vec![[0f32; 2]; 3000];
    assert!(sup.read(g0 as i64 - 1000, &mut part, &never) && part == y[g0 - 1000..][..3000]);
    assert!(sup.touches(g0 as i64 + 10, 10) && !sup.touches(0, 1000));
    assert_eq!(sup.boxes_in(0, N as i64), 1);
}

#[test]
fn export() {
    let dir = tempfile::tempdir().unwrap();
    let x = burst();
    for fmt in [SampleFormat::Cf32, SampleFormat::Ci16] {
        let input = dir.path().join(fmt.short());
        let out = dir.path().join(format!("out_{}", fmt.short())).to_str().unwrap().to_string();
        let c = ExtractConfig {
            src: recording(&input, &x, fmt, FS, FC),
            s0: at(0.1) as i64,
            s1: at(0.4) as i64,
            suppress: vec![burst_box()],
            path: out.as_str().into(),
            ..Default::default()
        };
        let s = ExtractJob::start(c.clone()).unwrap().wait();
        assert!(s.outcome.is_done() && s.suppressed == 1);
        let got = samples(&open((out.clone() + ".sigmf-data").as_ref(), fmt, FS, FC));
        let mut want = vec![[0f32; 2]; (c.s1 - c.s0) as usize];
        assert!(Suppressor::new(&c.src, &c.suppress, &c.suppress_params, &never).read(c.s0, &mut want, &never));
        assert_eq!(got.len(), want.len());
        let tol = if fmt == SampleFormat::Ci16 { 1.0 / 32768.0 } else { 1e-7 };
        assert!(largest(&minus(&got, &want)) < tol);
        // The start, away from the box, is the source's bytes.
        let (a, b) = (std::fs::read(out.clone() + ".sigmf-data").unwrap(), std::fs::read(&input).unwrap());
        assert!(a[..at(0.05) * fmt.bytes()] == b[c.s0 as usize * fmt.bytes()..][..at(0.05) * fmt.bytes()]);
        let meta = std::fs::read(out + ".sigmf-meta").unwrap();
        for part in ["wvt suppress", "\"suppress\"", "\"core:sample_start\": 100000", "1 signals suppressed"] {
            assert!(meta.contains_str(part), "{part}");
        }
        let banded = ExtractConfig { band: Some((FC, FC + 1e5)), ..c };
        assert!(extract::plan(&banded).unwrap_err().contains("turn on Full band"));
    }
}
