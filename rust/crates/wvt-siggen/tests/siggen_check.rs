//! The checks of tools/siggen_check.cpp: tones, pulses, sweeps, impairments, changes
//! while running, the output to files, the previews and the transmit limits.
//! (Playback and chains: playback_check.rs.)
mod common;
use bstr::ByteSlice;
use common::*;
use std::f64::consts::TAU;

use wvt_dsp::engine::never;
use wvt_dsp::fft::Fft;
use wvt_dsp::filter::{make_window, WindowType};
use wvt_dsp::Cf32;
use wvt_io::bluefile::Header;
use wvt_io::container::FileContainer;
use wvt_io::format::SampleFormat;
use wvt_io::meta::guess_meta;
use wvt_io::recorder::{OutputName, RecordConfig};
use wvt_siggen::file_job::{FileGenConfig, FileGenJob, Length};
use wvt_siggen::generator::SigGen;
use wvt_siggen::params::*;
use wvt_siggen::preview::{compute, Preview, PreviewReq};
use wvt_siggen::tx_limits::{parse_bands, TxLimits};

fn d() -> WaveformParams {
    WaveformParams::default()
}
fn pulsed() -> WaveformParams {
    WaveformParams { mode: GenMode::Pulsed, ..d() }
}
/// -6 dBFS.
fn amp() -> f64 {
    10f64.powf(-6.0 / 20.0)
}
/// Where |x| rises through `level`.
fn starts(v: &[Cf32], level: f64) -> Vec<usize> {
    let on: Vec<bool> = v.iter().map(|&x| c(x).norm() > level).collect();
    (0..v.len()).filter(|&i| on[i] && (i == 0 || !on[i - 1])).collect()
}
fn width(v: &[Cf32], start: usize) -> usize {
    v[start..].iter().take_while(|&&x| c(x).norm() > amp() / 2.0).count()
}

#[test]
fn cw_level_frequency_and_purity() {
    let p = WaveformParams { offset: 123.4e3, ..d() };
    let v = gen(&p, 65536);
    near(db(peak(&v)), -6.0, 0.01, "level");
    near(mean_freq(&v, p.rate), p.offset, 0.01, "frequency");
    let w = make_window(WindowType::BlackmanHarris, 8192);
    let mut x: Vec<Cf32> = v[..8192].iter().zip(&w).map(|(v, w)| [v[0] * w, v[1] * w]).collect();
    Fft::get(8192).forward(&mut x);
    let m: Vec<f64> = x.iter().map(|&x| c(x).norm()).collect();
    let top = (0..8192).max_by(|&a, &b| m[a].total_cmp(&m[b])).unwrap();
    near(top as f64 * p.rate / 8192.0, p.offset, p.rate / 8192.0, "FFT peak");
    let spur = (0..8192usize).filter(|i| (9..8184).contains(&i.abs_diff(top))).map(|i| m[i]).fold(0.0, f64::max);
    assert!(db(m[top] / spur) > 90.0, "spurious-free range {}", db(m[top] / spur));
}

#[test]
fn cw_change_keeps_the_phase() {
    let p = WaveformParams { offset: 50e3, ..d() };
    let mut g = SigGen::new(&p, None);
    let a = next(&mut g, 1000);
    g.set_params(&WaveformParams { offset: 80e3, ..p });
    let b = next(&mut g, 1000);
    let jump = (c(b[0]) * c(a[999]).conj()).arg().abs();
    assert!(jump < TAU * 80e3 / 2e6 + 1e-3, "{jump}");
}

#[test]
fn a_stream_tuned_elsewhere() {
    let p = d();
    let shifted = next(&mut SigGen::new(&p, Some(p.fc - 200e3)), 4000);
    near(mean_freq(&shifted, p.rate), 300e3, 0.1, "the signal is at fc + offset");
    assert_eq!(peak(&next(&mut SigGen::new(&p, Some(p.fc + 5e6)), 100)), 0.0, "no alias of a signal out of the band");
}

