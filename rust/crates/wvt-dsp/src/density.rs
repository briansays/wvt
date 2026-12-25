//! The persistence (density) spectrum (issue #148): how often each power level
//! occurs at each frequency, over many single FFTs. Each FFT puts one count in
//! each column, so the fractions of a column add up to 1.

/// 10 log10(p), within 0.04 dB. A loop over it can use SIMD. 0 gives -380 dB.
#[inline]
pub fn fast_db(p: f32) -> f32 {
    let b = p.to_bits();
    // 1 to 2.
    let m = f32::from_bits((b & 0x007f_ffff) | 0x3f80_0000);
    let e = (((b >> 23) & 0xff) as i32 - 127) as f32;
    3.010_3 * (e + (-0.335_828_78 * m + 2.0) * m - 1.658_710_2)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DensityImage {
    /// Live: the generation of the rows.
    pub gen: u64,
    pub cols: usize,
    pub levels: usize,
    /// The edges of the columns (absolute Hz).
    pub f0: f64,
    pub f1: f64,
    /// Level k has the powers `db0` + \[k, k + 1) * `step` (dBFS in one bin).
    pub db0: f64,
    pub step: f64,
    /// levels x cols, the lowest level first: the fraction of the FFTs.
    pub frac: Vec<f32>,
    /// The largest fraction.
    pub peak: f32,
    /// The FFTs in it (live, with a decay: the effective number).
    pub ffts: f64,
}

impl DensityImage {
    /// The fraction at `f`, `db`; `None` outside the image.
    pub fn at(&self, f: f64, db: f64) -> Option<f32> {
        let k = ((db - self.db0) / self.step).floor();
        if !(self.f0..self.f1).contains(&f) || !(0.0..self.levels as f64).contains(&k) {
            return None;
        }
        let c = ((f - self.f0) / (self.f1 - self.f0) * self.cols as f64) as usize;
        Some(self.frac[k as usize * self.cols + c.min(self.cols - 1)])
    }
}

/// Collects the counts.
#[derive(Debug, Clone)]
pub struct DensityGrid {
    cols: usize,
    levels: usize,
    step: f64,
    total: f64,
    unit: f64,
    /// levels x cols
    w: Vec<f32>,
}

impl DensityGrid {
    /// dBFS. Powers outside are in the end levels.
    pub const LO: f64 = -180.0;
    pub const HI: f64 = 10.0;

    pub fn new(cols: usize, step_db: f64) -> DensityGrid {
        let cols = cols.max(1);
        let step = step_db.clamp(0.1, 10.0);
        let levels = ((Self::HI - Self::LO) / step).ceil() as usize;
        DensityGrid { cols, levels, step, total: 0.0, unit: 1.0, w: vec![0.0; levels * cols] }
    }
    /// Without counts.
    pub fn clear(&mut self) {
        self.w.fill(0.0);
        (self.total, self.unit) = (0.0, 1.0);
    }
    pub fn cols(&self) -> usize {
        self.cols
    }
    pub fn total(&self) -> f64 {
        self.total / self.unit
    }
    /// One FFT: the fftshifted powers of its bins, times `norm` (dBFS in one
    /// bin). There are a multiple of the columns, or fewer. Of more bins in a
    /// column the largest one counts, as in the waterfall.
    pub fn add(&mut self, pw: &[f32], norm: f32) {
        let per = (pw.len() / self.cols).max(1);
        let (inv, lo, top) = ((1.0 / self.step) as f32, Self::LO as f32, (self.levels - 1) as f32);
        let unit = self.unit as f32;
        for (c, bins) in pw.chunks_exact(per).take(self.cols).enumerate() {
            let p = bins[1..].iter().fold(bins[0], |m, &p| if m < p { p } else { m });
            let level = ((fast_db(p * norm) - lo) * inv).clamp(0.0, top) as usize;
            self.w[level * self.cols + c] += unit;
        }
        self.total += self.unit;
    }
    /// Multiplies the counts until now by `keep` (0 to 1). The next counts get a
    /// larger weight instead, so this costs nothing until the weight is large.
    pub fn decay(&mut self, keep: f64) {
        self.unit /= keep.clamp(1e-6, 1.0);
        if self.unit < 1e9 {
            return;
        }
        let s = (1.0 / self.unit) as f32;
        self.w.iter_mut().for_each(|v| *v *= s);
        self.total /= self.unit;
        self.unit = 1.0;
    }
    /// `o` has the same size; both without a decay.
    pub fn merge(&mut self, o: &DensityGrid) {
        self.w.iter_mut().zip(&o.w).for_each(|(a, b)| *a += b);
        self.total += o.total;
    }
    /// The fractions, without the empty levels above and below (in steps of
    /// 10 dB, so that the size does not change all the time).
    pub fn image(&self, f0: f64, f1: f64) -> DensityImage {
        // What is left of old counts after 14 time constants is not a signal.
        let tiny = (1e-6 * self.unit) as f32;
        let used = |r: &[f32]| r.iter().any(|&v| v > tiny);
        let a = self.w.chunks_exact(self.cols).position(used).unwrap_or(self.levels);
        let b = self.w.chunks_exact(self.cols).rposition(used).map_or(a, |k| k + 1);
        let g = ((10.0 / self.step).round() as usize).max(1);
        let a = a / g * g;
        let b = b.next_multiple_of(g).min(self.levels);
        let (levels, s) = if self.total > 0.0 { (b - a, (1.0 / self.total) as f32) } else { (0, 0.0) };
        let cells = &self.w[a * self.cols..][..levels * self.cols];
        let frac: Vec<f32> = cells.iter().map(|&v| if v > tiny { v * s } else { 0.0 }).collect();
        DensityImage {
            gen: 0,
            cols: self.cols,
            levels,
            f0,
            f1,
            db0: Self::LO + a as f64 * self.step,
            step: self.step,
            peak: frac.iter().copied().fold(0.0, f32::max),
            frac,
            ffts: self.total(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_db_is_close() {
        for i in 0..2000 {
            let p = 10f32.powf(i as f32 * 0.01 - 18.0);
            assert!((fast_db(p) - 10.0 * p.log10()).abs() < 0.04, "{p}");
        }
        assert!(fast_db(0.0) < -370.0);
    }

    #[test]
    fn counts_decay_and_merge() {
        let mut g = DensityGrid::new(4, 0.5);
        g.add(&[1e-3, 1e-3, 1e-3, 1e-3, 1e-9, 1e-3, 1e-3, 1e-3], 1.0);
        g.add(&[1e-6; 8], 1.0);
        let i = g.image(0.0, 4.0);
        assert_eq!((i.cols, i.ffts, i.peak), (4, 2.0, 0.5));
        assert_eq!(i.at(2.5, -29.9), Some(0.5));
        assert_eq!((i.at(4.0, -30.0), i.at(1.0, 5.0)), (None, None));
        let mut o = DensityGrid::new(4, 0.5);
        o.add(&[1e-6; 4], 1.0);
        g.merge(&o);
        assert_eq!(g.total(), 3.0);
        for _ in 0..40 {
            g.decay(0.5);
        }
        g.add(&[1e-3; 4], 1.0);
        let i = g.image(0.0, 4.0);
        assert!((i.peak - 1.0).abs() < 1e-6 && (i.ffts - 1.0).abs() < 1e-6, "{} {}", i.peak, i.ffts);
        assert_eq!(DensityGrid::new(4, 0.5).image(0.0, 1.0).levels, 0);
    }
}
