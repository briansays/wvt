//! The playback and chain checks of tools/siggen_check.cpp. They share the one cache of
//! the program, so `cache()` lets them run one at a time.
mod common;
use common::*;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bstr::{BString, ByteSlice};
use num_complex::Complex64;
use std::f64::consts::TAU;
use wvt_dsp::engine::never;
use wvt_dsp::Cf32;
use wvt_io::format::FormatParams;
use wvt_io::meta::guess_meta;
use wvt_io::recorder::{OutputName, RecordConfig};
use wvt_siggen::bus::{bus, BusGen};
use wvt_siggen::file_job::{preload, FileGenConfig, Length};
use wvt_siggen::generator::SigGen;
use wvt_siggen::params::*;
use wvt_siggen::playback::{self, load};
use wvt_siggen::preview::{compute, PreviewReq};

fn cache() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    let g = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    playback::forget();
    g
}
fn play(path: BString) -> WaveformParams {
    WaveformParams {
        mode: GenMode::Playback,
        rate: 1e6,
        offset: 0.0,
        amp_db: 0.0,
        play_path: path,
        ..Default::default()
    }
}
fn events(name: BString, n: i64) -> FileGenConfig {
    let rec = RecordConfig { name: OutputName::Exact(name), ..Default::default() };
    FileGenConfig { rec, length: Length::Events(n), annotate: true, ..Default::default() }
}

const L: usize = 10000;
/// A tone of 50 kHz with a rising level: every sample is different.
fn rising() -> Vec<Cf32> {
    let x = tone(50e3, 1.0, L, 1e6);
    x.iter().enumerate().map(|(k, v)| v.map(|v| v * (0.2 + 0.6 * k as f32 / L as f32))).collect()
}

#[test]
fn plays_a_recording() {
    let _one = cache();
    let t = Dir::new();
    let x = rising();
    let gain = 1.0 / peak(&x);
    let p = play(t.recording("x.cf32", &x));
    assert!(p.check().ok() && playback::cached(&p).is_none());
    load(&p, &never).unwrap();
    assert!(playback::cached(&p).is_some());
    let y = gen(&p, 2 * L);
    assert!(max_diff(&y[..L], &x, gain) < 1e-5, "sample for sample, its peak at the level");
    assert!(max_diff(&y[L..], &x, gain) < 1e-5, "again without a seam");

    let gaps = WaveformParams { play_gap: 1e-3, ..p.clone() };
    let mut g = SigGen::new(&gaps, None);
    let (mut starts, mut y) = (Vec::new(), Vec::new());
    for _ in 0..9 {
        y.extend(next(&mut g, 4096));
        starts.extend(g.events().iter().map(|e| e.start));
    }
    assert_eq!(starts, [0, 11000, 22000, 33000]);
    assert!([L, L + 11000, L + 22000].iter().all(|&at| peak(&y[at..at + 1000]) == 0.0));

    let once = WaveformParams { play_loop: false, start_delay: 2e-3, ..p.clone() };
    let y = gen(&once, 3 * L);
    assert!(peak(&y[..2000]) == 0.0 && peak(&y[2000 + L..]) == 0.0);
    assert!(max_diff(&y[2000..2000 + L], &x, gain) < 1e-5);

    let shifted = WaveformParams { offset: 100e3, ..p.clone() };
    near(mean_freq(&gen(&shifted, L), 1e6), 150e3, 1.0, "50 + 100 kHz");

    let part = WaveformParams { play_start: 2e-3, play_len: 3e-3, ..p };
    let mut g = SigGen::new(&part, None);
    let y = next(&mut g, 3000);
    assert_eq!(g.events().iter().map(|e| e.len).collect::<Vec<_>>(), [3000]);
    assert!(max_diff(&y, &x[2000..5000], 1.0 / peak(&x[2000..5000])) < 1e-5);
}

