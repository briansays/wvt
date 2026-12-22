//! The functions that C++ can call, by number. The numbers are the same as in
//! `rust/cpp/wvt_rust.h`.
use crate::dsp_ops;
use crate::net_abi;
use crate::net_ops;
use crate::siggen_ops;
use crate::wire::{In, Wire};
use bstr::BString;
use std::sync::Arc;
use wvt_common::json::{self, Json};
use wvt_common::num;
use wvt_common::sample_ring::SampleRing;
use wvt_io::bluefile::{self as blue, Header, Keyword};
use wvt_io::container::{BlueLayout, FileContainer};
use wvt_io::format::{parse_format_name, FormatParams, SampleFormat};
use wvt_io::meta::{guess_meta, parse_iso_time, FileMeta, SigmfAnnotation};
use wvt_io::recorder::{OutputName, RecordConfig, RecordSource, Recorder, StartTime};
use wvt_io::session::{default_path, is_session_file, Session};
use wvt_io::{sigmf_annotate, wav};
use wvt_siggen::{chain, params::WaveformParams};

pub enum Failure {
    /// The function's own error, for the caller.
    Error(String),
    /// The message does not fit the function: a mistake in the bridge.
    BadRequest,
}
impl From<String> for Failure {
    fn from(e: String) -> Self {
        Failure::Error(e)
    }
}

/// Runs one function. The answer is its result as a message.
pub fn call(op: u32, request: &[u8]) -> Result<Vec<u8>, Failure> {
    let mut i = In(request);
    let mut o = Vec::new();
    /// The next argument.
    macro_rules! arg {
        ($t:ty) => {
            i.get::<$t>().ok_or(Failure::BadRequest)?
        };
        () => {
            arg!(BString)
        };
    }
    match op {
        0 => format!("wvt-rust {}", env!("CARGO_PKG_VERSION")).put(&mut o),
        1 => json::parse(&arg!())?.put(&mut o),
        2 => json::quote(arg!()).put(&mut o),
        3 => json::number(arg!(f64)).put(&mut o),
        // How a message for people shows bytes that are not UTF-8.
        5 => arg!().to_string().put(&mut o),
        4 => json::write(&arg!(Json)).put(&mut o),

        10 => Header::parse(&arg!())?.put(&mut o),
        11 => {
            let (text, big_endian) = (arg!(), arg!(bool));
            let mut keys = Vec::new();
            // The keywords before a damaged record count too.
            let error = blue::parse_keywords(&text, big_endian, &mut keys).err().unwrap_or_default();
            (error, keys).put(&mut o);
        }
        12 => Header::read_file(&arg!())?.put(&mut o),
        13 => arg!(Header).data_end(arg!(u64)).put(&mut o),
        14 => BString::from(&arg!(Header).serialize()[..]).put(&mut o),
        15 => BString::from(blue::serialize_keywords(&arg!(Vec<Keyword>))).put(&mut o),
        16 => some(arg!(Keyword).as_number())?.put(&mut o),
        17 => some(blue::format_code(arg!(SampleFormat)))?.put(&mut o),
        18 => some(blue::sample_format(arg!([u8; 2])))?.put(&mut o),

        20 => guess_meta(&arg!()).put(&mut o),
        21 => parse_iso_time(&arg!()).put(&mut o),
        22 => some(parse_format_name(&arg!()))?.put(&mut o),
        23 => arg!(FileMeta).readable()?,

        30 => default_path(&arg!()).put(&mut o),
        31 => is_session_file(&arg!()).put(&mut o),
        32 => BString::from(arg!(Session).to_json()).put(&mut o),
        33 => {
            let (text, path) = (arg!(), arg!());
            Session::from_json(&text, &path)?.put(&mut o);
        }
        34 => {
            let (path, session, overwrite) = (arg!(), arg!(Session), arg!(bool));
            session.save(&path, overwrite)?;
        }
        35 => Session::load(&arg!())?.put(&mut o),
        36 => BString::from(arg!(Session).recording()).put(&mut o),

        40 => sigmf_annotate::meta_path(&arg!()).unwrap_or_default().put(&mut o),
        41 => {
            let (path, generator, add) = (arg!(), arg!(), arg!(Vec<SigmfAnnotation>));
            sigmf_annotate::replace_annotations(&path, &generator, &add)?.put(&mut o);
        }

        50 => {
            let (path, mut p) = (arg!(), arg!(WaveformParams));
            chain::load(&path, &mut p)?;
            p.put(&mut o);
        }
        51 => {
            let (path, p) = (arg!(), arg!(WaveformParams));
            chain::save(&path, &p)?;
        }
        52 => {
            let c = arg!(WaveformParams).check();
            (c.errors, c.warnings).put(&mut o);
        }
        53 => {
            let (path, p) = (arg!(), arg!(WaveformParams));
            chain::make_item(&path, &p).put(&mut o);
        }

        60 => num::fmt_si(arg!(f64), &arg!(String), arg!(i32)).put(&mut o),
        61 => some(num::parse_si(&arg!()))?.put(&mut o),
        70 => record(&mut i)?.put(&mut o),
        71 => {
            let (path, rate, samples) = (arg!(), arg!(u32), arg!(Vec<f64>));
            let samples: Vec<f32> = samples.iter().map(|&v| v as f32).collect();
            wav::WavWriter::create(&path, rate)?.write(&samples)?;
        }
        80 => {
            let (name, path) = (arg!(String), arg!());
            let (fp, fs, fc) = (arg!(FormatParams), arg!(f64), arg!(f64));
            dsp_ops::run(&name, &path, fp, fs, fc, &arg!(Vec<f64>))?.put(&mut o);
        }
        90..=99 => siggen_ops::call(op, &mut i).ok_or(Failure::BadRequest)?.put(&mut o),
        100..=119 => net_ops::call(op, &mut i).ok_or(Failure::BadRequest)?.put(&mut o),
        129 => net_abi::names(&mut o),
        130..=149 => net_abi::call(op, &mut i, &mut o).ok_or(Failure::BadRequest)??,
        // The first samples of the simulator, for the comparison with C++.
        120 => {
            let (rate, anchor, fc) = (arg!(f64), arg!(f64), arg!(f64));
            let (gain, blocks, block) = (arg!(f64), arg!(usize), arg!(usize));
            let mut sim = wvt_live::synthetic::Simulator::new(rate, anchor);
            let mut samples = Vec::new();
            for _ in 0..blocks {
                sim.generate(fc, 10f64.powf((gain - 30.0) / 20.0), block, &mut samples);
            }
            BString::from(samples).put(&mut o);
        }
        _ => return Err(Failure::BadRequest),
    }
    if i.0.is_empty() {
        Ok(o)
    } else {
        Err(Failure::BadRequest)
    }
}