#[test]
fn pulse_times() {
    let p = WaveformParams { start_delay: 100e-6, ..pulsed() };
    let v = gen(&p, 21000);
    let s = starts(&v, amp() / 2.0);
    assert_eq!(s, (0..11).map(|k| 200 + 2000 * k).collect::<Vec<_>>());
    assert_eq!(width(&v, 200), 20);
    assert_eq!(peak(&v[220..2200]), 0.0, "silence between pulses");

    let p = WaveformParams { pri_pattern: PriPattern::Stagger, stagger: vec![1e-3, 1.25e-3, 0.8e-3], ..pulsed() };
    let s = starts(&gen(&p, 24000), amp() / 2.0);
    let steps: Vec<_> = s.windows(2).map(|w| w[1] - w[0]).collect();
    assert_eq!(steps, [2000, 2500, 1600].repeat(4)[..steps.len()]);
    assert!(steps.len() > 6);

    let p = WaveformParams { burst_pulses: 3, burst_gap: 5e-3, ..pulsed() };
    let want = [0, 2000, 4000, 16000, 18000, 20000, 32000, 34000, 36000, 48000, 50000, 52000];
    assert_eq!(starts(&gen(&p, 60000), amp() / 2.0), want);

    // 666.67 samples: pulse k starts at round(k * 666.67), without a drift.
    let s = starts(&gen(&WaveformParams { pri: 1.0 / 3000.0, ..pulsed() }, 2000 * 667), amp() / 2.0);
    assert!(s.len() >= 1999);
    assert!(s.iter().enumerate().all(|(k, &s)| s as f64 == (k as f64 * 2e6 / 3000.0).round()));
}

#[test]
fn jitter() {
    let of = |seed| {
        let p = WaveformParams { pri_pattern: PriPattern::Jitter, jitter_pct: 10.0, seed, ..pulsed() };
        starts(&gen(&p, 100_000), amp() / 2.0)
    };
    let a = of(7);
    let steps: Vec<_> = a.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(a.len() > 40 && steps.iter().all(|s| (1799..=2201).contains(s)));
    assert!(steps.iter().filter(|&&s| s != 2000).count() > 30);
    assert_eq!(a, of(7));
    assert_ne!(a, of(8));
}

#[test]
fn edits_keep_the_sequence() {
    for pri_pattern in [PriPattern::Stagger, PriPattern::Jitter] {
        let p = WaveformParams { pri_pattern, ..pulsed() };
        let want = starts(&gen(&p, 200_000), amp() * 0.45);
        let mut g = SigGen::new(&p, None);
        let mut v = Vec::new();
        for f in 0..67 {
            // As when the amplitude is dragged.
            let f = f64::from(f);
            g.set_params(&WaveformParams { amp_db: p.amp_db + 0.01 * (f % 2.0), offset: p.offset + f, ..p.clone() });
            v.extend(next(&mut g, 3000));
        }
        assert_eq!(starts(&v[..200_000], amp() * 0.45), want);
    }
}

#[test]
fn a_change_waits_for_the_pulse() {
    let p = WaveformParams { pw: 50e-6, ..pulsed() };
    let mut g = SigGen::new(&p, None);
    let mut v = next(&mut g, 50);
    g.set_params(&WaveformParams { pw: 20e-6, ..p });
    v.extend(next(&mut g, 3950));
    let s = starts(&v, amp() / 2.0);
    assert_eq!((s.len(), width(&v, s[0]), width(&v, s[1])), (2, 100, 40));
}

