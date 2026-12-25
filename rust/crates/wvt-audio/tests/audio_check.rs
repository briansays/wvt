//! The checks of tools/audio_check.cpp (tones in every mode, drift, squelch), and of the
//! ring, the callback, the sessions and the export, which C++ has no checks for.
use std::f64::consts::TAU;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bstr::{BString, ByteSlice};
use num_complex::Complex64;
use wvt_audio::demod::{AudioDemod, AudioMode, AudioParams, Deemphasis};
use wvt_audio::engine::{AudioEngine, Output, Stats};
use wvt_audio::export::{WavExportConfig, WavExportJob};
use wvt_audio::output::{Controls, Player};
use wvt_audio::ring::AudioRing;
use wvt_common::os;
use wvt_common::sample_ring::SampleRing;
use wvt_dsp::engine::Source;
use wvt_dsp::fft::Fft;
use wvt_dsp::filter::{make_window, WindowType};
use wvt_dsp::Cf32;
use wvt_io::format::{encode, FormatParams, SampleFormat};
use wvt_io::iq_file::IqFile;

struct Rng(u64);
impl Rng {
    fn uniform(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) + 1) as f64 / (1u64 << 53) as f64
    }
    fn noise(&mut self) -> f32 {
        ((-2.0 * self.uniform().ln()).sqrt() * (TAU * self.uniform()).cos()) as f32
    }
}

struct Tone {
    freq: f64,
    snr_db: f64,
    rms: f64,
}
/// The strongest tone at the end of the audio.
fn tone(a: &[f32]) -> Tone {
    const N: usize = 32768;
    let a = &a[a.len() - N..];
    let mut x: Vec<Cf32> =
        a.iter().zip(make_window(WindowType::BlackmanHarris, N)).map(|(a, w)| [a * w, 0.0]).collect();
    Fft::get(N).forward(&mut x);
    let p: Vec<f64> = x[..N / 2].iter().map(|v| f64::from(v[0]).powi(2) + f64::from(v[1]).powi(2)).collect();
    let top = (1..N / 2).max_by(|&a, &b| p[a].total_cmp(&p[b])).unwrap();
    let (mut signal, mut rest) = (0.0, 1e-30);
    for (i, p) in p.iter().enumerate().skip(1) {
        *if i.abs_diff(top) <= 4 { &mut signal } else { &mut rest } += p;
    }
    let rms = (a.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / N as f64).sqrt();
    Tone { freq: top as f64 * 48000.0 / N as f64, snr_db: 10.0 * (signal / rest).log10(), rms }
}

/// `signal` (over the time in s) with some noise.
fn samples(fs: f64, seconds: f64, signal: impl Fn(f64) -> Complex64) -> Vec<Cf32> {
    let mut rng = Rng(1);
    let part = |v: f64, rng: &mut Rng| v as f32 + 1e-3 * rng.noise();
    let at = |k: usize| signal(k as f64 / fs);
    (0..(fs * seconds) as usize).map(|k| [part(at(k).re, &mut rng), part(at(k).im, &mut rng)]).collect()
}
/// Demodulated in blocks of any size.
fn audio(p: &AudioParams, fs: f64, x: &[Cf32], trim: f64) -> Vec<f32> {
    let mut d = AudioDemod::new(fs, 48000.0, p);
    d.set_ratio_trim(trim);
    let (mut rng, mut out, mut rest) = (Rng(7), Vec::new(), x);
    while !rest.is_empty() {
        let (a, b) = rest.split_at(rest.len().min(500 + (rng.uniform() * 59500.0) as usize));
        d.process(a, &mut out);
        rest = b;
    }
    out
}
fn params(mode: AudioMode, offset: f64) -> AudioParams {
    AudioParams { mode, offset, bw: mode.default_bw(), ..Default::default() }
}
fn check_tone(p: AudioParams, fs: f64, hz: f64, signal: impl Fn(f64) -> Complex64) {
    let a = audio(&p, fs, &samples(fs, 1.5, signal), 0.0);
    let t = tone(&a);
    let what = format!("{} at {fs}: {} Hz, SNR {} dB, rms {}", p.mode.name(), t.freq, t.snr_db, t.rms);
    assert!((t.freq - hz).abs() < 6.0 && t.snr_db > 30.0 && t.rms > 0.02 && t.rms < 1.0, "{what}");
    assert!((a.len() as f64 - 72000.0).abs() < 200.0, "{what}, {} samples", a.len());
}
fn fm(offset: f64, deviation: f64) -> impl Fn(f64) -> Complex64 {
    move |t| Complex64::from_polar(0.3, TAU * offset * t - deviation / 1000.0 * (TAU * 1000.0 * t).cos())
}
fn all_modes(fs: f64) {
    check_tone(params(AudioMode::Nfm, 0.12 * fs), fs, 1000.0, fm(0.12 * fs, 2.5e3));
    check_tone(params(AudioMode::Am, -0.1 * fs), fs, 400.0, |t| {
        Complex64::from_polar(0.2 * (1.0 + 0.6 * (TAU * 400.0 * t).sin()), -TAU * 0.1 * fs * t)
    });
    if fs >= 1e6 {
        check_tone(params(AudioMode::Wfm, 0.05 * fs), fs, 1000.0, fm(0.05 * fs, 60e3));
    }
    let carrier = 0.2 * fs;
    let at = |a: f64, hz: f64| move |t: f64| Complex64::from_polar(a, TAU * hz * t);
    check_tone(params(AudioMode::Usb, carrier + 1400.0), fs, 1200.0, at(0.05, carrier + 1200.0));
    check_tone(params(AudioMode::Lsb, carrier - 1400.0), fs, 900.0, at(0.05, carrier - 900.0));
    check_tone(params(AudioMode::Cw, carrier), fs, 700.0, at(0.01, carrier));
}
#[test]
fn tones_at_250_ksps() {
    all_modes(250e3);
}
#[test]
fn tones_at_2_4_msps() {
    all_modes(2.4e6);
}
#[test]
fn tones_at_10_msps() {
    all_modes(10e6);
}

