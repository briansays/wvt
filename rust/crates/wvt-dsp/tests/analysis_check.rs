//! The checks of tools/analysis_check.cpp (issue #111): each kind of the Analysis
//! window on signals with known values. (The stages of the detection are in
//! detect_check, the FFT on many threads in engine_check.)
use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, FRAC_PI_4, PI, TAU};

use num_complex::Complex64;
use tempfile::TempDir;
use wvt_dsp::analysis::*;
use wvt_dsp::detect::Detection;
use wvt_dsp::engine::{never, Channel, Source};
use wvt_dsp::filter::window_enbw;
use wvt_dsp::Cf32;
use wvt_io::format::SampleFormat;
use wvt_io::meta::SigmfAnnotation;

mod common;
use common::{near, recording, Rng};

/// A recording of cf32 samples; the folder goes away with it.
struct Rec {
    src: Source,
    n: i64,
    _dir: TempDir,
}
fn rec(x: &[Cf32], fs: f64, fc: f64) -> Rec {
    let dir = tempfile::tempdir().unwrap();
    let src = recording(&dir.path().join("x.cf32"), x, SampleFormat::Cf32, fs, fc);
    Rec { src, n: x.len() as i64, _dir: dir }
}
impl Rec {
    fn req(&self, kind: AnaKind) -> AnaReq {
        AnaReq {
            kind,
            reg: AnaRegion { src: self.src.clone(), s1: self.n, ..Default::default() },
            ..Default::default()
        }
    }
}
fn run(r: &AnaReq) -> AnaRes {
    compute(r, &never, None).expect("not cancelled")
}
/// The result of a kind.
macro_rules! get {
    ($r:expr, $kind:ident) => {
        match $r.out {
            Ok(Output::$kind(v)) => v,
            o => panic!("{o:?}"),
        }
    };
}
fn error(r: &AnaReq) -> String {
    run(r).out.expect_err("an error")
}
fn narrow(v: Complex64) -> Cf32 {
    [v.re as f32, v.im as f32]
}
fn cis(cycles: f64) -> Complex64 {
    Complex64::cis(TAU * cycles)
}
fn noise(rng: &mut Rng, dev: f64) -> Complex64 {
    dev * Complex64::new(rng.normal(), rng.normal())
}
/// n samples at 1 MS/s, from their time.
fn wave(n: usize, mut f: impl FnMut(f64) -> Complex64) -> Vec<Cf32> {
    (0..n).map(|k| narrow(f(k as f64 / 1e6))).collect()
}
fn level(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

#[test]
fn measurements() {
    const FC: f64 = 100e6;
    let n = 1 << 20;
    // A carrier at +100 kHz with a DC offset, Q 0.5 dB over I and 3 degrees off, and noise 40 dB down.
    let (mut rng, a, ph) = (Rng::new(1), level(-6.0), 3f64.to_radians());
    let x = wave(n, |t| {
        let v = a * cis(100e3 * t);
        Complex64::new(v.re + 0.05, level(0.5) * (v.im * ph.cos() + v.re * ph.sin()))
            + noise(&mut rng, a * 0.01 * FRAC_1_SQRT_2)
    });
    let r = rec(&x, 1e6, FC);
    let m = get!(run(&r.req(AnaKind::Measure)), Measure);
    near(m.mean_db, -6.0, 0.3, "the mean power");
    near(m.carrier_hz, FC + 100e3, 5.0, "the carrier");
    near(m.dc_i, 0.05, 0.002, "DC I");
    near(m.dc_q, 0.0, 0.002, "DC Q");
    near(m.gain_imb_db, -0.5, 0.05, "the gain imbalance");
    near(m.phase_imb_deg, 3.0, 0.2, "the phase imbalance");
    assert!(m.papr_db < 3.0 && m.snr_db > 30.0, "PAPR {}, SNR {}", m.papr_db, m.snr_db);

    // A flat band of 201 tones, 1 kHz apart: the occupied bandwidth is about 200 kHz.
    // They repeat each ms.
    let phases: Vec<f64> = (0..201).map(|_| rng.uniform()).collect();
    let tone = |t: f64| phases.iter().zip(-100..).map(|(p, k)| 0.02 * cis(f64::from(k) * 1e3 * t + p)).sum();
    let one = wave(1000, tone);
    let x: Vec<Cf32> = one.iter().copied().cycle().take(n).collect();
    let r = rec(&x, 1e6, FC);
    let m = get!(run(&r.req(AnaKind::Measure)), Measure);
    near(m.obw_hz(), 200e3, 6e3, "99 % occupied bandwidth");
    near(m.centroid_hz, FC, 500.0, "the centroid");
    assert!(m.papr_db > 5.0, "PAPR of 201 tones {}", m.papr_db);
}

#[test]
fn spectrum() {
    let n = 1 << 21;
    let r = rec(&wave(n, |t| level(-10.0) * cis(50e3 * t) + level(-40.0) * cis(-200e3 * t)), 1e6, 0.0);
    let mut q = r.req(AnaKind::Spectrum);
    q.set_options("nfft=65536,band=40k:60k").unwrap();
    let s = get!(run(&q), Spectrum);
    let peak = |f0: f64| {
        let near = s.f.iter().zip(&s.avg_db).filter(|(f, _)| (*f - f0).abs() < 50.0);
        near.map(|(_, &d)| d).fold(-300.0, f64::max)
    };
    near(peak(50e3), -10.0, 1.0, "the tone at 50 kHz");
    near(peak(-200e3), -40.0, 1.0, "the tone at -200 kHz");
    let b = s.band.unwrap();
    near(b.db, -10.0, 0.1, "the power from 40 to 60 kHz");
    assert!(b.acpr_lo_db < -60.0 && b.acpr_hi_db < -60.0, "{b:?}");
    near(s.total_db, 10.0 * 0.1001f64.log10(), 0.1, "the total power");
    assert_eq!(s.averages, (n as i64 - 65536) / 32768 + 1);
    near(s.rbw_hz, 1.9 * 1e6 / 65536.0, 0.2 * 1e6 / 65536.0, "the RBW");
    assert!(s.density.is_none(), "no density when it is not asked for");
}

/// Issue #148: noise, at +300 kHz a carrier of -20 dBFS that goes to -50 dBFS for 2 % of the time.
#[test]
fn persistence() {
    const FC: f64 = 10e6;
    let mut rng = Rng::new(7);
    let mut k = 0;
    let x = wave(1 << 21, |t| {
        let at = k % 102_400;
        k += 1;
        let burst = if (51_200..52_224).contains(&at) { 0.01 } else { 0.0 }; // 1 % of the time
        let v = level(if at < 2048 { -50.0 } else { -20.0 }) * cis(300e3 * t);
        v + burst * cis(-300e3 * t) + noise(&mut rng, 1e-3)
    });
    let r = rec(&x, 1e6, FC);
    let mut q = r.req(AnaKind::Spectrum);
    q.set_options("nfft=256,overlap=0,density=1,density-step=0.5").unwrap();
    let s = get!(run(&q), Spectrum);
    let d = s.density.unwrap();
    assert_eq!((d.cols, d.step, d.ffts), (256, 0.5, s.averages as f64));
    near(d.f0, FC - 5e5 - 1e6 / 512.0, 1.0, "the lower edge");
    near(d.f1, FC + 5e5 - 1e6 / 512.0, 1.0, "the upper edge");
    let part = |c: usize, lo: f64, hi: f64| {
        let inside = |k: &usize| (lo..hi).contains(&(d.db0 + (*k as f64 + 0.5) * d.step));
        (0..d.levels).filter(inside).map(|k| f64::from(d.frac[k * d.cols + c])).sum::<f64>()
    };
    (0..d.cols).for_each(|c| near(part(c, -1e9, 1e9), 1.0, 1e-5, "a column adds up to 1"));
    let col = |f: f64| ((FC + f - d.f0) / (d.f1 - d.f0) * d.cols as f64) as usize;
    near(part(col(300e3), -58.0, -45.0), 0.02, 0.004, "2 % of the time at the low level");
    near(part(col(300e3), -30.0, -15.0), 0.98, 0.004, "98 % of the time at the high level");
    near(part(col(-300e3), -48.0, -38.0), 0.01, 0.003, "a burst of 1 %, 40 dB under the carrier");
    // Larger FFTs: pooled to DENSITY_COLS columns. The other results do not change.
    q.spectrum.nfft = 8192;
    let r = run(&q);
    assert!(r.report().contains("density_freq_hz,density_dbfs,fraction") && r.report_json().contains("\"density\""));
    let s = get!(r, Spectrum);
    assert_eq!((s.density.unwrap().cols, s.f.len()), (DENSITY_COLS, 8192));
    assert!(q.set_options("density-step=0").is_err());
}

#[test]
fn histograms() {
    let mut rng = Rng::new(3);
    let n = 1 << 20;
    let r = rec(&wave(n, |_| noise(&mut rng, FRAC_1_SQRT_2)), 1e6, 0.0);
    let h = get!(run(&r.req(AnaKind::Histogram)), Histogram);
    near(h.papr[0], 10.0 * 100f64.ln().log10(), 0.2, "the Gaussian CCDF at 1 %");
    near(h.papr[1], 10.0 * 1000f64.ln().log10(), 0.25, "at 0.1 %");
    let i = &h.h[HistQty::I as usize];
    near(i.stdev, FRAC_1_SQRT_2, 0.01, "the deviation of I");
    near(i.mean, 0.0, 0.005, "the mean of I");
    assert_eq!(h.h[HistQty::Pm as usize].counts.iter().sum::<f64>(), n as f64, "every sample is in the PM histogram");
}

/// QPSK with rectangular symbols of `sps` samples on a carrier offset, and the symbols.
fn qpsk(n: usize, off: f64, sps: usize, seed: u64) -> (Vec<Cf32>, Vec<usize>) {
    let mut rng = Rng::new(seed);
    let syms: Vec<usize> = (0..n.div_ceil(sps)).map(|_| rng.below(4)).collect();
    let at = |k: usize| {
        narrow(Complex64::from_polar(0.5, FRAC_PI_4 + syms[k / sps] as f64 * FRAC_PI_2) * cis(off * k as f64 / 1e6))
    };
    ((0..n).map(at).collect(), syms)
}

#[test]
fn constellation() {
    let r = rec(&qpsk(1 << 18, 7e3, 8, 5).0, 1e6, 0.0);
    let mut q = r.req(AnaKind::Constellation);
    (q.cons.symbol_rate, q.cons.symbol_t0) = (125e3, 0.5 / 125e3);
    let r = run(&q);
    let used = r.used;
    let c = get!(r, Constellation);
    near(c.removed_hz, 7e3, 5.0, "the removed offset");
    let far = |v: f64| v.abs() - FRAC_1_SQRT_2;
    let error: f64 = c.i.iter().zip(&c.q).map(|(&i, &q)| far(i).hypot(far(q))).sum();
    assert!(error / (c.i.len() as f64) < 0.05, "the points are on the 4 QPSK points: {error}");
    near(c.rms, 1.0, 0.01, "the normalized RMS");
    assert!(
        c.density.iter().map(|&v| f64::from(v)).sum::<f64>() > 0.99 * used as f64,
        "the density has all the points"
    );
}

/// Pulses of -6 dBFS at the times (s) `starts`, `width` long, at +1 MHz with a chirp of
/// `chirp` Hz over the pulse, and noise 40 dB down, at 10 MS/s.
fn pulse_train(n: usize, starts: impl Iterator<Item = f64>, width: f64, chirp: f64) -> Vec<Cf32> {
    let (mut rng, a) = (Rng::new(9), level(-6.0));
    let mut x: Vec<Complex64> = (0..n).map(|_| noise(&mut rng, 0.01 * a * FRAC_1_SQRT_2)).collect();
    for t0 in starts {
        let first = (t0 * 10e6).round() as usize;
        for (k, v) in x.iter_mut().enumerate().skip(first).take((width * 10e6).round() as usize) {
            let t = ((k - first) as f64 + 0.5) / 10e6;
            *v += a * cis((1e6 - chirp / 2.0) * t + chirp / width * t * t / 2.0);
        }
    }
    x.into_iter().map(narrow).collect()
}

#[test]
fn pulses() {
    const FC: f64 = 1e9;
    let every = |s: f64| (0..100).map(move |k| 20e-6 + f64::from(k) * s);
    let r = rec(&pulse_train(100_000, every(100e-6), 10e-6, 2e6), 10e6, FC);
    let q = r.req(AnaKind::Pulses);
    let p = get!(run(&q), Pulses);
    assert_eq!((p.pulses.len(), p.pri_groups.len()), (100, 1));
    let u = p.pulses[1];
    near(u.toa, 120e-6, 0.2e-6, "the TOA of the second pulse");
    near(u.width, 10e-6, 0.2e-6, "its width");
    near(u.pri, 100e-6, 0.05e-6, "its PRI");
    near(u.freq_hz, FC + 1e6, 30e3, "its frequency");
    near(u.chirp, 2e11, 2e10, "its chirp");
    near(u.peak_db, -6.0, 0.5, "its peak");
    assert!(u.rise < 0.3e-6 && p.pulses[0].pri.is_nan(), "{u:?}");
    near(p.duty, 0.1, 0.005, "the duty cycle");
    assert!(p.overlay_db.len() == 100 && !p.overlay_t.is_empty());

    // Stagger: 100, 130 us.
    let starts = (0..86).map(|k| 20e-6 + f64::from(k / 2) * 230e-6 + f64::from(k % 2) * 100e-6);
    let s = rec(&pulse_train(100_000, starts, 10e-6, 0.0), 10e6, FC);
    let g = get!(run(&s.req(AnaKind::Pulses)), Pulses).pri_groups;
    assert_eq!(g.len(), 2, "{g:?}");
    near(g[0], 100e-6, 0.1e-6, "the short PRI");
    near(g[1], 130e-6, 0.1e-6, "the long PRI");

    // Through the channel filter at the frequency of the pulses.
    let mut q = q;
    q.reg.chan = Some(Channel { offset: 1e6, bw: 3e6, ..Default::default() });
    let p = get!(run(&q), Pulses).pulses;
    assert_eq!(p.len(), 100);
    near(p[1].freq_hz, FC + 1e6, 30e3, "the absolute frequency");
}

#[test]
fn correlation() {
    // 20 pulses with a Barker 13 code of 10 us a chip, 1 ms apart, and noise 20 dB down.
    let code = [1.0, 1.0, 1.0, 1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, 1.0, -1.0, 1.0];
    let mut rng = Rng::new(4);
    let x = wave(20_000, |t| {
        let at = ((t * 1e6).round() as usize + 900) % 1000;
        noise(&mut rng, 0.05 * FRAC_1_SQRT_2) + code.get(at / 10).map_or(0.0, |c| 0.5 * c)
    });
    let r = rec(&x, 1e6, 0.0);
    let mut q = r.req(AnaKind::Correlation);
    let a = get!(run(&q), Autocorrelation);
    assert!(a.peaks.iter().any(|p| (p.x - 1e-3).abs() < 2e-6), "a peak at the PRI: {:?}", a.peaks);
    // The first pulse as the template.
    q.corr = CorrelationParams { search: true, template: (100, 230), range: (0, r.n), threshold: 0.7, ..q.corr };
    let h = get!(run(&q), Search).unwrap().hits;
    assert_eq!(h.len(), 20);
    h.iter().enumerate().for_each(|(i, h)| near(h.x, 100e-6 + i as f64 * 1e-3, 1.5e-6, "a hit"));
    assert!(h[0].v > 0.95, "the template's own hit: {}", h[0].v);
    q.corr.template.1 = 200_100;
    let r = run(&q);
    assert!(r.report().contains("# error: The template has more than 131072 samples."));
    assert!(r.report_json().contains("\"error\": \"The template has more"));
    assert!(get!(r, Search).is_err());
}

/// 2-FSK with a continuous phase, 8 samples a symbol: `bits` at +-dev Hz.
fn fsk(bits: &[u8], dev: f64) -> Vec<Cf32> {
    let mut ph = 0.0;
    let at = |k: usize| {
        ph += if bits[k / 8] == 1 { dev } else { -dev } / 1e6;
        narrow(0.5 * cis(ph))
    };
    (0..bits.len() * 8).map(at).collect()
}
fn random_bits(n: usize, seed: u64) -> Vec<u8> {
    let mut rng = Rng::new(seed);
    (0..n).map(|_| rng.bit().into()).collect()
}

#[test]
fn symbol_clock() {
    let r = rec(&fsk(&random_bits(1 << 15, 11), 50e3), 1e6, 0.0);
    let s = get!(run(&r.req(AnaKind::Symbols)), Symbols);
    near(s.est_rate, 125e3, 50.0, "the rate of 2-FSK");
    // The symbols are samples 8 k to 8 k + 7: the centers are at 8 k + 3.5.
    near((s.est_t0 * 125e3).rem_euclid(1.0), 3.5 / 8.0, 0.04, "the symbol centers");
    let good = s.sym_v.iter().filter(|v| (v.abs() - 50e3).abs() < 5e3).count();
    assert!(good as f64 > 0.98 * s.sym_v.len() as f64, "FM at the symbol centers is +-50 kHz: {good}");
    assert!(s.eye.unwrap().counts.iter().sum::<f32>() > 0.0);

    // QPSK on a 7 kHz offset: x^4 shows 4 x 7 kHz.
    let r = rec(&qpsk(1 << 18, 7e3, 8, 5).0, 1e6, 0.0);
    let s = get!(run(&r.req(AnaKind::Symbols)), Symbols);
    near(s.power_carrier_hz, 7e3, 10.0, "the x^4 carrier");
    near(s.est_rate, 125e3, 50.0, "the rate of QPSK");
    assert!(s.power.db > 20.0, "the x^4 line is {} dB over the median", s.power.db);
}

#[test]
fn cyclostationary() {
    // BPSK with rectangular symbols has cyclic features at multiples of the symbol rate.
    let bits = random_bits(1 << 14, 9);
    let mut rng = Rng::new(10);
    let x: Vec<Cf32> =
        (0..1 << 17).map(|k| narrow(noise(&mut rng, 0.05) + if bits[k / 8] == 1 { 0.5 } else { -0.5 })).collect();
    let r = rec(&x, 1e6, 0.0);
    let mut q = r.req(AnaKind::Cyclo);
    q.cyclo.max_p = 512;
    let c = get!(run(&q), Cyclo);
    assert!(c.image.w > 0 && c.image.px.len() == c.image.w * c.image.h);
    let tol = 2.0 * 1e6 / (c.l * c.p) as f64;
    assert!(c.peaks.iter().take(3).any(|p| (p.x - 125e3).abs() < tol), "{:?}", c.peaks);
    q.reg.s1 = 100;
    assert!(error(&q).contains("too short"));
}

/// The best match of the bits in the sent ones, up to 4 symbols apart.
fn matching(got: &[u8], sent: &[u8], per_symbol: i64) -> f64 {
    let at = |off: i64| {
        let pairs = got.iter().zip(off..).filter_map(|(g, j)| Some((g, sent.get(usize::try_from(j).ok()?)?)));
        let (n, same) = pairs.fold((0, 0), |(n, s), (a, b)| (n + 1, s + i32::from(a == b)));
        if n > 100 {
            f64::from(same) / f64::from(n)
        } else {
            0.0
        }
    };
    (-4 * per_symbol..=4 * per_symbol).map(at).fold(0.0, f64::max)
}

#[test]
fn demodulation() {
    let bits = random_bits(1 << 14, 21);
    let r = rec(&fsk(&bits, 40e3), 1e6, 0.0);
    let d = get!(run(&r.req(AnaKind::Demod)), Demod);
    near(d.rate, 125e3, 50.0, "the rate of 2-FSK");
    assert!(matching(&d.bits, &bits, 1) > 0.999);

    // QPSK on a carrier offset: the differential bits do not depend on the phase ambiguity.
    let (x, syms) = qpsk(1 << 17, 3e3, 8, 33);
    let r = rec(&x, 1e6, 0.0);
    let mut q = r.req(AnaKind::Demod);
    q.set_options("mode=qpsk,differential=1").unwrap();
    let d = get!(run(&q), Demod);
    let gray = [[0, 0], [0, 1], [1, 1], [1, 0]];
    let sent: Vec<u8> = syms.windows(2).flat_map(|w| gray[(w[1] + 4 - w[0]) % 4]).collect();
    near(d.carrier_hz, 3e3, 10.0, "the carrier of QPSK");
    assert!(matching(&d.bits, &sent, 2) > 0.999 && d.first_bit_symbol == 1);

    let bits = random_bits(13_108, 22);
    let mut rng = Rng::new(23);
    let x: Vec<Cf32> = (0..1 << 17).map(|k| narrow(noise(&mut rng, 0.01) + 0.5 * f64::from(bits[k / 10]))).collect();
    let r = rec(&x, 1e6, 0.0);
    let mut q = r.req(AnaKind::Demod);
    q.digital.mode = DemodMode::Ook;
    let d = get!(run(&q), Demod);
    near(d.rate, 100e3, 50.0, "the rate of OOK");
    assert!(matching(&d.bits, &bits, 1) > 0.999);
}

/// Issue #149, by hand: symbols on their ideal points, too far out, and turned.
#[test]
fn error_vectors() {
    let s = 2f32.sqrt();
    let e = symbol_error(&[s, -s, -s], &[s, s, -s], 2).unwrap();
    near(e.scale, 2.0, 1e-6, "the scale");
    assert!(e.evm_rms < 1e-6 && !e.unsure, "no error: {e:?}");
    let (mut i, mut q) = (vec![s; 1000], vec![s; 1000]);
    (i[500], q[500]) = (1.1 * s, 1.1 * s);
    let turned = Complex64::from_polar(2.0, FRAC_PI_4 + 0.1);
    (i[600], q[600]) = (turned.re as f32, turned.im as f32);
    let e = symbol_error(&i, &q, 2).unwrap();
    let is = |k: usize, evm: f64, mag: f64, ph: f64| {
        near(e.evm[k].into(), evm, 2e-3, "EVM");
        near(e.mag[k].into(), mag, 2e-3, "the magnitude error");
        near(e.ph[k].into(), ph, 1e-5, "the phase error");
    };
    is(500, 0.1, 0.1, 0.0);
    is(600, 0.1, 0.0, 0.1);
    assert_eq!(symbol_error(&[], &[], 2), None);
}

/// Demodulated at 200 kBd: 5 samples in a symbol, so that the center is on a sample.
fn demod(x: &[Cf32], mode: DemodMode) -> (DigitalRes, SymbolError) {
    let r = rec(x, 1e6, 0.0);
    let mut q = r.req(AnaKind::Demod);
    (q.digital.mode, q.digital.rate) = (mode, 200e3);
    let d = get!(run(&q), Demod);
    let e = d.error.clone().unwrap();
    (d, e)
}
fn noisy(x: &mut [Cf32], snr_db: f64) {
    let mut rng = Rng::new(4);
    for v in x {
        let w = noise(&mut rng, 0.5 * level(-snr_db) * FRAC_1_SQRT_2);
        *v = [v[0] + w.re as f32, v[1] + w.im as f32];
    }
}

#[test]
fn evm() {
    const N: usize = 1 << 18;
    for snr in [30.0, 20.0, 14.0] {
        let mut x = qpsk(N, 3e3, 5, 5).0;
        noisy(&mut x, snr);
        let e = demod(&x, DemodMode::Qpsk).1;
        near(e.evm_db(), -snr, 0.7, "the EVM is the SNR");
        assert!(!e.unsure);
        // Half of the noise is radial, half of it is tangential.
        near(e.mag_rms, e.evm_rms * FRAC_1_SQRT_2, 0.08 * e.evm_rms, "the magnitude error");
        near(e.ph_rms, e.evm_rms * FRAC_1_SQRT_2, 0.08 * e.evm_rms, "the phase error");
    }
    let mut x = qpsk(N, 0.0, 5, 5).0;
    noisy(&mut x, 4.0);
    assert!(demod(&x, DemodMode::Qpsk).1.unsure, "an SNR of 4 dB: the decisions are not sure");
    // The square of QPSK is a BPSK signal.
    let square = |v: Cf32| {
        let z = Complex64::new(v[0].into(), v[1].into());
        narrow(z * z * 2.0)
    };
    let mut x: Vec<Cf32> = qpsk(N, 1e3, 5, 5).0.into_iter().map(square).collect();
    noisy(&mut x, 20.0);
    near(demod(&x, DemodMode::Bpsk).1.evm_db(), -20.0, 0.7, "BPSK at an SNR of 20 dB");
}

#[test]
fn evm_finds_the_cause() {
    const N: usize = 1 << 18;
    let changed = |f: &dyn Fn(f64, Complex64) -> Complex64| -> Vec<Cf32> {
        let x = qpsk(N, 0.0, 5, 5).0;
        let at = |(k, v): (usize, &Cf32)| narrow(f(k as f64 / 1e6, Complex64::new(v[0].into(), v[1].into())));
        x.iter().enumerate().map(at).collect()
    };
    // A phase modulation of 5 degrees peak, 50 periods in each block of the carrier recovery.
    let x = changed(&|t, v| v * Complex64::cis(5f64.to_radians() * (TAU * 39e3 * t).sin()));
    let e = demod(&x, DemodMode::Qpsk).1;
    near(e.ph_rms.to_degrees(), 5.0 * FRAC_1_SQRT_2, 0.25, "the phase error");
    assert!(e.mag_rms < 0.01);

    // Interference for 0.5 ms at 0.1 s: the errors are there, and only there.
    let during = 0.1..0.1005;
    let x = changed(&|t, v| if during.contains(&t) { v + 0.15 * cis(30e3 * t) } else { v });
    let (d, e) = demod(&x, DemodMode::Qpsk);
    assert!(during.contains(&d.sym_t[e.peak_at]), "the worst symbol is at {} s", d.sym_t[e.peak_at]);
    let (inside, outside): (Vec<_>, Vec<_>) = d.sym_t.iter().zip(&e.evm).partition(|(t, _)| during.contains(t));
    let mean = |v: &[(&f64, &f32)]| v.iter().map(|(_, &e)| f64::from(e)).sum::<f64>() / v.len() as f64;
    near(mean(&inside), 0.3, 0.05, "the EVM in it");
    assert!(mean(&outside) < 0.02);

    // The reports, with the table and without it.
    let r = rec(&x, 1e6, 0.0);
    let mut q = r.req(AnaKind::Demod);
    q.set_options("mode=qpsk,rate=200k").unwrap();
    assert!(!run(&q).report().contains("time_s,i,q"));
    q.set_options("table=1").unwrap();
    let r = run(&q);
    let (csv, js) = (r.report(), r.report_json());
    assert!(csv.contains("# evm_rms_pct=") && csv.contains("time_s,i,q,evm_pct"));
    assert!(js.contains("\"evm_rms_pct\"") && js.contains("\"phase_error_deg\""));
}

/// A filtered signal (raised cosine, 0.35) with 4 samples in a symbol, whose centers are
/// between the samples: the interpolation must not add an error.
#[test]
fn evm_of_a_filtered_signal() {
    let (sps, count) = (4, 20_000);
    let mut rng = Rng::new(8);
    let syms: Vec<Complex64> =
        (0..count).map(|_| Complex64::from_polar(0.5, FRAC_PI_4 + FRAC_PI_2 * rng.below(4) as f64)).collect();
    let shape = |u: f64| {
        let c = 1.0 - 4.0 * 0.35 * 0.35 * u * u;
        let sinc = if u.abs() < 1e-9 { 1.0 } else { (PI * u).sin() / (PI * u) };
        sinc * if c.abs() < 1e-9 { FRAC_PI_4 } else { (PI * 0.35 * u).cos() / c }
    };
    let at = |k: usize| {
        let at = (k as f64 - 1.5) / f64::from(sps);
        let m = at.floor() as i64;
        let near = (m - 12).max(0)..(m + 14).min(count);
        narrow(near.map(|m| syms[m as usize] * shape(at - m as f64)).sum())
    };
    let x: Vec<Cf32> = (0..count as usize * sps as usize).map(at).collect();
    let r = rec(&x, 1e6, 0.0);
    let mut q = r.req(AnaKind::Demod);
    q.digital.mode = DemodMode::Qpsk;
    let d = get!(run(&q), Demod);
    near(d.rate, 250e3, 5.0, "the rate");
    let evm = d.error.unwrap().evm_rms;
    assert!(evm < 0.03, "its EVM {evm}");
}

/// Issue #151: the repeat length, the patterns and the rows.
#[test]
fn bit_raster() {
    // Frames of 96 bits: a preamble of 16 (1010...), the sync word 0x2dd4, a
    // counter of 8 bits, and 56 random bits.
    let sync = parse_bit_pattern(b"0x2dd4").unwrap();
    assert!(sync.len() == 16 && sync[2..4] == [1, 0]);
    let mut rng = Rng::new(151);
    let mut frames = |count: usize| -> Vec<u8> {
        let mut b = Vec::new();
        for f in 0..count {
            b.extend((0..16).map(|k| 1 - k % 2));
            b.extend(&sync);
            b.extend((0..8).rev().map(|k| (f >> k & 1) as u8));
            b.extend((0..56).map(|_| u8::from(rng.bit())));
        }
        b
    };
    let (bits, few) = (frames(3000), frames(200));
    let per = bit_periods(&bits, 8, 4096, 8);
    // 32 of 96 bits are the same in each frame, and the counter's upper bits most of the time.
    assert!(per[0].len == 96 && (0.33..0.5).contains(&per[0].score), "{per:?}");
    assert!(per[1..].iter().all(|p| p.len % 96 != 0), "no multiple of 96");
    assert!(bit_periods(&random_bits(200_000, 2), 8, 4096, 8).is_empty());
    assert!(bit_periods(&[1; 5000], 8, 4096, 8).is_empty());

    assert_eq!(parse_bit_pattern(b" 01 10_1"), Some(vec![0, 1, 1, 0, 1]));
    assert_eq!((parse_bit_pattern(b"012"), parse_bit_pattern(b"0xg")), (None, None));
    let hits = find_bits(&bits, &sync, false, 100_000);
    assert!(hits.iter().filter(|&h| h % 96 == 16).count() == 3000 && hits.len() < 3010);
    let inverted: Vec<u8> = bits.iter().map(|b| b ^ 1).collect();
    assert_eq!(find_bits(&inverted, &sync, true, 100_000), hits);
    assert_eq!(find_bits(&bits, &sync, false, 5).len(), 5);

    assert_eq!(bit_rows(20, 8, 3, None), [-5..3, 3..11, 11..19, 19..20]);
    assert_eq!(bit_rows(20, 8, -3, None), [-3..5, 5..13, 13..20]);
    assert_eq!(bit_rows(36, 8, -1, Some(&[5, 9, 30])), [4..8, 8..16, 29..36], "rows 1 bit before each start");
    assert!(bit_rows(36, 0, 0, None).is_empty() && bit_rows(0, 8, 0, None).is_empty());

    // Through the demodulator.
    let r = rec(&fsk(&few, 40e3), 1e6, 0.0);
    let r = run(&r.req(AnaKind::Demod));
    assert!(r.report().contains("# repeats (bits:score) 96:"));
    assert!(r.report_json().contains("\"repeats\": [\n      {\"bits\": 96, \"score\": "));
}

/// Issue #150. A random walk of the phase: L(f) = linewidth / (2 pi f^2).
#[test]
fn phase_noise_of_a_linewidth() {
    const FC: f64 = 100e6;
    let mut rng = Rng::new(6);
    let step = (TAU * 10.0 / 1e6).sqrt();
    let mut ph = 0.0;
    let x = wave(1 << 22, |t| {
        ph += step * rng.normal();
        0.5 * cis(12345.6 * t) * Complex64::cis(ph)
    });
    let r = rec(&x, 1e6, FC);
    let o = get!(run(&r.req(AnaKind::PhaseNoise)), PhaseNoise);
    near(o.carrier_hz, FC + 12345.6, 30.0, "the carrier");
    let want = |f: f64| 10.0 * (10.0 / (TAU * f * f)).log10();
    let off: Vec<f64> =
        o.f.iter().zip(&o.l).filter(|(f, _)| (100.0..=50e3).contains(*f)).map(|(&f, l)| l - want(f)).collect();
    assert!(off.len() > 45 && off.iter().all(|d| d.abs() < 2.0), "{off:?}");
    near(off.iter().sum::<f64>() / off.len() as f64, 0.0, 0.3, "the mean error of the curve");
    let decades = o.decades.iter().filter(|d| (999.0..10_001.0).contains(&d.f));
    assert_eq!(decades.map(|d| near(d.dbc, want(d.f), 1.0, "a decade")).count(), 2);
    assert!(o.spurs.is_empty(), "no false spurs: {:?}", o.spurs);
}

/// White phase noise of 0.02 rad, a phase modulation of 0.01 rad peak at 12.5 kHz
/// (-46.02 dBc) and one of 0.001 rad at 777 Hz (-66.02 dBc), and a drift of 50 Hz/s.
#[test]
fn phase_noise_with_spurs() {
    const FC: f64 = 100e6;
    let n = 1 << 22;
    let mut rng = Rng::new(12);
    let mut sum = 0.0;
    let x = wave(n, |t| {
        let ph = 0.02 * rng.normal() + 0.01 * (TAU * 12.5e3 * t).sin() + 0.001 * (TAU * 777.0 * t).sin();
        sum += ph * ph;
        0.5 * Complex64::cis(ph) * cis(-40e3 * t + 25.0 * t * t)
    });
    let rms = (sum / n as f64).sqrt();
    let r = rec(&x, 1e6, FC);
    let mut q = r.req(AnaKind::PhaseNoise);
    let o = get!(run(&q), PhaseNoise);
    near(o.drift, 50.0, 0.1, "the drift");
    assert_eq!(o.spurs.len(), 2, "{:?}", o.spurs);
    for (s, (f, tol, dbc, db_tol)) in o.spurs.iter().zip([(777.0, 0.5, -66.02, 0.5), (12500.0, 5.0, -46.02, 0.2)]) {
        near(s.f, f, tol, "the offset of a spur");
        near(s.dbc, dbc, db_tol, "the level of a spur");
    }
    // White phase noise: L = sigma^2 / rate. The spurs are not in the curve.
    let want = 10.0 * (0.02f64 * 0.02 / 1e6).log10();
    o.f.iter().zip(&o.l).filter(|(f, _)| **f > 300.0).for_each(|(_, &l)| near(l, want, 1.0, "the curve"));
    near(o.rms_rad, rms, 0.02 * rms, "the integrated phase error");
    near(o.jitter_s, rms / (TAU * (FC - 40e3)), 1e-12, "the jitter");
    assert_eq!(o.warn, "");

    q.set_options("offsets=10k:20k,per-decade=10").unwrap();
    let r2 = run(&q);
    let (csv, js) = (r2.report(), r2.report_json());
    assert!(csv.contains("offset_hz,dbc_per_hz") && csv.contains("spur_offset_hz,dbc"));
    assert!(js.contains("\"phase_error_rms_deg\"") && js.contains("\"spurs\""));
    let part = (0.02f64 * 0.02 * 2.0 * 10e3 / 1e6 + 0.01 * 0.01 / 2.0).sqrt();
    near(get!(r2, PhaseNoise).rms_rad, part, 2e-4, "from 10 to 20 kHz");
    assert!(q.set_options("offsets=20k:10k").is_err());

    // In a channel: the same level, up to the edge of the channel.
    let mut q = r.req(AnaKind::PhaseNoise);
    q.reg.chan = Some(Channel { offset: -40e3, bw: 100e3, ..Default::default() });
    let o = get!(run(&q), PhaseNoise);
    assert!(o.range.1 <= 50e3 && o.spurs.len() == 2, "{:?} {:?}", o.range, o.spurs);
    o.decades.iter().filter(|d| d.f > 900.0).for_each(|d| near(d.dbc, want, 1.0, "a decade in the channel"));
}

#[test]
fn phase_noise_of_other_signals() {
    let x = qpsk(1 << 18, 3e3, 8, 5).0;
    let noise = |fc: f64| get!(run(&rec(&x, 1e6, fc).req(AnaKind::PhaseNoise)), PhaseNoise);
    assert!(!noise(0.0).warn.is_empty(), "QPSK gives a warning");
    assert!(noise(-100e6).jitter_s.is_nan(), "no jitter without a carrier frequency");
    let zeros = rec(&[[0.0; 2]; 4096], 1e6, 0.0);
    let mut q = zeros.req(AnaKind::PhaseNoise);
    assert!(error(&q).contains("no signal"));
    q.reg.s1 = 500;
    assert!(error(&q).contains("too short"));
}

// Issue #152: a coherent pulse train with two echoes, 10 MS/s at 1 GHz.
const RD_FS: f64 = 10e6;
const RD_FC: f64 = 1e9;
const PRI: usize = 1000;
const WIDTH: usize = 20;
/// Delay (samples), dB, Hz.
const ECHOES: [(usize, f64, f64); 3] = [(0, 0.0, 0.0), (200, -20.0, 1250.0), (473, -30.0, -3125.0)];

fn train(starts: &[usize]) -> Rec {
    let mut rng = Rng::new(152);
    let mut x: Vec<Complex64> = (0..starts[starts.len() - 1] + 2 * PRI).map(|_| noise(&mut rng, 0.002)).collect();
    for s in starts {
        for (delay, db, hz) in ECHOES {
            for (k, v) in x.iter_mut().enumerate().skip(s + delay).take(WIDTH) {
                *v += 0.5 * level(db) * cis(hz * k as f64 / RD_FS);
            }
        }
    }
    rec(&x.into_iter().map(narrow).collect::<Vec<_>>(), RD_FS, RD_FC)
}
fn regular() -> Vec<usize> {
    (0..64).map(|k| 300 + k * PRI).collect()
}
fn nearest(d: &RangeDopplerRes, delay: f64, hz: f64) -> Option<&RdPoint> {
    let close = |p: &&RdPoint| (p.delay_s - delay).abs() < 1e-6 && (p.doppler_hz - hz).abs() < 200.0;
    d.points.iter().filter(close).max_by(|a, b| a.db.total_cmp(&b.db))
}

#[test]
fn range_doppler() {
    let r = train(&regular());
    let map = |set: &dyn Fn(&mut RangeDopplerParams)| {
        let mut q = r.req(AnaKind::RangeDoppler);
        set(&mut q.rdop);
        run(&q)
    };
    let check = |what: &str, d: &RangeDopplerRes, echoes: &[(usize, f64, f64)], db_tol: f64, delay_tol: f64| {
        for &(delay, db, hz) in echoes {
            let t = delay as f64 / RD_FS;
            let p = nearest(d, t, hz).unwrap_or_else(|| panic!("{what}: no point at {t} s, {hz} Hz"));
            near(p.delay_s, t, delay_tol, what);
            near(p.doppler_hz, hz, 10.0, what);
            near(p.db, db, db_tol, what);
        }
    };
    let res = map(&|_| {});
    let (csv, js) = (res.report(), res.report_json());
    let d = get!(res, RangeDoppler);
    // 64 direct pulses and their echoes (the echo at -20 dB is over the threshold).
    assert!(d.pulses == 64 && d.pulses_found > 64 && d.weaker == d.pulses_found - 64 && d.warn.is_empty(), "{d:?}");
    near(d.pri, 100e-6, 1e-10, "the PRI");
    near(d.prf, 10e3, 1e-3, "the PRF");
    check("the mean as the reference", &d, &ECHOES, 0.5, 0.05e-6);
    assert_eq!(d.points.len(), 3);
    let p = nearest(&d, 20e-6, 1250.0).unwrap();
    near(p.range_m, LIGHT_SPEED * 20e-6 / 2.0, 8.0, "the range");
    near(p.speed_mps, 1250.0 * LIGHT_SPEED / (2.0 * RD_FC), 0.5, "the speed");
    near(d.floor_db, -76.0, 6.0, "the floor");
    assert!(csv.contains("\ndelay_s,range_m,doppler_hz,speed_mps,db\n"));
    assert!(csv.contains(&format!("# pulses=64 of {} pri_s=", d.pulses_found)));
    assert!(js.contains("\"points\": [\n      {\"delay_s\": ") && js.contains("\"unambiguous_range_m\": "));

    let d = get!(map(&|p| p.remove_zero = true), RangeDoppler);
    check("zero Doppler removed", &d, &ECHOES[1..], 0.5, 0.05e-6);
    assert!(!d.points.iter().any(|p| p.doppler_hz.abs() < 100.0 && p.db > -50.0));
    let d = get!(map(&|p| (p.reference, p.ref_pulse) = (RdRef::Pulse, 7)), RangeDoppler);
    check("pulse 7 as the reference", &d, &ECHOES, 0.5, 0.05e-6);
    let first = 300 + 5 * PRI as i64;
    let template = (first, first + WIDTH as i64);
    let d = get!(map(&|p| (p.reference, p.template) = (RdRef::Template, template)), RangeDoppler);
    // The template starts half a sample after the 50 % edge, which is delay 0.
    check("a template", &d, &ECHOES, 0.5, 0.1e-6);
    let d = get!(map(&|p| p.pulses = 16), RangeDoppler);
    assert_eq!(d.pulses, 16);
    near(d.doppler_step, 10e3 / 64.0, 1e-3, "64 bins at least");
    check("16 pulses", &d, &ECHOES, 0.8, 0.05e-6);
}

#[test]
fn range_doppler_refuses() {
    let refused = |starts: &[usize], gaps: &[i64], want: &str| {
        let r = train(starts);
        let mut q = r.req(AnaKind::RangeDoppler);
        q.rdop.gaps = gaps.to_vec();
        let e = error(&q);
        assert!(e.contains(want), "{e}");
    };
    let stagger: Vec<usize> = (0..40).map(|k| 300 + k / 2 * 2200 + k % 2 * 1000).collect();
    refused(&stagger, &[], "not fixed");
    let mut missing = regular();
    missing.remove(10);
    refused(&missing, &[], "missing");
    refused(&regular(), &[20_800], "gap at");
    refused(&[300, 1300, 2300], &[], "needs 4");
    let mut jitter = regular();
    jitter[30] += 7;
    refused(&jitter, &[], "fit a fixed PRI");
    let note = |start, comment: &str| SigmfAnnotation { start, comment: comment.into(), ..Default::default() };
    assert_eq!(recording_gaps(&[note(1234, "100 samples dropped: overflow"), note(99, "a burst")]), [1234]);
}

#[test]
fn detection() {
    // Noise of -50 dBFS, a tone at +200 kHz all the time, a 40 kHz band at -150 kHz from
    // 0.2 to 0.5 s, a 10 ms tone at +350 kHz at 0.7 s, and a chirp that crosses the tone.
    const FC: f64 = 100e6;
    let n = 1 << 20;
    let mut rng = Rng::new(11);
    let phases: Vec<f64> = (0..41).map(|_| rng.uniform()).collect();
    // 1 from a to b, with 1 ms raised-cosine edges.
    let gate = |t: f64, a: f64, b: f64| {
        let e = ((t - a).min(b - t) / 1e-3 + 1.0).clamp(0.0, 1.0);
        0.5 - 0.5 * (PI * e).cos()
    };
    let x = wave(n, |t| {
        let mut v = noise(&mut rng, 0.5e-5f64.sqrt()) + 0.1 * cis(200e3 * t);
        let g = gate(t, 0.2, 0.5);
        if g > 0.0 {
            let tone = |(i, p): (i32, &f64)| 0.003 * cis((-150e3 + f64::from(i) * 1e3) * t + p);
            v += g * (-20..).zip(&phases).map(tone).sum::<Complex64>();
        }
        v += gate(t, 0.7, 0.71) * 0.03 * cis(350e3 * t);
        if (0.75..0.95).contains(&t) {
            let u = t - 0.75;
            v += 0.01 * cis(-450e3 * u + 0.5 * 4.5e6 * u * u);
        }
        v
    });
    let r = rec(&x, 1e6, FC);
    let mut q = r.req(AnaKind::Detect);
    let res = run(&q);
    assert!(res.report().contains("start_s,stop_s,duration_s,center_hz"));
    let d = get!(res, Detect);
    let noise = 10.0 * (1e-5 * window_enbw(q.detect.window, 1024) / 1024.0).log10();
    near(d.noise_db, noise, 1.0, "the noise floor in a bin");
    // The chirp is cut where it crosses the tone; the tone is one signal.
    let of_chirp = |u: &Detection| u.t0 >= 0.74 && u.t1 <= 0.96;
    let pieces = d.signals.iter().filter(|u| of_chirp(u) && u.bw() > 50e3).count();
    assert!((1..=3).contains(&pieces) && d.signals.len() == pieces + 3, "{:?}", d.signals);
    let at = |f: f64| *d.signals.iter().find(|u| (u.f_center - FC - f).abs() < 3e3).expect("a signal there");
    let (tone, band, burst) = (at(200e3), at(-150e3), at(350e3));
    assert!(tone.t0 < 0.005 && tone.t1 > n as f64 / 1e6 - 0.005 && tone.bw() < 12e3, "{tone:?}");
    near(tone.power_db, -20.0, 1.0, "the power of the tone");
    near(band.t0, 0.2, 0.005, "the start of the band");
    near(band.t1, 0.5, 0.005, "its end");
    near(band.bw(), 44e3, 8e3, "its width");
    near(burst.t0, 0.7, 0.004, "the burst");
    near(burst.duration(), 0.01, 0.006, "its length");
    assert!(d.image.w > 0 && d.image.px.len() == d.image.w * d.image.h);

    q.detect.min_dur_s = 0.05;
    let long = get!(run(&q), Detect).signals;
    assert!(long.iter().all(|u| (u.f_center - FC - 350e3).abs() > 2e3), "a minimum duration leaves out the burst");
    q.detect.min_dur_s = 0.0;
    // Through the channel filter at the tone: only the tone (and the chirp, where it passes).
    q.reg.chan = Some(Channel { offset: 200e3, bw: 100e3, ..Default::default() });
    let d = get!(run(&q), Detect).signals;
    let left: Vec<&Detection> = d.iter().filter(|u| !of_chirp(u)).collect();
    assert_eq!(left.len(), 1, "{left:?}");
    near(left[0].f_center, FC + 200e3, 1e3, "the tone");
}

/// From a detection to the other kinds (issue #121): a pulse train and an FSK burst on two
/// frequencies. Each one is analyzed alone in the region of its detection.
#[test]
fn detection_then_other_kinds() {
    const FS: f64 = 2e6;
    const FC: f64 = 50e6;
    let n = 2_000_000;
    let sent = random_bits(1001, 13);
    let mut rng = Rng::new(12);
    let mut ph = 0.0;
    let at = |i: usize| {
        let t = i as f64 / FS;
        let mut s = noise(&mut rng, 0.001);
        // 20 pulses of 1 ms, 2.5 ms apart, from 0.1 s, at -500 kHz.
        if (0.1..0.15).contains(&t) && (t - 0.1) % 2.5e-3 < 1e-3 {
            s += 0.1 * cis(-500e3 * t);
        }
        // FSK at 10 kBd, +-20 kHz, 0.3 s to 0.4 s, at +400 kHz.
        if (0.3..0.4).contains(&t) {
            let bit = sent[((t - 0.3) * 10e3) as usize];
            ph += (400e3 + if bit == 1 { 20e3 } else { -20e3 }) / FS;
            s += 0.1 * cis(ph);
        }
        narrow(s)
    };
    let r = rec(&(0..n).map(at).collect::<Vec<_>>(), FS, FC);
    let mut q = r.req(AnaKind::Detect);
    q.detect.gap_s = 5e-3; // the pulses join into one signal
    let d = get!(run(&q), Detect);
    let find = |f: f64, tol: f64, long: f64| {
        *d.signals.iter().find(|u| (u.f_center - FC - f).abs() < tol && u.duration() > long).expect("detected")
    };
    let (pulses, fsk) = (find(-500e3, 5e3, 0.04), find(400e3, 10e3, 0.09));
    let on = |u: &Detection, kind| {
        let reg = detect_region(&q.reg, &d, u, kind, (0, r.n));
        let req = AnaReq { reg, ..r.req(kind) };
        (req.reg.s0, req.reg.s1, run(&req))
    };
    let (s0, s1, p) = on(&pulses, AnaKind::Pulses);
    assert!(s0 < 200_000 && s1 > 297_000, "a margin at both ends: {s0} {s1}");
    // With some noise, the ringing of the channel filter 2 us from an edge counts as a
    // pulse too (22 dB down), as in C++: only the real ones here.
    let p = get!(p, Pulses).pulses;
    let p: Vec<&Pulse> = p.iter().filter(|u| u.peak_db > -25.0).collect();
    assert_eq!(p.len(), 20);
    p.windows(2).for_each(|w| near(w[1].toa - w[0].toa, 2.5e-3, 1e-5, "the PRI"));
    p.iter().for_each(|u| near(u.width, 1e-3, 2e-5, "the width"));
    near(get!(on(&fsk, AnaKind::Symbols).2, Symbols).rate, 10e3, 20.0, "the symbol rate");
    // The bits that were sent, at the offset that fits best (the region can start in a symbol).
    let got = get!(on(&fsk, AnaKind::Demod).2, Demod).bits;
    assert!(matching(&got, &sent[..1000], 3) > 0.99);
    // The region stays in the segment, and the channel in the file's band.
    let wide = Detection { f_lo: FC - 1e6, f_hi: FC + 1e6, ..fsk };
    let c = detect_region(&q.reg, &d, &wide, AnaKind::Pulses, (610_000, 700_000));
    assert_eq!((c.s0, c.s1, c.chan.unwrap().bw), (610_000, 700_000, FS));
}

#[test]
fn cursors() {
    // 1 kBd, centers at 0.25 ms + k ms, a plot of 0 to 20 ms: 0.25 ms is in the left 2 %.
    let c = symbol_cursors(1000.0, 0.25e-3, 0.0, 20e-3, 2000).unwrap();
    assert_eq!((c.x.len(), c.n), (19, 14));
    near(c.s0, 1.25e-3, 1e-12, "S0");
    near(c.handle, c.s0 + 14e-3, 1e-12, "the handle");
    near(rate_from_handle(c.s0, c.s0 + 14e-3 * 1.01, c.n).unwrap(), 1000.0 / 1.01, 1e-6, "the rate");
    assert_eq!(rate_from_handle(c.s0, c.s0 - 1e-3, c.n), None);
    for (rate, t0) in [(1e6, 0.0), (0.0, 0.0), (1000.0, f64::NAN)] {
        assert_eq!(symbol_cursors(rate, t0, 0.0, 1.0, 2000), None);
    }
    // An hour into the file, each cursor is on a symbol center.
    let c = symbol_cursors(9600.0, 3600.0 + 0.3 / 9600.0, 3600.0, 3600.01, 2000).unwrap();
    let off = |x: &f64| (x - 3600.0) * 9600.0 - 0.3;
    assert!(c.x.iter().all(|x| (off(x) - off(x).round()).abs() < 1e-6));
}

#[test]
fn reports_and_names() {
    let r = rec(&[[0.5, 0.0]; 1 << 16], 1e6, 0.0);
    for k in AnaKind::ALL {
        assert_eq!(AnaKind::from_name(k.name()), Some(k));
        let res = run(&r.req(k));
        assert!(res.report().starts_with(&format!("# wvt analysis: {}\n", k.name())), "{k:?}");
        let v = wvt_common::json::parse(res.report_json().as_bytes()).unwrap();
        assert_eq!(v.string("kind"), k.name());
        assert_eq!(v.get("result").is_some(), res.out.is_ok(), "{k:?}");
    }
    assert_eq!(AnaKind::from_name("nothing"), None);
    let q = r.req(AnaKind::Spectrum);
    assert_eq!(compute(&q, &|| true, None), None, "a cancelled analysis returns nothing");
    assert_eq!(error(&AnaReq::default()), "No file is open.");
    // The settings of the other kinds go back to their defaults.
    let mut q = q;
    q.set_options("nfft=512,smooth=3").unwrap();
    let o = q.only_kind();
    assert_eq!((o.spectrum.nfft, o.pulse.smooth, o.measure.nfft), (512, 1, 4096));
    assert_eq!(q.set_options("nfft").unwrap_err(), "--analyze-opt wants KEY=VALUE (got 'nfft')");
    assert_eq!(q.set_options("nfft=1").unwrap_err(), "nfft wants a number from 64 to 1.04858e+06 (got '1')");
}
