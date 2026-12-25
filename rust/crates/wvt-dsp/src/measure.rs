//! Point measurements (issue #80): the nearest sample, and the snap to the top
//! or the bottom of a pulse. Also the band of the strongest signal in a
//! spectrum (issue #142). The plots themselves are in `wvt_io::marker`.

/// The index of the value of `xs` (sorted) nearest to `v`; half way, the earlier one.
pub fn nearest_index(xs: &[f64], v: f64) -> Option<usize> {
    if xs.is_empty() || !v.is_finite() {
        return None;
    }
    let i = xs.partition_point(|&x| x < v).min(xs.len() - 1);
    Some(if i > 0 && (xs[i - 1] - v).abs() <= (xs[i] - v).abs() { i - 1 } else { i })
}

/// The sample nearest to `v`, or the largest or smallest value within
/// `half_width` of it when that is nearer to `y_hint` by at least `min_gain`.
pub fn snap_index(xs: &[f64], ys: &[f64], v: f64, half_width: f64, y_hint: f64, min_gain: f64) -> Option<usize> {
    let n = xs.len().min(ys.len());
    let nearest = nearest_index(xs, v)?;
    if nearest >= n || !y_hint.is_finite() || half_width.is_nan() || half_width <= 0.0 {
        return n.checked_sub(1).map(|last| nearest.min(last));
    }
    let (mut lo, mut hi) = (None, None);
    let first = xs[..n].partition_point(|&x| x < v - half_width);
    for i in (first..n).take_while(|&i| xs[i] <= v + half_width).filter(|&i| ys[i].is_finite()) {
        if lo.is_none_or(|k: usize| ys[i] < ys[k]) {
            lo = Some(i);
        }
        if hi.is_none_or(|k: usize| ys[i] > ys[k]) {
            hi = Some(i);
        }
    }
    let dist = |i: usize| if ys[i].is_finite() { (ys[i] - y_hint).abs() } else { f64::INFINITY };
    let mut best = nearest;
    for c in [hi, lo].into_iter().flatten() {
        if dist(c) < dist(best) && dist(c) + min_gain <= dist(nearest) {
            best = c;
        }
    }
    Some(best)
}

/// The strongest signal of a spectrum.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PeakBand {
    pub peak_hz: f64,
    /// The edges of the signal (Hz). `None`: the peak can be noise.
    pub band: Option<(f64, f64)>,
}

/// The strongest bin from `f_lo` to `f_hi` and the band of its signal, which can
/// go on past them. `f` in even steps, `db` its powers. `None`: no bin there.
pub fn peak_band(f: &[f64], db: &[f64], f_lo: f64, f_hi: f64) -> Option<PeakBand> {
    /// A peak less than this over the floor can be noise.
    const MIN_PEAK_DB: f64 = 10.0;
    /// A bin of the signal is this much over the floor ...
    const OVER_FLOOR_DB: f64 = 6.0;
    /// ... and at most this much under the peak.
    const UNDER_PEAK_DB: f64 = 40.0;
    /// Bins under the threshold inside a signal: at least this many,
    const MIN_GAP: usize = 3;
    /// or this part of the width so far (the tones of FSK).
    const GAP_FRAC: f64 = 0.25;
    /// Of the power in the band.
    const KEEP: f64 = 0.995;

    let n = f.len().min(db.len());
    let mut finite = Vec::with_capacity(n);
    let mut peak: Option<usize> = None;
    for i in (0..n).filter(|&i| db[i].is_finite()) {
        finite.push(db[i]);
        if f[i] >= f_lo && f[i] <= f_hi && peak.is_none_or(|k| db[i] > db[k]) {
            peak = Some(i);
        }
    }
    let k = peak?;
    let none = Some(PeakBand { peak_hz: f[k], band: None });
    if n < 2 {
        return none;
    }
    let q = finite.len() / 4;
    let floor_db = *finite.select_nth_unstable_by(q, f64::total_cmp).1;
    if db[k] < floor_db + MIN_PEAK_DB {
        return none;
    }

    // Outward from the peak, across short gaps.
    let thr = (floor_db + OVER_FLOOR_DB).max(db[k] - UNDER_PEAK_DB);
    let on = |i: &usize| db[*i].is_finite() && db[*i] > thr;
    let (mut lo, mut hi) = (k, k);
    loop {
        let reach = 1 + MIN_GAP.max((GAP_FRAC * (hi - lo + 1) as f64) as usize);
        // The outermost bin in reach counts, on both sides.
        let l = (lo.saturating_sub(reach)..lo).find(on);
        let h = (hi + 1..=(hi + reach).min(n - 1)).rev().find(on);
        if l.is_none() && h.is_none() {
            break;
        }
        (lo, hi) = (l.unwrap_or(lo), h.unwrap_or(hi));
    }

    // Trim the skirts: the band that has KEEP of the power over the noise.
    let noise = 10f64.powf(floor_db / 10.0);
    let power = |i: usize| if db[i].is_finite() { (10f64.powf(db[i] / 10.0) - noise).max(0.0) } else { 0.0 };
    let cut = 0.5 * (1.0 - KEEP) * (lo..=hi).map(power).sum::<f64>();
    let mut cum = power(lo);
    while lo < k && cum < cut {
        lo += 1;
        cum += power(lo);
    }
    cum = power(hi);
    while hi > k && cum < cut {
        hi -= 1;
        cum += power(hi);
    }
    let bin = (f[n - 1] - f[0]) / (n - 1) as f64;
    Some(PeakBand { peak_hz: f[k], band: Some((f[lo] - bin / 2.0, f[hi] + bin / 2.0)) })
}
