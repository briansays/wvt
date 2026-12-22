//! Windows, the low-pass design and the moving average.
use std::f64::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WindowType {
    Rect,
    Hann,
    Hamming,
    Blackman,
    #[default]
    BlackmanHarris,
    FlatTop,
}

impl WindowType {
    pub const ALL: [WindowType; 6] =
        [Self::Rect, Self::Hann, Self::Hamming, Self::Blackman, Self::BlackmanHarris, Self::FlatTop];
    pub fn from_index(i: i64) -> Option<WindowType> {
        Self::ALL.get(usize::try_from(i).ok()?).copied()
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Rect => "Rectangular",
            Self::Hann => "Hann",
            Self::Hamming => "Hamming",
            Self::Blackman => "Blackman",
            Self::BlackmanHarris => "Blackman-Harris",
            Self::FlatTop => "Flat top",
        }
    }
    /// The factors of cos(k x).
    fn terms(self) -> &'static [f64] {
        match self {
            Self::Rect => &[1.0],
            Self::Hann => &[0.5, -0.5],
            Self::Hamming => &[0.54, -0.46],
            Self::Blackman => &[0.42, -0.5, 0.08],
            Self::BlackmanHarris => &[0.35875, -0.48829, 0.14128, -0.01168],
            Self::FlatTop => &[0.21557895, -0.41663158, 0.277263158, -0.083578947, 0.006947368],
        }
    }
    fn at(self, x: f64) -> f64 {
        let t = self.terms();
        t[1..].iter().zip(1..).fold(t[0], |r, (c, k)| r + c * (k as f64 * x).cos())
    }
}

/// The `n` values of a symmetric window.
pub fn make_window(w: WindowType, n: usize) -> Vec<f32> {
    if n <= 1 {
        return vec![1.0; n];
    }
    (0..n).map(|i| w.at(2.0 * PI * i as f64 / (n - 1) as f64) as f32).collect()
}

/// The equivalent noise bandwidth of a window of `n` points, in bins.
pub fn window_enbw(w: WindowType, n: usize) -> f64 {
    let v = make_window(w, n);
    let sum: f64 = v.iter().map(|&x| f64::from(x)).sum();
    let squares: f64 = v.iter().map(|&x| f64::from(x) * f64::from(x)).sum();
    if sum > 0.0 {
        n as f64 * squares / (sum * sum)
    } else {
        1.0
    }
}

/// The factor for |FFT|^2 that makes a full-scale tone in one bin read 1.
pub(crate) fn window_norm(w: &[f32]) -> f64 {
    let sum: f64 = w.iter().map(|&x| f64::from(x)).sum();
    1.0 / (sum * sum).max(1e-30)
}

/// A Blackman-windowed sinc with a gain of 1 at 0 Hz. `fc` is the cutoff in
/// cycles per sample. An even number of taps gets one more.
pub fn design_lowpass(taps: usize, fc: f64) -> Vec<f32> {
    let taps = taps | 1;
    let m = (taps / 2) as f64;
    let mut sum = 0.0;
    let mut h: Vec<f32> = (0..taps)
        .map(|i| {
            let k = i as f64 - m;
            let s = if k == 0.0 { 2.0 * fc } else { (2.0 * PI * fc * k).sin() / (PI * k) };
            let w = if taps > 1 { WindowType::Blackman.at(2.0 * PI * i as f64 / (taps - 1) as f64) } else { 1.0 };
            let v = (s * w) as f32;
            sum += f64::from(v);
            v
        })
        .collect();
    if sum != 0.0 {
        h.iter_mut().for_each(|v| *v = (f64::from(*v) / sum) as f32);
    }
    h
}

/// A centered moving average. Values that are not finite are left out of the
/// averages and stay as they are.
pub fn moving_average(v: &mut [f32], len: usize) {
    if len <= 1 || v.len() < 2 {
        return;
    }
    let n = v.len();
    let h = len / 2;
    let mut sums = Vec::with_capacity(n + 1);
    let mut acc = (0.0f64, 0u32);
    sums.push(acc);
    for x in v.iter() {
        if x.is_finite() {
            acc = (acc.0 + f64::from(*x), acc.1 + 1);
        }
        sums.push(acc);
    }
    for (i, x) in v.iter_mut().enumerate() {
        if x.is_finite() {
            let (a, b) = (sums[i.saturating_sub(h)], sums[(i + len - h).min(n)]);
            *x = ((b.0 - a.0) / f64::from(b.1 - a.1)) as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows() {
        for w in WindowType::ALL {
            let v = make_window(w, 65);
            assert!((v[32] - 1.0).abs() < 1e-5, "{}: middle {}", w.name(), v[32]);
            assert!((0..65).all(|i| (v[i] - v[64 - i]).abs() < 1e-6), "{} is symmetric", w.name());
        }
        assert_eq!(make_window(WindowType::Hann, 1), [1.0]);
        assert_eq!(WindowType::from_index(6), None);
    }

    #[test]
    fn lowpass() {
        let h = design_lowpass(100, 0.1);
        assert_eq!(h.len(), 101);
        let gain = |f: f64| {
            let (mut re, mut im) = (0.0, 0.0);
            for (i, &v) in h.iter().enumerate() {
                let a = 2.0 * PI * f * i as f64;
                re += f64::from(v) * a.cos();
                im += f64::from(v) * a.sin();
            }
            re.hypot(im)
        };
        assert!((gain(0.0) - 1.0).abs() < 1e-6 && (gain(0.1) - 0.5).abs() < 0.01 && gain(0.2) < 1e-3);
        assert_eq!(design_lowpass(1, 0.1), [1.0]);
    }

    #[test]
    fn averages_keep_gaps() {
        let mut v = [1.0, 2.0, f32::NAN, 4.0, 5.0];
        moving_average(&mut v, 3);
        assert_eq!((v[0], v[1], v[3], v[4]), (1.5, 1.5, 4.5, 4.5));
        assert!(v[2].is_nan());
    }
}