#[test]
fn modulation_in_the_pulse() {
    let p = WaveformParams { rate: 4e6, offset: 0.0, pw: 100e-6, ..pulsed() };
    let at = |intra| {
        let v = gen(&WaveformParams { intra, ..p.clone() }, 400);
        move |i: usize| step_hz(&v, i + 1, 4e6)
    };
    let f = at(IntraMod::LfmUp);
    near(f(2), -0.5e6, 10e3, "chirp start");
    near(f(396), 0.5e6, 10e3, "chirp end");
    let f = at(IntraMod::LfmDown);
    assert!(f(2) > 0.45e6 && f(396) < -0.45e6);
    let f = at(IntraMod::LfmTriangle);
    assert!(f(2) < -0.45e6 && f(198) > 0.45e6 && f(199).abs() < 0.5e6 && f(396) < -0.45e6);

    let p = WaveformParams { rate: 1e6, offset: 0.0, pw: 130e-6, intra: IntraMod::Barker, ..pulsed() };
    let v = gen(&p, 130);
    let chips: String = (0..13).map(|k| if v[k * 10 + 5][0] > 0.4 { '+' } else { '-' }).collect();
    assert_eq!(chips, "+++++--++-+-+");
    assert!((0..13).all(|k| v[k * 10 + 5][0].abs() > 0.4));

    let p = WaveformParams { pw: 20e-6, edge: EdgeShape::RaisedCos, rise: 5e-6, fall: 5e-6, ..pulsed() };
    let v: Vec<f64> = gen(&p, 40).iter().map(|&x| c(x).norm() / amp()).collect();
    assert!(v[0] < 0.05 && v[39] < 0.05 && (v[20] - 1.0).abs() < 1e-4, "{v:?}");
}

#[test]
fn impairments() {
    let p = WaveformParams { pri: 10e-3, noise: true, snr_db: 20.0, start_delay: 1e-3, ..pulsed() };
    let v = gen(&p, 2000); // before the first pulse
    let power = v.iter().map(|&x| c(x).norm_sqr()).sum::<f64>() / 2000.0;
    near(10.0 * (amp() * amp() / power).log10(), 20.0, 0.5, "SNR");

    let p = WaveformParams { dc_i: 0.1, dc_q: -0.05, iq_gain_db: 1.0, iq_phase_deg: 5.0, ..d() };
    let v = gen(&p, 20000); // whole periods
    let mean = v.iter().map(|&x| c(x)).sum::<num_complex::Complex64>() / 20000.0;
    near(mean.re, 0.1, 1e-4, "DC in I");
    near(mean.im, -0.05, 1e-4, "DC in Q");
    let rms = |k: usize, dc: f64| (v.iter().map(|x| (f64::from(x[k]) - dc).powi(2)).sum::<f64>() / 20000.0).sqrt();
    near(db(rms(1, -0.05) / rms(0, 0.1)), 1.0, 0.01, "the gain of Q");

    // A linewidth moves the phase, not the level.
    let v = gen(&WaveformParams { linewidth: 1e3, ..d() }, 20000);
    assert!(v.iter().all(|&x| (c(x).norm() - amp()).abs() < 1e-4));
    assert!((1..20000).map(|i| (step_hz(&v, i, 2e6) - 100e3).abs()).fold(0.0, f64::max) > 1e3);
}

#[test]
fn refused_parameters() {
    let ok = |p: WaveformParams| p.check().ok();
    assert!(!ok(WaveformParams { pw: 2e-3, ..pulsed() }), "a pulse longer than the PRI");
    assert!(!ok(WaveformParams { pw: 0.1e-6, ..pulsed() }), "under 1 sample");
    let b = WaveformParams { intra: IntraMod::Barker, ..pulsed() };
    assert!(!ok(WaveformParams { barker_len: 6, ..b.clone() }));
    assert!(ok(b.clone()));
    assert!(!ok(WaveformParams { offset: 1.5e6, ..b }), "outside the band");

    let s = WaveformParams { sweep_period: 1e-3, ..ramp() };
    assert!(ok(s.clone()));
    for (what, p) in [
        ("past the band edge", WaveformParams { f_to: 1.2e6, ..s.clone() }),
        ("From = To", WaveformParams { f_to: s.f_from, ..s.clone() }),
        ("a period under 2 samples", WaveformParams { sweep_period: 0.5e-6, ..s.clone() }),
        ("a stepped level", WaveformParams { a_sweep: SweepShape::Stepped, ..s.clone() }),
        ("a level over 0 dBFS", WaveformParams { a_sweep: SweepShape::RampUp, a_to: 3.0, ..s.clone() }),
    ] {
        assert!(!ok(p), "{what}");
    }
}

