//! The checks of tools/gpu_check.cpp (issues #3, #21 and #111): the jobs of the GPU against
//! those of the CPU, and what happens after a failure. Without a usable GPU only the rules are
//! checked; WVT_REQUIRE_GPU=1 makes that an error, for a computer that has one.
use std::f64::consts::TAU;
use std::path::Path;
use std::sync::Arc;

use wvt_common::progress::Progress;
use wvt_dsp::analysis::{self, AnaKind, AnaRegion, AnaReq, AnaRes, CorrelationParams, CycloParams, Output};
use wvt_dsp::engine::*;
use wvt_dsp::extract::{ExtractConfig, ExtractJob};
use wvt_dsp::fft::Fft;
use wvt_dsp::filter::{design_lowpass, make_window, WindowType};
use wvt_dsp::Cf32;
use wvt_gpu::{Limits, Mode, Status};
use wvt_io::format::{decode, encode, FormatParams, SampleFormat};
use wvt_io::iq_file::IqFile;

mod common;
use common::Rng;

const FS: f64 = 20e6;

/// Two tones, a chirp of 2 MHz/ms, pulses of 1 us every 100 us, and noise at -60 dBFS.
fn signal(n: usize) -> Vec<Cf32> {
    let mut r = Rng::new(1);
    let turn = |x: f64| [(TAU * x.fract()).cos(), (TAU * x.fract()).sin()];
    let sample = |i: usize| {
        let i = i as f64;
        let t = (i / FS) % 1e-3;
        let parts = [(0.3, turn(0.11 * i)), (0.01, turn(-0.27 * i)), (0.05, turn(-0.2 * FS * t + 0.5 * 2e9 * t * t))];
        let mut v = [0, 1].map(|k| parts.iter().map(|(a, p)| a * p[k]).sum::<f64>());
        if (i / FS) % 100e-6 < 1e-6 {
            v[0] += 0.4 * turn(0.4 * i)[0];
        }
        v.map(|v| (v + 0.0007 * (2.0 * r.uniform() - 1.0)) as f32)
    };
    (0..n).map(sample).collect()
}
fn raw(x: &[Cf32], fp: &FormatParams) -> Vec<u8> {
    let mut out = Vec::new();
    encode(fp.fmt, x, &mut out);
    if fp.big_endian {
        out.chunks_exact_mut(fp.fmt.bytes() / 2).for_each(<[u8]>::reverse);
    }
    out
}
fn file(path: &Path, x: &[Cf32], fp: FormatParams) -> IqFile {
    let mut all = vec![0x5a; fp.header_bytes as usize];
    all.extend(raw(x, &fp));
    std::fs::write(path, all).unwrap();
    IqFile::open(path.to_str().unwrap().as_bytes()).unwrap()
}
fn format(fmt: SampleFormat) -> FormatParams {
    FormatParams { fmt, ..Default::default() }
}
fn restart() {
    wvt_gpu::init(Mode::Auto, None).unwrap();
}
/// Runs `job` while each call of the GPU fails.
fn failing<T>(job: impl FnOnce() -> T) -> T {
    std::env::set_var("WVT_GPU_FORCE_FAIL", "1");
    let out = job();
    std::env::remove_var("WVT_GPU_FORCE_FAIL");
    out
}
/// The same job on the CPU and on the GPU.
fn both<T>(mut job: impl FnMut() -> T) -> [T; 2] {
    wvt_gpu::set_enabled(false);
    let cpu = job();
    wvt_gpu::set_enabled(true);
    [cpu, job()]
}

/// The powers over the median by 20 dB are within 0.05 dB, and what is zero on the CPU is zero.
#[track_caller]
fn same_powers(cpu: &[f32], gpu: &[f32], what: &str) {
    let mut sorted = cpu.to_vec();
    let floor = *sorted.select_nth_unstable_by(cpu.len() / 2, f32::total_cmp).1;
    let mut most = 0f32;
    for (&c, &g) in cpu.iter().zip(gpu) {
        if c == 0.0 {
            assert_eq!(g, 0.0, "{what}: outside the file");
        } else if c >= floor * 100.0 {
            most = most.max((10.0 * (g / c).log10()).abs());
        }
    }
    assert!(most <= 0.05, "{what}: {most} dB");
}
/// The largest difference is at most `tol` of the largest value.
#[track_caller]
fn same_samples(cpu: &[Cf32], gpu: &[Cf32], tol: f32, what: &str) {
    let peak = cpu.iter().map(|v| v[0].hypot(v[1])).fold(0.0, f32::max);
    let diff = cpu.iter().zip(gpu).map(|(a, b)| (a[0] - b[0]).hypot(a[1] - b[1])).fold(0.0, f32::max);
    assert!(diff <= tol * peak, "{what}: {diff} of {peak}");
}

