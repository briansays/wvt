//! The scan, the previews and the render of the Suppression window.
use std::sync::Arc;
use std::time::Instant;

use wvt_common::progress::Progress;

use super::mask::Mask;
use super::{Box, Params, Shape, Suppressor, ADAPTIVE_BETA};
use crate::detect::{
    self, db, find, spectrogram, DetectGrid, DetectParams, DetectRes, Detection, Image, Layout, Region,
};
use crate::engine::{CancelFn, Source};
use crate::parallel::parallel_map;

/// Detection on \[s0, s1) of a file, at the file's rate.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ScanReq {
    pub src: Source,
    pub s0: i64,
    pub s1: i64,
    /// Absolute Hz; `None` = the whole capture.
    pub band: Option<(f64, f64)>,
    pub detect: DetectParams,
}

#[derive(Debug, Clone)]
pub struct ScanRes {
    /// The signals and the "before" picture.
    pub detect: DetectRes,
    /// One for each signal.
    pub shapes: Vec<Arc<Shape>>,
    pub seconds: f64,
}

/// `None` when cancelled.
pub fn scan(r: &ScanReq, cancelled: CancelFn, progress: Option<&Progress>) -> Option<Result<ScanRes, String>> {
    let start = Instant::now();
    let src = &r.src;
    let Some(file) = &src.file else { return Some(Err("Open a file first.".into())) };
    let (fs, n) = (src.fs, r.s1 - r.s0);
    let layout = match Layout::new(&r.detect, if fs > 0.0 { n } else { 0 }, fs) {
        Ok(l) => l,
        Err(e) => return Some(Err(e)),
    };
    let mut read = |s: i64, y: &mut [_]| {
        file.read(&src.fp, s, y);
        !cancelled()
    };
    let grids = spectrogram(&layout, r.s0, &mut read, true, cancelled, progress, None)?;

    let (nfft, bin_hz) = (layout.nfft, fs / layout.nfft as f64);
    let mid = (nfft / 2) as f64;
    let bins = match r.band {
        Some((lo, hi)) if hi > lo => {
            let ka = (((lo - src.fc) / bin_hz + mid + 0.5).ceil().max(0.0) as usize).min(nfft - 1);
            let kb = ((hi - src.fc) / bin_hz + mid - 0.5).floor() + 1.0;
            (ka, (kb.max(0.0) as usize).clamp(ka + 1, nfft))
        }
        _ => (0, nfft),
    };
    let time = |s: i64| (r.s0 + s) as f64 / fs;
    let region = Region { n, rate: fs, center: src.fc, bins, time: &time };
    let mut owners = Vec::new();
    let detect = match find(&grids[0], &layout, &r.detect, &region, Some(&mut owners), cancelled)? {
        Ok(d) => d,
        Err(e) => return Some(Err(e)),
    };
    let shapes = detect.signals.iter().map(|u| Arc::new(shape(u, &grids, &owners, &detect, &region))).collect();
    Some(Ok(ScanRes { detect, shapes, seconds: start.elapsed().as_secs_f64() }))
}

/// The cells of signal `u` in its box, not those of the signals that cross the box
/// (issue #167), and its spectral kurtosis.
fn shape(
    u: &Detection,
    [grid, squares]: &[DetectGrid; 2],
    owners: &[Option<u32>],
    d: &DetectRes,
    region: &Region,
) -> Shape {
    let l = &d.layout;
    let (t0, bin_hz) = ((region.time)(0), region.rate / l.nfft as f64);
    let row = |t: f64, side: f64| (t - t0) / d.row_s + side;
    let ra = (row(u.t0, 1e-9).floor() as i64).clamp(0, l.rows - 1);
    let rb = (row(u.t1, -1e-9).ceil() as i64).clamp(ra + 1, l.rows);
    let bin = |f: f64, side: f64| ((f - region.center) / bin_hz + (l.nfft / 2) as f64 + side).round() as i64;
    let last = l.nfft as i64 - 1;
    let k0 = bin(u.f_lo, 0.5).clamp(0, last);
    let k1 = bin(u.f_hi, -0.5).clamp(k0, last);
    let (k0, k1) = (k0 as usize, k1 as usize);
    let mut on = Vec::with_capacity((rb - ra) as usize * (k1 - k0 + 1));
    // The sums of power times V, and of the power.
    let (mut vw, mut ww) = (0.0, 0.0);
    for r in ra..rb {
        let m = l.ffts_in(r) as f64;
        let owners = &owners[r as usize * l.nfft..][k0..=k1];
        let cells = grid.row(r as usize)[k0..=k1].iter().zip(&squares.row(r as usize)[k0..=k1]);
        for ((&p, &p4), owner) in cells.zip(owners) {
            let own = owner.map(|o| o as usize) == u.group;
            on.push(own);
            if own && m >= 2.0 && p > 0.0 {
                // M S2 / S1^2 is the mean square over the squared mean.
                vw += p * ((m + 1.0) / (m - 1.0) * (p4 / (p * p) - 1.0));
                ww += p;
            }
        }
    }
    Shape {
        t0: t0 + ra as f64 * d.row_s,
        f0: region.bin_lo(l, k0),
        dt: d.row_s,
        df: bin_hz,
        rows: (rb - ra) as usize,
        bins: k1 - k0 + 1,
        sk: (ww > 0.0).then(|| vw / ww),
        on,
    }
}

