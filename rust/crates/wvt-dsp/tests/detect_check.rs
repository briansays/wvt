//! The stages of detection on made-up spectrograms (issue #121): the checks
//! "detection stages" of tools/analysis_check.cpp.
use wvt_dsp::detect::*;

mod common;
use common::{near, Rng};

/// Noise of mean `m`: each cell averages `f` FFTs.
fn noise_grid(rng: &mut Rng, rows: usize, nfft: usize, f: usize, m: f64) -> DetectGrid {
    DetectGrid { nfft, cell: (0..rows * nfft).map(|_| m * rng.cell(f)).collect() }
}
fn not_empty(g: Vec<DetectGroup>) -> Vec<DetectGroup> {
    g.into_iter().filter(|g| g.cells >= 2).collect()
}
fn never() -> bool {
    false
}

#[test]
fn floors() {
    let m = 1e-4;
    let mut rng = Rng::new(5);
    let mut g = noise_grid(&mut rng, 500, 512, 4, m);
    let floor = |g: &DetectGrid, a, b, what| near(noise_floor(g, a, b, 4), m, 0.15 * m, what);
    floor(&g, 0, 512, "noise only");
    for r in 0..500 {
        g.row_mut(r)[100..200].iter_mut().for_each(|v| *v += 1e-2);
    }
    floor(&g, 0, 512, "tones in 20 % of the bins");
    floor(&g, 300, 400, "the bins without the tones");
    let mut h = noise_grid(&mut rng, 500, 512, 4, m);
    for r in (0..500).step_by(10) {
        h.row_mut(r).iter_mut().for_each(|v| *v += 1e-2);
    }
    floor(&h, 0, 512, "bursts in 10 % of the rows");
}

#[test]
fn a_chirp_across_a_carrier() {
    let mut g = noise_grid(&mut Rng::new(6), 400, 512, 4, 1e-6);
    for r in 0..400 {
        g.row_mut(r)[250..254].fill(1e-2);
    }
    for r in 100..300 {
        let c = 50 + (r - 100) * 2;
        g.row_mut(r)[c..c + 3].fill(1e-2);
    }
    let p = GroupParams { kb: 512, thr: 1e-4, ..Default::default() };
    let (all, owner) = groups_and_owners(&g, &p, &never).unwrap();
    assert_eq!(groups(&g, &p, &never).unwrap(), all);
    // Each cell over the threshold has the group that counted it, and no other cell has one.
    let mut cells = vec![0; all.len()];
    for (o, &v) in owner.iter().zip(&g.cell) {
        assert_eq!(o.is_some(), v > p.thr);
        o.iter().for_each(|&o| cells[o as usize] += 1);
    }
    assert_eq!(cells, all.iter().map(|g| g.cells).collect::<Vec<_>>());
    let of = owner[150 * 512 + 251].unwrap() as usize;
    assert_eq!((all[of].r0, all[of].r1), (0, 399), "a cell of the carrier in the box of the chirp");
    let v = not_empty(all);
    assert_eq!(v.len(), 2);
    assert!(v.iter().any(|x| (x.r0, x.r1, x.band()) == (0, 399, (250, 253))), "the carrier");
    let chirp = |x: &DetectGroup| (x.r0, x.r1) == (100, 299) && x.band().0 <= 52 && x.band().1 >= 448;
    assert!(v.iter().any(chirp), "the chirp is one group across the carrier");
}

#[test]
fn gaps() {
    let signals = |gap: usize| {
        let mut g = noise_grid(&mut Rng::new(7), 200, 256, 4, 1e-6);
        for r in (0..100).chain(100 + gap..200) {
            g.row_mut(r)[60..64].fill(1e-2);
        }
        not_empty(groups(&g, &GroupParams { kb: 256, thr: 1e-4, ..Default::default() }, &never).unwrap()).len()
    };
    assert_eq!((signals(2), signals(10)), (1, 2));
}