/// The state is one of the whole process: all in one test.
#[test]
fn gpu() {
    rules();
    if !wvt_gpu::info().available {
        let why = wvt_gpu::info().reason;
        assert!(std::env::var_os("WVT_REQUIRE_GPU").is_none(), "no GPU: {why}");
        println!("not compared with the CPU: {why}");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("signal");
    let x = signal(26_000_000);
    spectrogram(&path, &x);
    waterfall(&path, &x);
    live(&x);
    channel(&path, &x);
    export(dir.path(), &x);
    fft();
    analyses(&path);
}

fn rules() {
    wvt_gpu::init(Mode::Off, None).unwrap();
    wvt_gpu::set_enabled(true);
    assert!(!wvt_gpu::enabled() && !wvt_gpu::info().available, "off stays off");
    assert!(!wvt_gpu::spectrogram_usable());

    restart();
    let info = wvt_gpu::info();
    println!("{info:?}");
    assert_eq!(wvt_gpu::enabled(), info.available);
    assert!(info.available || !info.reason.is_empty());
    let on = wvt_gpu::init(Mode::On, None);
    assert_eq!(on.is_ok(), info.available, "{on:?}");
    wvt_gpu::init(Mode::Auto, Some(9999)).unwrap();
    assert!(!wvt_gpu::enabled(), "there is no such device");
    assert!(!wvt_gpu::list_devices().is_empty());
    restart();
}

#[track_caller]
fn same_spectrogram(j: &SpecJob, what: &str) {
    let mut cpu = vec![0f32; j.rows * j.cols];
    let mut gpu = vec![-1f32; j.rows * j.cols];
    assert!(spectrogram_cpu(j, &mut cpu, &never));
    assert_eq!(wvt_gpu::spectrogram(j, &mut gpu, &never), Status::Done, "{what}");
    same_powers(&cpu, &gpu, what);
}
fn norm_of(win: &[f32]) -> f32 {
    (1.0 / win.iter().map(|&w| f64::from(w)).sum::<f64>().powi(2)) as f32
}

fn spectrogram(path: &Path, x: &[Cf32]) {
    let n = 4_000_000;
    let x = &x[..n];
    let ci16 = format(SampleFormat::Ci16);
    let mut formats: Vec<FormatParams> = SampleFormat::ALL.into_iter().map(format).collect();
    formats.push(FormatParams { big_endian: true, ..Default::default() });
    formats.push(FormatParams { big_endian: true, ..ci16 });
    formats.push(FormatParams { swap_iq: true, ..ci16 });
    formats.push(FormatParams { header_bytes: 3, ..ci16 });
    let win = make_window(WindowType::BlackmanHarris, 1024);
    for fp in formats {
        let file = file(path, x, fp);
        // The first FFTs start before the file.
        let hop = n as f64 / 256.0;
        let norm = norm_of(&win);
        let (rows, avg, cols) = (256, 4, 512);
        let j =
            SpecJob { file: &file, fp, s0: -3000.0, hop, rows, avg, n: 1024, cols, win: &win, norm, progress: None };
        same_spectrogram(&j, &format!("{fp:?}"));
        if fp != ci16 {
            continue;
        }
        let win = make_window(WindowType::Hann, 8192);
        let (norm, hop) = (norm_of(&win), 3000.0);
        let one = SpecJob { s0: 0.0, hop, rows: 1024, avg: 1, n: 8192, cols: 8192, win: &win, norm, ..j };
        same_spectrogram(&one, "one FFT in a row");
        same_spectrogram(&SpecJob { s0: n as f64 + 10000.0, rows: 16, ..one }, "past the end");
    }
}

fn waterfall(path: &Path, x: &[Cf32]) {
    let (n, fp) = (24_000_000, format(SampleFormat::Ci16));
    let file = Arc::new(file(path, &x[..n], fp));
    // Rows longer than one chunk of the GPU (8 M samples).
    let win = make_window(WindowType::BlackmanHarris, 65536);
    let (hop, norm) = (n as f64 / 2.0, norm_of(&win));
    let j = SpecJob {
        file: &file,
        fp,
        s0: 0.0,
        hop,
        rows: 2,
        avg: 300,
        n: 65536,
        cols: 2048,
        win: &win,
        norm,
        progress: None,
    };
    same_spectrogram(&j, "300 FFTs in a row");
    assert_eq!(wvt_gpu::spectrogram(&j, &mut vec![0.0; 4096], &|| true), Status::Cancelled);

    let src = Source { file: Some(file.clone()), fp, fs: FS, fc: 0.0 };
    let r = WaterfallReq { src, s0: 1000, s1: n as i64, nfft: 2048, ..Default::default() };
    let compute = || {
        let p = Progress::default();
        let w = compute_waterfall(&r, &never, Some(&p)).unwrap();
        assert_eq!(p.fraction(), Some(1.0));
        w
    };
    let [cpu, gpu] = both(compute);
    assert!(gpu.gpu && !cpu.gpu && gpu.ffts_per_row == cpu.ffts_per_row);
    let strong = cpu.db.iter().zip(&gpu.db).filter(|(c, _)| **c > cpu.p50 + 20.0);
    let most = strong.map(|(c, g)| (c - g).abs()).fold(0.0, f32::max);
    assert!(most <= 0.05, "{most} dB");

    let failed = failing(compute);
    assert!(!failed.gpu && failed.db == cpu.db, "the CPU takes over");
    assert!(!wvt_gpu::spectrogram_usable() && wvt_gpu::channel_usable() && wvt_gpu::enabled());
    restart();
    assert!(wvt_gpu::spectrogram_usable());
}

fn live(x: &[Cf32]) {
    let mut rows = wvt_gpu::LiveSpectrum::default();
    let ci16 = format(SampleFormat::Ci16);
    let swapped = FormatParams { big_endian: true, swap_iq: true, ..Default::default() };
    for (fp, n, frames) in [
        (format(SampleFormat::Cu8), 2048, 39),
        (ci16, 2048, 325),
        (ci16, 2048, 1000),
        (ci16, 1024, 1),
        (swapped, 4096, 50),
        (ci16, 65536, 200),
    ] {
        let raw = raw(&x[..n * frames], &fp);
        let win = make_window(WindowType::BlackmanHarris, n);
        let (mut cpu, mut gpu) = (vec![0f32; n], vec![-1f32; n]);
        let mut seg = vec![[0f32; 2]; n];
        for block in raw.chunks_exact(n * fp.fmt.bytes()) {
            decode(&fp, block, &mut seg);
            seg.iter_mut().zip(&win).for_each(|(s, w)| *s = s.map(|v| v * w));
            Fft::get(n).forward(&mut seg);
            let shifted = seg[n / 2..].iter().chain(&seg[..n / 2]);
            cpu.iter_mut().zip(shifted).for_each(|(p, v)| *p += v[0] * v[0] + v[1] * v[1]);
        }
        assert_eq!(rows.run(&raw, &fp, &win, &mut gpu), Status::Done);
        same_powers(&cpu, &gpu, &format!("live {fp:?}, {n}, {frames}"));
    }

    let raw = raw(&x[..2048], &ci16);
    let win = make_window(WindowType::Hann, 2048);
    let mut run = || rows.run(&raw, &ci16, &win, &mut [0.0; 2048]);
    assert!(matches!(failing(&mut run), Status::Failed(_)));
    assert!(!wvt_gpu::live_usable() && wvt_gpu::spectrogram_usable(), "only this path waits");
    assert_eq!(run(), Status::Unavailable);
    assert!(wvt_gpu::fallback_notes().contains("live spectrum"));
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert_eq!((run(), wvt_gpu::fallback_notes()), (Status::Done, String::new()));
    failing(&mut run);
    wvt_gpu::set_enabled(false);
    wvt_gpu::set_enabled(true);
    assert!(wvt_gpu::live_usable(), "the switch ends the wait");
}

fn channel(path: &Path, x: &[Cf32]) {
    let n = x.len() as i64;
    let ci16 = SampleFormat::Ci16;
    let mut open = (ci16, file(path, x, format(ci16)));
    for (fmt, in_start, len, decim, taps, frac) in [
        (ci16, 1000, 1_000_000, 8, 255, 0.11),
        (ci16, 5000, 100_000, 1, 8191, -0.27),
        (ci16, 0, 200_000, 4, 2047, 0.0),
        (ci16, -50_000, 100_000, 2, 511, 0.2),
        (ci16, n - 100_000, 50_000, 4, 1023, 0.05),
        (ci16, 0, 3_000_000, 8, 255, 0.11),
        (ci16, 0, 20_000, 10, 13001, 0.3),
        (SampleFormat::Cu8, 1000, 200_000, 8, 255, 0.11),
        (SampleFormat::Cf32, 1000, 200_000, 8, 255, 0.11),
    ] {
        if fmt != open.0 {
            open = (fmt, file(path, &x[..2_000_000], format(fmt)));
        }
        let h = design_lowpass(taps, 0.4 / decim as f64);
        let p = Progress::default();
        p.reset(len);
        let j = ChanJob { file: &open.1, fp: format(fmt), in_start, decim, frac, h: &h, progress: Some(&p) };
        let (mut cpu, mut gpu) = (vec![[0f32; 2]; len as usize], vec![[-9f32; 2]; len as usize]);
        assert_eq!(wvt_gpu::channelize(&j, &mut gpu, &never), Status::Done);
        assert_eq!(p.done(), len);
        assert!(channelize_cpu(&ChanJob { progress: None, ..j }, &mut cpu, &never, true));
        same_samples(&cpu, &gpu, 1e-4, &format!("channel {fmt:?} from {in_start}, {taps} taps, /{decim}"));
        assert_eq!(wvt_gpu::channelize(&j, &mut gpu, &|| true), Status::Cancelled);
    }

    // The reader of the plots, the audio and the analysis.
    let fp = format(ci16);
    let src = Source { file: Some(Arc::new(file(path, &x[..4_000_000], fp))), fp, fs: FS, fc: 0.0 };
    let reader = ChannelReader::new(&src, Some(Channel { offset: 2.2e6, bw: 1e6, ..Default::default() }));
    let read = || {
        let p = Progress::default();
        let mut y = vec![[0f32; 2]; 300_000];
        assert!(reader.read(-10, &mut y, &never, true, Some(&p)));
        assert_eq!(p.done(), 300_000, "also after a failure");
        y
    };
    let [cpu, gpu] = both(read);
    same_samples(&cpu, &gpu, 1e-4, "reader");
    assert!(cpu != gpu, "the reader uses the GPU");
    assert!(failing(read) == cpu, "the CPU takes over");
    assert!(!wvt_gpu::channel_usable() && wvt_gpu::live_usable());
    restart();
}

fn export(dir: &Path, x: &[Cf32]) {
    let fp = format(SampleFormat::Ci16);
    let src = Source { file: Some(Arc::new(file(&dir.join("export"), &x[..9_000_000], fp))), fp, fs: FS, fc: 0.0 };
    let mut k = 0;
    let [cpu, gpu] = both(|| {
        k += 1;
        let path = dir.join(format!("out{k}")).to_str().unwrap().into();
        let c =
            ExtractConfig { src: src.clone(), s1: 9_000_000, band: Some((1.7e6, 2.7e6)), path, ..Default::default() };
        let mut job = ExtractJob::start(c).unwrap();
        let path = job.plan().data_path.to_string();
        let done = job.wait();
        assert!(done.outcome.is_done(), "{done:?}");
        let mut y = vec![[0f32; 2]; done.samples as usize];
        decode(&format(SampleFormat::Cf32), &std::fs::read(path).unwrap(), &mut y);
        (done.gpu, y)
    });
    assert!(gpu.0 && !cpu.0);
    same_samples(&cpu.1, &gpu.1, 1e-4, "export");
}

fn fft() {
    let mut r = Rng::new(3);
    for (n, batch, inverse) in [
        (64, 4096, false),
        (1024, 3000, false),
        (1024, 3000, true),
        (1 << 19, 5, false),
        (1 << 19, 3, true),
        (1 << 23, 2, false),
    ] {
        let x: Vec<Cf32> = (0..n * batch).map(|_| [0; 2].map(|_| (r.uniform() - 0.5) as f32)).collect();
        let (mut cpu, mut gpu) = (x.clone(), x);
        let conj = |x: &mut [Cf32]| x.iter_mut().filter(|_| inverse).for_each(|v| v[1] = -v[1]);
        for x in cpu.chunks_exact_mut(n) {
            conj(x);
            Fft::get(n).forward(x);
            conj(x);
        }
        assert_eq!(wvt_gpu::fft_batch(&mut gpu, n, inverse, &never), Status::Done);
        same_samples(&cpu, &gpu, 1e-5, &format!("{batch} FFTs of {n}"));
    }
    let mut x = vec![[0f32; 2]; 3072];
    assert_eq!(wvt_gpu::fft_batch(&mut x, 1024, false, &|| true), Status::Cancelled);
    assert_eq!(wvt_gpu::fft_batch(&mut x, 3072, false, &never), Status::Unavailable, "no power of two");
}

fn analyses(path: &Path) {
    // Metal does only large FFTs: here all of them.
    wvt_gpu::set_limits_for_test(Some(Limits { fft_min_points: 0.0, fft_min_size: 0, ..wvt_gpu::limits() }));
    // A Barker-13 pulse every 1 ms, with chips of 13 us, on noise: 200 pulses.
    let (fs, n, code) = (10e6, 2_000_000i64, 0b1111100110101u32);
    let mut r = Rng::new(7);
    let mut noise = || ((r.uniform() - 0.5) * 0.05) as f32;
    let sample = |k: i64| {
        let chip = (k % 10000 - 1000).div_euclid(130);
        let on = (0..13).contains(&chip);
        let a = if on {
            if code >> chip & 1 == 1 {
                0.5
            } else {
                -0.5
            }
        } else {
            0.0
        };
        [a + noise(), noise()]
    };
    let x: Vec<Cf32> = (0..n).map(sample).collect();
    let src = Source { file: Some(Arc::new(file(path, &x, FormatParams::default()))), fs, ..Default::default() };
    let pulse = (1000, 1000 + 13 * 130);
    let corr = CorrelationParams { search: true, template: pulse, range: (0, n), threshold: 0.8, ..Default::default() };
    let base = AnaReq {
        reg: AnaRegion { src, s0: 0, s1: n, ..Default::default() },
        corr,
        cyclo: CycloParams { np: 64, max_p: 2048 },
        ..Default::default()
    };
    let run = |kind: AnaKind| {
        let r = AnaReq { kind, ..base.clone() };
        let res = analysis::compute(&r, &never, None).unwrap();
        assert!(res.out.is_ok(), "{:?}", res.out);
        res
    };
    let both = |kind: AnaKind| {
        let [cpu, gpu] = both(|| run(kind));
        assert!(gpu.gpu && !cpu.gpu, "{kind:?}");
        [cpu, gpu].map(|r: AnaRes| r.out.unwrap())
    };

    let [Output::Search(Ok(cpu)), Output::Search(Ok(gpu))] = both(AnaKind::Correlation) else { panic!() };
    assert_eq!((cpu.hits.len(), gpu.hits.len()), (200, 200));
    assert!(cpu.hits.iter().zip(&gpu.hits).all(|(c, g)| c.x == g.x && (c.v - g.v).abs() < 1e-4));
    assert!(cpu.score.iter().zip(&gpu.score).all(|(c, g)| (c - g).abs() < 1e-4));

    let close = |c: &[f64], g: &[f64], least: f64| {
        assert_eq!(c.len(), g.len());
        c.iter().zip(g).filter(|(c, _)| **c > least).map(|(c, g)| (c - g).abs()).fold(0.0, f64::max)
    };
    let [Output::Cyclo(cpu), Output::Cyclo(gpu)] = both(AnaKind::Cyclo) else { panic!() };
    let most = close(&cpu.profile_db, &gpu.profile_db, -60.0);
    assert!(most < 0.01, "cyclostationary: {most} dB");
    let failed = failing(|| run(AnaKind::Cyclo));
    assert!(!failed.gpu && !wvt_gpu::fft_usable() && wvt_gpu::channel_usable());
    let Ok(Output::Cyclo(failed)) = failed.out else { panic!() };
    assert!(failed == cpu, "the CPU takes over");
    restart();

    let [Output::Detect(cpu), Output::Detect(gpu)] = both(AnaKind::Detect) else { panic!() };
    assert!(!cpu.signals.is_empty());
    assert_eq!(cpu.signals.len(), gpu.signals.len());
    for (c, g) in cpu.signals.iter().zip(&gpu.signals) {
        assert_eq!((c.t0, c.t1, c.f_lo, c.f_hi, c.cells), (g.t0, g.t1, g.f_lo, g.f_hi, g.cells));
        assert!((c.power_db - g.power_db).abs() < 0.001);
    }

    let [Output::RangeDoppler(cpu), Output::RangeDoppler(gpu)] = both(AnaKind::RangeDoppler) else { panic!() };
    assert_eq!((cpu.pulses, cpu.pri, cpu.delays), (gpu.pulses, gpu.pri, gpu.delays));
    assert!((cpu.peak_db - gpu.peak_db).abs() < 0.001 && (cpu.floor_db - gpu.floor_db).abs() < 0.01);
    assert!(!cpu.points.is_empty());
    wvt_gpu::set_limits_for_test(None);
}
