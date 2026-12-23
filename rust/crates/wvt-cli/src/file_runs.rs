//! The runs that read or write a file and end: an analysis, an export, the audio of a
//! file, and the signal generator.
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use bstr::{BStr, BString};
use wvt_audio::demod::AudioParams;
use wvt_audio::export::{WavExportConfig, WavExportJob};
use wvt_common::num::{fmt_f, fmt_si};
use wvt_common::{json, log, log_info, log_warn, os};
use wvt_dsp::analysis::{self, recording_gaps, AnaKind, AnaRegion, AnaReq, Output};
use wvt_dsp::detect;
use wvt_dsp::engine::{segment_range, Channel, SegmentRange, Source};
use wvt_dsp::extract::{self, ExtractConfig, ExtractJob, Outcome};
use wvt_dsp::suppress::{self, ScanReq, Settings};
use wvt_io::iq_file::IqFile;
use wvt_io::meta::{guess_meta, FileMeta};
use wvt_io::sigmf_annotate;
use wvt_siggen::file_job::{FileGenConfig, FileGenJob};
use wvt_siggen::params::WaveformParams;

use crate::config::GpuMode;
use crate::interrupt::{catch, interrupted};
use crate::options::Options;
use crate::{print, Exit, Run};

const POLL: Duration = Duration::from_millis(20);

/// The file with its format, and the part of it that --segment loads.
struct Input {
    src: Source,
    meta: FileMeta,
    seg: SegmentRange,
    samples: i64,
}
fn open(path: &BStr, o: &Options, tag: &'static str) -> Result<Input, Exit> {
    let ov = &o.file;
    let meta = guess_meta(path);
    if ov.fmt.is_none() {
        meta.readable().map_err(|e| Exit::error(1, tag, format!("{e}; -f FMT reads it anyway")))?;
    }
    let file = IqFile::open(&meta.data_path).map_err(|e| Exit::error(1, tag, e))?;
    let mut src = Source::default();
    meta.apply(&mut src.fp);
    if let Some((fmt, big_endian)) = ov.fmt {
        (src.fp.fmt, src.fp.big_endian) = (fmt, big_endian);
    }
    if let Some(n) = ov.header {
        src.fp.header_bytes = n;
    }
    src.fp.swap_iq = ov.swap_iq;
    let rate = ov.rate.or(meta.rate);
    src.fs = rate.unwrap_or(src.fs);
    src.fc = ov.fc.or(meta.fc).unwrap_or(src.fc);
    if rate.is_none() {
        log_warn!(tag, "sample rate unknown, assuming {} (use -r)", fmt_si(src.fs, "S/s", 4));
    }
    let samples = file.num_samples(&src.fp);
    src.file = Some(Arc::new(file));
    let seg = segment_range(o.segment.0, o.segment.1, src.fs, samples).map_err(|e| Exit::error(2, tag, e))?;
    if let Some(w) = &seg.warn {
        log_warn!(tag, "{w}");
    }
    Ok(Input { src, meta, seg, samples })
}
impl Input {
    /// The sample at `t` seconds, inside the segment.
    fn clamp(&self, t: f64) -> i64 {
        (t as i64).clamp(self.seg.s0, self.seg.s1)
    }
}

/// Waits for a job; Ctrl+C cancels it.
fn wait<J>(job: &mut J, active: impl Fn(&J) -> bool, cancel: fn(&mut J), mut tick: impl FnMut(&J)) {
    while active(job) {
        if interrupted() {
            cancel(job);
        }
        std::thread::sleep(POLL);
        tick(job);
    }
}

/// Writes a generated waveform to a file.
pub fn generate(p: &WaveformParams, c: &FileGenConfig) -> Run {
    const TAG: &str = "siggen";
    let mut job = FileGenJob::start(p, c).map_err(|e| Exit::error(1, TAG, e))?;
    catch(false);
    wait(&mut job, |j| j.status().active, FileGenJob::cancel, |_| ());
    let st = job.status();
    let rec = st.rec;
    if !st.error.is_empty() {
        return Err(Exit::error(1, TAG, format!("generation {}: {}", st.error, rec.data_path)));
    }
    let (secs, bytes) = (fmt_si(rec.seconds, "s", 5), fmt_si(rec.bytes as f64, "B", 4));
    log::status(TAG, format_args!("wrote {} ({secs}, {bytes})", rec.data_path));
    if !rec.meta_path.is_empty() {
        log::status(TAG, format_args!("metadata {}", rec.meta_path));
    }
    Ok(())
}

