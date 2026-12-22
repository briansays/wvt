//! The signal processing, for the comparison with C++ (`rust/cpp/parity_dsp.cpp`):
//! a function by its name, with its settings as numbers, and the result as
//! columns of numbers. The C++ side puts its own result in the same columns.
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

use wvt_dsp::detect::{self, DetectGrid, DetectGroup, GroupError, GroupParams};
use wvt_dsp::engine::*;
use wvt_dsp::filter::{design_lowpass, make_window, moving_average, WindowType};
use wvt_dsp::live_detect::{LiveDetectParams, LiveDetector};
use wvt_dsp::measure::{nearest_index, peak_band, snap_index};
use wvt_dsp::Cf32;
use wvt_io::format::FormatParams;
use wvt_io::iq_file::IqFile;

pub type Columns = Vec<Vec<f64>>;

/// The settings, in the order in which the C++ side writes them.
pub struct Args<'a>(pub std::slice::Iter<'a, f64>);
impl Args<'_> {
    pub fn f(&mut self) -> f64 {
        self.0.next().copied().expect("too few settings")
    }
    pub fn i(&mut self) -> i64 {
        self.f() as i64
    }
    pub fn u(&mut self) -> usize {
        self.f() as usize
    }
    pub fn b(&mut self) -> bool {
        self.f() != 0.0
    }
    pub fn window(&mut self) -> WindowType {
        WindowType::from_index(self.i()).expect("a window")
    }
    fn pick<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.u()]
    }
    fn column(&mut self) -> Vec<f64> {
        let n = self.u();
        (0..n).map(|_| self.f()).collect()
    }
    pub fn channel(&mut self) -> Option<Channel> {
        let on = self.b();
        let c = Channel { offset: self.f(), bw: self.f(), taps: self.u(), decim: self.u() };
        on.then_some(c)
    }
}

pub fn wide(v: &[f32]) -> Vec<f64> {
    v.iter().map(|&x| x.into()).collect()
}
pub fn parts(v: &[Cf32]) -> [Vec<f64>; 2] {
    [0, 1].map(|k| v.iter().map(|x| x[k].into()).collect())
}