/// The "after" picture at once: the scan's picture with the mask applied to each
/// pixel by the method.
pub fn preview(d: &DetectRes, m: &Mask, p: &Params) -> Vec<f32> {
    let mut out = d.image.px.clone();
    let (w, h) = (d.image.w, d.image.h);
    let (dt, df) = ((d.time.1 - d.time.0) / w as f64, (d.freq.1 - d.freq.0) / h as f64);
    if w == 0 || h == 0 || m.is_empty() || !(dt > 0.0) || !(df > 0.0) {
        return out;
    }
    let mut gain = vec![1f32; w * h];
    // The pixels from position a to b.
    let span = |a: f64, b: f64, n: usize| a.floor().max(0.0) as usize..(b.ceil() + 1.0).clamp(0.0, n as f64) as usize;
    for a in &m.areas {
        // Row 0 is the top (the largest frequency).
        for y in span((d.freq.1 - (a.f1 + m.ramp_hz)) / df, (d.freq.1 - (a.f0 - m.ramp_hz)) / df, h) {
            let f = d.freq.1 - (y as f64 + 0.5) * df;
            for x in span((a.t0 - m.ramp_s - d.time.0) / dt, (a.t1 + m.ramp_s - d.time.0) / dt, w) {
                let t = d.time.0 + (x as f64 + 0.5) * dt;
                let g = &mut gain[y * w + x];
                *g = g.min((1.0 - m.reduction(a, t, f)) as f32);
            }
        }
    }
    let noise = 10f64.powf(d.noise_db / 10.0);
    for (o, g) in out.iter_mut().zip(gain).filter(|(_, g)| *g < 1.0) {
        let g = f64::from(g);
        let power = 10f64.powf(f64::from(*o) / 10.0);
        let after = if p.method.adaptive() {
            // As the suppressor: the Wiener gain, then the noise back up to the floor.
            let shape = (1.0 - g) / m.depth;
            let wiener = if power > 0.0 { ADAPTIVE_BETA * noise / power } else { 1.0 };
            let g = 1.0 - shape * (1.0 - wiener.clamp(1.0 - m.depth, 1.0));
            g * g * power + shape * (power.min(noise) - g * g * power).max(0.0)
        } else {
            g * g * power + if p.noise_fill { (1.0 - g * g) * noise } else { 0.0 }
        };
        *o = db(after).max(-200.0) as f32;
    }
    out
}

/// The true "after" picture.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderReq {
    /// The region and the band of the picture.
    pub scan: ScanReq,
    pub layout: Layout,
    pub boxes: Vec<Box>,
    pub params: Params,
}
/// The result in numbers, from the spectrograms before and after (cells of one row
/// by one bin). In the boxes: the cells whose center has the full attenuation of the
/// mask; outside: the cells that no box or ramp reaches.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RenderRes {
    /// The size and the extent of the scan's picture.
    pub image: Image,
    pub in_cells: i64,
    pub out_cells: i64,
    /// The power in the boxes, after over before.
    pub in_change_db: f64,
    /// The mean power in the boxes after, over the noise floor.
    pub in_over_noise_db: f64,
    /// The power outside, after over before (0 = unchanged).
    pub out_change_db: f64,
    /// The largest change of one cell outside (absolute).
    pub out_max_db: f64,
    /// The noise floor of the spectrogram before (dBFS in one bin).
    pub noise_db: f64,
    pub seconds: f64,
}