fn ramp() -> WaveformParams {
    WaveformParams { f_sweep: SweepShape::RampUp, sweep_period: 1e-3, ..d() }
}
/// The largest error of the frequency against the sweep.
fn sweep_error(p: &WaveformParams, v: &[Cf32]) -> f64 {
    let at = |i: usize| p.sweep_offset_at((i as i64 - 1) % p.sweep_samples());
    (1..v.len()).map(|i| (step_hz(v, i, p.rate) - at(i)).abs()).fold(0.0, f64::max)
}

#[test]
fn frequency_sweeps() {
    let p = ramp();
    assert_eq!(p.sweep_samples(), 2000);
    let v = gen(&p, 7000);
    assert!(sweep_error(&p, &v) < 800.0);
    near(step_hz(&v, 1, p.rate), -400e3, 1.0, "From");
    near(step_hz(&v, 2000, p.rate), p.sweep_offset_at(1999), 1.0, "the last step of a period");
    near(step_hz(&v, 2001, p.rate), -400e3, 1.0, "back at From");

    let down = WaveformParams { f_sweep: SweepShape::RampDown, ..p.clone() };
    let v = gen(&down, 4000);
    assert!(sweep_error(&down, &v) < 800.0 && step_hz(&v, 1, p.rate) > 399e3);

    let triangle = WaveformParams { f_sweep: SweepShape::Triangle, ..p.clone() };
    let v = gen(&triangle, 4001);
    assert!(sweep_error(&triangle, &v) < 800.0);
    near(step_hz(&v, 1001, p.rate), 400e3, 1.0, "the turn");

    // 5 steps of 200 samples.
    let stepped = WaveformParams { f_from: -100e3, f_to: 100e3, f_step: 50e3, f_dwell: 100e-6, ..p };
    let stepped = WaveformParams { f_sweep: SweepShape::Stepped, ..stepped };
    assert_eq!((stepped.sweep_steps(), stepped.sweep_samples()), (5, 1000));
    let v = gen(&stepped, 3000);
    assert!(sweep_error(&stepped, &v) < 1.0, "and no phase jumps");
    assert_eq!((1..1001).filter(|&i| (step_hz(&v, i, 2e6) - 50e3).abs() < 1.0).count(), 200);
}

#[test]
fn level_sweeps() {
    let p = WaveformParams { f_sweep: SweepShape::Triangle, a_sweep: SweepShape::RampUp, ..ramp() };
    let v = gen(&p, 5000);
    for (i, &x) in v.iter().enumerate() {
        near(db(c(x).norm()), p.sweep_level_at(i as i64 % 2000), 0.05, "level");
    }
    assert!(sweep_error(&p, &v) < 800.0, "the level does not change the frequency");
    let v = gen(&WaveformParams { a_sweep: SweepShape::Triangle, ..p }, 2000);
    near(db(c(v[1000]).norm()), -6.0, 0.05, "the turn");
    near(db(c(v[0]).norm()), -40.0, 0.05, "the start");

    // Alone, it keeps the offset and the drift.
    let p = WaveformParams { drift_hz_per_sec: 1e6, a_sweep: SweepShape::RampDown, sweep_period: 1e-3, ..d() };
    let v = gen(&p, 3000);
    for i in 1..3000 {
        near(step_hz(&v, i, p.rate), 100e3 + 1e6 * (i - 1) as f64 / p.rate, 1.0, "offset and drift");
    }
}

#[test]
fn a_sweep_change_starts_the_period_again() {
    let p = ramp();
    let mut g = SigGen::new(&p, None);
    let a = next(&mut g, 4700);
    let events: Vec<_> = g.events().iter().map(|e| (e.start, e.len)).collect();
    assert_eq!(events, [(0, 2000), (2000, 2000), (4000, 2000)]);
    g.set_params(&WaveformParams { f_to: 200e3, ..p.clone() });
    let b = next(&mut g, 1000);
    near(step_hz(&[a[4699], b[0]], 1, p.rate), p.sweep_offset_at(699), 1.0, "the phase goes on");
    near(step_hz(&b, 1, p.rate), -400e3, 1.0, "From");
    assert_eq!(g.events().iter().map(|e| e.start).collect::<Vec<_>>(), [4700]);
}

