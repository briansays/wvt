//! The signal generator, for the comparison with C++ (`rust/cpp/parity_siggen.cpp`):
//! results as columns of numbers and texts, in the order in which the C++ side writes
//! its own.
use std::time::{Duration, Instant};

use bstr::BString;
use wvt_dsp::engine::never;
use wvt_io::container::{BlueLayout, FileContainer};
use wvt_io::format::SampleFormat;
use wvt_io::recorder::{OutputName, RecordConfig, StartTime};
use wvt_siggen::file_job::{event_name, FileGenConfig, FileGenJob, Length};
use wvt_siggen::generator::{Event, SigGen};
use wvt_siggen::params::{GenMode, WaveformParams};
use wvt_siggen::playback;
use wvt_siggen::preview::{self, Loaded, PreviewReq};
use wvt_siggen::tx_limits::{parse_bands, TxLimits};

use crate::dsp_ops::{parts, Columns};
use crate::wire::In;

pub type Answer = (Columns, Vec<BString>, f64);

/// `None`: the message does not fit.
pub fn call(op: u32, i: &mut In) -> Option<Answer> {
    let start = Instant::now();
    let secs = || start.elapsed().as_secs_f64();
    let text = |s: &str| BString::from(s);
    Some(match op {
        90 => {
            let p: WaveformParams = i.get()?;
            (Vec::new(), vec![p.describe().into(), p.to_json(), event_name(&p).into()], 0.0)
        }
        91 => {
            let (steps, tune) = i.get::<(Vec<(WaveformParams, usize)>, f64)>()?;
            let mut g = SigGen::new(&steps.first()?.0, Some(tune).filter(|t| !t.is_nan()));
            let mut x = vec![[0f32; 2]; steps.iter().map(|s| s.1).sum()];
            let (mut events, mut state) = (Vec::new(), Vec::new());
            let mut at = 0;
            let start = Instant::now();
            for (p, n) in &steps {
                g.set_params(p);
                g.generate(&mut x[at..at + n]);
                at += n;
                events.extend_from_slice(g.events());
                state.extend([g.chain_passes().into(), g.end_sample().unwrap_or(-1) as f64, g.finished().into()]);
            }
            let secs = start.elapsed().as_secs_f64();
            let [re, im] = parts(&x);
            (vec![re, im, event_column(&events), state], vec![g.error().into()], secs)
        }
        92 => {
            let p: WaveformParams = i.get()?;
            playback::forget();
            let start = Instant::now();
            match playback::load(&p, &never) {
                Ok(w) => {
                    let secs = start.elapsed().as_secs_f64();
                    let [re, im] = parts(&w.samples);
                    (
                        vec![re, im, vec![w.peak, w.out_peak], vec![w.file_samples as f64, w.file_rate]],
                        vec![text("")],
                        secs,
                    )
                }
                Err(e) => (Vec::new(), vec![e.into()], 0.0),
            }
        }
        93 => {
            let (p, train) = i.get()?;
            preview(PreviewReq { p, train })
        }
        94 => {
            let (p, path) = i.get::<(WaveformParams, BString)>()?;
            let (container, frame, fmt) = i.get::<(usize, i32, SampleFormat)>()?;
            let (seconds, events, annotate, time) = i.get::<(f64, i64, bool, f64)>()?;
            let rec = RecordConfig {
                name: OutputName::Exact(path),
                container: *FileContainer::ALL.get(container)?,
                blue: if frame > 0 { BlueLayout::Frames(frame) } else { BlueLayout::Stream },
                start_time: StartTime::At(time),
                ..Default::default()
            };
            let length = if events > 0 { Length::Events(events) } else { Length::Seconds(seconds) };
            let start = Instant::now();
            match FileGenJob::start(&p, &FileGenConfig { rec, fmt, length, annotate }) {
                Err(e) => (Vec::new(), vec![e.into()], 0.0),
                Ok(job) => {
                    while job.status().active {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    let (secs, s) = (start.elapsed().as_secs_f64(), job.status());
                    let numbers = vec![s.rec.samples as f64, s.rec.bytes as f64, s.progress];
                    (vec![numbers], vec![s.error.into(), s.rec.data_path, s.rec.meta_path], secs)
                }
            }
        }
        95 => {
            let (a, b) = i.get::<([BString; 2], [f64; 2])>()?;
            let (fc, rate, gain) = i.get::<(f64, f64, f64)>()?;
            let mut out = Vec::new();
            let mut source = |s: &BString, gain: f64| {
                let allow = if s.is_empty() { Ok(Vec::new()) } else { parse_bands(s) };
                out.push(BString::from(allow.as_ref().err().cloned().unwrap_or_default()));
                TxLimits { max_gain: Some(gain).filter(|g| !g.is_nan()), allow: allow.unwrap_or_default(), none: false }
            };
            let (x, y) = (source(&a[0], b[0]), source(&a[1], b[1]));
            let l = x.strictest(&y);
            out.push(l.to_string().into());
            out.push(l.check_freq(fc, rate).err().unwrap_or_default().into());
            out.push(l.check_gain(gain).err().unwrap_or_default().into());
            (Vec::new(), out, secs())
        }
        _ => return None,
    })
}

fn event_column(events: &[Event]) -> Vec<f64> {
    let row = |e: &Event| {
        let (item, rep) = e.item.map_or((-1.0, 0.0), |(i, r)| (i as f64, f64::from(r)));
        [e.start as f64, e.len as f64, item, rep]
    };
    events.iter().flat_map(row).collect()
}

fn preview(q: PreviewReq) -> Answer {
    let chain = q.p.mode == GenMode::Chain;
    let start = Instant::now();
    let r = preview::compute(&q, &never).expect("not cancelled");
    let secs = start.elapsed().as_secs_f64();
    let loaded = |l: &Loaded| [l.seconds, l.file_seconds, l.peak_db, l.out_peak_db, l.samples as f64];
    let mut texts = vec![BString::from(r.error)];
    let mut items = Vec::new();
    for item in r.items.iter() {
        items.extend(item.as_ref().map(loaded).unwrap_or_default());
        texts.push(item.as_ref().err().cloned().unwrap_or_default().into());
    }
    let play = r.play.as_ref().map(loaded).unwrap_or_default().to_vec();
    let times = vec![r.rbw, r.hold.into(), if chain { r.pass_seconds } else { 0.0 }];
    let c = vec![
        r.t,
        r.mag,
        r.i,
        r.q,
        r.sweep_t,
        r.sweep_f,
        r.sweep_db,
        r.f,
        r.db,
        times,
        play,
        items,
        event_column(&r.plays),
    ];
    (c, texts, secs)
}
