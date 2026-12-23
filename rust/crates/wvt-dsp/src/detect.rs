//! The stages of signal detection (issue #121), apart so that each one can be
//! tested on a made-up spectrogram: `noise_floor` for the threshold, `groups`
//! that links the cells over it into signals, `measure` for the time, band,
//! power and SNR of each one, and `image`, the picture of the spectrogram.
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use wvt_common::progress::Progress;
use wvt_io::format::Cf32;
use wvt_io::meta::SigmfAnnotation;

use crate::blocks::Fourier;
use crate::engine::{madd64, norm, CancelFn};
use crate::fft::Fft;
use crate::filter::{make_window, window_enbw, window_norm, WindowType};
use crate::parallel::{parallel_chunks, parallel_map};

/// Not a number stays not a number.
pub(crate) fn db(p: f64) -> f64 {
    10.0 * (if p < 1e-30 { 1e-30 } else { p }).log10()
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
    /// Its index in the groups of [`groups`].
    pub group: Option<usize>,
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

/// How a time range is cut into the rows of a spectrogram: `ffts_per_row` FFTs of
/// `nfft` points at a hop of nfft / 2 for each row.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Layout {
    pub nfft: usize,
    pub window: WindowType,
    pub hop: i64,
    pub ffts_per_row: i64,
    /// FFTs.
    pub frames: i64,
    pub rows: i64,
}
impl Layout {
    /// For `n` samples at `rate`. `Err` when they are fewer than one FFT.
    /// Automatic: at least 4 FFTs in a row when there are enough of them, so that
    /// the noise in a cell seldom crosses the threshold. The grid is at most 8 M
    /// cells.
    pub fn new(p: &DetectParams, n: i64, rate: f64) -> Result<Layout, String> {
        let nfft = p.nfft.clamp(64, 1 << 16).next_power_of_two();
        if n < nfft as i64 {
            let e = "The region is shorter than the FFT size. Select a longer region or a smaller FFT size.";
            return Err(e.into());
        }
        let hop = nfft as i64 / 2;
        let frames = (n - nfft as i64) / hop + 1;
        let max_rows = p.max_rows.clamp(16, ((8 << 20) / nfft as i64).max(16));
        let per_row = if p.resolution_s > 0.0 {
            ((p.resolution_s * rate / hop as f64).round() as i64).max(1)
        } else {
            (frames / 16).clamp(1, 4)
        };
        let ffts_per_row = per_row.max((frames + max_rows - 1) / max_rows);
        let rows = (frames + ffts_per_row - 1) / ffts_per_row;
        Ok(Layout { nfft, window: p.window, hop, ffts_per_row, frames, rows })
    }
    /// The FFTs in row `r`: the last row can have fewer.
    pub fn ffts_in(&self, r: i64) -> i64 {
        self.ffts_per_row.min(self.frames - r * self.ffts_per_row)
    }
    /// The samples from one row to the next.
    pub fn row_samples(&self) -> i64 {
        self.ffts_per_row * self.hop
    }
}

/// Fills a slice with the samples from the given one on. False when cancelled.
pub(crate) type ReadFn<'a> = &'a mut dyn FnMut(i64, &mut [Cf32]) -> bool;