#[test]
fn pulsed_sweeps() {
    // 10 pulses of 40 samples in a sweep.
    let p = WaveformParams {
        mode: GenMode::Pulsed,
        pri: 100e-6,
        pw: 20e-6,
        a_sweep: SweepShape::RampUp,
        a_from: -30.0,
        ..ramp()
    };
    assert!(p.check().ok());
    let v = gen(&p, 4000);
    for j in 0..20 {
        let (pulse, k) = (&v[200 * j..][..40], (200 * j as i64) % 2000);
        near(mean_freq(pulse, p.rate), p.sweep_offset_at(k), 1.0, "a pulse has the frequency at its start");
        near(db(peak(pulse)), p.sweep_level_at(k), 0.01, "and the level");
        assert_eq!(peak(&v[200 * j + 40..200 * j + 200]), 0.0);
    }
    // 5 steps of 600 samples: 3 pulses in each.
    let s = WaveformParams { f_from: -200e3, f_to: 200e3, f_step: 100e3, f_dwell: 300e-6, ..p };
    let s = WaveformParams { f_sweep: SweepShape::Stepped, a_sweep: SweepShape::Off, ..s };
    let v = gen(&s, 3000);
    for j in 0..15 {
        near(mean_freq(&v[200 * j..][..40], 2e6), -200e3 + 100e3 * (j / 3) as f64, 1.0, "3 pulses a step");
    }
    // Pulse 6 is on the step at 0 Hz: the same chirp as without a sweep.
    let chirp = WaveformParams { intra: IntraMod::LfmUp, chirp_bw: 200e3, ..s.clone() };
    let fixed = WaveformParams { f_sweep: SweepShape::Off, offset: 0.0, ..chirp.clone() };
    let f = |p| mean_freq(&gen(p, 1400)[1200..1240], 2e6);
    near(f(&chirp), f(&fixed), 1.0, "a chirp is centered on the frequency of the sweep");

    let short = WaveformParams { f_sweep: SweepShape::RampUp, sweep_period: 150e-6, ..s.clone() };
    assert!(!short.check().warnings.is_empty(), "a sweep shorter than two PRIs");
    assert!(s.describe().contains("stepped") && s.to_json().contains_str("\"per_pulse\": true"));
}

fn covers(r: &Preview, level: f64) {
    let inside: Vec<f64> = r.f.iter().zip(&r.db).filter(|(f, _)| f.abs() < 380e3).map(|(_, &db)| db).collect();
    let lit = inside.iter().filter(|&&db| db > level).count();
    assert!(r.hold && !r.sweep_f.is_empty() && lit as f64 > 0.9 * inside.len() as f64, "{lit} of {}", inside.len());
}

#[test]
fn previews() {
    let of = |p: WaveformParams, train| compute(&PreviewReq { p, train }, &never).unwrap();
    covers(&of(WaveformParams { fc: 0.0, sweep_period: 0.5, ..ramp() }, false), -60.0);
    let p = WaveformParams { mode: GenMode::Pulsed, pri: 100e-6, pw: 20e-6, fc: 0.0, sweep_period: 0.2, ..ramp() };
    let r = of(WaveformParams { f_sweep: SweepShape::Triangle, ..p }, false);
    assert!(!r.t.is_empty());
    covers(&r, -70.0);

    let r = of(d(), false);
    let top = (0..r.f.len()).max_by(|&a, &b| r.db[a].total_cmp(&r.db[b])).unwrap();
    near(r.f[top], 100.1e6, r.rbw, "the tone");
    assert!(r.t.len() == 200 && r.i.len() == 200, "10 cycles, each sample a point");
    let r = of(pulsed(), true);
    assert!(r.i.is_empty() && r.t.len() <= 2000 && r.mag.iter().filter(|&&m| m > 0.4).count() >= 8);
    assert!(compute(&PreviewReq::default(), &|| true).is_none(), "cancelled");
}

