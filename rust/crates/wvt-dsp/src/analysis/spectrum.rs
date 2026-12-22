//! The measurements, the spectrum, and the histograms with the CCDF.
use super::math::*;
use crate::density::{DensityGrid, DensityImage};
use crate::filter::{window_enbw, WindowType};
use crate::parallel::parallel_map;

// ---------------------------------------------------------------------------
// Measurements
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeasureParams {
    pub nfft: i64,
    pub window: WindowType,
}
impl Default for MeasureParams {
    fn default() -> Self {
        MeasureParams { nfft: 4096, window: WindowType::BlackmanHarris }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MeasureRes {
    /// dBFS (power). PAPR = peak - mean.
    pub mean_db: f64,
    pub peak_db: f64,
    pub papr_db: f64,
    /// The mean I and Q, and their power over the total (dB).
    pub dc_i: f64,
    pub dc_q: f64,
    pub dc_db: f64,
    /// I/Q imbalance, after the DC is removed.
    pub gain_imb_db: f64,
    pub phase_imb_deg: f64,
    /// The peak of the spectrum (absolute Hz, interpolated).
    pub carrier_hz: f64,
    /// The power-weighted mean frequency (absolute Hz).
    pub centroid_hz: f64,
    /// The edges of the band with 99 % of the power.
    pub obw: (f64, f64),
    /// The edges of the outermost bins at -26 dB.
    pub bw26: (f64, f64),
    /// The noise floor: dBFS in one bin (the 20th percentile).
    pub noise_db: f64,
    /// In the occupied bandwidth.
    pub snr_db: f64,
    pub rbw_hz: f64,
    /// The spectrum that it used: absolute Hz, dBFS in a bin.
    pub f: Vec<f64>,
    pub psd_db: Vec<f64>,
}
impl MeasureRes {
    pub fn obw_hz(&self) -> f64 {
        self.obw.1 - self.obw.0
    }
    pub fn bw26_hz(&self) -> f64 {
        self.bw26.1 - self.bw26.0
    }
}

pub(super) fn measure(c: &Ctx, p: &MeasureParams) -> Result<MeasureRes, Stop> {
    let nfft = next_pow2(p.nfft).clamp(64, 1 << 20);
    // The sums in time: of parts of a fixed length, so that the result does not depend
    // on the number of threads.
    const PART: usize = 1 << 14;
    let [mut s_i, mut s_q, mut s_ii, mut s_qq, mut s_iq, mut top] = [0f64; 6];
    c.blocks(1 << 22, 0, None, |y, _, _| {
        let sums = |part: &[crate::Cf32]| {
            let mut s = [0f64; 6];
            for v in part {
                let (i, q) = (f64::from(v[0]), f64::from(v[1]));
                s[0] += i;
                s[1] += q;
                s[2] += i * i;
                s[3] += q * q;
                s[4] += i * q;
                s[5] = s[5].max(i * i + q * q);
            }
            s
        };
        let parts = parallel_map(y.len().div_ceil(PART), 4, |r| {
            r.map(|k| sums(&y[k * PART..y.len().min((k + 1) * PART)])).collect::<Vec<_>>()
        });
        for s in parts.iter().flatten() {
            s_i += s[0];
            s_q += s[1];
            s_ii += s[2];
            s_qq += s[3];
            s_iq += s[4];
            top = top.max(s[5]);
        }
        true
    })?;
    let s_p = s_ii + s_qq;
    let mut acc = Welch::new(nfft, None);
    Segments::new(nfft, p.window, 0.5).stream(c, &mut acc)?;

    let n = c.n as f64;
    let mean = s_p / n;
    let (dc_i, dc_q) = (s_i / n, s_q / n);
    let (var_i, var_q, cov) = (s_ii / n - dc_i * dc_i, s_qq / n - dc_q * dc_q, s_iq / n - dc_i * dc_q);
    let both = var_i > 0.0 && var_q > 0.0;

    let bin_hz = c.rate() / nfft as f64;
    let p_bin = acc.mean();
    let f = bin_freqs(nfft, c.rate(), c.rd.center());
    let psd_db: Vec<f64> = p_bin.iter().map(|&v| db(v)).collect();
    let noise = percentile(&mut p_bin.clone(), 0.2);
    let peak = argmax(&psd_db);
    let carrier_hz = f[peak] + parabolic(&psd_db, peak).0 * bin_hz;
    let (mut w, mut wf) = (0.0, 0.0);
    for (&p, f) in p_bin.iter().zip(&f) {
        let e = (p - noise).max(0.0);
        w += e;
        wf += e * f;
    }
    // The bins where the power from each end is over 0.5 %.
    let edge = 0.005 * sum(&p_bin);
    let mut cum = 0.0;
    let mut over = |p: &f64| {
        cum += p;
        cum >= edge
    };
    let lo = p_bin.iter().position(&mut over).unwrap_or(0);
    let mut cum = 0.0;
    let mut over = |p: &f64| {
        cum += p;
        cum >= edge
    };
    let hi = p_bin.iter().rposition(&mut over).unwrap_or(nfft - 1);
    let t26 = psd_db[peak] - 26.0;
    let a = psd_db.iter().position(|&v| v >= t26).unwrap_or(peak);
    let b = psd_db.iter().rposition(|&v| v >= t26).unwrap_or(peak);
    let band = |a: usize, b: usize| (f[a] - bin_hz / 2.0, f[b] + bin_hz / 2.0);
    let in_band = if lo <= hi { sum(&p_bin[lo..=hi]) } else { 0.0 };
    let noise_in = noise * (hi as f64 - lo as f64 + 1.0);
    Ok(MeasureRes {
        mean_db: db(mean),
        peak_db: db(top),
        papr_db: db(top) - db(mean),
        dc_i,
        dc_q,
        dc_db: db((dc_i * dc_i + dc_q * dc_q) / mean.max(TINY)),
        gain_imb_db: if both { db(var_i / var_q) } else { 0.0 },
        phase_imb_deg: if both { (cov / (var_i * var_q).sqrt()).clamp(-1.0, 1.0).asin().to_degrees() } else { 0.0 },
        carrier_hz,
        centroid_hz: if w > 0.0 { wf / w } else { carrier_hz },
        obw: band(lo, hi),
        bw26: band(a, b),
        noise_db: db(noise),
        snr_db: if in_band > noise_in { db((in_band - noise_in) / noise_in.max(TINY)) } else { f64::NEG_INFINITY },
        rbw_hz: window_enbw(p.window, nfft) * bin_hz,
        f,
        psd_db,
    })
}

// ---------------------------------------------------------------------------
// Spectrum
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpectrumParams {
    pub nfft: i64,
    pub window: WindowType,
    pub overlap: f64,
    /// Measure the power in this band, and in the ones beside it (absolute Hz).
    pub band: Option<(f64, f64)>,
    /// Also the persistence spectrum (issue #148).
    pub density: bool,
    pub density_step_db: f64,
}
impl Default for SpectrumParams {
    fn default() -> Self {
        SpectrumParams {
            nfft: 4096,
            window: WindowType::BlackmanHarris,
            overlap: 0.5,
            band: None,
            density: false,
            density_step_db: 0.5,
        }
    }
}
pub const DENSITY_COLS: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BandPower {
    /// dBFS
    pub db: f64,
    /// The bands of the same width below and above, relative to it (dBc); NaN
    /// outside of the spectrum.
    pub acpr_lo_db: f64,
    pub acpr_hi_db: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpectrumRes {
    /// Absolute Hz; dBFS in a bin.
    pub f: Vec<f64>,
    pub avg_db: Vec<f64>,
    pub max_db: Vec<f64>,
    pub min_db: Vec<f64>,
    pub rbw_hz: f64,
    pub averages: i64,
    pub band: Option<BandPower>,
    /// The power of the whole spectrum (dBFS).
    pub total_db: f64,
    /// Up to `DENSITY_COLS` columns.
    pub density: Option<DensityImage>,
}

pub(super) fn spectrum(c: &Ctx, p: &SpectrumParams) -> Result<SpectrumRes, Stop> {
    let nfft = next_pow2(p.nfft).clamp(64, 1 << 20);
    let grid = p.density.then(|| DensityGrid::new(nfft.min(DENSITY_COLS), p.density_step_db));
    let mut acc = Welch::new(nfft, grid);
    Segments::new(nfft, p.window, p.overlap).stream(c, &mut acc)?;
    let bin_hz = c.rate() / nfft as f64;
    let enbw = window_enbw(p.window, nfft);
    let mean = acc.mean();
    let f = bin_freqs(nfft, c.rate(), c.rd.center());
    let ends = (f[0] - bin_hz / 2.0, f[nfft - 1] + bin_hz / 2.0);
    let power = |(a, b): (f64, f64)| {
        if b < ends.0 || a > ends.1 {
            return f64::NAN;
        }
        f.iter().zip(&mean).filter(|(f, _)| (a..b).contains(f)).map(|(_, p)| p).sum::<f64>() / enbw
    };
    let band = p.band.filter(|(lo, hi)| hi > lo).map(|(lo, hi)| {
        // Like C++, a band outside of the spectrum reads as no power.
        let level = db(power((lo, hi)));
        let beside = |b| {
            let p = power(b);
            if p.is_finite() {
                db(p) - level
            } else {
                f64::NAN
            }
        };
        let w = hi - lo;
        BandPower { db: level, acpr_lo_db: beside((lo - w, lo)), acpr_hi_db: beside((hi, hi + w)) }
    });
    let to_db = |v: &[f64]| v.iter().map(|&p| db(if p.is_finite() { p } else { 0.0 })).collect::<Vec<_>>();
    Ok(SpectrumRes {
        avg_db: to_db(&mean),
        max_db: to_db(&acc.max),
        min_db: to_db(&acc.min),
        rbw_hz: enbw * bin_hz,
        averages: acc.count,
        band,
        total_db: db(sum(&mean) / enbw),
        density: acc.density.map(|d| d.image(ends.0, ends.1)),
        f,
    })
}

/// A cell of a density that has counts: its center, and the fraction of the FFTs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DensityCell {
    pub f: f64,
    pub db: f64,
    pub frac: f64,
}
/// Column by column (for the reports).
pub fn density_cells(d: &DensityImage) -> Vec<DensityCell> {
    let at = |c: usize, k: usize| {
        let frac = d.frac[k * d.cols + c];
        (frac > 0.0).then(|| DensityCell {
            f: d.f0 + (c as f64 + 0.5) * (d.f1 - d.f0) / d.cols as f64,
            db: madd64(k as f64 + 0.5, d.step, d.db0),
            frac: frac.into(),
        })
    };
    (0..d.cols).flat_map(|c| (0..d.levels).filter_map(move |k| at(c, k))).collect()
}

// ---------------------------------------------------------------------------
// Histograms and CCDF
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistQty {
    I,
    Q,
    Am,
    Fm,
    Pm,
}
impl HistQty {
    pub const ALL: [HistQty; 5] = [Self::I, Self::Q, Self::Am, Self::Fm, Self::Pm];
    pub fn name(self) -> &'static str {
        ["I", "Q", "AM", "FM", "PM"][self as usize]
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HistogramParams {
    pub bins: i64,
}
impl Default for HistogramParams {
    fn default() -> Self {
        HistogramParams { bins: 200 }
    }
}
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Histogram {
    /// The edges of the bins.
    pub lo: f64,
    pub hi: f64,
    pub counts: Vec<f64>,
    pub mean: f64,
    pub stdev: f64,
}
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HistogramRes {
    /// In the order of `HistQty::ALL`.
    pub h: [Histogram; 5],
    /// CCDF of the power: P(power > mean + x dB).
    pub ccdf_db: Vec<f64>,
    pub ccdf_prob: Vec<f64>,
    /// x at a probability of 1 %, 0.1 %, 0.01 %.
    pub papr: [f64; 3],
    /// The largest x.
    pub peak_db: f64,
}
/// dB between the points of the CCDF.
pub const CCDF_STEP_DB: f64 = 0.05;

fn fill(v: &[f32], lo: f64, hi: f64, bins: usize) -> Histogram {
    let hi = if hi > lo { hi } else { lo + 1.0 };
    let mut counts = vec![0.0; bins];
    let (mut s, mut s2, mut n) = (0.0, 0.0, 0.0);
    let scale = bins as f64 / (hi - lo);
    for x in v.iter().filter(|x| x.is_finite()).map(|&x| f64::from(x)) {
        s += x;
        s2 += x * x;
        n += 1.0;
        counts[(((x - lo) * scale) as usize).min(bins - 1)] += 1.0;
    }
    let mean = if n > 0.0 { s / n } else { 0.0 };
    let stdev = if n > 0.0 { (s2 / n - mean * mean).max(0.0).sqrt() } else { 0.0 };
    Histogram { lo, hi, counts, mean, stdev }
}

pub(super) fn histogram(c: &Ctx, p: &HistogramParams) -> Result<HistogramRes, Stop> {
    let y = c.read_all(c.n)?;
    let bins = p.bins.clamp(10, 4096) as usize;
    let of = |f: &dyn Fn(crate::Cf32) -> f32| y.iter().map(|&v| f(v)).collect::<Vec<f32>>();
    let top = |v: &[f32]| f64::from(v.iter().fold(0f32, |m, x| m.max(x.abs())));
    let (i, q, am, pm) = (of(&|v| v[0]), of(&|v| v[1]), of(&abs), of(&arg));
    let fm: Vec<f32> = inst_freq(&y).iter().map(|&f| (f64::from(f) * c.rate()) as f32).collect();
    let most = top(&i).max(top(&q)).max(1e-12) * 1.02;
    // FM: without the few values far out, which come from noise.
    let (mut lo, mut hi) = (percentile_of(&fm, 0.0005), percentile_of(&fm, 0.9995));
    if !(hi > lo) {
        lo -= 0.5;
        hi += 0.5;
    }
    let pad = 0.02 * (hi - lo);
    let pi = std::f64::consts::PI;
    let h = [
        fill(&i, -most, most, bins),
        fill(&q, -most, most, bins),
        fill(&am, 0.0, top(&am).max(1e-12) * 1.02, bins),
        fill(&fm, lo - pad, hi + pad, bins),
        fill(&pm, -pi, pi, bins),
    ];
    c.check()?;

    let mean = y.iter().map(|&v| f64::from(norm(v))).sum::<f64>() / y.len().max(1) as f64;
    let points = (40.0 / CCDF_STEP_DB) as usize;
    let mut counts = vec![0f64; points];
    let mut peak_db = 0f64;
    for p in y.iter().map(|&v| f64::from(norm(v))).filter(|&p| mean > 0.0 && p > mean) {
        let x = 10.0 * (p / mean).log10();
        peak_db = peak_db.max(x);
        counts[((x / CCDF_STEP_DB) as usize).min(points - 1)] += 1.0;
    }
    let mut above = 0.0;
    let mut prob = vec![0.0; points];
    for (o, c) in prob.iter_mut().zip(&counts).rev() {
        above += c;
        *o = above / y.len().max(1) as f64;
    }
    // Up to the first point with nothing over it.
    let last = prob.iter().rposition(|&p| p > 0.0).unwrap_or(0);
    prob.truncate(last + 2);
    let ccdf_db: Vec<f64> = (0..prob.len()).map(|k| k as f64 * CCDF_STEP_DB).collect();
    let at = |p: f64| prob.iter().position(|&v| v <= p).map_or(ccdf_db[prob.len() - 1], |k| ccdf_db[k]);
    Ok(HistogramRes { h, papr: [1e-2, 1e-3, 1e-4].map(at), peak_db, ccdf_db, ccdf_prob: prob })
}