/// The spectrogram from sample `s0` on: the mean power of each bin in each row,
/// scaled so that a full-scale tone in one bin reads 1. With `squares`, also the
/// mean of the square of that power (for the spectral kurtosis; else an empty
/// grid). `progress` counts FFTs. With `gpu`, large blocks of FFTs may run on the GPU,
/// which sets it.
pub(crate) fn spectrogram(
    l: &Layout,
    s0: i64,
    read: ReadFn,
    squares: bool,
    cancelled: CancelFn,
    progress: Option<&Progress>,
    gpu: Option<&AtomicBool>,
) -> Option<[DetectGrid; 2]> {
    let nfft = l.nfft;
    let cells = l.rows as usize * nfft;
    let mut grids = [cells, if squares { cells } else { 0 }].map(|n| DetectGrid { nfft, cell: vec![0.0; n] });
    let w = make_window(l.window, nfft);
    let scale = window_norm(&w);
    let fft = Fft::get(nfft);
    let per_block = ((1 << 21) / l.hop).max(1);
    if let Some(p) = progress {
        p.reset(l.frames);
    }
    let mut y = Vec::new();
    for first in (0..l.frames).step_by(per_block as usize) {
        let count = per_block.min(l.frames - first);
        y.resize(((count - 1) * l.hop) as usize + nfft, [0f32; 2]);
        if !read(s0 + first * l.hop, &mut y) {
            return None;
        }
        let windowed = |f: usize, x: &mut [Cf32]| {
            for ((x, y), w) in x.iter_mut().zip(&y[f * l.hop as usize..]).zip(&w) {
                *x = [y[0] * w, y[1] * w];
            }
        };
        let batch = gpu.and_then(|gpu| Fourier { n: nfft, cancelled, gpu }.batch(count as usize, windowed));
        let aborted = AtomicBool::new(false);
        // Each thread adds up its FFTs in rows of its own.
        let row_of = |f: usize| (first + f as i64) / l.ffts_per_row;
        let parts = parallel_map(count as usize, 16, |range| {
            let row0 = row_of(range.start);
            let len = (row_of(range.end - 1) - row0 + 1) as usize * nfft;
            let mut sums = [vec![0f64; len], vec![0f64; if squares { len } else { 0 }]];
            let mut x = vec![[0f32; 2]; nfft];
            for f in range {
                if f & 63 == 0 && cancelled() {
                    aborted.store(true, Relaxed);
                    break;
                }
                let x = match &batch {
                    Some(done) => &done[f * nfft..][..nfft],
                    None => {
                        windowed(f, &mut x);
                        fft.forward(&mut x);
                        &x[..]
                    }
                };
                let shifted = x[nfft / 2..].iter().chain(&x[..nfft / 2]).map(|&v| f64::from(norm(v)) * scale);
                let at = (row_of(f) - row0) as usize * nfft;
                let [sum, sum4] = &mut sums;
                let row = &mut sum[at..][..nfft];
                if squares {
                    for ((a, b), v) in row.iter_mut().zip(&mut sum4[at..][..nfft]).zip(shifted) {
                        *a += v;
                        *b += v * v;
                    }
                } else {
                    row.iter_mut().zip(shifted).for_each(|(a, v)| *a += v);
                }
            }
            (row0 as usize * nfft, sums)
        });
        if aborted.into_inner() {
            return None;
        }
        for (at, sums) in &parts {
            for (g, s) in grids.iter_mut().zip(sums).filter(|(_, s)| !s.is_empty()) {
                g.cell[*at..][..s.len()].iter_mut().zip(s).for_each(|(a, b)| *a += b);
            }
        }
        if let Some(p) = progress {
            p.add(count);
        }
        if cancelled() {
            return None;
        }
    }
    for g in &mut grids {
        for (r, row) in g.cell.chunks_exact_mut(nfft).enumerate() {
            let c = 1.0 / l.ffts_in(r as i64) as f64;
            row.iter_mut().for_each(|v| *v *= c);
        }
    }
    Some(grids)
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
    /// The settled track whose cells out of its band started it.
    split: Option<usize>,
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
    /// Adds the cells \[a, b) of a row over the threshold; `id` is its own index.
    fn add_cells(&mut self, row: i64, cells: &[f64], (a, b): (i32, i32), thr: f64, id: usize, owner: &mut Owner) {
        for k in a..b {
            if cells[k as usize] > thr {
                self.acc.add(row, k, cells[k as usize]);
                owner.set(row, k, id);
            }
        }
    }
    fn go_on(&mut self, row: i64, (a, b): (f64, f64)) {
        (self.a, self.b, self.last_row) = (a, b, row);
        self.rows_on += 1;
    }
}

