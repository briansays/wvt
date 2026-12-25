//! The checks of tools/extract_check.cpp (issue #18): byte-exact copies, the band
//! filter, chunk joins, metadata and names, the checks, ci16 clipping, cancel and
//! BLUE output.
use std::f64::consts::TAU;
use std::path::Path;
use std::time::Duration;

use bstr::ByteSlice;
use num_complex::Complex64;
use tempfile::TempDir;
use wvt_dsp::engine::{channelize_cpu, never, ChanJob, Source};
use wvt_dsp::extract::*;
use wvt_dsp::filter::{design_lowpass, make_window, WindowType};
use wvt_dsp::Cf32;
use wvt_io::bluefile::Header;
use wvt_io::container::{BlueLayout, FileContainer};
use wvt_io::format::{FormatParams, SampleFormat};
use wvt_io::meta::{guess_meta, FileMeta};

mod common;
use common::{near, open, recording, samples};

/// Complex tones at offsets (Hz) from the center, with their amplitudes.
fn tones(n: usize, fs: f64, ts: &[(f64, f64)]) -> Vec<Cf32> {
    (0..n)
        .map(|i| {
            let v: Complex64 = ts.iter().map(|t| Complex64::from_polar(t.1, TAU * t.0 * i as f64 / fs)).sum();
            [v.re as f32, v.im as f32]
        })
        .collect()
}
fn config(dir: &TempDir, src: Source, out: &str) -> ExtractConfig {
    let s1 = src.file.as_ref().unwrap().num_samples(&src.fp);
    let path = dir.path().join(out).to_str().unwrap().into();
    ExtractConfig { src, s1, path, ..Default::default() }
}
fn run(c: &ExtractConfig) -> Status {
    ExtractJob::start(c.clone()).unwrap().wait()
}
fn text(c: &ExtractConfig, ext: &str) -> Vec<u8> {
    std::fs::read(format!("{}{ext}", c.path)).unwrap()
}
fn guess(c: &ExtractConfig, ext: &str) -> FileMeta {
    guess_meta(format!("{}{ext}", c.path).as_bytes())
}
fn output(c: &ExtractConfig, fmt: SampleFormat) -> Vec<Cf32> {
    samples(&open(Path::new(&format!("{}.sigmf-data", c.path)), fmt, 1.0, 0.0))
}
/// The amplitude of the tone at `f` in y, Blackman-Harris weighted (about 90 dB of
/// rejection for other tones far enough away), in dB over `amp`.
fn level_db(y: &[Cf32], f: f64, fs: f64, amp: f64) -> f64 {
    let y = &y[2000..y.len() - 2000]; // away from the zero-padded ends
    let w = make_window(WindowType::BlackmanHarris, y.len());
    let mut acc = Complex64::ZERO;
    for (k, (v, &w)) in y.iter().zip(&w).enumerate() {
        let v = Complex64::new(v[0].into(), v[1].into());
        acc += f64::from(w) * v * Complex64::cis(-TAU * f * k as f64 / fs);
    }
    20.0 * (acc.norm() / w.iter().map(|&w| f64::from(w)).sum::<f64>() / amp).log10()
}

#[test]
fn full_band_copies_the_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let (fs, fc) = (2e6, 433.92e6);
    let x = tones(300_000, fs, &[(123e3, 0.4), (-401e3, 0.2)]);
    for fmt in [SampleFormat::Cf32, SampleFormat::Ci16, SampleFormat::Cu8] {
        let path = dir.path().join("src.bin");
        recording(&path, &x, fmt, fs, fc);
        let all = [&[0xa5; 7][..], &std::fs::read(&path).unwrap()].concat();
        let path = dir.path().join("src7.bin");
        std::fs::write(&path, &all).unwrap();
        let mut src = open(&path, fmt, fs, fc);
        src.fp.header_bytes = 7;
        let c = ExtractConfig { s0: 1000, s1: 251_000, ..config(&dir, src, fmt.short()) };
        assert!(run(&c).outcome.is_done());
        let bps = fmt.bytes();
        assert!(text(&c, ".sigmf-data") == all[7 + 1000 * bps..][..250_000 * bps], "{fmt:?}: the source bytes");
        let g = guess(&c, ".sigmf-meta");
        assert_eq!((g.format, g.rate, g.fc), (Some((fmt, false)), Some(fs), Some(fc)));
        let meta = text(&c, ".sigmf-meta");
        assert!(meta.contains_str("\"wvt:extract\"") && meta.contains_str("\"sample_start\": 1000"));
        assert!(!meta.contains_str("core:datetime"), "no made-up start time");
    }
    // Big-endian with swapped I/Q comes out little-endian in the standard order.
    let mut src = recording(&dir.path().join("be"), &x, SampleFormat::Ci16, fs, fc);
    src.fp = FormatParams { big_endian: true, swap_iq: true, ..src.fp };
    let c = config(&dir, src, "be_out");
    assert!(run(&c).outcome.is_done());
    assert!(output(&c, SampleFormat::Ci16) == samples(&c.src));
}