fn config(name: OutputName, container: FileContainer, fmt: SampleFormat, length: Length) -> FileGenConfig {
    FileGenConfig { rec: RecordConfig { name, container, ..Default::default() }, fmt, length, annotate: true }
}

#[test]
fn files() {
    let t = Dir::new();
    let prefix = || OutputName::Prefix(t.at("x"));
    let p = WaveformParams { fc: 915e6, ..pulsed() };
    let (s, meta) = write(&p, &config(prefix(), FileContainer::SigMf, SampleFormat::Ci16, Length::Events(5)));
    assert_eq!((size(&s.rec.data_path), s.rec.samples), (5 * 2000 * 4, 10000));
    assert_eq!(count(&meta, "\"core:label\": \"pulse "), 5);
    for what in
        ["\"core:datatype\": \"ci16_le\"", "\"core:frequency\": 915000000", "\"wvt:siggen\": {\"mode\": \"pulsed\""]
    {
        assert_eq!(count(&meta, what), 1, "{what}");
    }
    let g = guess_meta(&s.rec.meta_path);
    assert_eq!((g.rate, g.fc), (Some(2e6), Some(915e6)));
    let read: Vec<_> = g.annotations.iter().map(|a| (a.start, a.count, a.label.to_string())).collect();
    assert_eq!(read, (0..5).map(|k| (k * 2000, Some(20), format!("pulse {}", k + 1))).collect::<Vec<_>>());

    let (s, _) = write(&d(), &config(prefix(), FileContainer::Raw, SampleFormat::Cu8, Length::Seconds(0.25)));
    assert_eq!(size(&s.rec.data_path), 1_000_000);
    let g = guess_meta(&s.rec.data_path);
    assert_eq!((g.format, g.rate), (Some((SampleFormat::Cu8, false)), Some(2e6)));

    let p = WaveformParams { f_sweep: SweepShape::Stepped, f_from: -100e3, f_to: 100e3, f_step: 50e3, ..ramp() };
    let p = WaveformParams { f_dwell: 100e-6, ..p };
    let (s, meta) = write(&p, &config(prefix(), FileContainer::SigMf, SampleFormat::Cf32, Length::Events(4)));
    assert_eq!(size(&s.rec.data_path), 4 * 1000 * 8);
    assert_eq!((count(&meta, "\"core:label\": \"sweep "), count(&meta, "\"sweep\": {")), (4, 1));

    let start = |p: &WaveformParams, length| {
        FileGenJob::start(p, &config(prefix(), FileContainer::Raw, SampleFormat::Cf32, length)).err().unwrap()
    };
    assert_eq!(start(&d(), Length::Events(3)), "a pulse count needs pulsed mode, playback or a sweep");
    assert_eq!(start(&d(), Length::Seconds(0.0)), "length must be positive");
}

