//! The autocorrelation, the search for a template, and the cyclostationary
//! analysis.
use num_complex::Complex64;

use super::math::*;
use crate::detect::Image;
use crate::fft::Fft;
use crate::filter::{make_window, WindowType};
use crate::parallel::{parallel_chunks, parallel_map};
use crate::Cf32;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CorrelationParams {
    /// False: the autocorrelation of the region; true: find the template.
    pub search: bool,
    /// Input samples.
    pub template: (i64, i64),
    /// Where to look.
    pub range: (i64, i64),
    /// The normalized correlation of a hit (0 to 1).
    pub threshold: f64,
    pub max_hits: usize,
}
impl Default for CorrelationParams {
    fn default() -> Self {
        CorrelationParams { search: false, template: (0, 0), range: (0, 0), threshold: 0.5, max_hits: 10000 }
    }
}
/// A peak: a lag or a time (s) with a normalized correlation, or a cycle frequency
/// (Hz) with a level (dB).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Peak {
    pub x: f64,
    pub v: f64,
}
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AutocorrRes {
    /// The lag (s), and |R| / R(0).
    pub lag: Vec<f64>,
    pub r: Vec<f64>,
    /// The strongest lags.
    pub peaks: Vec<Peak>,
}
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SearchRes {
    /// The time (s, file time), and the score (the largest in a pixel).
    pub t: Vec<f64>,
    pub score: Vec<f64>,
    /// In time order.
    pub hits: Vec<Peak>,
    /// s
    pub template_s: f64,
    /// There are more than `max_hits`.
    pub truncated: bool,
}

/// The strongest of the peaks that are at least `apart` from each other, at most 10.
fn strongest(mut all: Vec<Peak>, apart: f64) -> Vec<Peak> {
    all.sort_by(|a, b| b.v.total_cmp(&a.v));
    let mut out: Vec<Peak> = Vec::new();
    for p in all {
        if out.iter().all(|q| (q.x - p.x).abs() >= apart) {
            out.push(p);
        }
        if out.len() >= 10 {
            break;
        }
    }
    out
}

pub(super) fn autocorrelation(c: &Ctx, used: &mut i64) -> Result<AutocorrRes, Stop> {
    let n = c.n.min(1 << 22);
    *used = n;
    let y = c.read_all(n)?;
    let mean = y.iter().map(|&v| wide(v)).sum::<Complex64>() / n.max(1) as f64;
    let mean = [mean.re as f32, mean.im as f32];
    let mut x: Vec<Cf32> = y.iter().map(|v| [v[0] - mean[0], v[1] - mean[1]]).collect();
    let nf = next_pow2(2 * n);
    x.resize(nf, [0.0; 2]);
    let fft = Fft::get(nf);
    fft.forward(&mut x);
    x.iter_mut().for_each(|v| *v = [norm(*v), 0.0]);
    inverse_fft(&fft, &mut x);
    c.check()?;
    let r0 = f64::from(abs(x[0])).max(TINY);
    let lags = (n / 2).max(2) as usize;
    let mut lag: Vec<f64> = (0..lags).map(|k| k as f64 / c.rate()).collect();
    let mut r: Vec<f64> = x[..lags].iter().map(|&v| f64::from(abs(v)) / r0).collect();
    // The main lobe ends where |R| first falls under 0.5.
    let lobe = (1..lags).find(|&k| r[k] < 0.5).unwrap_or(lags);
    let is_peak = |&k: &usize| r[k] > r[k - 1] && r[k] >= r[k + 1] && r[k] > 0.05;
    let all = (lobe..lags - 1).filter(is_peak).map(|k| Peak { x: lag[k], v: r[k] }).collect();
    let peaks = strongest(all, lobe as f64 / c.rate());
    pool_max(&mut lag, &mut r, 20000);
    Ok(AutocorrRes { lag, r, peaks })
}

/// The outputs that the search looks at: the first, and their number.
pub(super) struct Searched {
    pub start: i64,
    pub n: i64,
}