#[test]
fn band_mixes_filters_and_decimates() {
    let dir = tempfile::tempdir().unwrap();
    let (fs, fc) = (1e6, 100e6);
    // Band 150..250 kHz above fc: tones at the low edge, inside and at the high edge,
    // and one outside that folds to -25 kHz after decimation by 8.
    let x = tones(2_000_000, fs, &[(150e3, 0.1), (230e3, 0.3), (250e3, 0.1), (300e3, 0.3)]);
    let src = recording(&dir.path().join("src"), &x, SampleFormat::Cf32, fs, fc);
    let c = ExtractConfig { band: Some((fc + 150e3, fc + 250e3)), ..config(&dir, src, "out") };
    let p = plan(&c).unwrap();
    assert_eq!((p.decim, p.rate, p.center, p.samples), (8, 125e3, fc + 200e3, 250_000));
    assert!(run(&c).outcome.is_done());
    let y = output(&c, SampleFormat::Cf32);
    assert_eq!(y.len(), 250_000);
    near(level_db(&y, 30e3, p.rate, 0.3), 0.0, 0.1, "inside the band");
    near(level_db(&y, -50e3, p.rate, 0.1), 0.0, 0.1, "the low edge");
    near(level_db(&y, 50e3, p.rate, 0.1), 0.0, 0.1, "the high edge");
    assert!(level_db(&y, -25e3, p.rate, 0.3) < -70.0, "the tone outside the band");
    let g = guess(&c, ".sigmf-meta");
    assert_eq!((g.format, g.rate, g.fc), (Some((SampleFormat::Cf32, false)), Some(125e3), Some(fc + 200e3)));

    // ci16: scaled by 32768.
    let c = ExtractConfig { ci16: true, path: format!("{}16", c.path).into(), ..c };
    let s = run(&c);
    assert!(s.outcome.is_done() && s.clipped == 0);
    near(level_db(&output(&c, SampleFormat::Ci16), 30e3, p.rate, 0.3), 0.0, 0.1, "ci16");
    // Loud values are clipped and counted.
    let src = recording(&dir.path().join("loud"), &tones(400_000, fs, &[(200e3, 1.5)]), SampleFormat::Cf32, fs, fc);
    let c = ExtractConfig { band: c.band, ci16: true, ..config(&dir, src, "loud_out") };
    let s = run(&c);
    assert!(s.outcome.is_done() && s.clipped > 0);
}

/// The export (chunks of 4 M input samples) against one pass of the filter.
#[test]
fn chunks_join() {
    let dir = tempfile::tempdir().unwrap();
    let (fs, fc) = (1e6, 100e6);
    let x = tones(9_000_000, fs, &[(230e3, 0.3), (-100e3, 0.2)]);
    let src = recording(&dir.path().join("src"), &x, SampleFormat::Cf32, fs, fc);
    let c = ExtractConfig { band: Some((fc + 250e3, fc + 150e3)), s0: 12345, ..config(&dir, src, "out") };
    let p = plan(&c).unwrap();
    assert!(run(&c).outcome.is_done());
    let h = design_lowpass(p.taps, p.cutoff);
    let job = ChanJob {
        file: c.src.file.as_ref().unwrap(),
        fp: c.src.fp,
        in_start: c.s0 - h.len() as i64 / 2,
        decim: p.decim,
        frac: p.offset / fs,
        h: &h,
        progress: None,
    };
    let mut want = vec![[0f32; 2]; p.samples as usize];
    assert!(channelize_cpu(&job, &mut want, &never, true));
    let y = output(&c, SampleFormat::Cf32);
    assert_eq!(y.len(), want.len());
    let peak = want.iter().map(|v| v[0].hypot(v[1])).fold(0.0, f32::max);
    let diff = y.iter().zip(&want).map(|(a, b)| (a[0] - b[0]).hypot(a[1] - b[1])).fold(0.0, f32::max);
    assert!(diff <= 1e-5 * peak, "{diff} of {peak}");
}