/// Runs `name`. The answer: its columns, and the seconds that it took.
pub fn run(
    name: &str,
    path: &[u8],
    fp: FormatParams,
    fs: f64,
    fc: f64,
    args: &[f64],
) -> Result<(Columns, f64), String> {
    let file = if path.is_empty() { None } else { Some(Arc::new(IqFile::open(path)?)) };
    let src = Source { file, fp, fs, fc };
    let mut a = Args(args.iter());
    let a = &mut a;
    let start;
    macro_rules! timed {
        ($e:expr) => {{
            start = Instant::now();
            let r = black_box($e);
            (r, start.elapsed().as_secs_f64())
        }};
    }
    let (columns, secs) = match name {
        "waterfall" => {
            let r = WaterfallReq {
                src,
                s0: a.i(),
                s1: a.i(),
                nfft: a.u(),
                window: a.window(),
                overlap: a.f(),
                max_rows: a.u(),
                min_rows: a.u(),
                max_cols: a.u(),
                avg_per_row: a.u(),
            };
            let (w, t) = timed!(compute_waterfall(&r, &never, None).unwrap_or_default());
            let size = vec![w.rows as f64, w.cols as f64, w.ffts_per_row as f64];
            let extent = vec![w.t0, w.t1, w.f0, w.f1, w.coverage];
            let range = wide(&[w.p5, w.p50, w.p999]);
            (vec![size, extent, wide(&w.db), w.spec_f, w.spec_avg, w.spec_peak, range], t)
        }
        "demod" => {
            let r = DemodReq {
                src,
                s0: a.i(),
                s1: a.i(),
                chan: a.channel(),
                am_mode: a.pick(&[AmMode::Linear, AmMode::Decibel, AmMode::Normalized]),
                am_smooth: a.u(),
                fm_smooth: a.u(),
                fm_relative: a.b(),
                pm_mode: a.pick(&[PmMode::Wrapped, PmMode::Unwrapped, PmMode::Detrended]),
                pm_smooth: a.u(),
                pm_degrees: a.b(),
                squelch_db: {
                    let (on, db) = (a.b(), a.f());
                    on.then_some(db)
                },
                max_dense: a.i(),
                display_points: a.u(),
            };
            let (d, t) = timed!(compute_demod(&r, &never, None).unwrap_or_default());
            let size = vec![d.decim as f64, d.taps as f64, d.sparse.into(), d.n_out as f64, d.out_rate];
            let stats = |s: Stats| vec![s.min, s.max, s.mean, s.rms];
            let mut c = vec![size, vec![d.am_index]];
            c.extend([d.s_i, d.s_am, d.s_fm, d.s_pm, d.s_pwr].map(stats));
            c.push([d.s_i, d.s_am, d.s_fm, d.s_pm, d.s_pwr].map(|s| s.n as f64).to_vec());
            for s in [d.i, d.q, d.am, d.fm, d.pm, d.pwr] {
                c.extend([s.t, s.y]);
            }
            (c, t)
        }
        "overview" => {
            let (s0, s1, points) = (a.i(), a.i(), a.u());
            let r = OverviewReq { src, s0, s1: (s1 >= 0).then_some(s1), points };
            let (o, t) = timed!(compute_overview(&r, &never, None).unwrap_or_default());
            (vec![o.t, o.mean, o.peak], t)
        }
        "channel" => {
            let rd = ChannelReader::new(&src, a.channel());
            let (s, n, threaded) = (a.i(), a.u(), a.b());
            let j = rd.out_index(s);
            let mut y = vec![[0f32; 2]; n];
            let (_, t) = timed!(rd.read(j, &mut y, &never, threaded, None));
            let [i, q] = parts(&y);
            let info = vec![j as f64, rd.decim() as f64, rd.taps() as f64, rd.rate(), rd.center()];
            (vec![info, i, q], t)
        }
        "segment" => {
            let (t0, t1, n) = (a.f(), a.f(), a.i());
            let r = segment_range(t0, t1, fs, n).map_err(|e| format!("bad: {e}"))?;
            if let Some(w) = r.warn {
                return Err(format!("{} {} {w}", r.s0, r.s1));
            }
            (vec![vec![r.s0 as f64, r.s1 as f64]], 0.0)
        }
        "filter" => {
            let (w, n, taps, cut, len) = (a.window(), a.u(), a.u(), a.f(), a.u());
            let mut v: Vec<f32> = a.column().iter().map(|&x| x as f32).collect();
            moving_average(&mut v, len);
            (vec![wide(&make_window(w, n)), wide(&design_lowpass(taps, cut)), wide(&v)], 0.0)
        }
        "peak" => {
            let (lo, hi, v, half, hint, gain) = (a.f(), a.f(), a.f(), a.f(), a.f(), a.f());
            let (f, db) = (a.column(), a.column());
            let index = |i: Option<usize>| i.map_or(-1.0, |i| i as f64);
            let mut c = vec![vec![index(nearest_index(&f, v)), index(snap_index(&f, &db, v, half, hint, gain))]];
            if let Some(b) = peak_band(&f, &db, lo, hi) {
                c.push(vec![b.peak_hz]);
                c.extend(b.band.map(|(l, h)| vec![l, h]));
            }
            (c, 0.0)
        }
        "groups" => {
            let p = GroupParams {
                ka: a.u(),
                kb: a.u(),
                thr: a.f(),
                gap_rows: a.i(),
                gap_bins: a.i() as i32,
                max_runs: a.u(),
            };
            let (nfft, ffts) = (a.u(), a.i());
            let g = DetectGrid { nfft, cell: a.column() };
            let floor = detect::noise_floor(&g, p.ka, p.kb, ffts);
            let image = detect::image(&g);
            let (r, t) = timed!(detect::groups(&g, &p, &never));
            let mut c = vec![vec![floor], vec![image.w as f64, image.h as f64], wide(&image.px)];
            match r {
                Ok(v) => c.extend(v.iter().filter(|g| g.cells > 0).map(group)),
                Err(GroupError::TooManyCells) => c.push(vec![-1.0]),
                Err(GroupError::Cancelled) => c.push(vec![-2.0]),
            }
            (c, t)
        }
        "live" => {
            let p = LiveDetectParams { threshold_db: a.f(), min_bw_hz: a.f(), min_dur_s: a.f(), gap_s: a.f() };
            let (cols, rows, ffts, every, keep) = (a.u(), a.i(), a.i(), a.i(), a.i());
            let band = (a.f(), a.f());
            let lin: Vec<f32> = a.column().iter().map(|&x| x as f32).collect();
            let mut d = LiveDetector::default();
            let mut c = Vec::new();
            for r in 0..rows {
                d.add(&lin[r as usize * cols..][..cols], fc - fs / 2.0, fc + fs / 2.0, r * 1000, r * 1000 + 1000, ffts);
                if (r + 1) % every != 0 {
                    continue;
                }
                d.update(&p, fs, band, keep);
                c.push(vec![d.noise_db(), d.too_many().into(), d.signals().len() as f64]);
                c.extend(d.signals().iter().map(|s| {
                    let ints = [s.r0, s.r1, s.s0, s.s1].map(|v| v as f64);
                    let mut v = ints.to_vec();
                    v.extend([s.f_lo, s.f_hi, s.f_center, s.peak_db, s.snr_db, s.active.into(), s.start_known.into()]);
                    v
                }));
            }
            (c, 0.0)
        }
        _ => return Err(format!("no function {name}")),
    };
    Ok((columns, secs))
}

fn group(g: &DetectGroup) -> Vec<f64> {
    let (a, b) = g.band();
    let (a, b) = (f64::from(a), f64::from(b));
    vec![g.r0 as f64, g.r1 as f64, g.k0.into(), g.k1().into(), a, b, g.cells as f64, g.sum, g.sum_k, g.peak]
}