#[test]
fn a_cancelled_file_keeps_its_samples() {
    let t = Dir::new();
    let cfg = config(OutputName::Exact(t.at("x")), FileContainer::Raw, SampleFormat::Ci8, Length::Seconds(1000.0));
    let mut job = FileGenJob::start(&d(), &cfg).unwrap();
    while job.status().progress == 0.0 {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    job.cancel();
    let s = job.status();
    assert_eq!((s.active, s.error.as_str()), (false, "cancelled"));
    assert!(s.rec.samples > 0 && size(&s.rec.data_path) == s.rec.samples as u64 * 2);
}

/// Issue #133: the same samples as in SigMF (cu8: minus 128).
#[test]
fn blue_files() {
    let t = Dir::new();
    let p = WaveformParams { fc: 915e6, rate: 1e6, ..d() };
    for fmt in [SampleFormat::Cf32, SampleFormat::Ci16, SampleFormat::Ci8, SampleFormat::Cu8] {
        let file = |name: &str, container| {
            let name = OutputName::Exact(t.at(&format!("{name}_{}", fmt.short())));
            write(&p, &config(name, container, fmt, Length::Seconds(0.02))).0.rec
        };
        let (a, b) = (file("a", FileContainer::SigMf), file("b", FileContainer::Blue));
        assert!(b.meta_path.is_empty() && b.data_path.ends_with(b".tmp"));
        let flip = if fmt == SampleFormat::Cu8 { 0x80 } else { 0 };
        let want: Vec<u8> = read(&a.data_path).iter().map(|v| v ^ flip).collect();
        assert_eq!(want.len(), 20000 * fmt.bytes());
        assert!(read(&b.data_path)[512..].starts_with(&want), "{}", fmt.short());
        let g = guess_meta(&b.data_path);
        let read_as = if fmt == SampleFormat::Cu8 { SampleFormat::Ci8 } else { fmt };
        assert_eq!((g.format, g.rate, g.fc), (Some((read_as, false)), Some(1e6), Some(915e6)));
        assert!(g.start_time > 1.7e9);
        let h = Header::read_file(&b.data_path).unwrap();
        assert!(h.find("WVT_META").unwrap().text.contains_str("\"wvt:siggen\": {\"mode\": \"cw\""));
    }
}

/// Issue #49.
#[test]
fn transmit_limits() {
    let two = parse_bands(b"902M:928M,2.4G:2.4835G").unwrap();
    assert_eq!(two, [(902e6, 928e6), (2.4e9, 2.4835e9)]);
    for s in ["", "902M", "928M:902M", "a:b", "902M:928M,", "-1M:1M"] {
        assert!(parse_bands(s.as_bytes()).is_err(), "{s}");
    }
    let none = TxLimits::default();
    assert!(none.check_freq(6e9, 50e6).is_ok() && none.check_gain(89.0).is_ok());
    assert_eq!((none.to_string().as_str(), none.any()), ("none", false));

    let l = TxLimits { max_gain: Some(30.0), allow: two, none: false };
    assert!(l.check_gain(30.0).is_ok() && l.check_gain(30.25).is_err() && l.check_gain(f64::NAN).is_err());
    for (fc, rate, ok) in [
        (915e6, 1e6, true),
        (902.5e6, 1e6, true),
        (2.44e9, 20e6, true),
        (927.8e6, 1e6, false),
        (1.5e9, 1e6, false),
        (915e6, 30e6, false),
    ] {
        assert_eq!(l.check_freq(fc, rate).is_ok(), ok, "{fc} {rate}");
    }
    assert_eq!(l.to_string(), "max gain 30.00 dB; 902 MHz to 928 MHz, 2.4 GHz to 2.4835 GHz");

    let env = |allow: &'static str| {
        move |name: &str| match name {
            "WVT_TX_MAX_GAIN" => Some("12.5".into()),
            "WVT_TX_ALLOW" => Some(allow.into()),
            _ => None,
        }
    };
    let mut e = TxLimits::default();
    e.add_env(env("1G:2G")).unwrap();
    assert_eq!(e, TxLimits { max_gain: Some(12.5), allow: vec![(1e9, 2e9)], none: false });
    assert!(e.add_env(env("2G:1G")).unwrap_err().starts_with("WVT_TX_ALLOW: "));
}

/// Issue #88.
#[test]
fn the_strictest_limits() {
    let of = |gain: f64, allow: &str| TxLimits {
        max_gain: Some(gain).filter(|g| !g.is_nan()),
        allow: if allow.is_empty() { Vec::new() } else { parse_bands(allow.as_bytes()).unwrap() },
        none: false,
    };
    let (file, option) = (of(40.0, "902M:928M,2.4G:2.5G"), of(20.0, "915M:950M"));
    assert_eq!(file.strictest(&option), of(20.0, "915M:928M"));
    assert_eq!(of(f64::NAN, "").strictest(&option).max_gain, Some(20.0));
    assert_eq!(file.strictest(&TxLimits::default()), file);
    let nothing = file.strictest(&of(f64::NAN, "5G:6G"));
    assert!(nothing.none && nothing.allow.is_empty() && nothing.any());
    assert!(nothing.check_freq(915e6, 1e6).is_err() && nothing.to_string().contains("no frequency"));
    assert!(nothing.strictest(&TxLimits::default()).none);
}