#[test]
fn checks() {
    let dir = tempfile::tempdir().unwrap();
    let (fs, fc) = (1e6, 100e6);
    let x = tones(100_000, fs, &[(1e3, 0.5)]);
    let src = recording(&dir.path().join("src.cf32"), &x, SampleFormat::Cf32, fs, fc);
    let base = config(&dir, src, "out");
    assert!(plan(&base).is_ok(), "a whole-file copy is fine");
    let bad = |what: &str, change: &dyn Fn(&mut ExtractConfig)| {
        let mut c = base.clone();
        change(&mut c);
        let e = plan(&c).unwrap_err();
        assert!(e.contains(what), "{what}: {e}");
    };
    bad("end must be after", &|c| c.s1 = c.s0);
    bad("inside the file (0 s to 100 ms)", &|c| c.s1 += 1);
    bad("inside the loaded segment", &|c| c.limit = Some((1000, i64::MAX)));
    bad("inside the capture (99.5 MHz to 100.5 MHz)", &|c| c.band = Some((fc + 400e3, fc + 600e3)));
    bad("wider than 80 %", &|c| c.band = Some((fc - 450e3, fc + 450e3)));
    bad("at least 10 Hz wide", &|c| c.band = Some((fc, fc + 5.0)));
    bad("needs a width", &|c| c.band = Some((fc, fc)));
    bad("choose an output", &|c| c.path = "".into());
    bad("replace the source", &|c| {
        c.container = FileContainer::Raw;
        c.path = c.src.file.as_ref().unwrap().path().into();
    });

    // An existing output is kept unless overwrite is on.
    assert!(run(&base).outcome.is_done());
    assert!(plan(&base).unwrap().exists);
    assert!(ExtractJob::start(base.clone()).is_err_and(|e| e.ends_with("out.sigmf-data exists")));
    assert!(run(&ExtractConfig { overwrite: true, ..base.clone() }).outcome.is_done());

    // Raw output with the default name opens again with the right settings.
    let mut c = ExtractConfig { band: Some((fc - 100e3, fc + 100e3)), container: FileContainer::Raw, ..base };
    let p = plan(&c).unwrap();
    let name = dir.path().join("wvt_20261020_120000_100.000MHz_1MSps.cf32");
    c.path = default_path(name.to_str().unwrap().as_bytes(), 0.25, p.center, p.rate);
    assert!(c.path.ends_with_str("wvt_20261020_120000_0.25s_100MHz_250kSps"), "{}", c.path);
    assert!(run(&c).outcome.is_done());
    let g = guess(&c, ".cf32");
    assert_eq!((g.format, g.rate, g.fc), (Some((SampleFormat::Cf32, false)), Some(p.rate), Some(p.center)));
    assert_eq!(default_path(b"/d/100MHz.iq", 1.0, 0.0, 2e6), "/d/extract_1s_0MHz_2MSps");
}

#[test]
fn start_time() {
    let dir = tempfile::tempdir().unwrap();
    let src = recording(&dir.path().join("x"), &tones(100_000, 1e6, &[(1e3, 0.5)]), SampleFormat::Cf32, 1e6, 0.0);
    let source_start = Some(wvt_io::meta::parse_iso_time(b"2026-10-20T12:00:00.000Z"));
    let c = ExtractConfig { source_start, s0: 25_000, ..config(&dir, src, "out") };
    assert!(run(&c).outcome.is_done());
    assert!(text(&c, ".sigmf-meta").contains_str("\"core:datetime\": \"2026-10-20T12:00:00.025Z\""));
}

#[test]
fn cancel_deletes_the_files() {
    let dir = tempfile::tempdir().unwrap();
    let src = recording(&dir.path().join("x"), &tones(8_000_000, 1e6, &[(1e3, 0.5)]), SampleFormat::Cf32, 1e6, 0.0);
    // A narrow band: many taps, so the job is still running when it is cancelled.
    let c = ExtractConfig { band: Some((-2e3, 2e3)), ..config(&dir, src, "out") };
    let mut job = ExtractJob::start(c).unwrap();
    while job.status().progress == 0.0 && job.status().outcome == Outcome::Running {
        std::thread::sleep(Duration::from_millis(1));
    }
    job.cancel();
    assert_eq!(job.status().outcome, Outcome::Cancelled);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "only the source is left");
}

