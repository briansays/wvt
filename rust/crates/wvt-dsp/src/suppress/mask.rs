//! The gain mask in time and frequency.
use std::f64::consts::PI;

use super::{Box, Params, Shape, FULL_DB};

/// 1 in \[a, b\], a raised-cosine taper to 0 over `ramp` on each side, then 0.
fn taper(x: f64, a: f64, b: f64, ramp: f64) -> f64 {
    let d = if x < a {
        a - x
    } else if x > b {
        x - b
    } else {
        0.0
    };
    if d <= 0.0 {
        1.0
    } else if d >= ramp {
        0.0
    } else {
        0.5 * (1.0 + (PI * d / ramp).cos())
    }
}

/// A box of the mask.
#[derive(Debug, Clone)]
pub(super) struct Area {
    /// With the margins (a shape: its whole extent, with the ramp).
    pub t0: f64,
    pub t1: f64,
    pub f0: f64,
    pub f1: f64,
    pub soft: Option<Soft>,
    pub ramp_s: f64,
    pub ramp_hz: f64,
}

/// A shape as weights from 0 to 1 at the centers of its cells: 1 on the cells
/// (grown), a raised-cosine taper over the ramp, 0 beyond.
#[derive(Debug, Clone)]
pub(super) struct Soft {
    /// The center of cell (0, 0).
    t0: f64,
    f0: f64,
    dt: f64,
    df: f64,
    rows: usize,
    bins: usize,
    w: Vec<f32>,
}
impl Soft {
    /// The cells of `s` grown by `gr` rows and `gk` bins, then the taper over `rr`
    /// rows and `rk` bins (by the larger of the two normalized distances), on a
    /// grid padded by gr + rr and gk + rk.
    fn new(s: &Shape, [gr, gk]: [usize; 2], [rr, rk]: [usize; 2]) -> Soft {
        let (pr, pk) = (gr + rr, gk + rk);
        let (rows, bins) = (s.rows + 2 * pr, s.bins + 2 * pk);
        let around = |x: usize, by: usize, n: usize| x.saturating_sub(by)..(x + by + 1).min(n);
        let mut grown = vec![false; rows * bins];
        for (r, row) in s.on.chunks_exact(s.bins).enumerate() {
            for k in (0..s.bins).filter(|&k| row[k]) {
                for a in around(r + pr, gr, rows) {
                    let b = around(k + pk, gk, bins);
                    grown[a * bins + b.start..a * bins + b.end].fill(true);
                }
            }
        }
        let mut w = vec![0f32; rows * bins];
        for (r, out) in w.chunks_exact_mut(bins).enumerate() {
            for (k, out) in out.iter_mut().enumerate() {
                if grown[r * bins + k] {
                    *out = 1.0;
                    continue;
                }
                // The nearest grown cell.
                let mut best = 1f64;
                for a in around(r, rr, rows) {
                    let dr = a.abs_diff(r) as f64 / (rr + 1) as f64;
                    if dr >= best {
                        continue;
                    }
                    for b in around(k, rk, bins).filter(|b| grown[a * bins + b]) {
                        best = best.min(dr.max(b.abs_diff(k) as f64 / (rk + 1) as f64));
                    }
                }
                if best < 1.0 {
                    *out = (0.5 * (1.0 + (PI * best).cos())) as f32;
                }
            }
        }
        let t0 = s.t0 + (0.5 - pr as f64) * s.dt;
        let f0 = s.f0 + (0.5 - pk as f64) * s.df;
        Soft { t0, f0, dt: s.dt, df: s.df, rows, bins, w }
    }
    /// Bilinear; 0 outside.
    fn at(&self, t: f64, f: f64) -> f64 {
        let (x, y) = ((t - self.t0) / self.dt, (f - self.f0) / self.df);
        if !(x >= -1.0 && y >= -1.0 && x <= self.rows as f64 && y <= self.bins as f64) {
            return 0.0;
        }
        let (r, k) = (x.floor(), y.floor());
        let (fx, fy) = (x - r, y - k);
        let v = |a: f64, b: f64| {
            if a < 0.0 || b < 0.0 || a >= self.rows as f64 || b >= self.bins as f64 {
                0.0
            } else {
                f64::from(self.w[a as usize * self.bins + b as usize])
            }
        };
        let row = |a: f64| (1.0 - fy) * v(a, k) + fy * v(a, k + 1.0);
        (1.0 - fx) * row(r) + fx * row(r + 1.0)
    }
}