/// The sums over cells of one kind: how many, the power before and after.
#[derive(Default, Clone, Copy)]
struct Sums {
    cells: i64,
    before: f64,
    after: f64,
}
impl Sums {
    fn add(&mut self, cells: i64, before: f64, after: f64) {
        self.cells += cells;
        self.before += before;
        self.after += after;
    }
    fn change_db(&self) -> f64 {
        if self.cells > 0 {
            db(self.after) - db(self.before)
        } else {
            0.0
        }
    }
}

/// `None` when cancelled.
pub fn render(r: &RenderReq, cancelled: CancelFn, progress: Option<&Progress>) -> Option<Result<RenderRes, String>> {
    let start = Instant::now();
    let (src, l) = (&r.scan.src, &r.layout);
    let file = src.file.as_ref().filter(|_| l.nfft > 0 && l.frames > 0);
    let Some(file) = file else { return Some(Err("There is no scan to render.".into())) };
    let sup = Suppressor::new(src, &r.boxes, &r.params, cancelled);
    let mut from_file = |s: i64, y: &mut [_]| {
        file.read(&src.fp, s, y);
        !cancelled()
    };
    let [before, _] = spectrogram(l, r.scan.s0, &mut from_file, false, cancelled, None, None)?;
    let mut suppressed = |s: i64, y: &mut [_]| sup.read(s, y, cancelled);
    let [after, _] = spectrogram(l, r.scan.s0, &mut suppressed, false, cancelled, progress, None)?;

    let m = Mask::new(&r.boxes, &r.params, src.fs);
    let (fs, bin_hz) = (src.fs, src.fs / l.nfft as f64);
    let row_s = l.row_samples() as f64 / fs;
    let sup_nfft = sup.nfft() as f64;
    let guard_s = m.ramp_s + 0.5 * row_s + (sup_nfft + l.nfft as f64) / fs;
    // The scan's window (Blackman-Harris) spreads a change over +/- 4 of its bins.
    let guard_hz = m.ramp_hz + 4.0 * bin_hz + 4.0 * fs / sup_nfft;
    let full = 0.999 * m.depth;
    let parts = parallel_map(after.rows(), 8, |rows| {
        let (mut inside, mut outside, mut largest) = (Sums::default(), Sums::default(), 0f64);
        for row in rows {
            let t = r.scan.s0 as f64 / fs + (row as f64 + 0.5) * row_s;
            let near: Vec<_> = m.areas.iter().filter(|a| t >= a.t0 - guard_s && t <= a.t1 + guard_s).collect();
            for (k, (&b, &a)) in before.row(row).iter().zip(after.row(row)).enumerate() {
                let f = src.fc + (k as f64 - (l.nfft / 2) as f64) * bin_hz;
                // Inside: the mask is full over the cell's whole row and bin (its
                // center and corners). Outside: nothing that a box changes reaches the
                // cell: the ramp, the suppression's window and the scan's.
                let corners = [(0.0, 0.0), (-0.5, -1.0), (0.5, -1.0), (-0.5, 1.0), (0.5, 1.0)];
                let covers = |x: &&_| corners.iter().all(|c| m.reduction(x, t + c.0 * row_s, f + c.1 * bin_hz) >= full);
                if near.iter().any(covers) {
                    inside.add(1, b, a);
                } else if !near.iter().any(|x| f >= x.f0 - guard_hz && f <= x.f1 + guard_hz) {
                    outside.add(1, b, a);
                    if a > 0.0 && b > 0.0 {
                        largest = largest.max((db(a) - db(b)).abs());
                    }
                }
            }
        }
        (inside, outside, largest)
    });
    let (mut inside, mut outside, mut out_max_db) = (Sums::default(), Sums::default(), 0f64);
    for (i, o, largest) in parts {
        inside.add(i.cells, i.before, i.after);
        outside.add(o.cells, o.before, o.after);
        out_max_db = out_max_db.max(largest);
    }
    let noise_db = db(detect::noise_floor(&before, 0, l.nfft, l.ffts_per_row));
    Some(Ok(RenderRes {
        image: detect::image(&after),
        in_cells: inside.cells,
        out_cells: outside.cells,
        in_change_db: inside.change_db(),
        in_over_noise_db: if inside.cells > 0 { db(inside.after / inside.cells as f64) - noise_db } else { 0.0 },
        out_change_db: outside.change_db(),
        out_max_db,
        noise_db,
        seconds: start.elapsed().as_secs_f64(),
    }))
}