/// BLUE output (issue #133).
#[test]
fn blue() {
    let dir = tempfile::tempdir().unwrap();
    let (fs, fc, n) = (1e6, 100e6, 50_000);
    let src = recording(&dir.path().join("src"), &tones(n, fs, &[(2e3, 0.5)]), SampleFormat::Cf32, fs, fc);
    let all = std::fs::read(dir.path().join("src")).unwrap();
    // Full band: the samples are copied after a 512-byte header.
    let start = 1767225600.0; // 2026-01-01
    let c = ExtractConfig {
        container: FileContainer::Blue,
        source_start: Some(start),
        s0: 1000,
        ..config(&dir, src.clone(), "blue.tmp")
    };
    let p = plan(&c).unwrap();
    assert!(p.data_path == c.path && p.meta_path.is_empty(), "the name keeps .tmp, and there is one file");
    assert!(p.bytes > (n - 1000) as f64 * 8.0 + 512.0, "the bytes include the header");
    assert!(run(&c).outcome.is_done());
    let got = text(&c, "");
    assert!(got.starts_with(b"BLUE") && got[512..].starts_with(&all[8000..]), "the samples follow the header");
    let g = guess(&c, "");
    assert_eq!((g.source.as_str(), g.rate, g.fc, g.header_bytes), ("BLUE header", Some(fs), Some(fc), 512));
    near(g.start_time, start + 1000.0 / fs, 1e-5, "the start time");
    let mut again = open(Path::new(&c.path.to_string()), SampleFormat::Ci8, fs, fc);
    g.apply(&mut again.fp);
    assert_eq!(samples(&again).len(), n - 1000, "the keywords after the samples are not samples");
    let h = Header::read_file(&c.path).unwrap();
    assert!(!h.framed());
    assert!(h.find("WVT_META").unwrap().text.contains_str("\"wvt:extract\": {\"source\""));
    assert!(h.find("DESCRIPTION").is_some() && h.find("RECORDER").unwrap().text == "wvt");
    assert!(ExtractJob::start(c.clone()).is_err(), "an existing file is not replaced");
    assert!(run(&ExtractConfig { overwrite: true, ..c }).outcome.is_done());

    // A band to type 2000, ci16: the frames, the rate and the band center.
    let c = ExtractConfig {
        container: FileContainer::Blue,
        blue: BlueLayout::Frames(1000),
        band: Some((fc - 10e3, fc + 20e3)),
        ci16: true,
        ..config(&dir, src, "band")
    };
    let p = plan(&c).unwrap();
    assert!(run(&c).outcome.is_done());
    let g = guess(&c, ".tmp");
    assert_eq!(g.source, "BLUE header (type 2000, 1000-sample frames)");
    assert_eq!((g.format, g.fc), (Some((SampleFormat::Ci16, false)), Some(p.center)));
    near(g.rate.unwrap(), p.rate, 1e-6, "the rate");
    let mut again = open(Path::new(&format!("{}.tmp", c.path)), SampleFormat::Ci8, fs, fc);
    g.apply(&mut again.fp);
    assert_eq!(samples(&again).len() as i64, p.samples, "the last frame is partial");

    // BLUE has no cu8: the copy is ci8 (minus 128), lossless.
    let bytes: Vec<u8> = (0..20_000).map(|i| (i * 7) as u8).collect();
    std::fs::write(dir.path().join("u8"), &bytes).unwrap();
    let src = open(&dir.path().join("u8"), SampleFormat::Cu8, fs, fc);
    let c = ExtractConfig { container: FileContainer::Blue, ..config(&dir, src, "cu8") };
    assert!(run(&c).outcome.is_done());
    let got = text(&c, ".tmp");
    assert!(got[512..].iter().zip(&bytes).all(|(a, b)| *a == b ^ 0x80));
    assert_eq!(guess(&c, ".tmp").format, Some((SampleFormat::Ci8, false)));
    assert!(Header::read_file(format!("{}.tmp", c.path).as_bytes()).unwrap().find("WVT_SOURCE_FORMAT").is_some());
}