#[test]
fn limits() {
    // About a third of the noise cells are over the threshold.
    let g = noise_grid(&mut Rng::new(8), 300, 256, 4, 1e-4);
    let p = GroupParams { kb: 256, thr: 1e-4, max_runs: 1000, ..Default::default() };
    assert_eq!(groups(&g, &p, &never), Err(GroupError::TooManyCells));
    let p = GroupParams { max_runs: 16 << 20, ..p };
    assert_eq!(groups(&g, &p, &|| true), Err(GroupError::Cancelled));
}

#[test]
fn measurements() {
    // 10 rows x 10 bins, each cell 1e-2.
    let mut a = DetectGroup::default();
    for (r, k) in (10..20).flat_map(|r| (500..510).map(move |k| (r, k))) {
        a.add(r, k, 1e-2);
    }
    let mut one = DetectGroup::default();
    one.add(50, 100, 1.0);
    let s = Scale { center: 1e6, bin_hz: 1000.0, enbw: 2.0, noise_lin: 1e-4, row_time: &|r| 0.001 * r as f64 };
    let p = DetectParams::default();
    let (out, truncated) = measure(&[one, a.clone()], 1024, &s, &p);
    assert_eq!((out.len(), truncated), (1, false), "the one-cell group is left out");
    let d = out[0];
    near(d.t0, 0.010, 1e-12, "start");
    near(d.t1, 0.020, 1e-12, "end");
    near(d.f_lo, 987_500.0, 1e-6, "low edge");
    near(d.f_hi, 997_500.0, 1e-6, "high edge");
    near(d.f_center, 992_500.0, 1e-6, "center");
    // 10 cells of 1e-2 in each row, over an ENBW of 2 bins: 0.05.
    near(d.power_db, 10.0 * 0.05f64.log10(), 1e-9, "power");
    near(d.peak_db, -20.0, 1e-9, "peak");
    near(d.snr_db, 20.0, 1e-9, "SNR");
    assert_eq!(d.cells, 100);
    let wide = DetectParams { min_bw_hz: 20e3, ..p.clone() };
    assert!(measure(&[a.clone()], 1024, &s, &wide).0.is_empty(), "a minimum bandwidth");
    let c = DetectGroup { r0: 110, r1: 119, ..a.clone() };
    let (out, truncated) = measure(&[c, a], 1024, &s, &DetectParams { max_signals: 1, ..p });
    assert!(out.len() == 1 && truncated && out[0].t0 < 0.011, "the first signal in time, truncated");
}

#[test]
fn as_annotations() {
    let d1 = Detection {
        t0: 0.0100004, // sample 10000 at 1 MS/s
        t1: 0.0200004,
        f_lo: 99e6,
        f_hi: 99.5e6,
        f_center: 99.25e6,
        power_db: -20.0,
        snr_db: 30.0,
        ..Default::default()
    };
    let d2 = Detection { t0: 0.5, t1: 0.5, ..Default::default() };
    let a = annotations(&[d1, d2], 1e6);
    assert_eq!((a[0].start, a[0].count, a[0].band), (10000, Some(10000), Some((99e6, 99.5e6))));
    assert_eq!(a[0].label, "signal 1");
    assert_eq!(a[0].comment, "center 99.250000 MHz, power -20.0 dBFS, SNR 30.0 dB");
    assert_eq!((a[1].start, a[1].count), (500_000, Some(1)), "shorter than a sample: one sample");
}

#[test]
fn picture() {
    let mut g = DetectGrid { nfft: 2048, cell: vec![1e-6; 4096 * 2048] };
    g.row_mut(4095)[2047] = 1.0;
    let i = image(&g);
    assert_eq!((i.w, i.h), (2048, 1024));
    near(i.px[2047].into(), 0.0, 1e-6, "the last row's top bin is at the top right");
    near(i.px[0].into(), -60.0, 1e-6, "the noise");
    assert_eq!(image(&DetectGrid::default()), Image::default());
}