#[test]
fn recordings_that_cannot_play() {
    let _one = cache();
    let t = Dir::new();
    let p = play(t.recording("x.cf32", &rising()));
    let past = WaveformParams { play_start: 20e-3, ..p.clone() };
    let mut g = SigGen::new(&past, None);
    assert_eq!(peak(&next(&mut g, 1000)), 0.0);
    assert_eq!(g.error(), "the segment starts after the end of the recording (10 ms long)");
    let error = |p: &WaveformParams| load(p, &never).unwrap_err();
    assert!(error(&play(t.at("none.cf32"))).contains("none.cf32"));
    assert!(!play(BString::default()).check().ok());
    assert_eq!(error(&play(t.recording("0.cf32", &[[0.0; 2]; 9]))), "the segment is silent (all zeros)");
    let fp = FormatParams { header_bytes: -65536, ..Default::default() };
    assert_eq!(error(&WaveformParams { play_fp: fp, ..p.clone() }), "the header size can't be negative");
    assert_eq!(load(&WaveformParams { play_len: 1e-3, ..p.clone() }, &|| true).unwrap_err(), "cancelled");

    // Pulses, then a recording that is not there: silence, not the old pulse.
    let pulses = WaveformParams { mode: GenMode::Pulsed, ..p };
    let mut g = SigGen::new(&pulses, None);
    next(&mut g, 100);
    g.set_params(&play(t.at("none.cf32")));
    assert_eq!(peak(&next(&mut g, 5000)), 0.0);
}

#[test]
fn resampling() {
    let _one = cache();
    let t = Dir::new();
    let x = tone(100e3, 0.5, 20000, 1e6);
    let p = play(t.recording("x.cf32", &x));
    let p = WaveformParams { play_rate: 1e6, rate: 2.5e6, amp_db: -6.0, ..p };
    assert_eq!(load(&p, &never).unwrap().samples.len(), 50000);
    let y = &gen(&p, 50000)[5000..45000]; // away from the ends
    near(mean_freq(y, 2.5e6), 100e3, 1.0, "frequency");
    let ideal: Vec<Complex64> = (0..40000).map(|k| Complex64::cis(TAU * 0.04 * f64::from(k))).collect();
    let a = y.iter().zip(&ideal).map(|(&y, i)| c(y) * i.conj()).sum::<Complex64>() / 40000.0;
    let rest = y.iter().zip(&ideal).map(|(&y, i)| (c(y) - a * i).norm_sqr()).sum::<f64>() / 40000.0;
    assert!(10.0 * (rest / a.norm_sqr()).log10() < -70.0, "clean");
    near(db(a.norm()), -6.0, 0.1, "level");

    // To 400 kS/s: 100 kHz stays, 300 kHz goes and does not come back as an alias.
    let two: Vec<Cf32> = tone(100e3, 0.4, 20000, 1e6)
        .iter()
        .zip(tone(300e3, 0.4, 20000, 1e6))
        .map(|(a, b)| [a[0] + b[0], a[1] + b[1]])
        .collect();
    let p = play(t.recording("two.cf32", &two));
    let p = WaveformParams { play_rate: 1e6, rate: 400e3, ..p };
    assert!(!p.check().warnings.is_empty());
    let y = &gen(&p, 8000)[1000..7000];
    let level = |f: f64| {
        let part = |(k, &v): (usize, &Cf32)| {
            let hann = 0.5 - 0.5 * (TAU * k as f64 / 6000.0).cos();
            hann * c(v) * Complex64::cis(-TAU * f * k as f64 / 400e3)
        };
        db(y.iter().enumerate().map(part).sum::<Complex64>().norm())
    };
    assert!(level(100e3) - level(-100e3) > 70.0, "{}", level(100e3) - level(-100e3));
}

#[test]
fn a_generated_file_plays_back() {
    let _one = cache();
    let t = Dir::new();
    let q = WaveformParams { mode: GenMode::Pulsed, intra: IntraMod::LfmUp, fc: 433e6, ..Default::default() };
    let g = guess_meta(&write(&q, &events(t.at("q"), 3)).0.rec.meta_path);
    let mut r = WaveformParams { rate: 2e6, play_rate: g.rate.unwrap(), amp_db: q.amp_db, ..play(g.data_path.clone()) };
    g.apply(&mut r.play_fp);
    assert!(max_diff(&gen(&r, 6000), &gen(&q, 6000), 1.0) < 1e-5);

    r.play_gap = 0.5e-3;
    let (s, meta) = write(&r, &events(t.at("r"), 2));
    assert_eq!(size(&s.rec.data_path), 2 * 7000 * 8, "2 plays and gaps");
    assert_eq!(count(&meta, "\"core:label\": \"playback "), 2);
    assert!(count(&meta, "\"mode\": \"playback\", ") == 1 && count(&meta, "\"source_file\": ") == 1);
    let once = WaveformParams { play_loop: false, start_delay: 1e-3, ..r };
    assert_eq!(size(&write(&once, &events(t.at("once"), 2)).0.rec.data_path), 8000 * 8, "whatever the count");
}