pub(super) fn search(c: &Ctx, p: &CorrelationParams) -> Result<(SearchRes, Searched), Stop> {
    const POINTS: usize = 4000;
    let (ta, tb) = (c.rd.out_index(p.template.0), c.rd.out_index(p.template.1));
    let len = tb - ta;
    if len < 4 {
        let e = "The template is too short. Set the time markers on the signal to find, or select a bookmark.";
        return Err(e.into());
    }
    if len > 1 << 17 {
        return Err("The template has more than 131072 samples. Select a shorter template, or decimate with the \
                    channel filter."
            .into());
    }
    let (sa, sb) = (c.rd.out_index(p.range.0), c.rd.out_index(p.range.1));
    if sb - sa < len {
        return Err("The search range is shorter than the template. Zoom out to search more of the file, or put the \
                    time markers around a shorter template."
            .into());
    }
    let nf = next_pow2(4 * len).clamp(1 << 14, 1 << 19);
    let mut h = vec![[0f32; 2]; nf];
    c.read(ta, &mut h[..len as usize])?;
    let energy: f64 = h.iter().map(|&v| f64::from(norm(v))).sum();
    if energy <= 0.0 {
        let e = "The template has no signal (all zeros). Put the time markers on the signal to find.";
        return Err(e.into());
    }
    let fft = Fft::get(nf);
    fft.forward(&mut h);
    let step = nf as i64 - len + 1; // the valid lags in a block
    let positions = sb - sa - len + 1;
    let blocks = (positions + step - 1) / step;
    if let Some(p) = c.progress {
        p.reset(blocks);
    }
    // Each block: read, FFT, times conj(h), inverse FFT, score.
    let parts = parallel_map(blocks as usize, 1, |range| {
        let mut x = vec![[0f32; 2]; nf];
        let mut cum = vec![0f64; nf + 1];
        let mut env = vec![0f32; POINTS];
        let mut found: Vec<(i64, f32)> = Vec::new();
        for b in range {
            if (c.cancelled)() {
                break;
            }
            let first = b as i64 * step;
            let have = (sb - sa - first).min(nf as i64) as usize;
            x[have..].fill([0.0; 2]);
            c.read_here(sa + first, &mut x[..have]);
            for k in 0..nf {
                cum[k + 1] = cum[k] + f64::from(norm(x[k]));
            }
            fft.forward(&mut x);
            x.iter_mut().zip(&h).for_each(|(x, &h)| *x = mul_conj(*x, h));
            inverse_fft(&fft, &mut x);
            // The best of the scores in a row that are over the threshold.
            let mut run: Option<(i64, f32)> = None;
            for k in 0..step.min(positions - first) as usize {
                let e = cum[k + len as usize] - cum[k];
                let score = if e > 0.0 { (f64::from(abs(x[k])) / nf as f64 / (energy * e).sqrt()) as f32 } else { 0.0 };
                let pos = first + k as i64;
                let o = &mut env[((pos * POINTS as i64 / positions) as usize).min(POINTS - 1)];
                *o = o.max(score);
                if f64::from(score) >= p.threshold {
                    if run.is_none_or(|r| score > r.1) {
                        run = Some((sa + pos, score));
                    }
                } else {
                    found.extend(run.take());
                }
            }
            found.extend(run);
            if let Some(p) = c.progress {
                p.add(1);
            }
        }
        (env, found)
    });
    c.check()?;
    let mut env = vec![0f32; POINTS];
    let mut hits: Vec<(i64, f32)> = Vec::new();
    // The blocks are in order of time.
    for (e, found) in parts {
        env.iter_mut().zip(e).for_each(|(a, b)| *a = a.max(b));
        for h in found {
            match hits.last_mut() {
                // Of the hits within one template, the best.
                Some(last) if h.0 - last.0 < len => {
                    if h.1 > last.1 {
                        *last = h;
                    }
                }
                _ => hits.push(h),
            }
        }
    }
    let most = p.max_hits.clamp(1, 1_000_000);
    let truncated = hits.len() > most;
    hits.truncate(most);
    let time = |i: usize| c.rd.time_of(sa as f64 + (i as f64 + 0.5) * positions as f64 / POINTS as f64);
    let res = SearchRes {
        t: (0..POINTS).map(time).collect(),
        score: env.iter().map(|&v| v.into()).collect(),
        hits: hits.iter().map(|h| Peak { x: c.rd.time_of(h.0 as f64), v: h.1.into() }).collect(),
        template_s: len as f64 / c.rate(),
        truncated,
    };
    Ok((res, Searched { start: sa, n: sb - sa }))
}

// ---------------------------------------------------------------------------
// Cyclostationary analysis: the FFT accumulation method (FAM)
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CycloParams {
    /// The FFT size of the channelizer.
    pub np: i64,
    /// The largest second FFT.
    pub max_p: i64,
}
impl Default for CycloParams {
    fn default() -> Self {
        CycloParams { np: 64, max_p: 1024 }
    }
}
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CycloRes {
    /// dB over the peak at alpha = 0. Columns: alpha from -rate to rate (Hz); rows:
    /// the frequency from rate / 2 (Hz from the channel center) down to -rate / 2.
    pub image: Image,
    /// The largest over the frequencies for each alpha, at full resolution.
    pub alpha: Vec<f64>,
    pub profile_db: Vec<f64>,
    /// The strongest alphas.
    pub peaks: Vec<Peak>,
    pub np: usize,
    pub p: usize,
    pub l: usize,
    pub samples: i64,
}