#[test]
fn drift_and_squelch() {
    let am = params(AudioMode::Am, 0.0);
    let x = samples(1e6, 4.0, |_| 0.1.into());
    let ppm = (audio(&am, 1e6, &x, 500e-6).len() as f64 / audio(&am, 1e6, &x, 0.0).len() as f64 - 1.0) * 1e6;
    assert!((ppm - 500.0).abs() < 30.0, "{ppm}");

    let p = AudioParams { squelch: true, squelch_db: -40.0, ..params(AudioMode::Nfm, 0.0) };
    assert!(tone(&audio(&p, 1e6, &samples(1e6, 1.0, |_| 0.0.into()), 0.0)).rms < 1e-4, "closed on noise");
    assert!(tone(&audio(&p, 1e6, &samples(1e6, 1.5, fm(0.0, 2.5e3)), 0.0)).rms > 0.05, "open on a signal");
}

#[test]
fn blocks_and_changes() {
    let x = samples(1e6, 0.3, fm(1e5, 2.5e3));
    let p = params(AudioMode::Nfm, 1e5);
    let mut whole = Vec::new();
    let mut d = AudioDemod::new(1e6, 48000.0, &p);
    d.process(&x, &mut whole);
    let parts = audio(&p, 1e6, &x, 0.0);
    assert_eq!(whole.len(), parts.len());
    assert!(whole.iter().zip(&parts).all(|(a, b)| (a - b).abs() < 1e-4), "blocks do not change the audio");
    // Less gain half way: no break in the level but the gain, and no new filters.
    let mut changed = Vec::new();
    d.reset();
    d.process(&x[..150_000], &mut changed);
    let n = changed.len();
    d.set_params(&AudioParams { gain_db: -20.0, ..p });
    d.process(&x[150_000..], &mut changed);
    assert_eq!(changed.len(), whole.len());
    assert!((n + 64..whole.len()).all(|i| (changed[i] * 10.0 - whole[i]).abs() < 1e-3));
    // A de-emphasis makes new ones.
    d.set_params(&AudioParams { deemphasis: Deemphasis::Us50, ..p });
    assert_eq!(d.channel_db(), -200.0);
}

#[test]
fn ring() {
    let r = AudioRing::new(1000);
    assert_eq!(r.capacity(), 1024);
    let x: Vec<f32> = (0..1500).map(|k| k as f32).collect();
    assert_eq!((r.push(&x), r.fill()), (1024, 1024));
    let mut y = [0f32; 600];
    assert_eq!((r.pop(&mut y), y[599]), (600, 599.0));
    assert_eq!((r.push(&x), r.written()), (600, 1624));
    r.skip_to(1620);
    assert_eq!((r.pop(&mut y), y[0], r.read_pos()), (4, 596.0, 1624));
    assert_eq!(r.pop(&mut y), 0);

    // From two threads: every sample, in order.
    let r = Arc::new(AudioRing::new(64));
    let w = r.clone();
    let t = std::thread::spawn(move || {
        let x: Vec<f32> = (0..100_000).map(|k| k as f32).collect();
        let mut at = 0;
        while at < x.len() {
            at += w.push(&x[at..(at + 50).min(x.len())]);
        }
    });
    let mut next = 0;
    while next < 100_000 {
        let n = r.pop(&mut y);
        for v in &y[..n] {
            assert_eq!(*v, next as f32);
            next += 1;
        }
    }
    t.join().unwrap();
}