/// The gain at a time and a frequency: 1 outside every box and its ramp, the
/// attenuation inside a box, a raised-cosine taper between.
#[derive(Debug, Clone, Default)]
pub struct Mask {
    /// By t0.
    pub(super) areas: Vec<Area>,
    /// The largest ramps of the boxes.
    pub(super) ramp_s: f64,
    pub(super) ramp_hz: f64,
    /// 1 - the linear gain in a box.
    pub(super) depth: f64,
}
impl Mask {
    /// `fs`: the file's rate (for the automatic ramps).
    pub fn new(boxes: &[Box], p: &Params, fs: f64) -> Mask {
        let depth = if p.attenuation_db >= FULL_DB { 1.0 } else { 1.0 - 10f64.powf(-p.attenuation_db.max(0.0) / 20.0) };
        let mut m = Mask { depth, ..Mask::default() };
        let (mt, mf) = (p.margin_s.max(0.0), p.margin_hz.max(0.0));
        for b in boxes {
            let n = p.nfft_for(b, fs) as f64;
            let auto = |v: f64, auto: f64| match v {
                v if v > 0.0 => v,
                _ if fs > 0.0 => auto,
                _ => 0.0,
            };
            let (ramp_s, ramp_hz) = (auto(p.ramp_s, n / fs), auto(p.ramp_hz, 2.0 * fs / n));
            m.ramp_s = m.ramp_s.max(ramp_s);
            m.ramp_hz = m.ramp_hz.max(ramp_hz);
            let soft = b.shape.as_ref().filter(|_| p.shaped).and_then(|s| {
                if !(s.dt > 0.0 && s.df > 0.0 && s.rows > 0 && s.bins > 0 && s.on.len() == s.rows * s.bins) {
                    return None;
                }
                /// More cells than this: the box.
                const MAX_CELLS: f64 = (16 << 20) as f64;
                // Grown by one cell (the edges under the threshold) and the
                // margin; the ramp in cells.
                let grow = [1.0 + (mt / s.dt).round(), 1.0 + (mf / s.df).round()];
                let ramp = [(ramp_s / s.dt).ceil().max(1.0), (ramp_hz / s.df).ceil().max(1.0)];
                let size = |n: usize, i: usize| n as f64 + 2.0 * (grow[i] + ramp[i]);
                (size(s.rows, 0) * size(s.bins, 1) <= MAX_CELLS)
                    .then(|| Soft::new(s, grow.map(|v| v as usize), ramp.map(|v| v as usize)))
            });
            let area = match soft {
                Some(o) => Area {
                    t0: o.t0 - o.dt,
                    t1: o.t0 + o.rows as f64 * o.dt,
                    f0: o.f0 - o.df,
                    f1: o.f0 + o.bins as f64 * o.df,
                    soft: Some(o),
                    ramp_s,
                    ramp_hz,
                },
                None => Area {
                    t0: b.t0.min(b.t1) - mt,
                    t1: b.t0.max(b.t1) + mt,
                    f0: b.f_lo.min(b.f_hi) - mf,
                    f1: b.f_lo.max(b.f_hi) + mf,
                    soft: None,
                    ramp_s,
                    ramp_hz,
                },
            };
            m.areas.push(area);
        }
        m.areas.sort_by(|a, b| a.t0.total_cmp(&b.t0));
        m
    }
    /// It changes nothing.
    pub(super) fn is_empty(&self) -> bool {
        self.areas.is_empty() || self.depth <= 0.0
    }
    /// The reduction (1 - gain) of one box: 0 to `depth`.
    pub(super) fn reduction(&self, a: &Area, t: f64, f: f64) -> f64 {
        if let Some(s) = &a.soft {
            return self.depth * s.at(t, f);
        }
        let wt = taper(t, a.t0, a.t1, a.ramp_s);
        if wt <= 0.0 {
            return 0.0;
        }
        self.depth * wt * taper(f, a.f0, a.f1, a.ramp_hz)
    }
    /// At time `t` (s) and frequency `f` (absolute Hz).
    pub fn gain(&self, t: f64, f: f64) -> f64 {
        1.0 - self.areas.iter().map(|a| self.reduction(a, t, f)).fold(0.0, f64::max)
    }
}
