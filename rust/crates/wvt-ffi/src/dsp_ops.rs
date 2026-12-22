//! The signal processing, for the comparison with C++ (`rust/cpp/parity_dsp.cpp`):
//! a function by its name, with its settings as numbers, and the result as
//! columns of numbers. The C++ side puts its own result in the same columns.
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

use wvt_audio::demod::{AudioDemod, AudioMode, AudioParams, Deemphasis};
use wvt_dsp::detect::{self, DetectGrid, DetectGroup, GroupError, GroupParams};
use wvt_dsp::engine::*;
use wvt_dsp::extract::{self, ExtractConfig, ExtractJob, Outcome};
use wvt_dsp::filter::{design_lowpass, make_window, moving_average, WindowType};
use wvt_dsp::live_detect::{LiveDetectParams, LiveDetector};
use wvt_dsp::measure::{nearest_index, peak_band, snap_index};
use wvt_dsp::suppress::{self, Method, RenderReq, ScanReq, Settings, Suppressor};
use wvt_dsp::Cf32;
use wvt_io::container::{BlueLayout, FileContainer};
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
    pub fn column(&mut self) -> Vec<f64> {
        let n = self.u();
        (0..n).map(|_| self.f()).collect()
    }
    fn suppress_params(&mut self) -> suppress::Params {
        suppress::Params {
            method: self.pick(&Method::ALL),
            attenuation_db: self.f(),
            margin_s: self.f(),
            margin_hz: self.f(),
            ramp_s: self.f(),
            ramp_hz: self.f(),
            noise_fill: self.b(),
            nfft: self.u(),
            shaped: self.b(),
            interpolate: self.b(),
        }
    }
    fn boxes(&mut self) -> Vec<suppress::Box> {
        let n = self.u();
        (0..n)
            .map(|_| suppress::Box { t0: self.f(), t1: self.f(), f_lo: self.f(), f_hi: self.f(), shape: None })
            .collect()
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

/// Runs `name` (with a text after a space, for some). The answer: its columns, and the seconds that it took.
pub fn run(
    name: &str,
    path: &[u8],
    fp: FormatParams,
    fs: f64,
    fc: f64,
    args: &[f64],
) -> Result<(Columns, f64), String> {
    let (name, text) = name.split_once(' ').unwrap_or((name, ""));
    let file = if path.is_empty() { None } else { Some(Arc::new(IqFile::open(path)?)) };
    let src = Source { file, fp, fs, fc };
    let mut a = Args(args.iter());
    let a = &mut a;
    macro_rules! timed {
        ($e:expr) => {{
            let start = Instant::now();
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
            let (r, t) = timed!(detect::groups_and_owners(&g, &p, &never));
            let mut c = vec![vec![floor], vec![image.w as f64, image.h as f64], wide(&image.px)];
            match r {
                Ok((v, owner)) => {
                    c.extend(v.iter().filter(|g| g.cells > 0).map(group));
                    c.push(owner.iter().map(|o| o.map_or(-1.0, f64::from)).collect());
                }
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
        "settings" => {
            let v = wvt_common::json::parse(text.as_bytes())?;
            return Err(Settings::default().with_json(&v)?.to_json());
        }
        "suppress" => {
            let (p, boxes) = (a.suppress_params(), a.boxes());
            let (s0, n) = (a.i(), a.u());
            let mut y = vec![[0f32; 2]; n];
            let (s, t) = timed!({
                let s = Suppressor::new(&src, &boxes, &p, &never);
                let _ = s.read(s0, &mut y, &never);
                s
            });
            let n = n as i64;
            let info = vec![s.nfft() as f64, s.touches(s0, n).into(), s.boxes_in(s0, s0 + n) as f64];
            let tones = |f: &dyn Fn(&suppress::Tone) -> f64| s.tones().iter().map(f).collect::<Vec<_>>();
            let mut c = vec![info, vec![s.frames_changed() as f64]];
            c.push(tones(&|t| t.c as f64));
            c.push(tones(&|t| t.f));
            c.push(tones(&|t| t.a.norm()));
            c.extend(parts(&y));
            (c, t)
        }
        "scan" => {
            let mut q = ScanReq { src, s0: a.i(), s1: a.i(), ..Default::default() };
            q.band = Some((a.f(), a.f())).filter(|b| b.1 > b.0);
            q.detect.nfft = a.u();
            q.detect.window = a.window();
            q.detect.resolution_s = a.f();
            q.detect.threshold_db = a.f();
            q.detect.gap_s = a.f();
            q.detect.gap_hz = a.f();
            let p = a.suppress_params();
            let (r, t) = timed!(suppress::scan(&q, &never, None));
            let r = r.expect("not cancelled")?;
            let d = &r.detect;
            let mut c = vec![
                vec![d.layout.nfft as f64, d.layout.ffts_per_row as f64, d.layout.rows as f64, d.signals.len() as f64],
                vec![d.time.0, d.time.1, d.freq.0, d.freq.1, d.search.0, d.search.1, d.rbw_hz, d.row_s],
                vec![d.noise_db, d.threshold_db, d.display.0.into(), d.display.1.into()],
                wide(&d.image.px),
            ];
            for (u, s) in d.signals.iter().zip(&r.shapes) {
                c.push(vec![u.t0, u.t1, u.f_lo, u.f_hi, u.cells as f64, s.rows as f64, s.bins as f64, s.t0, s.f0]);
                c.push(vec![u.f_center]);
                c.push(vec![u.power_db, u.peak_db, u.snr_db, s.sk.unwrap_or(f64::NAN)]);
                c.push(s.on.iter().map(|&v| v.into()).collect());
            }
            let boxes = suppress::boxes(&d.signals, &suppress::Rules::default(), &r.shapes);
            let mask = suppress::Mask::new(&boxes, &p, fs);
            c.push(wide(&suppress::preview(d, &mask, &p)));
            let rq = RenderReq { layout: d.layout, scan: q, boxes, params: p };
            let (rr, t2) = timed!(suppress::render(&rq, &never, None));
            let rr = rr.expect("not cancelled")?;
            c.push(wide(&rr.image.px));
            c.push(vec![rr.in_cells as f64, rr.out_cells as f64]);
            c.push(vec![rr.in_change_db, rr.in_over_noise_db, rr.out_change_db, rr.out_max_db, rr.noise_db]);
            (c, t + t2)
        }
        "extract" => {
            let c = ExtractConfig {
                src,
                s0: a.i(),
                s1: a.i(),
                limit: Some((a.i(), a.i())).filter(|l| l.1 >= 0),
                band: {
                    let (on, band) = (a.b(), (a.f(), a.f()));
                    on.then_some(band)
                },
                ci16: a.b(),
                container: a.pick(&FileContainer::ALL),
                blue: match a.i() {
                    0 => BlueLayout::Stream,
                    n => BlueLayout::Frames(n as i32),
                },
                path: text.into(),
                overwrite: a.b(),
                source_start: Some(a.f()).filter(|&t| t > 0.0),
                suppress_params: a.suppress_params(),
                suppress: a.boxes(),
            };
            let p = extract::plan(&c)?;
            let plan = vec![p.bw, p.center, p.offset, p.decim as f64, p.taps as f64, p.cutoff, p.rate, p.bytes];
            let mut job = ExtractJob::start(c)?;
            let (s, t) = timed!(job.wait());
            if let Outcome::Failed(e) = s.outcome {
                return Err(e);
            }
            let ends = vec![s.outcome.is_done().into(), s.samples as f64, s.bytes as f64, s.suppressed as f64];
            (vec![plan, vec![p.exists.into()], ends, vec![s.clipped as f64]], t)
        }
        "audio" => {
            let (steps, mut at) = (a.u(), a.i());
            let params = |a: &mut Args| AudioParams {
                mode: a.pick(&AudioMode::ALL),
                offset: a.f(),
                bw: a.f(),
                agc: a.b(),
                gain_db: a.f(),
                deemphasis: a.pick(&Deemphasis::ALL),
                bfo: a.f(),
                squelch: a.b(),
                squelch_db: a.f(),
            };
            let mut d = None;
            let (mut y, mut state, mut t) = (Vec::new(), Vec::new(), 0.0);
            let file = src.file.as_ref().expect("a recording");
            for _ in 0..steps {
                let p = params(a);
                let d = d.get_or_insert_with(|| AudioDemod::new(fs, 48000.0, &p));
                d.set_params(&p);
                d.set_ratio_trim(a.f());
                if a.b() {
                    d.reset();
                }
                let mut x = vec![[0f32; 2]; a.u()];
                file.read(&fp, at, &mut x);
                at += x.len() as i64;
                t += timed!(d.process(&x, &mut y)).1;
                state.push([d.channel_db().into(), d.if_rate(), d.squelch_open().into(), y.len() as f64]);
            }
            let column = |k: usize| state.iter().map(|s| s[k]).collect();
            (vec![wide(&y), column(0), column(1), column(2), column(3)], t)
        }
        "analysis" => crate::analysis_ops::run(src, text, a)?,
        "options" => (crate::analysis_ops::options(src, text)?, 0.0),
        "raster" => (crate::analysis_ops::raster(text, a), 0.0),
        "detect_region" => (crate::analysis_ops::region(src, a), 0.0),
        "default_path" => {
            let p = extract::default_path(text.as_bytes(), a.f(), a.f(), a.f());
            return Err(p.to_string());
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
