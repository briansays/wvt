//! The checks of tools/measure_check.cpp: the nearest sample, the snap, which
//! differences apply, and the band of the strongest signal in a spectrum.
use wvt_dsp::measure::{nearest_index, peak_band, snap_index, PeakBand};
use wvt_io::marker::MeasPlot::*;

const XS: [f64; 10] = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0];

#[test]
fn nearest() {
    let at = |v| nearest_index(&XS, v);
    assert_eq!((nearest_index(&[], 1.0), at(f64::NAN)), (None, None));
    assert_eq!((at(3.4), at(3.6)), (Some(3), Some(4)));
    assert_eq!(at(3.5), Some(3), "half way: the earlier sample");
    assert_eq!((at(-5.0), at(50.0)), (Some(0), Some(9)));
}

#[test]
fn snap() {
    // A pulse: low 0, high 1 from x = 3 to 6, a peak of 1.2 at x = 5.
    let ys = [0.0, 0.0, 0.5, 1.0, 1.0, 1.2, 1.0, 0.0, 0.0, 0.0];
    let at = |ys: &[f64], v, w, hint, gain| snap_index(&XS, ys, v, w, hint, gain).unwrap();
    assert_eq!(at(&ys, 4.0, 2.0, 1.3, 0.0), 5, "a click above the pulse: its peak");
    assert_eq!(at(&ys, 2.0, 2.0, 0.0, 0.0), 0, "a click below, near the edge: the low level");
    assert_eq!(at(&ys, 2.0, 2.0, 0.5, 0.0), 2, "a click on the edge: stays on the edge");
    assert_eq!(at(&ys, 2.0, 0.0, 1.3, 0.0), 2, "no window: the nearest sample");
    assert_eq!(at(&ys, 2.0, 2.0, f64::NAN, 0.0), 2, "no pointer value: the nearest sample");
    let mut gaps = ys;
    gaps[5] = f64::NAN;
    assert_eq!(at(&gaps, 4.0, 2.0, 1.3, 0.0), 4, "a blanked sample is not a peak: stays on the plateau");
    let flat = [0.0, 0.0, 1.01, 1.0, 1.0, 1.0, 1.005, 1.0, 0.0, 0.0];
    assert_eq!(at(&flat, 4.0, 2.0, 1.2, 0.1), 4, "noise on a flat top: the marker stays (min gain)");
    assert_eq!(at(&flat, 4.0, 2.0, 1.2, 0.0), 2, "... and moves to the noise peak without one");
    assert_eq!(at(&ys, 4.0, 2.0, 1.3, 0.1), 5, "a real peak is still taken with a min gain");
    assert_eq!(at(&ys[..4], 8.0, 2.0, 0.0, 0.0), 3, "fewer y than x: only the samples with both");
    assert_eq!(snap_index(&XS, &[], 8.0, 2.0, 0.0, 0.0), None);
}

#[test]
fn differences() {
    assert!(Am.has_time() && Waterfall.has_time() && !Spectrum.has_time());
    assert!(Spectrum.has_freq() && Waterfall.has_freq() && !Fm.has_freq());
    assert!(I.same_value(Q) && Fm.same_value(Fm));
    assert!(!Am.same_value(Fm) && !Waterfall.same_value(Spectrum));
}

// 1001 bins, 1 kHz apart, centered on 100 MHz; the noise is at -100 dB, +/-1 dB.
const FC: f64 = 100e6;
const BIN: f64 = 1e3;
fn freqs() -> Vec<f64> {
    (0..1001).map(|i| FC + f64::from(i - 500) * BIN).collect()
}
fn noise() -> Vec<f64> {
    (0..1001).map(|i| -100.0 + (2.4 * f64::from(i)).sin()).collect()
}
/// Noise with bins a to b (from the center bin) at the level db.
fn with(parts: &[(i32, i32, f64)]) -> Vec<f64> {
    let mut s = noise();
    for &(a, b, db) in parts {
        s[(a + 500) as usize..=(b + 500) as usize].fill(db);
    }
    s
}
fn all(s: &[f64]) -> PeakBand {
    peak_band(&freqs(), s, f64::MIN, f64::MAX).unwrap()
}
fn is_band(b: PeakBand, lo: i32, hi: i32, tol: f64) -> bool {
    b.band.is_some_and(|(l, h)| {
        (l - (FC + (f64::from(lo) - 0.5) * BIN)).abs() < (tol + 0.01) * BIN
            && (h - (FC + (f64::from(hi) + 0.5) * BIN)).abs() < (tol + 0.01) * BIN
    })
}