/// Demodulates a file, or its --segment, or the --view range in it, to a WAV file.
pub fn audio(path: &BStr, o: &Options, params: AudioParams) -> Run {
    const TAG: &str = "audio";
    let f = open(path, o, TAG)?;
    let (fs, seg) = (f.src.fs, &f.seg);
    if !seg.is_whole(f.samples) {
        let at = |s: i64| fmt_si(s as f64 / fs, "s", 6);
        log_info!(TAG, "segment {} to {}", at(seg.s0), at(seg.s1));
    }
    let (s0, s1) = o.view.map_or((seg.s0, seg.s1), |(t0, t1)| (f.clamp((t0 * fs).round()), f.clamp((t1 * fs).round())));
    let fc = f.src.fc;
    let c = WavExportConfig { src: f.src, s0, s1, params, path: os::expand_home(&o.audio_out) };
    let mut job = WavExportJob::start(c).map_err(|e| Exit::error(1, TAG, e))?;
    catch(false);
    wait(&mut job, |j| j.status().active, WavExportJob::cancel, |_| ());
    let st = job.status();
    if !st.error.is_empty() {
        return Err(Exit::error(1, TAG, format!("audio export {}: {}", st.error, st.path)));
    }
    log::status(
        TAG,
        format_args!(
            "wrote {} ({} {} at {}, {})",
            st.path,
            params.mode.name(),
            fmt_si(params.bw, "Hz", 4),
            fmt_si(fc + params.offset, "Hz", 9),
            fmt_si(st.seconds, "s", 5)
        ),
    );
    Ok(())
}

/// --analyze KIND --analyze-out F: one analysis of the file as text. The region is --view
/// (else the segment), through --chan when it is given.
pub fn analyze(path: &BStr, o: &Options, kind: AnaKind, json: bool) -> Run {
    const TAG: &str = "analysis";
    let fail = |code, e: String| Exit::error(code, TAG, e);
    let annotate = if o.analyze_annotate {
        // The metadata of the data file, whichever of the two was named.
        let meta = sigmf_annotate::meta_path(&guess_meta(path).data_path);
        let none = || fail(2, "--analyze-annotate needs a SigMF recording (.sigmf-meta)".into());
        Some(meta.ok_or_else(none)?)
    } else {
        None
    };
    let f = open(path, o, TAG)?;
    let (fs, seg) = (f.src.fs, (f.seg.s0, f.seg.s1));
    let (s0, s1) = o.view.map_or(seg, |(t0, t1)| (f.clamp((t0 * fs).floor()), f.clamp((t1 * fs).ceil())));
    let chan = o.chan.map(|(offset, bw)| Channel { offset, bw, ..Default::default() });
    let mut r =
        AnaReq { kind, reg: AnaRegion { src: f.src, s0, s1, chan, ..Default::default() }, ..Default::default() };
    r.corr.range = seg;
    r.rdop.gaps = recording_gaps(&f.meta.annotations);
    r.set_options(&o.analyze_opts.to_string()).map_err(|e| fail(2, e))?;
    if kind == AnaKind::Correlation && r.corr.search {
        let (a, b) = r.corr.range;
        r.corr.range = (a.clamp(seg.0, seg.1), b.clamp(seg.0, seg.1));
    }
    if o.gpu == GpuMode::On {
        return Err(Exit::error(1, "gpu", "wvt-rs does not use the GPU yet: drop --gpu on (and WVT_GPU, gpu)"));
    }
    catch(false);
    let res = analysis::compute(&r, &interrupted, None).ok_or_else(|| fail(1, "cancelled".into()))?;
    let text = if json { res.report_json() } else { res.report() };
    let out = &o.analyze_out;
    if *out == "-" {
        print(&text);
    } else {
        let mut file = os::create_new(out).map_err(|e| {
            let exists = e.kind() == std::io::ErrorKind::AlreadyExists;
            let hint = if exists { " (wvt does not replace a file)" } else { "" };
            fail(1, format!("cannot make {out}: {}{hint}", os::error_text(&e)))
        })?;
        let written = file.write_all(text.as_bytes()).and_then(|()| os::close(file));
        written.map_err(|_| fail(1, format!("cannot write {out}")))?;
        log::status(TAG, format_args!("{out} written ({}, {} ms)", kind.name(), fmt_f(res.seconds * 1e3, 0)));
    }
    let output = res.out.map_err(|e| fail(1, e))?;
    if let Output::Search(Err(e)) = output {
        return Err(fail(1, e));
    }
    if let (Some(meta), Output::Detect(d)) = (annotate, &output) {
        let add = detect::annotations(&d.signals, fs);
        let removed = sigmf_annotate::replace_annotations(&meta, detect::GENERATOR.as_bytes(), &add);
        let removed = removed.map_err(|e| fail(1, e))?;
        let n = add.len();
        log::status(TAG, format_args!("{n} signals written as annotations into {meta} ({removed} replaced)"));
    }
    Ok(())
}

