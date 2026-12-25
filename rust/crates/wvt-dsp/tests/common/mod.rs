//! Random numbers for the checks: the same ones in each run.
#![allow(dead_code)]

pub struct Rng(u64);
impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed)
    }
    /// SplitMix64.
    pub fn bits(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    /// Over 0, up to 1.
    pub fn uniform(&mut self) -> f64 {
        ((self.bits() >> 11) + 1) as f64 / (1u64 << 53) as f64
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.bits() % n as u64) as usize
    }
    pub fn bit(&mut self) -> bool {
        self.bits() >> 63 == 1
    }
    /// The normal distribution, mean 0 and deviation 1.
    pub fn normal(&mut self) -> f64 {
        (-2.0 * self.uniform().ln()).sqrt() * (std::f64::consts::TAU * self.uniform()).cos()
    }
    /// The mean of `n` exponential values of mean 1: a cell of noise that
    /// averages `n` FFTs.
    pub fn cell(&mut self, n: usize) -> f64 {
        (0..n).map(|_| -self.uniform().ln()).sum::<f64>() / n as f64
    }
}

#[track_caller]
pub fn near(a: f64, b: f64, tol: f64, what: &str) {
    assert!((a - b).abs() <= tol, "{what}: {a} is not within {tol} of {b}");
}

/// Writes a recording and opens it.
pub fn recording(
    path: &std::path::Path,
    x: &[wvt_dsp::Cf32],
    fmt: wvt_io::format::SampleFormat,
    fs: f64,
    fc: f64,
) -> wvt_dsp::engine::Source {
    let mut raw = Vec::new();
    wvt_io::format::encode(fmt, x, &mut raw);
    std::fs::write(path, raw).unwrap();
    open(path, fmt, fs, fc)
}
pub fn open(path: &std::path::Path, fmt: wvt_io::format::SampleFormat, fs: f64, fc: f64) -> wvt_dsp::engine::Source {
    let file = wvt_io::iq_file::IqFile::open(path.to_str().unwrap().as_bytes()).unwrap();
    let fp = wvt_io::format::FormatParams { fmt, ..Default::default() };
    wvt_dsp::engine::Source { file: Some(std::sync::Arc::new(file)), fp, fs, fc }
}
/// All the samples of a file.
pub fn samples(src: &wvt_dsp::engine::Source) -> Vec<wvt_dsp::Cf32> {
    let file = src.file.as_ref().unwrap();
    let mut y = vec![[0f32; 2]; file.num_samples(&src.fp) as usize];
    file.read(&src.fp, 0, &mut y);
    y
}