/// What has each cell of a grid: a track, and in the end a group. Without cells it
/// keeps nothing.
struct Owner {
    nfft: usize,
    cell: Vec<Option<u32>>,
}
impl Owner {
    fn set(&mut self, row: i64, k: i32, track: usize) {
        if let Some(c) = self.cell.get_mut(row as usize * self.nfft + k as usize) {
            *c = Some(track as u32);
        }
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
    link(g, p, cancelled, &mut Owner { nfft: g.nfft, cell: Vec::new() })
}
/// [`groups`], and for each cell of `g` the index of the signal that has it (`None`
/// under the threshold). The cells of a transient (a keying or phase step) are of
/// the signal that makes it.
#[allow(clippy::type_complexity)]
pub fn groups_and_owners(
    g: &DetectGrid,
    p: &GroupParams,
    cancelled: &dyn Fn() -> bool,
) -> Result<(Vec<DetectGroup>, Vec<Option<u32>>), GroupError> {
    let mut owner = Owner { nfft: g.nfft, cell: vec![None; g.cell.len()] };
    let groups = link(g, p, cancelled, &mut owner)?;
    Ok((groups, owner.cell))
}
fn link(
    g: &DetectGrid,
    p: &GroupParams,
    cancelled: &dyn Fn() -> bool,
    owner: &mut Owner,
) -> Result<Vec<DetectGroup>, GroupError> {
    let mut tracks = link_rows(g, p, cancelled, owner)?;
    // The cells out of a settled track's band that do not go on for 3 rows are a
    // transient of that signal (a keying or phase step): not a signal.
    for t in tracks.iter_mut().filter(|t| t.split.is_some() && t.rows_on < 3) {
        t.acc = DetectGroup::default();
    }
    // A transient does not count in the measurements, but its cells are of the signal
    // that it comes from.
    let source: Vec<usize> = (0..tracks.len())
        .map(|mut t| {
            while let (0, Some(from)) = (tracks[t].acc.cells, tracks[t].split) {
                t = from;
            }
            t
        })
        .collect();
    let (mut out, slot) = join_hidden(g, p, tracks.into_iter().map(|t| t.acc).collect());
    let into = absorb_weak(&mut out);
    let group_of: Vec<u32> = source
        .into_iter()
        .map(|t| {
            let mut i = slot[t];
            while into[i] != i {
                i = into[i];
            }
            i as u32
        })
        .collect();
    owner.cell.iter_mut().flatten().for_each(|o| *o = group_of[*o as usize]);
    Ok(out)
}

/// Pass 1: the runs of each row, and the tracks. A run continues the track (that
/// ended up to `gap_rows` rows before) that it overlaps most, and each track
/// continues into one run only. Thus where two signals cross, one track continues
/// and the other ends; pass 2 joins that one again to its continuation.
fn link_rows(
    g: &DetectGrid,
    p: &GroupParams,
    cancelled: &dyn Fn() -> bool,
    owner: &mut Owner,
) -> Result<Vec<Track>, GroupError> {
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
                t.add_cells(rw, row, (a, b), thr, tracks.len(), owner);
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
                        owner.set(rw, k, t);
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
                    tr.add_cells(rw, row, (lo, hi), thr, t0, owner);
                    tr.go_on(rw, (pa, pb));
                    for (a, b) in [(a, lo), (hi, b)] {
                        let on = |k: &i32| row[*k as usize] > thr;
                        let (Some(f0), Some(f1)) = ((a..b).find(on), (a..b).rev().find(on)) else { continue };
                        let mut t = Track { split: Some(t0), ..Track::default() };
                        t.go_on(rw, (f0.into(), (f1 + 1).into()));
                        t.add_cells(rw, row, (f0, f1 + 1), thr, tracks.len(), owner);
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
            tr.add_cells(rw, row, (a, b), thr, t0, owner);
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
/// half of the wider one's band. Also gives the signal of each part.
fn join_hidden(g: &DetectGrid, p: &GroupParams, parts: Vec<DetectGroup>) -> (Vec<DetectGroup>, Vec<usize>) {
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
    let mut signal = Vec::with_capacity(parts.len());
    let mut out: Vec<DetectGroup> = Vec::new();
    for (t, part) in parts.iter().enumerate() {
        let root = find(&mut parent, t);
        let s = *slot[root].get_or_insert_with(|| {
            out.push(DetectGroup::default());
            out.len() - 1
        });
        out[s].merge(part);
        signal.push(s);
    }
    (out, signal)
}

/// Pass 3: a weak part that flickers inside a strong signal (the side lobes at
/// its edges) is part of it: a group inside the time and band of one that is
/// 20 dB stronger and that is on in those bins in 5 % of its rows or more. (A
/// chirp is on in each bin of its box in a few rows only: it takes nothing.) Gives the group that has the cells of each
/// one after that.
fn absorb_weak(acc: &mut [DetectGroup]) -> Vec<usize> {
    let mut into: Vec<usize> = (0..acc.len()).collect();
    let mut ord: Vec<usize> = (0..acc.len()).filter(|&i| acc[i].cells > 0).collect();
    if ord.len() > 5000 {
        return into;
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
            Some(oo) => {
                acc[ord[oo]].merge(&a);
                into[ord[ii]] = ord[oo];
            }
            None => acc[ord[ii]] = a,
        }
    }
    into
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
        .enumerate()
        // One cell: most likely the noise.
        .filter(|(_, a)| a.cells >= 2)
        .map(|(group, a)| {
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
                group: Some(group),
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

/// The signals of a region, with the picture of its spectrogram.
#[derive(Debug, Clone, PartialEq)]
pub struct DetectRes {
    /// In time order.
    pub signals: Vec<Detection>,
    /// There are more than `max_signals`.
    pub truncated: bool,
    /// dBFS in one bin.
    pub noise_db: f64,
    pub threshold_db: f64,
    pub rbw_hz: f64,
    pub row_s: f64,
    pub layout: Layout,
    /// The band that was searched (absolute Hz).
    pub search: (f64, f64),
    pub image: Image,
    /// Its extent (s, absolute Hz).
    pub time: (f64, f64),
    pub freq: (f64, f64),
    /// A color range for it.
    pub display: (f32, f32),
}

/// How the samples and bins of a region map to time and frequency.
pub(crate) struct Region<'a> {
    /// Samples.
    pub n: i64,
    pub rate: f64,
    pub center: f64,
    /// The searched bins: \[ka, kb).
    pub bins: (usize, usize),
    /// The time (s) of a sample, counted from the start of the region.
    pub time: &'a dyn Fn(i64) -> f64,
}
impl Region<'_> {
    /// The lower edge of bin `k` (absolute Hz).
    pub fn bin_lo(&self, l: &Layout, k: usize) -> f64 {
        self.center + (k as f64 - (l.nfft / 2) as f64 - 0.5) * self.rate / l.nfft as f64
    }
}

/// From the spectrogram to the signals: the threshold over the noise floor, the
/// cells over it linked into signals, their numbers, and the picture. Also gives the
/// signal of each cell ([`groups_and_owners`]) when `owners` is set. `None` when cancelled.
pub(crate) fn find(
    grid: &DetectGrid,
    l: &Layout,
    p: &DetectParams,
    region: &Region,
    owners: Option<&mut Vec<Option<u32>>>,
    cancelled: CancelFn,
) -> Option<Result<DetectRes, String>> {
    let bin_hz = region.rate / l.nfft as f64;
    let enbw = window_enbw(l.window, l.nfft);
    let row_s = l.row_samples() as f64 / region.rate;
    let (ka, kb) = region.bins;
    let noise_db = db(noise_floor(grid, ka, kb, l.ffts_per_row));
    let threshold_db = if p.auto_threshold { noise_db + p.threshold_db } else { p.threshold_db };
    if cancelled() {
        return None;
    }
    let auto = GroupParams::default();
    let gp = GroupParams {
        ka,
        kb,
        thr: 10f64.powf(threshold_db / 10.0),
        gap_rows: if p.gap_s > 0.0 { (p.gap_s / row_s).round() as i64 } else { auto.gap_rows },
        gap_bins: if p.gap_hz > 0.0 { (p.gap_hz / bin_hz).round().min(l.nfft as f64) as i32 } else { auto.gap_bins },
        ..auto
    };
    let found = match owners {
        None => groups(grid, &gp, cancelled),
        Some(owners) => groups_and_owners(grid, &gp, cancelled).map(|(g, o)| {
            *owners = o;
            g
        }),
    };
    let found = match found {
        Ok(g) => g,
        Err(GroupError::TooManyCells) => {
            return Some(Err("Too many cells are over the threshold. Raise the threshold.".into()))
        }
        Err(GroupError::Cancelled) => return None,
    };
    let row_time = |r: i64| (region.time)(region.n.min(r * l.row_samples()));
    let noise_lin = 10f64.powf(noise_db / 10.0);
    let scale = Scale { center: region.center, bin_hz, enbw, noise_lin, row_time: &row_time };
    let (signals, truncated) = measure(&found, l.nfft, &scale, p);
    let image = image(grid);
    let bright = percentile(&mut image.px.iter().map(|&v| v.into()).collect::<Vec<f64>>(), 0.999);
    Some(Ok(DetectRes {
        signals,
        truncated,
        noise_db,
        threshold_db,
        rbw_hz: enbw * bin_hz,
        row_s,
        layout: *l,
        search: (region.bin_lo(l, ka), region.bin_lo(l, kb)),
        image,
        time: (row_time(0), (region.time)(l.rows * l.row_samples())),
        freq: (region.bin_lo(l, 0), region.bin_lo(l, l.nfft)),
        display: ((noise_db - 5.0) as f32, (threshold_db + 20.0).max(bright) as f32),
    }))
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