pub(super) fn cyclo(c: &Ctx, p: &CycloParams, used: &mut i64) -> Result<CycloRes, Stop> {
    let np = next_pow2(p.np).clamp(16, 256);
    let l = np / 4;
    let samples = |blocks: usize| ((blocks - 1) * l + np) as i64;
    // The blocks are capped so that the alpha x frequency plane (2 l blocks x 2 np =
    // blocks np^2 cells) stays at 2^26 (the profile and the image are smaller).
    let most = next_pow2(p.max_p).clamp(16, 8192);
    let mut blocks = 16;
    while blocks * 2 <= most && samples(blocks * 2) <= c.n && blocks * 2 * np * np <= 1 << 26 {
        blocks *= 2;
    }
    if samples(blocks) > c.n {
        return Err("The region is too short for this analysis. Select a longer region.".into());
    }
    let n = samples(blocks);
    *used = n;
    let y = c.read_all(n)?;
    let rate = c.rate();
    // The channelizer: the FFT of each block, fftshifted, with the phase correction:
    // k p quarter turns back, for bin k (from the center) of block p.
    let w = make_window(WindowType::Hamming, np);
    let mut x = vec![[0f32; 2]; blocks * np];
    for (p, row) in x.chunks_exact_mut(np).enumerate() {
        row.iter_mut().zip(&y[p * l..]).zip(&w).for_each(|((o, v), w)| *o = v.map(|x| x * w));
    }
    if !fft_blocks(&mut x, np, false, c.cancelled) {
        return Err(Stop::Cancelled);
    }
    // By channel, so that the products below go through the memory in order.
    let mut chan = vec![[0f32; 2]; blocks * np];
    parallel_chunks(&mut chan, blocks, 1, |first, part| {
        for (k, out) in (first..).zip(part.chunks_exact_mut(blocks)) {
            let bin = (k + np / 2) % np;
            // np / 2 is a multiple of 4: the turns are those of k.
            for (p, o) in out.iter_mut().enumerate() {
                let [re, im] = x[p * np + bin];
                *o = match (k * p) % 4 {
                    0 => [re, im],
                    1 => [im, -re],
                    2 => [-re, -im],
                    _ => [-im, re],
                };
            }
        }
    });
    c.check()?;
    // The grid of alpha: -rate to rate in steps of da; of the frequency: half bins.
    let da = rate / (l * blocks) as f64;
    let na_full = 2 * l * blocks;
    let (na, nf) = (na_full.min(1024), 2 * np);
    // The products of channel k1 with each channel k2 over the blocks, and an FFT of
    // each. The picture has the largest of its cells, the profile of each alpha. Each
    // thread keeps its own.
    let fft = Fft::get(blocks);
    let quarter = blocks / 4;
    let parts = parallel_map(np, 1, |range| {
        let mut img = vec![0f32; nf * na];
        let mut prof = vec![0f32; na_full];
        let mut buf = vec![[0f32; 2]; blocks];
        for k1 in range {
            if (c.cancelled)() {
                break;
            }
            for k2 in 0..np {
                let pair = chan[k1 * blocks..][..blocks].iter().zip(&chan[k2 * blocks..]);
                buf.iter_mut().zip(pair).for_each(|(o, (&a, &b))| *o = mul_conj(a, b));
                fft.forward(&mut buf);
                // The frequency (f1 + f2) / 2 in half bins; row 0 is the largest.
                let row = &mut img[(nf - 1 - (k1 + k2)) * na..][..na];
                // The index of alpha = (k1 - k2) rate / np, less a quarter of the FFT.
                // alpha = 0 is at np * quarter, the middle.
                let base = (np + k1 - k2) * quarter;
                let outer = buf[blocks - quarter..].iter().chain(&buf[..quarter]);
                for (q, &v) in outer.enumerate() {
                    let Some(ai) = (base + q).checked_sub(quarter).filter(|&a| a < na_full) else { continue };
                    let v = abs(v);
                    prof[ai] = prof[ai].max(v);
                    let cell = &mut row[ai * na / na_full];
                    *cell = cell.max(v);
                }
            }
        }
        (img, prof)
    });
    c.check()?;
    let largest = |mut a: Vec<f32>, b: &[f32]| {
        a.iter_mut().zip(b).for_each(|(a, &b)| *a = a.max(b));
        a
    };
    let start = (vec![0f32; nf * na], vec![0f32; na_full]);
    let (img, prof) = parts.iter().fold(start, |a, b| (largest(a.0, &b.0), largest(a.1, &b.1)));
    let reference = prof[na_full / 2].max(1e-30);
    let to_db = |&v: &f32| db((v / reference).into());
    let alpha: Vec<f64> = (0..na_full).map(|k| -rate + k as f64 * da).collect();
    let profile_db: Vec<f64> = prof.iter().map(to_db).collect();
    // The strongest alphas over rate / np (away from the leakage of alpha = 0).
    let peaks = (1..na_full - 1)
        .filter(|&k| alpha[k] > rate / np as f64)
        .filter(|&k| profile_db[k] > profile_db[k - 1] && profile_db[k] >= profile_db[k + 1])
        .map(|k| Peak { x: alpha[k], v: profile_db[k] })
        .collect();
    Ok(CycloRes {
        image: Image { w: na, h: nf, px: img.iter().map(|v| to_db(v) as f32).collect() },
        alpha,
        profile_db,
        peaks: strongest(peaks, 4.0 * da),
        np,
        p: blocks,
        l,
        samples: n,
    })
}