/// The settings of a --suppress file.
pub fn suppression(path: &BStr) -> Result<Settings, String> {
    let text = std::fs::read(os::to_path(&os::expand_home(path))).map_err(|_| format!("cannot read {path}"))?;
    let v = json::parse(&text).map_err(|e| format!("{path}: {e}"))?;
    Settings::default().with_json(&v).map_err(|e| format!("{path}: {e}"))
}

/// Exports a time range, and a band, of a file to a new file; with --suppress, without the
/// signals that match its rules.
pub fn extract(path: &BStr, o: &Options) -> Run {
    const TAG: &str = "extract";
    const SUPPRESS: &str = "suppress";
    let f = open(path, o, TAG)?;
    let (fs, seg) = (f.src.fs, (f.seg.s0, f.seg.s1));
    let (s0, s1) = o.extract.map_or(seg, |(t0, t1)| ((t0 * fs).round() as i64, (t1 * fs).round() as i64));
    let mut c = ExtractConfig {
        src: f.src,
        s0,
        s1,
        limit: Some(seg),
        band: o.extract_band,
        ci16: o.extract_ci16,
        container: o.container,
        blue: o.blue.layout(),
        path: o.extract_out.clone(),
        overwrite: o.extract_overwrite,
        source_start: Some(f.meta.start_time).filter(|t| *t > 0.0),
        ..Default::default()
    };
    if !o.suppress.is_empty() {
        let set = suppression(o.suppress.as_ref()).map_err(|e| Exit::error(2, SUPPRESS, e))?;
        if o.extract_band.is_some() {
            let e = "--suppress exports the full band; leave out --extract-band";
            return Err(Exit::error(2, SUPPRESS, e));
        }
        extract::plan(&c).map_err(|e| Exit::error(2, TAG, e))?;
        catch(false);
        let q = ScanReq { src: c.src.clone(), s0, s1, band: None, detect: set.detect };
        let res = suppress::scan(&q, &interrupted, None);
        let res = res.ok_or_else(|| Exit::error(1, SUPPRESS, "cancelled"))?;
        let res = res.map_err(|e| Exit::error(2, SUPPRESS, e))?;
        c.suppress = suppress::boxes(&res.detect.signals, &set.rules, &res.shapes);
        c.suppress_params = set.params;
        log::status(
            SUPPRESS,
            format_args!(
                "{} signals found{}, {} match the rules ({} ms)",
                res.detect.signals.len(),
                if res.detect.truncated { " (the first only)" } else { "" },
                c.suppress.len(),
                fmt_f(res.seconds * 1e3, 0)
            ),
        );
        if c.suppress.is_empty() {
            log_warn!(SUPPRESS, "no signal matches: the copy is unchanged");
        }
    }
    let suppressing = !c.suppress.is_empty();
    let mut job = ExtractJob::start(c).map_err(|e| Exit::error(2, TAG, e))?;
    catch(false);
    let mut ticks = 0;
    wait(
        &mut job,
        |j| !j.status().outcome.is_done(),
        ExtractJob::cancel,
        |j| {
            ticks += 1;
            if ticks % 25 == 0 {
                log::progress(TAG, format_args!("{:.0} %", j.status().progress * 100.0));
            }
        },
    );
    log::progress_end();
    let st = job.status();
    match st.outcome {
        Outcome::Cancelled => return Err(Exit::error(1, TAG, "export cancelled; the output was deleted")),
        Outcome::Failed(e) => return Err(Exit::error(1, TAG, format!("export failed: {e}"))),
        Outcome::Done | Outcome::Running => {}
    }
    let data: &BString = &job.plan().data_path;
    let bytes = fmt_si(st.bytes as f64, "B", 4);
    log::status(TAG, format_args!("wrote {data} ({} samples, {bytes})", st.samples));
    if suppressing {
        let clipped = if st.clipped > 0 { format!(", {} values clipped", st.clipped) } else { String::new() };
        log::status(SUPPRESS, format_args!("{} signals suppressed{clipped}", st.suppressed));
    }
    Ok(())
}