#[test]
fn callback() {
    let (ring, c) = (Arc::new(AudioRing::new(48000)), Arc::new(Controls::default()));
    c.restart(1000);
    let mut p = Player::new(ring.clone(), c.clone(), 48000);
    let mut out = [9f32; 200];
    let mut next = |p: &mut Player| {
        p.fill(&mut out, 2, |v| v);
        out
    };
    ring.push(&[0.5; 999]);
    assert_eq!(next(&mut p), [0.0; 200], "silent until there is enough");
    ring.push(&[0.5; 251]);
    let first = next(&mut p);
    assert_eq!(first, [0.5; 200], "both channels");
    c.set_volume(0.5, false);
    let ramp = next(&mut p);
    assert!(ramp[0] == 0.5 && ramp.windows(2).all(|w| w[1] <= w[0] && w[0] - w[1] < 0.01), "no click");
    assert_eq!(next(&mut p), [0.25; 200]);
    assert_eq!((c.take_peak(), c.take_peak()), (0.5, 0.0));
    c.set_paused(true);
    assert_eq!((next(&mut p), ring.fill()), ([0.0; 200], 950), "a pause keeps the samples");
    c.set_paused(false);
    c.set_volume(1.0, true);
    next(&mut p);
    assert_eq!((next(&mut p), ring.fill()), ([0.0; 200], 750), "mute does not");
    for _ in 0..8 {
        next(&mut p);
    }
    assert_eq!((c.underruns(), ring.fill()), (1, 0));
    c.restart(1);
    c.set_draining(true);
    ring.push(&[0.5; 50]);
    next(&mut p);
    assert_eq!(c.underruns(), 0, "the end of a file is none");
}

/// A sound card with another rate gets the same tone.
#[test]
fn callback_resamples() {
    for rate in [44100u32, 96000, 24000] {
        let (ring, c) = (Arc::new(AudioRing::new(1 << 17)), Arc::new(Controls::default()));
        c.restart(1);
        let mut p = Player::new(ring.clone(), c.clone(), rate);
        let x: Vec<f32> = (0..96000).map(|k| 0.5 * (TAU * 1000.0 * f64::from(k) / 48000.0).sin() as f32).collect();
        ring.push(&x);
        let mut y = vec![0f32; rate as usize];
        y.chunks_mut(512).for_each(|out| p.fill(out, 1, |v| v));
        let crossings = y.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        // Without the first call, where the volume rises from 0.
        let y = &y[512..];
        let level = (2.0 * y.iter().map(|v| v * v).sum::<f32>() / y.len() as f32).sqrt();
        assert!((999..=1000).contains(&crossings) && (level - 0.5).abs() < 0.001, "{rate}: {crossings}, {level}");
        let used = 96000 - ring.fill();
        assert!((48000..48100).contains(&used) && c.underruns() == 0, "{rate}: {used}");
    }
}