struct Three {
    _dir: Dir,
    dir: BString,
    x: [Vec<Cf32>; 3],
    /// 1000 + 100, twice 600, 400 + 200 samples: 2900 in a pass.
    p: WaveformParams,
}
fn three() -> Three {
    let t = Dir::new();
    let x = [tone(100e3, 0.5, 1000, 2e6), tone(-200e3, 0.25, 600, 2e6), tone(300e3, 0.8, 400, 2e6)];
    let item = |k: usize, repeats, gap_after| {
        let path = t.recording(&format!("{k}.cf32"), &x[k]);
        ChainItem { path, repeats, gap_after, ..Default::default() }
    };
    let chain = vec![item(0, 1, 50e-6), item(1, 2, 0.0), item(2, 1, 100e-6)];
    let p = WaveformParams { mode: GenMode::Chain, fc: 915e6, chain, ..Default::default() };
    Three { dir: t.at(""), _dir: t, x, p }
}

#[test]
fn chain_order_repeats_and_gaps() {
    let _one = cache();
    let t = three();
    let (x, p) = (&t.x, t.p.clone());
    assert!(p.check().ok());
    let mut g = SigGen::new(&p, None);
    let v = next(&mut g, 5800);
    let at: Vec<_> = g.events().iter().map(|e| (e.start, e.item.unwrap())).collect();
    let pass = [(0, (0, 0)), (1100, (1, 0)), (1700, (1, 1)), (2300, (2, 0))];
    assert_eq!(at, [pass, pass.map(|(s, i)| (s + 2900, i))].concat());
    assert!(peak(&v[1000..1100]) == 0.0 && peak(&v[2700..2900]) == 0.0);
    for (at, x) in [(0, &x[0]), (1700, &x[1]), (2300, &x[2])] {
        assert!(max_diff(&v[at..at + x.len()], x, 1.0) < 1e-6, "as recorded");
    }
    assert_eq!((g.chain_passes(), g.finished(), g.end_sample()), (2, false, None));

    let mut q = p.clone();
    (q.chain[1].keep_level, q.chain[1].amp_db, q.chain[2].offset) = (false, -6.0, 100e3);
    let v = gen(&q, 2900);
    near(db(peak(&v[1100..1700])), -6.0, 0.01, "the level of an item");
    near(mean_freq(&v[2300..2700], 2e6), 400e3, 1.0, "the offset of an item");

    let bad = |change: &dyn Fn(&mut Vec<ChainItem>)| {
        let mut q = p.clone();
        change(&mut q.chain);
        assert!(!q.check().ok());
    };
    bad(&|c| c[0].offset = 1.5e6);
    bad(&|c| c[0].repeats = 0);
    bad(&Vec::clear);
}

#[test]
fn chain_changes_while_it_plays() {
    let _one = cache();
    let t = three();
    let (x, p) = (&t.x, t.p.clone());
    // 3 passes after a delay, then silence.
    let q = WaveformParams { chain_loops: 3, start_delay: 100e-6, ..p.clone() };
    let mut g = SigGen::new(&q, None);
    let v = next(&mut g, 12000);
    assert_eq!((g.finished(), g.end_sample(), g.chain_passes()), (true, Some(8900), 3));
    assert_eq!(peak(&v[8900..]), 0.0);
    g.set_params(&WaveformParams { chain_loops: 4, ..q });
    next(&mut g, 2000);
    assert_eq!((g.finished(), g.chain_passes()), (false, 4), "more passes play on");

    // Another order starts after the item that plays (the second one, from 1100).
    let mut g = SigGen::new(&p, None);
    next(&mut g, 1200);
    let mut q = p.clone();
    q.chain.rotate_right(1);
    g.set_params(&q);
    let y = next(&mut g, 1000);
    assert_eq!(g.events().iter().map(|e| (e.start, e.len, e.item)).collect::<Vec<_>>(), [(1700, 400, Some((0, 0)))]);
    assert!(max_diff(&y[..500], &x[1][100..], 1.0) < 1e-6);

    // A level changes at once.
    let mut g = SigGen::new(&p, None);
    next(&mut g, 1150);
    let mut q = p.clone();
    (q.chain[1].keep_level, q.chain[1].amp_db) = (false, -20.0);
    g.set_params(&q);
    near(db(peak(&next(&mut g, 100))), -20.0, 0.01, "level");
}

