//! What the checks of the generator share.
#![allow(dead_code)]
use bstr::BString;
use num_complex::Complex64;
use std::f64::consts::TAU;
use wvt_common::os;
use wvt_dsp::Cf32;
use wvt_io::format::{encode, SampleFormat};
use wvt_siggen::file_job::{FileGenConfig, FileGenJob, Status};
use wvt_siggen::generator::SigGen;
use wvt_siggen::params::WaveformParams;

pub struct Dir(tempfile::TempDir);
impl Dir {
    pub fn new() -> Self {
        Dir(tempfile::tempdir().unwrap())
    }
    pub fn at(&self, name: &str) -> BString {
        os::join(os::from_path(self.0.path()), name)
    }
    pub fn recording(&self, name: &str, x: &[Cf32]) -> BString {
        let mut raw = Vec::new();
        encode(SampleFormat::Cf32, x, &mut raw);
        std::fs::write(os::to_path(&self.at(name)), raw).unwrap();
        self.at(name)
    }
}
pub fn read(p: &[u8]) -> Vec<u8> {
    std::fs::read(os::to_path(p)).unwrap()
}
pub fn size(p: &[u8]) -> u64 {
    std::fs::metadata(os::to_path(p)).unwrap().len()
}

#[track_caller]
pub fn near(a: f64, b: f64, tol: f64, what: &str) {
    assert!((a - b).abs() <= tol, "{what}: {a} is not within {tol} of {b}");
}
pub fn next(g: &mut SigGen, n: usize) -> Vec<Cf32> {
    let mut v = vec![[f32::NAN; 2]; n];
    g.generate(&mut v);
    assert!(v.iter().all(|x| x[0].is_finite() && x[1].is_finite()), "{}", g.params().describe());
    v
}
pub fn gen(p: &WaveformParams, n: usize) -> Vec<Cf32> {
    next(&mut SigGen::new(p, None), n)
}
pub fn c(x: Cf32) -> Complex64 {
    Complex64::new(x[0].into(), x[1].into())
}
pub fn peak(v: &[Cf32]) -> f64 {
    v.iter().map(|&x| c(x).norm()).fold(0.0, f64::max)
}
pub fn db(v: f64) -> f64 {
    20.0 * v.log10()
}
/// The largest |a - b * scale|.
pub fn max_diff(a: &[Cf32], b: &[Cf32], scale: f64) -> f64 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).map(|(&a, &b)| (c(a) - c(b) * scale).norm()).fold(0.0, f64::max)
}
/// The mean frequency, from the phase steps.
pub fn mean_freq(v: &[Cf32], rate: f64) -> f64 {
    v.windows(2).map(|w| c(w[1]) * c(w[0]).conj()).sum::<Complex64>().arg() * rate / TAU
}
/// The frequency of the step into sample `i`.
pub fn step_hz(v: &[Cf32], i: usize, rate: f64) -> f64 {
    mean_freq(&v[i - 1..=i], rate)
}
pub fn tone(f: f64, a: f64, n: usize, rate: f64) -> Vec<Cf32> {
    (0..n).map(|k| Complex64::from_polar(a, TAU * f * k as f64 / rate)).map(|v| [v.re as f32, v.im as f32]).collect()
}
pub fn count(text: &[u8], what: &str) -> usize {
    text.windows(what.len()).filter(|w| *w == what.as_bytes()).count()
}
/// Writes the file. Returns how it went, and the metadata.
pub fn write(p: &WaveformParams, cfg: &FileGenConfig) -> (Status, Vec<u8>) {
    let job = FileGenJob::start(p, cfg).unwrap();
    while job.status().active {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let s = job.status();
    assert_eq!(s.error, "");
    let meta = if s.rec.meta_path.is_empty() { Vec::new() } else { read(&s.rec.meta_path) };
    (s, meta)
}