/// "No value" is an error without a text.
fn some<T>(v: Option<T>) -> Result<T, Failure> {
    v.ok_or(Failure::Error(String::new()))
}

/// One whole recording, for the comparison with the C++ recorder:
/// `rust/cpp/parity_check.cpp` does the same steps there.
fn record(i: &mut In) -> Result<(BString, String, bool, [i64; 4]), Failure> {
    fn args(i: &mut In) -> Option<(RecordConfig, RecordSource, [BString; 3], bool)> {
        let positive = |v: f64| Some(v).filter(|&v| v > 0.0);
        let cfg = RecordConfig {
            name: OutputName::Exact(i.get()?),
            container: *FileContainer::ALL.get(i.get::<usize>()?)?,
            blue: match i.get::<(bool, i32)>()? {
                (true, n) => BlueLayout::Frames(n),
                _ => BlueLayout::Stream,
            },
            cf32: i.get()?,
            max_seconds: positive(i.get()?),
            max_bytes: positive(i.get()?),
            description: i.get()?,
            start_time: match i.get::<f64>()? {
                t if t < 0.0 => StartTime::Unknown,
                t => StartTime::At(t),
            },
            extra_global: i.get()?,
        };
        let src = RecordSource {
            fmt: i.get()?,
            rate: i.get()?,
            fc: i.get()?,
            hw: i.get()?,
            start_at: Some(i.get()?).filter(|&at| at >= 0),
        };
        Some((cfg, src, i.get()?, i.get()?))
    }
    let (cfg, src, [before, first, second], notes) = args(i).ok_or(Failure::BadRequest)?;
    let ring = Arc::new(SampleRing::new(1 << 16, src.fmt.bytes()));
    ring.push(&before);
    let mut rec = Recorder::default();
    rec.start(ring.clone(), src, cfg)?;
    ring.push(&first);
    if notes {
        ring.note_gap(Some(7), "overflow");
        rec.annotate(ring.written() - 5, 3, "a \"label\"".into());
        ring.note_gap(None, "unknown");
    }
    ring.push(&second);
    rec.stop();
    let s = rec.status();
    Ok((s.data_path, s.stop_reason, s.failed, [s.samples, s.bytes as i64, s.dropped, s.gaps as i64]))
}