#[test]
fn chain_files_and_preview() {
    let _one = cache();
    let t = three();
    let at = |name: &str| wvt_common::os::join(&t.dir, name);
    let (s, meta) = write(&t.p, &events(at("two"), 2));
    assert_eq!(size(&s.rec.data_path), 2 * 2900 * 8);
    assert_eq!((count(&meta, "\"core:label\": \""), count(&meta, "1.cf32 (2/2)")), (8, 2));
    assert_eq!(count(&meta, "\"mode\": \"chain\""), 1);
    // A finite chain ends the file, whatever the length.
    let once = WaveformParams { chain_loops: 1, ..t.p.clone() };
    let long = FileGenConfig { length: Length::Seconds(1.0), ..events(at("one"), 0) };
    assert_eq!(size(&write(&once, &long).0.rec.data_path), 2900 * 8);

    let r = compute(&PreviewReq { p: once, train: false }, &never).unwrap();
    assert_eq!((r.error.as_str(), r.items.len(), r.plays.len(), r.pass_seconds), ("", 3, 4, 1450e-6));
    near(r.items[2].as_ref().unwrap().peak_db, db(0.8), 1e-3, "the peak of an item");
    let mut bad = t.p;
    bad.chain[1].path = at("none.cf32");
    assert!(preload(&bad).unwrap_err().starts_with("item 2: "));
    let r = compute(&PreviewReq { p: bad.clone(), train: false }, &never).unwrap();
    assert!(r.error.starts_with("item 2: ") && r.items[1].is_err() && r.items[2].is_ok() && r.t.is_empty());
    let mut g = SigGen::new(&bad, None);
    assert!(peak(&next(&mut g, 100)) == 0.0 && g.error().contains("none.cf32"));
}

#[test]
fn the_bus() {
    let _one = cache();
    let t = three();
    let q = WaveformParams { chain_loops: 1, ..t.p.clone() };
    bus().publish(&q);
    let version = bus().version();
    bus().publish(&q);
    assert_eq!(bus().version(), version, "the same waveform is no change");
    let mut g = BusGen::new(bus(), 2e6, None);
    let mut z = vec![[0f32; 2]; 4000];
    g.generate(&mut z);
    assert!(g.finished() && g.chain_passes() == 1 && bus().chain_finished());
    bus().publish(&WaveformParams { rate: 5e6, ..Default::default() });
    g.generate(&mut z);
    near(mean_freq(&z, 2e6), 100e3, 0.1, "the rate stays that of the stream");
}

#[test]
fn cache_budget() {
    let _one = cache();
    let t = three();
    let p = t.p.clone();
    let item = |k: usize| p.for_item(&p.chain[k]);
    playback::set_cache_budget(Some(2000));
    let held = load(&item(0), &never).unwrap(); // 1000
    drop(load(&item(1), &never).unwrap()); // 600
    drop(load(&item(2), &never).unwrap()); // 400: 2000 in all
    assert!(Arc::ptr_eq(&held, &load(&item(0), &never).unwrap()));
    let late = WaveformParams { play_start: 250e-6, ..item(0) }; // 500 more
    let extra = load(&late, &never).unwrap();
    let cached = [0, 1, 2].map(|k| playback::cached(&item(k)).is_some());
    let samples = playback::cache_samples();
    playback::set_cache_budget(None);
    assert_eq!((cached, samples, extra.samples.len()), ([true, false, true], 1900, 500));
}

#[test]
fn chain_text() {
    let _one = cache();
    let t = three();
    let p = t.p.clone();
    assert_eq!(p.describe(), "chain of 3 recordings, looped");
    let one = WaveformParams { chain: p.chain[..1].to_vec(), chain_loops: 1, noise: true, ..p.clone() };
    assert_eq!(one.describe(), "chain of 1 recording, 1 pass, SNR 30 dB");
    let json = p.to_json();
    assert!(json.contains_str("\"level_dbfs\": \"as recorded\", \"repeats\": 2, \"gap_after_s\": 0}"));
    assert!(wvt_common::json::parse(&json).is_ok());
}