#[test]
fn bands() {
    let b = all(&with(&[(200, 200, -20.0)]));
    assert!(is_band(b, 200, 200, 0.0) && b.peak_hz == FC + 200e3, "a tone: one bin");
    let skirts = [(199, 201, -30.0), (200, 200, -20.0), (150, 198, -70.0), (202, 250, -70.0)];
    assert!(is_band(all(&with(&skirts)), 199, 201, 0.0), "skirts 50 dB down are not in the band");

    let s = with(&[(-150, 50, -40.0), (40, 40, -39.0)]);
    let b = all(&s);
    assert!(is_band(b, -150, 50, 1.0) && b.peak_hz == FC + 40e3, "a flat band with its peak at one side");
    let view = |s: &[f64], lo: f64, hi: f64| peak_band(&freqs(), s, FC + lo, FC + hi);
    assert!(is_band(view(&s, -20e3, 20e3).unwrap(), -150, 50, 1.0), "a view inside the band: the full band");
    let out = view(&s, 200e3, 300e3).unwrap();
    assert!(out.band.is_none() && (FC + 200e3..=FC + 300e3).contains(&out.peak_hz), "a view of noise next to it");

    let tones = [(-24, -16, -40.0), (16, 24, -39.0)];
    assert!(!is_band(all(&with(&tones)), -24, 24, 0.0), "two tones far apart for their width: two signals");
    let fsk = with(&[tones[0], tones[1], (-15, 15, -75.0)]);
    assert!(is_band(all(&fsk), -24, 24, 0.0), "FSK: both tones and what is between them");
    assert!(is_band(all(&with(&[(-10, -5, -40.0), (-1, 4, -40.0)])), -10, 4, 0.0), "a gap of 3 bins is in the signal");

    let s = with(&[(-30, 30, -40.0), (60, 120, -46.0)]);
    assert!(is_band(all(&s), -30, 30, 0.0), "a neighbor half a width away is not in the band");
    assert!(is_band(view(&s, 50e3, 130e3).unwrap(), 60, 120, 0.0), "... and is found when only it is in the view");
    assert!(is_band(all(&with(&[(-500, -480, -40.0)])), -500, -480, 0.0), "at the start of the spectrum");
    assert!(is_band(all(&with(&[(480, 500, -40.0)])), 480, 500, 0.0), "at the end of the spectrum");
}

#[test]
fn no_band() {
    assert!(all(&noise()).band.is_none(), "noise only: a peak, no signal");
    assert!(all(&[-50.0; 1001]).band.is_none(), "a flat spectrum: no signal");
    let mut s = with(&[(-50, 50, -40.0)]);
    (s[500], s[510], s[900]) = (f64::NAN, f64::INFINITY, f64::NEG_INFINITY);
    assert!(is_band(all(&s), -50, 50, 0.0), "values that are not finite are skipped");
    assert_eq!(peak_band(&freqs(), &[f64::NAN; 1001], 0.0, 1e12), None);
    assert_eq!(peak_band(&[], &[], 0.0, 1.0), None);
    assert_eq!(peak_band(&freqs(), &noise(), FC + 1e9, FC + 2e9), None, "a view off the spectrum");
    assert_eq!(peak_band(&[1.0], &[-20.0], 0.0, 2.0), Some(PeakBand { peak_hz: 1.0, band: None }));
}