struct File {
    dir: tempfile::TempDir,
    src: Source,
    n: i64,
}
impl File {
    /// 1 s of FM.
    fn new() -> File {
        let dir = tempfile::tempdir().unwrap();
        let x = samples(1e6, 1.0, fm(1e5, 2.5e3));
        let mut raw = Vec::new();
        encode(SampleFormat::Ci16, &x, &mut raw);
        let path = dir.path().join("x.cs16");
        std::fs::write(&path, raw).unwrap();
        let file = Some(Arc::new(IqFile::open(&os::from_path(&path)).unwrap()));
        let fp = FormatParams { fmt: SampleFormat::Ci16, ..Default::default() };
        File { dir, src: Source { file, fp, fs: 1e6, fc: 0.0 }, n: x.len() as i64 }
    }
    fn at(&self, name: &str) -> BString {
        os::join(os::from_path(self.dir.path()), name)
    }
}
fn wav(path: &[u8]) -> Vec<f32> {
    let b = std::fs::read(os::to_path(path)).unwrap();
    assert_eq!(u32::from_le_bytes(*b[40..].first_chunk().unwrap()) as usize, b.len() - 44);
    b[44..].chunks(2).map(|v| f32::from(i16::from_le_bytes([v[0], v[1]])) / 32767.0).collect()
}
#[track_caller]
fn until(e: &AudioEngine, what: &str, ok: impl Fn(&Stats) -> bool) -> Stats {
    let start = Instant::now();
    loop {
        let s = e.stats().unwrap();
        if ok(&s) {
            return s;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "{what}: {s:?}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn export() {
    let f = File::new();
    let p = params(AudioMode::Nfm, 1e5);
    let cfg = |s0, s1, name| WavExportConfig { src: f.src.clone(), s0, s1, params: p, path: f.at(name) };
    let mut job = WavExportJob::start(cfg(0, f.n, "a.wav")).unwrap();
    while job.status().active {
        std::thread::sleep(Duration::from_millis(1));
    }
    job.cancel();
    let s = job.status();
    assert_eq!((s.error.as_str(), s.progress), ("", 1.0));
    let a = wav(&s.path);
    assert!((s.seconds * 48000.0 - a.len() as f64).abs() < 0.5 && (a.len() as i64 - 48000).abs() < 200);
    assert!((tone(&a).freq - 1000.0).abs() < 6.0);
    let error = |c| WavExportJob::start(c).err().unwrap();
    assert_eq!(error(cfg(5, 5, "b.wav")), "nothing to export");
    assert!(error(cfg(0, f.n, "a.wav")).contains("a.wav"), "it does not replace a file");
}

#[test]
fn a_file_session() {
    let f = File::new();
    let woken = Arc::new(AtomicUsize::new(0));
    let w = woken.clone();
    let mut e = AudioEngine::new(move || {
        w.fetch_add(1, Relaxed);
    });
    let p = params(AudioMode::Nfm, 1e5);
    assert!(e.stats().is_none() && e.start_wav(b"x.wav".as_bstr()).is_err());
    let none = Source::default();
    assert_eq!(e.start_file(&none, (0, 5), 0, false, &p, Output::None).unwrap_err(), "no file loaded");
    assert!(e.start_file(&f.src, (5, 5), 0, false, &p, Output::None).unwrap_err().contains("empty"));
    let missing = e.start_file(&f.src, (0, f.n), 0, false, &p, Output::Require("no such device"));
    assert!(missing.is_err() && !e.running());

    e.start_file(&f.src, (0, f.n), f.n / 2, false, &p, Output::None).unwrap();
    let s = until(&e, "it ends", |s| s.finished);
    assert!(!s.live && s.device.is_none() && s.if_rate > 25e3 && s.channel_db > -12.0 && s.channel_db < -9.0);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(woken.load(Relaxed), 1);
    // Paused at its start, then with a WAV file from there to the end.
    e.set_paused(true);
    e.seek(0);
    until(&e, "it is back", |s| !s.finished && s.pos == Some(0.0) && s.paused);
    e.start_wav(f.at("s.wav").as_bstr()).unwrap();
    e.set_paused(false);
    let s = until(&e, "it ends again", |s| s.finished);
    let file = s.wav.unwrap();
    e.stop();
    assert!(e.stats().is_none());
    let a = wav(&file.path);
    assert!((file.seconds * 48000.0 - a.len() as f64).abs() < 0.5 && (a.len() as i64 - 48000).abs() < 200);
    assert!((tone(&a).freq - 1000.0).abs() < 6.0);
}

#[test]
fn a_live_session() {
    let ring = Arc::new(SampleRing::new(1 << 20, 4));
    let mut e = AudioEngine::default();
    let p = params(AudioMode::Nfm, 1e5);
    let output = Output::Optional("no such device");
    e.start_live(ring.clone(), SampleFormat::Ci16, 1e6, &p, output).unwrap();
    assert!(Arc::ptr_eq(e.live_ring().unwrap(), &ring));
    let dir = tempfile::tempdir().unwrap();
    let path = os::join(os::from_path(dir.path()), "l.wav");
    e.start_wav(path.as_bstr()).unwrap();
    let mut raw = Vec::new();
    encode(SampleFormat::Ci16, &samples(1e6, 1.0, fm(1e5, 2.5e3)), &mut raw);
    std::thread::sleep(Duration::from_millis(50)); // it starts at the newest sample
                                                   // A block at a time, when the one before it is done (without a sound card the audio
                                                   // ring does not move, but the marks of the playhead do).
    let mut seconds = 0.0;
    for part in raw.chunks(4 * 100_000) {
        ring.push(part);
        seconds += 0.1;
        until(&e, "the audio", |s| s.wav.as_ref().unwrap().seconds > seconds - 0.015);
    }
    let s = e.stats().unwrap();
    assert!(s.live && !s.error.is_empty() && s.resyncs == 0 && (s.channel_db + 10.5).abs() < 0.5, "{s:?}");
    e.stop();
    let a = wav(&path);
    assert!(a.len() > 47000 && (tone(&a).freq - 1000.0).abs() < 6.0);
}

/// Opens the sound card (muted): `cargo test -p wvt-audio -- --ignored`.
#[test]
#[ignore = "needs a sound card"]
fn a_sound_card() {
    println!("{:?}", wvt_audio::output::devices());
    let f = File::new();
    let mut e = AudioEngine::default();
    e.set_volume(0.0, true);
    e.start_file(&f.src, (0, f.n), 0, false, &params(AudioMode::Nfm, 1e5), Output::Require("")).unwrap();
    let start = Instant::now();
    let s = until(&e, "it ends", |s| s.finished);
    println!("{:.3} s, {s:?}", start.elapsed().as_secs_f64());
    assert!((start.elapsed().as_secs_f64() - 1.0).abs() < 0.5 && s.underruns == 0 && s.device.is_some());
}
