//! The stages of signal detection (issue #121), apart so that each one can be
//! tested on a made-up spectrogram: `noise_floor` for the threshold, `groups`
//! that links the cells over it into signals, `measure` for the time, band,
//! power and SNR of each one, and `image`, the picture of the spectrogram.
use wvt_io::meta::SigmfAnnotation;

use crate::engine::madd64;
use crate::filter::WindowType;
use crate::parallel::{parallel_chunks, parallel_map};

fn db(p: f64) -> f64 {
    10.0 * p.max(1e-30).log10()
}

/// The value at fraction `q` (0 to 1) of `v`, which is sorted in part.
pub(crate) fn percentile(v: &mut [f64], q: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let k = (q * (v.len() - 1) as f64).round() as usize;
    *v.select_nth_unstable_by(k, f64::total_cmp).1
}

#[derive(Debug, Clone, PartialEq)]
pub struct DetectParams {
    pub nfft: usize,
    pub window: WindowType,
    /// The time of one row (s); 0 = automatic.
    pub resolution_s: f64,
    pub auto_threshold: bool,
    /// Automatic: dB over the noise floor; else dBFS in one bin.
    pub threshold_db: f64,
    /// Joins signals across gaps up to this; 0 = automatic (2 rows, 3 bins).
    pub gap_s: f64,
    pub gap_hz: f64,
    /// Smaller signals are ignored.
    pub min_bw_hz: f64,
    pub min_dur_s: f64,
    pub max_rows: i64,
    pub max_signals: usize,
}
impl Default for DetectParams {
    fn default() -> Self {
        DetectParams {
            nfft: 1024,
            window: WindowType::BlackmanHarris,
            resolution_s: 0.0,
            auto_threshold: true,
            threshold_db: 10.0,
            gap_s: 0.0,
            gap_hz: 0.0,
            min_bw_hz: 0.0,
            min_dur_s: 0.0,
            max_rows: 2048,
            max_signals: 10000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Detection {
    /// s (file time), to the row resolution.
    pub t0: f64,
    pub t1: f64,
    /// Absolute Hz, the edges of the outermost bins.
    pub f_lo: f64,
    pub f_hi: f64,
    /// The power-weighted mean frequency (absolute Hz).
    pub f_center: f64,
    /// The mean power of the signal in its rows (dBFS).
    pub power_db: f64,
    /// The largest cell (dBFS in one bin).
    pub peak_db: f64,
    /// The mean of its cells over the noise floor.
    pub snr_db: f64,
    pub cells: i64,
}
impl Detection {
    pub fn bw(&self) -> f64 {
        self.f_hi - self.f_lo
    }
    pub fn duration(&self) -> f64 {
        self.t1 - self.t0
    }
}

/// The spectrogram: rows x `nfft` cells of the mean power in each bin (linear,
/// fftshifted: bin nfft / 2 is the center frequency).
#[derive(Debug, Clone, Default)]
pub struct DetectGrid {
    pub nfft: usize,
    pub cell: Vec<f64>,
}
impl DetectGrid {
    pub fn rows(&self) -> usize {
        self.cell.len() / self.nfft.max(1)
    }
    pub fn row(&self, r: usize) -> &[f64] {
        &self.cell[r * self.nfft..][..self.nfft]
    }
    pub fn row_mut(&mut self, r: usize) -> &mut [f64] {
        &mut self.cell[r * self.nfft..][..self.nfft]
    }
}

/// The noise floor (linear, one bin) of bins \[ka, kb) of a grid whose rows each
/// average `ffts_per_row` FFTs: the 20th percentile over time of each bin (a
/// signal that is on for most of the region does not raise it), and of those the
/// lowest quarter (the bins of signals that are always on do not raise it),
/// corrected for the average of the FFTs.
pub fn noise_floor(g: &DetectGrid, ka: usize, kb: usize, ffts_per_row: i64) -> f64 {
    let step = (g.rows() / 4096).max(1);
    let mut bins = parallel_map(kb - ka, 16, |range| {
        let mut col = Vec::new();
        range
            .map(|k| {
                col.clear();
                col.extend((0..g.rows()).step_by(step).map(|r| g.row(r)[ka + k]));
                percentile(&mut col, 0.2)
            })
            .collect::<Vec<f64>>()
    })
    .concat();
    let (n, z) = (ffts_per_row as f64, -0.8416);
    let c = (1.0 - 1.0 / (9.0 * n) + z * (1.0 / (9.0 * n)).sqrt()).powi(3);
    percentile(&mut bins, 0.25) / c.max(0.05)
}

/// The cells of one signal: the rows and bins it covers, and its power.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DetectGroup {
    /// The first and the last row, and the first bin.
    pub r0: i64,
    pub r1: i64,
    pub k0: i32,
    pub cells: i64,
    pub sum: f64,
    pub sum_k: f64,
    pub peak: f64,
    /// The rows in which each bin from `k0` is on. Empty: no cells.
    pub occ: Vec<i32>,
}
impl DetectGroup {
    /// The last bin.
    pub fn k1(&self) -> i32 {
        self.k0 + self.occ.len() as i32 - 1
    }
    pub fn add(&mut self, row: i64, k: i32, v: f64) {
        if self.occ.is_empty() {
            (self.r0, self.r1, self.k0) = (row, row, k);
            self.occ.push(0);
        } else if k < self.k0 {
            self.occ.splice(0..0, (k..self.k0).map(|_| 0));
            self.k0 = k;
        } else if k > self.k1() {
            self.occ.resize((k - self.k0 + 1) as usize, 0);
        }
        self.r0 = self.r0.min(row);
        self.r1 = self.r1.max(row);
        self.occ[(k - self.k0) as usize] += 1;
        self.cells += 1;
        self.sum += v;
        self.sum_k += v * f64::from(k);
        self.peak = self.peak.max(v);
    }
    pub fn merge(&mut self, o: &DetectGroup) {
        if o.occ.is_empty() {
            return;
        }
        if self.occ.is_empty() {
            *self = o.clone();
            return;
        }
        let (k0, k1) = (self.k0.min(o.k0), self.k1().max(o.k1()));
        let mut occ = vec![0; (k1 - k0 + 1) as usize];
        for g in [&*self, o] {
            occ[(g.k0 - k0) as usize..].iter_mut().zip(&g.occ).for_each(|(a, b)| *a += b);
        }
        (self.occ, self.k0) = (occ, k0);
        self.r0 = self.r0.min(o.r0);
        self.r1 = self.r1.max(o.r1);
        self.cells += o.cells;
        self.sum += o.sum;
        self.sum_k += o.sum_k;
        self.peak = self.peak.max(o.peak);
    }
    /// The first and last bin that are on in at least 2 % as many rows as the
    /// busiest bin: the cells that another signal adds where it crosses or
    /// touches this one do not widen it. The group must have cells.
    pub fn band(&self) -> (i32, i32) {
        let most = self.occ.iter().copied().max().unwrap_or(0);
        let need = ((0.02 * f64::from(most)).ceil() as i32).max(1);
        let on = |v: &i32| *v >= need;
        let a = self.occ.iter().position(on).unwrap_or(0);
        let b = self.occ.iter().rposition(on).unwrap_or(0);
        (self.k0 + a as i32, self.k0 + b as i32)
    }
    fn row_power(&self) -> f64 {
        self.sum / (self.r1 - self.r0 + 1) as f64
    }
}

#[derive(Debug, Clone, Copy)]
pub struct GroupParams {
    /// The searched bins: \[ka, kb).
    pub ka: usize,
    pub kb: usize,
    /// Linear, one bin.
    pub thr: f64,
    /// A track goes on across this many rows without cells.
    pub gap_rows: i64,
    /// Cells this many bins apart are one run.
    pub gap_bins: i32,
    pub max_runs: usize,
}
impl Default for GroupParams {
    fn default() -> Self {
        GroupParams { ka: 0, kb: 0, thr: 0.0, gap_rows: 2, gap_bins: 3, max_runs: 16 << 20 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupError {
    TooManyCells,
    Cancelled,
}

/// The cells of a signal from row to row. It keeps its band and the drift of its
/// center (bins per row), so that a track that moves (a chirp) is looked for
/// where it will be.
#[derive(Default)]
struct Track {
    last_row: i64,
    /// Its band in its last row: bins \[a, b).
    a: f64,
    b: f64,
    /// Bins per row.
    vel: f64,
    rows_on: i64,
    /// Rows in a row in which its run was much wider than its band.
    wide: i32,
    /// It started from the cells out of a settled track's band.
    split: bool,
    acc: DetectGroup,
}
impl Track {
    fn band_at(&self, row: i64) -> (f64, f64) {
        let shift = self.vel * (row - self.last_row) as f64;
        (self.a + shift, self.b + shift)
    }
    fn settled(&self) -> bool {
        /// Tracks with this many rows are signals, and keep going where they
        /// touch or cross another; shorter tracks there end.
        const SETTLED: i64 = 8;
        self.rows_on >= SETTLED
    }
    fn add_cells(&mut self, row: i64, cells: &[f64], a: i32, b: i32, thr: f64) {
        for k in a..b {
            if cells[k as usize] > thr {
                self.acc.add(row, k, cells[k as usize]);
            }
        }
    }
    fn go_on(&mut self, row: i64, (a, b): (f64, f64)) {
        (self.a, self.b, self.last_row) = (a, b, row);
        self.rows_on += 1;
    }
}

/// The runs \[a, b) of cells of a row over the threshold, joined across gaps.
fn runs(row: &[f64], p: &GroupParams, out: &mut Vec<(i32, i32)>) {
    out.clear();
    for k in (p.ka..p.kb).filter(|&k| row[k] > p.thr) {
        let k = k as i32;
        match out.last_mut() {
            Some(r) if k - r.1 <= p.gap_bins => r.1 = k + 1,
            _ => out.push((k, k + 1)),
        }
    }
}

/// The cells of `g` over the threshold, linked into signals: the runs of cells in
/// each row, the tracks that link them from row to row (so that signals that
/// cross stay apart), the tracks that are one signal across a crossing, and the
/// weak parts at the edges of a strong signal. Some groups can be empty: they
/// were merged into others.
pub fn groups(g: &DetectGrid, p: &GroupParams, cancelled: &dyn Fn() -> bool) -> Result<Vec<DetectGroup>, GroupError> {
    let mut tracks = link_rows(g, p, cancelled)?;
    // The cells out of a settled track's band that do not go on for 3 rows are a
    // transient of that signal (a keying or phase step): not a signal.
    for t in tracks.iter_mut().filter(|t| t.split && t.rows_on < 3) {
        t.acc = DetectGroup::default();
    }
    let mut out = join_hidden(g, p, tracks.into_iter().map(|t| t.acc).collect());
    absorb_weak(&mut out);
    Ok(out)
}

/// Pass 1: the runs of each row, and the tracks. A run continues the track (that
/// ended up to `gap_rows` rows before) that it overlaps most, and each track
/// continues into one run only. Thus where two signals cross, one track continues
/// and the other ends; pass 2 joins that one again to its continuation.
fn link_rows(g: &DetectGrid, p: &GroupParams, cancelled: &dyn Fn() -> bool) -> Result<Vec<Track>, GroupError> {
    let (thr, gap) = (p.thr, p.gap_bins);
    let mut tracks: Vec<Track> = Vec::new();
    let mut active: Vec<usize> = Vec::new();
    let mut used: Vec<bool> = Vec::new();
    let mut cur = Vec::new();
    // Overlap (bins), track, run.
    let mut pairs: Vec<(i32, usize, usize)> = Vec::new();
    let mut run_tracks: Vec<Vec<usize>> = Vec::new();
    let mut total = 0;
    for r in 0..g.rows() {
        let (row, rw) = (g.row(r), r as i64);
        runs(row, p, &mut cur);
        total += cur.len();
        if total > p.max_runs {
            return Err(GroupError::TooManyCells);
        }
        let band = |t: &Track| {
            let (a, b) = t.band_at(rw);
            (a.round() as i32, b.round() as i32)
        };
        active.retain(|&t| tracks[t].last_row >= rw - 1 - p.gap_rows);
        active.sort_by_key(|&t| band(&tracks[t]).0);
        pairs.clear();
        let mut first = 0;
        for &t in &active {
            let (ta, tb) = band(&tracks[t]);
            while first < cur.len() && cur[first].1 + gap <= ta {
                first += 1;
            }
            for (j, &(a, b)) in cur.iter().enumerate().skip(first).take_while(|(_, c)| c.0 < tb + gap) {
                pairs.push((tb.min(b) - ta.max(a) + gap, t, j));
            }
        }
        pairs.sort_by_key(|&(s, t, _)| (std::cmp::Reverse(s), t));
        run_tracks.iter_mut().for_each(Vec::clear);
        run_tracks.resize_with(cur.len().max(run_tracks.len()), Vec::new);
        for &(_, t, j) in &pairs {
            if !std::mem::replace(&mut used[t], true) {
                run_tracks[j].push(t);
            }
        }
        active.iter().for_each(|&t| used[t] = false);

        let mut start = |tracks: &mut Vec<Track>, t: Track| {
            active.push(tracks.len());
            used.push(false);
            tracks.push(t);
        };
        for (&(a, b), ts) in cur.iter().zip(&mut run_tracks) {
            // Where tracks meet: the settled ones continue (all of them), or else
            // the one that overlaps most (they are in that order).
            if ts.len() > 1 {
                if ts.iter().any(|&t| tracks[t].settled()) {
                    ts.retain(|&t| tracks[t].settled());
                } else {
                    ts.truncate(1);
                }
            }
            let Some(&t0) = ts.first() else {
                let mut t = Track::default();
                t.go_on(rw, (a.into(), b.into()));
                t.add_cells(rw, row, a, b, thr);
                start(&mut tracks, t);
                continue;
            };
            if ts.len() > 1 {
                // Signals that touch or cross: each one goes on along its
                // predicted band, and each cell goes to the nearest band (inside
                // two bands, the nearest center).
                for k in (a..b).filter(|&k| row[k as usize] > thr) {
                    let x = f64::from(k);
                    let score = |t: &Track| {
                        let (pa, pb) = t.band_at(rw);
                        let dist = if x < pa {
                            pa - x
                        } else if x >= pb {
                            x - pb + 1.0
                        } else {
                            0.0
                        };
                        dist * 1e6 + (x - 0.5 * (pa + pb - 1.0)).abs()
                    };
                    let best = ts.iter().map(|&t| (score(&tracks[t]), t)).reduce(|m, c| if c.0 < m.0 { c } else { m });
                    if let Some((_, t)) = best {
                        tracks[t].acc.add(rw, k, row[k as usize]);
                    }
                }
                for &t in ts.iter() {
                    let band = tracks[t].band_at(rw);
                    tracks[t].go_on(rw, band);
                }
                continue;
            }
            let tr = &mut tracks[t0];
            let (pa, pb) = tr.band_at(rw);
            let width = f64::from(b - a);
            let slack = f64::from(2 * gap);
            if tr.settled() && width > 2.0 * (pb - pa) + slack {
                tr.wide += 1;
                if tr.wide < 3 {
                    // Another signal that is not a track (it passes in a row or
                    // two) touches it. The track keeps its band, and the cells
                    // out of it start new tracks. When the run stays wide, the
                    // signal got wider.
                    let lo = a.max(pa.round() as i32 - gap);
                    let hi = b.min(pb.round() as i32 + gap);
                    tr.add_cells(rw, row, lo, hi, thr);
                    tr.go_on(rw, (pa, pb));
                    for (a, b) in [(a, lo), (hi, b)] {
                        let on = |k: &i32| row[*k as usize] > thr;
                        let (Some(f0), Some(f1)) = ((a..b).find(on), (a..b).rev().find(on)) else { continue };
                        let mut t = Track { split: true, ..Track::default() };
                        t.go_on(rw, (f0.into(), (f1 + 1).into()));
                        t.add_cells(rw, row, f0, f1 + 1, thr);
                        start(&mut tracks, t);
                    }
                    continue;
                }
            }
            if tr.wide >= 3 || width <= 2.0 * (tr.b - tr.a) + slack {
                tr.wide = 0;
            }
            let moved = 0.5 * (f64::from(a + b) - tr.a - tr.b) / (rw - tr.last_row) as f64;
            tr.vel = if tr.rows_on == 1 { moved } else { madd64(0.7, tr.vel, 0.3 * moved) };
            tr.go_on(rw, (a.into(), b.into()));
            tr.add_cells(rw, row, a, b, thr);
        }
        if r & 255 == 0 && cancelled() {
            return Err(GroupError::Cancelled);
        }
    }
    Ok(tracks)
}

/// Pass 2: a track that ends where another signal crosses it, and a track that
/// starts in the same band after the crossing, are one signal: the band of the
/// first is over the threshold in each row between them, and they share at least
/// half of the wider one's band.
fn join_hidden(g: &DetectGrid, p: &GroupParams, parts: Vec<DetectGroup>) -> Vec<DetectGroup> {
    const MAX_GAP: i64 = 256;
    let mut parent: Vec<usize> = (0..parts.len()).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    let mut ends_at: Vec<Vec<usize>> = vec![Vec::new(); g.rows()];
    for (t, a) in parts.iter().enumerate().filter(|(_, a)| a.cells > 0) {
        ends_at[a.r1 as usize].push(t);
    }
    for (tb, b) in parts.iter().enumerate().filter(|(_, b)| b.cells > 0) {
        for e in ((b.r0 - MAX_GAP).max(0)..=b.r0 - 2 - p.gap_rows).rev() {
            for &ta in &ends_at[e as usize] {
                let a = &parts[ta];
                let (k0, k1) = (a.k0.max(b.k0), a.k1().min(b.k1()));
                let shared = k1 - k0 + 1;
                if f64::from(shared) < 0.5 * a.occ.len().max(b.occ.len()) as f64 {
                    continue;
                }
                let (x, y) = (find(&mut parent, ta), find(&mut parent, tb));
                let hidden = |r: i64| {
                    let on = g.row(r as usize)[k0 as usize..=k1 as usize].iter().filter(|&&v| v > p.thr).count();
                    2 * on as i32 >= shared
                };
                if x != y && (a.r1 + 1..b.r0).all(hidden) {
                    parent[x.max(y)] = x.min(y);
                }
            }
        }
    }
    let mut slot = vec![None; parts.len()];
    let mut out: Vec<DetectGroup> = Vec::new();
    for (t, part) in parts.iter().enumerate() {
        let root = find(&mut parent, t);
        let s = *slot[root].get_or_insert_with(|| {
            out.push(DetectGroup::default());
            out.len() - 1
        });
        out[s].merge(part);
    }
    out
}

/// Pass 3: a weak part that flickers inside a strong signal (the side lobes at
/// its edges) is part of it: a group inside the time and band of one that is
/// 20 dB stronger and that is on in those bins in 5 % of its rows or more. (A
/// chirp is on in each bin of its box in a few rows only: it takes nothing.)
fn absorb_weak(acc: &mut [DetectGroup]) {
    let mut ord: Vec<usize> = (0..acc.len()).filter(|&i| acc[i].cells > 0).collect();
    if ord.len() > 5000 {
        return;
    }
    ord.sort_by(|&x, &y| acc[y].row_power().total_cmp(&acc[x].row_power()));
    let bands: Vec<_> = ord.iter().map(|&i| acc[i].band()).collect();
    for ii in (1..ord.len()).rev() {
        let a = std::mem::take(&mut acc[ord[ii]]);
        let (pa, width) = (a.row_power(), a.occ.len() as f64);
        let host = (0..ii).find(|&oo| {
            let o = &acc[ord[oo]];
            if pa * 100.0 > o.row_power() || a.r0 < o.r0 || a.r1 > o.r1 || a.k0 < bands[oo].0 || a.k1() > bands[oo].1 {
                return false;
            }
            let on = &o.occ[(a.k0 - o.k0) as usize..=(a.k1() - o.k0) as usize];
            let fill: f64 = on.iter().map(|&v| f64::from(v)).sum();
            fill >= 0.05 * width * (o.r1 - o.r0 + 1) as f64
        });
        match host {
            Some(oo) => acc[ord[oo]].merge(&a),
            None => acc[ord[ii]] = a,
        }
    }
}

/// How the grid maps to time and frequency.
pub struct Scale<'a> {
    /// Hz, of bin nfft / 2.
    pub center: f64,
    pub bin_hz: f64,
    /// Of the window, in bins.
    pub enbw: f64,
    /// The noise floor (linear, one bin).
    pub noise_lin: f64,
    /// The time (s) of the start of a row.
    pub row_time: &'a dyn Fn(i64) -> f64,
}

/// The signals of the groups (at least 2 cells, and at least as wide and long as
/// `p` wants), in time order, at most `max_signals`; true when there were more.
pub fn measure(groups: &[DetectGroup], nfft: usize, s: &Scale, p: &DetectParams) -> (Vec<Detection>, bool) {
    let mid = (nfft / 2) as f64;
    let bin_lo = |k: i32| s.center + (f64::from(k) - mid - 0.5) * s.bin_hz;
    let mut out: Vec<Detection> = groups
        .iter()
        // One cell: most likely the noise.
        .filter(|a| a.cells >= 2)
        .map(|a| {
            let (k0, k1) = a.band();
            Detection {
                t0: (s.row_time)(a.r0),
                t1: (s.row_time)(a.r1 + 1),
                f_lo: bin_lo(k0),
                f_hi: bin_lo(k1 + 1),
                f_center: s.center + (a.sum_k / a.sum - mid) * s.bin_hz,
                power_db: db(a.row_power() / s.enbw),
                peak_db: db(a.peak),
                snr_db: db(a.sum / a.cells as f64 / s.noise_lin),
                cells: a.cells,
            }
        })
        .filter(|d| d.bw() >= p.min_bw_hz && d.duration() >= p.min_dur_s)
        .collect();
    out.sort_by(|x, y| x.t0.total_cmp(&y.t0).then(x.f_lo.total_cmp(&y.f_lo)));
    let max = p.max_signals.clamp(1, 10_000_000);
    let truncated = out.len() > max;
    out.truncate(max);
    (out, truncated)
}

/// A picture of a spectrogram: `w` time columns, `h` frequency rows, row 0 = the
/// largest frequency. dBFS in one bin.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Image {
    pub w: usize,
    pub h: usize,
    pub px: Vec<f32>,
}

/// The grid max-pooled to at most 2048 x 1024.
pub fn image(g: &DetectGrid) -> Image {
    let rows = g.rows();
    let (w, h) = (rows.min(2048), g.nfft.min(1024));
    // One column of the picture after the other, then turned.
    let mut cols = vec![0f32; w * h];
    parallel_chunks(&mut cols, h.max(1), 8, |first, part| {
        let mut mx = vec![0f64; h];
        for (x, col) in (first..).zip(part.chunks_exact_mut(h)) {
            mx.fill(0.0);
            let a = x * rows / w;
            for r in a..((x + 1) * rows / w).max(a + 1) {
                for (k, &v) in g.row(r).iter().enumerate() {
                    let m = &mut mx[k * h / g.nfft];
                    *m = m.max(v);
                }
            }
            col.iter_mut().zip(&mx).for_each(|(o, &m)| *o = db(m) as f32);
        }
    });
    let mut px = vec![0f32; w * h];
    for (y, row) in px.chunks_exact_mut(w.max(1)).enumerate() {
        row.iter_mut().enumerate().for_each(|(x, o)| *o = cols[x * h + h - 1 - y]);
    }
    Image { w, h, px }
}

/// The core:generator of the annotations that wvt writes for detected signals.
pub const GENERATOR: &str = "wvt detect";

/// The signals as SigMF annotations: their samples at the file's sample rate
/// (file time 0 is sample 0), their band, the label "signal N" (N from 1, in time
/// order) and a comment with the center, power and SNR.
pub fn annotations(sig: &[Detection], fs: f64) -> Vec<SigmfAnnotation> {
    sig.iter()
        .enumerate()
        .map(|(i, d)| {
            let start = ((d.t0 * fs).round() as i64).max(0);
            SigmfAnnotation {
                start,
                count: Some(((d.t1 * fs).round() as i64 - start).max(1)),
                band: Some((d.f_lo, d.f_hi)),
                label: format!("signal {}", i + 1).into(),
                comment: format!(
                    "center {:.6} MHz, power {:.1} dBFS, SNR {:.1} dB",
                    d.f_center / 1e6,
                    d.power_db,
                    d.snr_db
                )
                .into(),
                ..Default::default()
            }
        })
        .collect()
}
