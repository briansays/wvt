//! The last rows of a live stream: the waterfall, and the average and the peaks of the spectrum.
use wvt_live::live::LiveRows;

use crate::axis::View;
use crate::level_image::LevelImage;

pub struct History {
    pub gen: u64,
    pub cols: usize,
    /// The most that it keeps.
    pub rows: usize,
    pub filled: usize,
    /// The next row to write; the newest is before it.
    head: usize,
    /// Of the columns, absolute Hz.
    pub band: View,
    db: Vec<f32>,
    pub image: LevelImage,
    avg: Vec<f64>,
    peak: Vec<f64>,
    /// The centers of the columns, and the traces in dB.
    pub freqs: Vec<f64>,
    pub avg_db: Vec<f64>,
    pub peak_db: Vec<f64>,
}

fn db_of(lin: &[f64]) -> Vec<f64> {
    lin.iter().map(|p| 10.0 * (p + 1e-20).log10()).collect()
}

impl History {
    pub fn new(gen: u64, cols: usize, rows: usize) -> History {
        let none = || Vec::new();
        History {
            gen,
            cols,
            rows,
            filled: 0,
            head: 0,
            band: View::new(0.0, 1.0),
            db: vec![-200.0; cols * rows],
            image: LevelImage::ring(cols, rows),
            avg: none(),
            peak: none(),
            freqs: none(),
            avg_db: none(),
            peak_db: none(),
        }
    }
    /// Rows of the same generation. `spec_avg`: the time constant of the average, in rows.
    pub fn push(&mut self, r: &LiveRows, spec_avg: usize) {
        self.band = View::new(r.f0, r.f1);
        let part = 1.0 / spec_avg.max(1) as f64;
        for lin in r.lin.chunks_exact(self.cols) {
            if self.avg.is_empty() {
                self.avg = lin.iter().map(|p| f64::from(*p)).collect();
                self.peak.clone_from(&self.avg);
                continue;
            }
            for ((a, k), p) in self.avg.iter_mut().zip(&mut self.peak).zip(lin) {
                let p = f64::from(*p);
                *a += part * (p - *a);
                *k = k.max(p);
            }
        }
        let skip = (r.lin.len() / self.cols).saturating_sub(self.rows);
        let mut lin = &r.lin[skip * self.cols..];
        while !lin.is_empty() {
            let n = (lin.len() / self.cols).min(self.rows - self.head);
            let (now, rest) = lin.split_at(n * self.cols);
            let to = &mut self.db[self.head * self.cols..][..now.len()];
            to.iter_mut().zip(now).for_each(|(d, p)| *d = 10.0 * (p + 1e-20).log10());
            self.image.write(self.head, to);
            self.head = (self.head + n) % self.rows;
            self.filled = (self.filled + n).min(self.rows);
            lin = rest;
        }
        let col = self.band.span() / self.cols as f64;
        self.freqs = (0..self.cols).map(|c| r.f0 + (c as f64 + 0.5) * col).collect();
        (self.avg_db, self.peak_db) = (db_of(&self.avg), db_of(&self.peak));
    }
    pub fn reset_peak(&mut self) {
        self.peak.clone_from(&self.avg);
        self.peak_db.clone_from(&self.avg_db);
    }
    /// Where the rows that are `part` of the filled ones before the newest are in the image
    /// (0 to 1); it goes down with the time, also below 0.
    pub fn place(&self, part: f32) -> f32 {
        (self.head as f32 - part * self.filled as f32) / self.rows as f32
    }
    /// The 5 % and the 99.9 % level, with a margin.
    pub fn range(&self) -> Option<(f32, f32)> {
        let all = &self.db[..self.filled * self.cols];
        let mut some: Vec<f32> = all.iter().step_by((all.len() / 100_000).max(1)).copied().collect();
        let last = some.len().checked_sub(1)?;
        let mut at = |p: f64| *some.select_nth_unstable_by((p * last as f64) as usize, f32::total_cmp).1;
        let lo = (at(0.05) - 3.0).floor();
        Some((lo, (at(0.999) + 3.0).max(lo + 20.0).ceil()))
    }
    /// The level `ago` rows before the newest.
    pub fn at(&self, ago: f64, f: f64) -> Option<f32> {
        let col = (f - self.band.min) / self.band.span() * self.cols as f64;
        let inside = ago >= 0.0 && ago < self.filled as f64 && col >= 0.0 && col < self.cols as f64;
        let row = |a: usize| (self.head + self.rows - 1 - a) % self.rows;
        inside.then(|| self.db[row(ago as usize) * self.cols + col as usize])
    }
}

#[cfg(test)]
#[test]
fn ring() {
    let rows = |values: &[f32]| LiveRows {
        gen: 1,
        cols: 2,
        f0: 10.0,
        f1: 12.0,
        lin: values.iter().flat_map(|v| [*v, 1e-3]).collect(),
        ..Default::default()
    };
    let mut h = History::new(1, 2, 4);
    assert_eq!((h.range(), h.at(0.0, 10.5)), (None, None));
    h.push(&rows(&[1.0, 0.1, 0.01]), 2);
    let level = |h: &History, ago: f64| h.at(ago, 10.5).map(|v| v.round());
    assert_eq!([0.0, 1.5, 2.9, 3.0].map(|a| level(&h, a)), [Some(-20.0), Some(-10.0), Some(0.0), None]);
    assert_eq!((h.at(0.0, 11.5).map(f32::round), h.at(0.0, 12.0), h.at(-0.1, 11.0)), (Some(-30.0), None, None));
    assert_eq!((h.place(0.0), h.place(1.0)), (0.75, 0.0));
    // Over the end of the ring, and more than the ring has
    h.push(&rows(&[1e-3, 1e-4]), 2);
    assert_eq!([0.0, 1.0, 2.0, 3.0].map(|a| level(&h, a)), [-40.0, -30.0, -20.0, -10.0].map(Some));
    assert_eq!((h.filled, h.place(0.0), h.place(1.0)), (4, 0.25, -0.75));
    h.push(&rows(&[1e-9, 1.0, 0.1, 0.01, 1e-3, 1e-4]), 2);
    assert_eq!([0.0, 3.0].map(|a| level(&h, a)), [Some(-40.0), Some(-10.0)]);
    assert_eq!((h.freqs.as_slice(), h.peak_db[0].round()), (&[10.5, 11.5][..], 0.0));
    assert!(h.avg_db[0] < -8.0 && (h.avg_db[1] + 30.0).abs() < 1e-3);
    h.reset_peak();
    assert_eq!(h.peak_db, h.avg_db);
    assert_eq!(h.range(), Some((-43.0, -17.0)));
}
